//! Keyboard / mouse events from Kotlin (UI thread) → xterm bytes for the SSH session,
//! app hotkeys, local scrollback and the virtual mouse pointer.
//!
//! Keys are encoded and sent right here on the UI thread (no hop through the render
//! thread), then the render thread is woken for the cursor/scroll change.

use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};

use vrterm_core::{
    Key, Modifiers, MouseAction, MouseEvent, MouseTracking, WheelDirection,
    encode_alternate_scroll, encode_key, encode_mouse, encode_paste,
};

use crate::app;
use crate::keymap::{self, Hotkey, kc, mc};
use crate::render::{self, Cmd};

static KEY_EVENTS: AtomicU64 = AtomicU64::new(0);
static MOUSE_EVENTS: AtomicU64 = AtomicU64::new(0);
/// Meta state of the last key event (modifiers for mouse reports).
static LAST_META: AtomicI32 = AtomicI32::new(0);

/// Captured-pointer delta → logical pixels.
const POINTER_SPEED: f32 = 1.0;
/// Lines per wheel notch for local scrollback / alternate scroll.
const WHEEL_LINES: u32 = 3;

/// Flat copy of an `android.view.KeyEvent`.
#[derive(Clone, Copy)]
pub struct RawKey {
    /// `KeyEvent.ACTION_DOWN` (0) / `ACTION_UP` (1)
    pub action: i32,
    pub key_code: i32,
    pub scan_code: i32,
    pub meta_state: i32,
    /// `getUnicodeChar(metaState & ~(CTRL|ALT|META))`; 0 if none.
    pub unicode_char: i32,
    pub repeat_count: i32,
}

/// Flat copy of a mouse `MotionEvent`.
#[derive(Clone, Copy)]
pub struct RawMouse {
    /// 0 = captured (relative x/y), 1 = generic motion (absolute x/y)
    pub kind: i32,
    /// `MotionEvent.getActionMasked()`
    pub action: i32,
    /// `MotionEvent.getButtonState()` bitmask
    pub button_state: i32,
    pub x: f32,
    pub y: f32,
    pub vscroll: f32,
    pub hscroll: f32,
}

pub fn on_key(ev: RawKey) {
    let n = KEY_EVENTS.fetch_add(1, Ordering::Relaxed) + 1;
    LAST_META.store(ev.meta_state, Ordering::Relaxed);
    // Deliberately no character in the log (passwords).
    log::debug!(
        "key #{n}: action={} keyCode={} scan={} meta={:#x} repeat={}",
        ev.action,
        ev.key_code,
        ev.scan_code,
        ev.meta_state,
        ev.repeat_count
    );
    if ev.action != kc::ACTION_DOWN {
        return;
    }
    if let Some(hk) = keymap::hotkey(ev.key_code, ev.meta_state) {
        hotkey(hk, ev.repeat_count);
        return;
    }
    // Calibration screen: arrows / P / Backspace / Enter / Esc, nothing goes to the host.
    {
        let mut app = app::lock();
        if app.vr.calib.is_some() {
            let mut effects = Vec::new();
            if let Some((k, coarse)) = keymap::calib_key(ev.key_code, ev.meta_state) {
                app.calibration_key(k, coarse, &mut effects);
            }
            drop(app);
            render::wake();
            for e in effects {
                e.run();
            }
            return;
        }
    }
    let Some(k) = keymap::map_key(ev.key_code, ev.meta_state, ev.unicode_char) else {
        return;
    };
    let mut quit = false;
    {
        let mut app = app::lock();
        if app.is_ended() {
            match k.key {
                Key::Enter | Key::Char('r' | 'R') => app.reconnect(),
                Key::Escape | Key::Char('q' | 'Q') => quit = true,
                _ => {}
            }
        } else {
            app.term.scroll_to_bottom();
            app.reset_blink();
            app.pointer.visible = false;
            let modes = app.term.modes();
            if let Some(bytes) = encode_key(k, &modes) {
                app.send(bytes);
            }
        }
    }
    if quit {
        app::quit();
    } else {
        render::wake();
    }
}

fn hotkey(hk: Hotkey, repeat: i32) {
    log::info!("hotkey {hk:?}");
    match hk {
        Hotkey::CellBigger => render::send(Cmd::AdjustCellHeight(1)),
        Hotkey::CellSmaller => render::send(Cmd::AdjustCellHeight(-1)),
        _ if repeat > 0 => {}
        Hotkey::Reconnect => {
            app::lock().reconnect();
            render::wake();
        }
        Hotkey::Quit => app::quit(),
        Hotkey::Paste => crate::jvm::request_paste(),
        Hotkey::Stats => render::send(Cmd::ToggleStats),
        Hotkey::Calibrate => {
            let mut effects = Vec::new();
            {
                let mut app = app::lock();
                if app.vr.calib.is_some() {
                    app.cancel_calibration(&mut effects);
                } else {
                    app.start_calibration(false);
                }
            }
            render::wake();
            for e in effects {
                e.run();
            }
        }
        Hotkey::ToggleVr => {
            {
                let mut app = app::lock();
                if app.vr.calib.is_none() {
                    app.vr.enabled = !app.vr.enabled;
                    app.vr.generation += 1;
                    log::info!("mode: {}", if app.vr.enabled { "VR" } else { "flat" });
                }
            }
            render::wake();
        }
    }
}

/// `nativePaste`: clipboard text from Kotlin (after hotkey V).
pub fn paste(text: &str) {
    if text.is_empty() {
        return;
    }
    {
        let mut app = app::lock();
        if app.is_ended() {
            return;
        }
        app.term.scroll_to_bottom();
        let bytes = encode_paste(text, &app.term.modes());
        app.send(bytes);
    }
    render::wake();
}

pub fn on_mouse(ev: RawMouse) {
    let n = MOUSE_EVENTS.fetch_add(1, Ordering::Relaxed) + 1;
    log::trace!(
        "mouse #{n}: kind={} action={} buttons={:#x} x={:.1} y={:.1} v={:.1} h={:.1}",
        ev.kind,
        ev.action,
        ev.button_state,
        ev.x,
        ev.y,
        ev.vscroll,
        ev.hscroll
    );
    let mods = keymap::modifiers(LAST_META.load(Ordering::Relaxed));
    let mut app = app::lock();
    let Some(grid) = app.grid else {
        return;
    };
    if app.vr.calib.is_some() {
        return;
    }
    let mut redraw = false;
    let p = &mut app.pointer;
    let (lw, lh) = (grid.logical.0 as f32, grid.logical.1 as f32);
    let moved = if ev.kind == 0 {
        if ev.x != 0.0 || ev.y != 0.0 {
            p.x = (p.x + ev.x * POINTER_SPEED).clamp(0.0, lw - 1.0);
            p.y = (p.y + ev.y * POINTER_SPEED).clamp(0.0, lh - 1.0);
            true
        } else {
            false
        }
    } else if (ev.x, ev.y) != (p.x, p.y) {
        p.x = ev.x.clamp(0.0, lw - 1.0);
        p.y = ev.y.clamp(0.0, lh - 1.0);
        true
    } else {
        false
    };
    let changes = keymap::button_changes(p.buttons, ev.button_state);
    p.buttons = ev.button_state;
    if moved || !changes.is_empty() {
        redraw |= !p.visible;
        p.visible = true;
    }
    let cell = grid.cell_at(p.x, p.y);
    let modes = app.term.modes();
    let mut out: Vec<u8> = Vec::new();
    let mut report_bytes: Vec<u8> = Vec::new();
    let mut report = |action: MouseAction| {
        let e = MouseEvent {
            action,
            col: cell.0,
            row: cell.1,
            mods,
        };
        if let Some(b) = encode_mouse(&e, &modes) {
            out.extend_from_slice(&b);
        }
    };
    if app.pointer.cell != Some(cell) {
        app.pointer.cell = Some(cell);
        redraw = true;
        let held = app.pointer.held;
        if modes.mouse == MouseTracking::Motion
            || (modes.mouse == MouseTracking::Drag && held.is_some())
        {
            report(MouseAction::Motion { held });
        }
    }
    for (b, pressed) in changes {
        if pressed {
            app.pointer.held.get_or_insert(b);
            report(MouseAction::Press(b));
        } else {
            if app.pointer.held == Some(b) {
                app.pointer.held = None;
            }
            report(MouseAction::Release(b));
        }
    }
    if ev.action == mc::ACTION_SCROLL && ev.vscroll != 0.0 {
        app.pointer.wheel_acc += ev.vscroll;
        let whole = app.pointer.wheel_acc.trunc();
        app.pointer.wheel_acc -= whole;
        let notches = whole as i32;
        if notches != 0 {
            let up = notches > 0;
            if modes.mouse != MouseTracking::None && !mods.contains(Modifiers::SHIFT) {
                let dir = if up {
                    WheelDirection::Up
                } else {
                    WheelDirection::Down
                };
                for _ in 0..notches.unsigned_abs() {
                    report(MouseAction::Wheel(dir));
                }
            } else if let Some(b) =
                encode_alternate_scroll(up, notches.unsigned_abs() * WHEEL_LINES, &modes)
            {
                report_bytes = b;
            } else {
                app.term.scroll_display(notches * WHEEL_LINES as i32);
                redraw = true;
            }
        }
    }
    out.extend_from_slice(&report_bytes);
    if !out.is_empty() {
        app.send(out);
    }
    drop(app);
    if redraw {
        render::wake();
    }
}

/// (key events, mouse events) received so far.
pub fn counts() -> (u64, u64) {
    (
        KEY_EVENTS.load(Ordering::Relaxed),
        MOUSE_EVENTS.load(Ordering::Relaxed),
    )
}
