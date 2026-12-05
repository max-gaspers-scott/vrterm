//! Windowed mode: winit + Vulkan swapchain, render on demand.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use vrterm_core::{
    MouseAction, MouseButton, MouseEvent, MouseTracking, TermEvent, Terminal, WheelDirection,
    encode_alternate_scroll, encode_focus, encode_key, encode_mouse,
};
use vrterm_render::{
    CompositeMode, CompositeSettings, CursorDisplay, Filter, Renderer, RendererConfig,
};
use vrterm_ssh::{SessionEvent, Status, TermSize};
use vrterm_text::{FontSet, GlyphCache, GlyphCacheConfig};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key as WKey, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::{Window, WindowId};

use vrterm_lens::calib::{CalibKey, CalibOutcome, Calibration};
use vrterm_lens::{LensConfig, VrGeometry};
use vrterm_render::vr::{VrLayout, apply_vr};

use crate::ssh::{self, Ssh};
use crate::{Options, Source, demo, keys};

const BLINK: Duration = Duration::from_millis(530);

#[derive(Debug)]
enum UserEvent {
    Ssh(SessionEvent),
}

pub fn run(opts: Options) -> Result<(), String> {
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .map_err(|e| format!("event loop: {e}"))?;
    let proxy = event_loop.create_proxy();
    let mut app = App {
        opts,
        proxy,
        win: None,
        error: None,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|e| format!("event loop: {e}"))?;
    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

struct App {
    opts: Options,
    proxy: EventLoopProxy<UserEvent>,
    win: Option<Win>,
    error: Option<String>,
}

struct Win {
    // Field order = drop order: the renderer (surface) must go before the window.
    renderer: Renderer,
    window: Arc<Window>,
    term: Terminal,
    cache: GlyphCache,
    logical: (u32, u32),
    settings: CompositeSettings,
    mods: ModifiersState,
    cursor_pos: Option<(f64, f64)>,
    mouse_cell: Option<(u16, u16)>,
    held: Option<MouseButton>,
    wheel_acc: f64,
    focused: bool,
    blink_on: bool,
    cursor_blinking: bool,
    next_blink: Option<Instant>,
    replay: Option<(Vec<u8>, usize)>,
    demo_index: usize,
    ssh: Option<Ssh>,
    record: Option<File>,
    frames: u64,
    replay_rate: usize,
    is_demo: bool,
    /// VR (lens composite) instead of flat.
    vr: bool,
    lens: LensConfig,
    dpi: (f32, f32),
    geometry: Option<VrGeometry>,
    /// Calibration screen state + its local legend terminal.
    calib: Option<(Calibration, Terminal)>,
    dense_reference: bool,
    /// Flat composite mode/filter to return to from VR.
    flat_settings: CompositeSettings,
    flat_cell_height: u32,
}

impl App {
    fn init(&mut self, el: &ActiveEventLoop) -> Result<Win, String> {
        let o = &self.opts;
        let attrs = Window::default_attributes()
            .with_title("vrterm")
            .with_inner_size(PhysicalSize::new(1280u32, 800u32));
        let window = Arc::new(
            el.create_window(attrs)
                .map_err(|e| format!("window: {e}"))?,
        );
        let display = el.display_handle().map_err(|e| e.to_string())?.as_raw();
        let exts = ash_window::enumerate_required_extensions(display)
            .map_err(|e| format!("surface extensions: {e}"))?;
        let instance_extensions: Vec<CString> = exts
            .iter()
            .map(|&p| unsafe { CStr::from_ptr(p) }.to_owned())
            .collect();
        let mut renderer = Renderer::new(RendererConfig {
            instance_extensions,
            ..Default::default()
        })
        .map_err(|e| e.to_string())?;
        let size = window.inner_size();
        let w2 = window.clone();
        let logical = renderer
            .attach_surface(
                move |entry, instance| unsafe {
                    ash_window::create_surface(
                        entry,
                        instance,
                        w2.display_handle()
                            .map_err(|_| ash::vk::Result::ERROR_INITIALIZATION_FAILED)?
                            .as_raw(),
                        w2.window_handle()
                            .map_err(|_| ash::vk::Result::ERROR_INITIALIZATION_FAILED)?
                            .as_raw(),
                        None,
                    )
                },
                (size.width, size.height),
            )
            .map_err(|e| e.to_string())?;
        eprintln!(
            "renderer: {} ({}x{} logical)",
            renderer.device_name(),
            logical.0,
            logical.1
        );
        let cache = GlyphCache::new(
            FontSet::jetbrains_mono(),
            GlyphCacheConfig::new(o.cell_height),
        );
        let mut win = Win {
            renderer,
            window,
            term: Terminal::new(80, 24),
            cache,
            logical,
            settings: CompositeSettings {
                mode: o.mode,
                filter: o.filter,
                scale: o.scale,
                offset: [0.0, 0.0],
                ..Default::default()
            },
            mods: ModifiersState::empty(),
            cursor_pos: None,
            mouse_cell: None,
            held: None,
            wheel_acc: 0.0,
            focused: true,
            blink_on: true,
            cursor_blinking: false,
            next_blink: None,
            replay: None,
            demo_index: 0,
            ssh: None,
            record: None,
            frames: 0,
            replay_rate: o.replay_rate,
            is_demo: matches!(o.source, Source::Demo(_)),
            vr: o.vr,
            lens: crate::vr::lens_config(o)?,
            dpi: o.dpi,
            geometry: None,
            calib: None,
            dense_reference: o.mode == CompositeMode::UvMap,
            flat_cell_height: o.cell_height,
            flat_settings: CompositeSettings {
                mode: if o.mode == CompositeMode::UvMap {
                    CompositeMode::UvMap
                } else {
                    CompositeMode::Direct
                },
                filter: match o.filter {
                    Filter::Nearest => Filter::Nearest,
                    _ => Filter::Linear,
                },
                scale: o.scale,
                offset: [0.0, 0.0],
                ..Default::default()
            },
        };
        if o.calib {
            win.toggle_calibration();
        }
        win.relayout();
        match &o.source {
            Source::Demo(name) => {
                win.demo_index = demo::SCREENS.iter().position(|s| s == name).unwrap_or(0);
                win.load_demo();
            }
            Source::Replay(p) => {
                let data = std::fs::read(p).map_err(|e| format!("reading {}: {e}", p.display()))?;
                win.replay = Some((data, 0));
            }
            Source::Ssh { .. } => {
                if let Some(path) = &o.record {
                    win.record =
                        Some(File::create(path).map_err(|e| format!("{}: {e}", path.display()))?);
                }
                let proxy = Mutex::new(self.proxy.clone());
                let m = *win.cache.metrics();
                let size = TermSize {
                    cols: win.term.cols() as u32,
                    rows: win.term.rows() as u32,
                    pixel_width: win.term.cols() as u32 * m.cell_width,
                    pixel_height: win.term.rows() as u32 * m.cell_height,
                };
                win.ssh = Some(ssh::connect(&o.source, size, move |ev| {
                    let _ = proxy.lock().unwrap().send_event(UserEvent::Ssh(ev));
                })?);
            }
        }
        win.window.request_redraw();
        Ok(win)
    }
}

impl Win {
    /// Fits the grid to the window and centers it (flat), or sizes it from the lens model
    /// and installs the distortion mesh (VR).
    fn relayout(&mut self) {
        if self.vr {
            self.relayout_vr();
            return;
        }
        self.geometry = None;
        let m = *self.cache.metrics();
        let s = self.settings.scale;
        let cols = ((self.logical.0 as f32 / s) as u32 / m.cell_width).max(2) as usize;
        let rows = ((self.logical.1 as f32 / s) as u32 / m.cell_height).max(1) as usize;
        self.term
            .set_cell_pixel_size(m.cell_width as u16, m.cell_height as u16);
        if (cols, rows) != (self.term.cols(), self.term.rows()) {
            self.term.resize(cols, rows);
            if let Some(ssh) = &self.ssh {
                ssh.session.resize(TermSize {
                    cols: cols as u32,
                    rows: rows as u32,
                    pixel_width: cols as u32 * m.cell_width,
                    pixel_height: rows as u32 * m.cell_height,
                });
            }
            if self.is_demo {
                self.load_demo();
            }
        }
        let tw = cols as f32 * m.cell_width as f32 * s;
        let th = rows as f32 * m.cell_height as f32 * s;
        self.settings.offset = [
            ((self.logical.0 as f32 - tw) / 2.0).floor(),
            ((self.logical.1 as f32 - th) / 2.0).floor(),
        ];
        self.renderer.set_composite_settings(self.settings);
    }

    fn relayout_vr(&mut self) {
        let layout = VrLayout::compute(&self.lens, self.logical, self.dpi, &self.cache);
        if self.cache.config().cell_height != layout.cell.1 {
            let cfg = GlyphCacheConfig {
                cell_height: layout.cell.1,
                ..*self.cache.config()
            };
            self.cache.reconfigure(cfg);
        }
        let (cols, rows) = (layout.cols, layout.rows);
        self.term
            .set_cell_pixel_size(layout.cell.0 as u16, layout.cell.1 as u16);
        if (cols, rows) != (self.term.cols(), self.term.rows()) {
            self.term.resize(cols, rows);
            if let Some(ssh) = &self.ssh {
                ssh.session.resize(TermSize {
                    cols: cols as u32,
                    rows: rows as u32,
                    pixel_width: cols as u32 * layout.cell.0,
                    pixel_height: rows as u32 * layout.cell.1,
                });
            }
            if self.is_demo {
                self.load_demo();
            }
        }
        let geometry = layout.geometry(&self.lens);
        apply_vr(
            &mut self.renderer,
            &geometry,
            self.calib.is_some(),
            self.dense_reference,
        );
        eprintln!(
            "VR: {} grid {cols}x{rows}, cell {}x{}, texture {}x{}, {:.2} texels/px at center",
            self.lens.preset,
            layout.cell.0,
            layout.cell.1,
            geometry.texture.0,
            geometry.texture.1,
            geometry.texels_per_pixel_at_center(vrterm_lens::Eye::Left)
        );
        self.geometry = Some(geometry);
        if let Some((cal, t)) = &mut self.calib {
            t.resize(cols, rows);
            t.advance(&cal.legend(cols, rows));
        }
        self.renderer.invalidate_terminal();
    }

    fn toggle_calibration(&mut self) {
        if self.calib.take().is_none() {
            self.vr = true;
            let s = self
                .lens
                .screen(self.logical.0, self.logical.1, self.dpi.0, self.dpi.1);
            let cal = Calibration::new(self.lens.clone(), (s.width_mm, s.height_mm));
            self.calib = Some((cal, Terminal::new(self.term.cols(), self.term.rows())));
        }
        self.relayout();
        self.window.request_redraw();
    }

    /// Calibration key handling; true if consumed.
    fn calib_key(&mut self, key: &WKey, shift: bool) -> bool {
        let Some((cal, _)) = &mut self.calib else {
            return false;
        };
        let k = match key {
            WKey::Named(NamedKey::ArrowUp) => CalibKey::Up,
            WKey::Named(NamedKey::ArrowDown) => CalibKey::Down,
            WKey::Named(NamedKey::ArrowLeft) => CalibKey::Left,
            WKey::Named(NamedKey::ArrowRight) => CalibKey::Right,
            WKey::Named(NamedKey::Backspace) => CalibKey::Reset,
            WKey::Named(NamedKey::Enter) => CalibKey::Save,
            WKey::Named(NamedKey::Escape) => CalibKey::Cancel,
            WKey::Character(c) if c.eq_ignore_ascii_case("p") => CalibKey::NextPreset,
            _ => return true,
        };
        match cal.key(k, shift) {
            CalibOutcome::Nothing => {}
            CalibOutcome::Redraw => {
                let (cols, rows) = (self.term.cols(), self.term.rows());
                let (cal, t) = self.calib.as_mut().unwrap();
                t.advance(&cal.legend(cols, rows));
            }
            CalibOutcome::Changed => {
                self.lens = cal.config.clone();
                self.relayout();
            }
            CalibOutcome::Save => {
                self.lens = cal.config.clone();
                eprintln!("calibration (save with --lens FILE):\n{}", self.lens.to_kv());
                self.calib = None;
                self.relayout();
            }
            CalibOutcome::Cancel => {
                self.lens = cal.original().clone();
                self.calib = None;
                self.relayout();
            }
        }
        self.window.request_redraw();
        true
    }

    fn load_demo(&mut self) {
        let name = demo::SCREENS[self.demo_index % demo::SCREENS.len()];
        let bytes = demo::screen(name, self.term.cols(), self.term.rows()).unwrap();
        self.term.advance(&bytes);
        self.window.set_title(&format!(
            "vrterm — demo: {name} (1/2/3, space: next; Esc: quit)"
        ));
    }

    fn send(&self, bytes: Vec<u8>) {
        if let Some(ssh) = &self.ssh {
            ssh.session.send(bytes);
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.term.advance(bytes);
        let reply = self.term.take_pty_writes();
        if !reply.is_empty() {
            self.send(reply);
        }
        for ev in self.term.take_events() {
            match ev {
                TermEvent::Title(t) => self.window.set_title(&t),
                TermEvent::ResetTitle => self.window.set_title("vrterm"),
                _ => {}
            }
        }
        self.window.request_redraw();
    }

    fn redraw(&mut self) -> Result<(), String> {
        let rate = self.replay_rate;
        if let Some((data, pos)) = &mut self.replay
            && *pos < data.len()
        {
            let n = if rate == 0 {
                data.len() - *pos
            } else {
                rate.min(data.len() - *pos)
            };
            let chunk = data[*pos..*pos + n].to_vec();
            *pos += n;
            let more = *pos < data.len();
            self.feed(&chunk);
            if more {
                self.window.request_redraw();
            }
        }
        self.renderer.set_cursor_display(CursorDisplay {
            blink_on: self.blink_on || !self.cursor_blinking,
            focused: self.focused,
        });
        let frame = match &mut self.calib {
            Some((_, t)) => t.frame(),
            None => self.term.frame(),
        };
        self.cursor_blinking = frame.cursor.blinking && frame.cursor.visible;
        let t0 = Instant::now();
        let stats = self
            .renderer
            .update_terminal(frame, &mut self.cache)
            .map_err(|e| e.to_string())?;
        self.window.pre_present_notify();
        let fs = self.renderer.present().map_err(|e| e.to_string())?;
        self.frames += 1;
        if fs.swapchain_recreated
            && let Some(l) = self.renderer.logical_extent()
            && l != self.logical
        {
            self.logical = l;
            self.relayout();
            self.window.request_redraw();
        }
        log::debug!(
            "frame {}: {} rows, {} quads, atlas {} B, cpu {:.2} ms, gpu {:?}",
            self.frames,
            stats.rows,
            fs.terminal_quads,
            stats.atlas_upload_bytes,
            t0.elapsed().as_secs_f64() * 1e3,
            self.renderer.gpu_timings()
        );
        if self.cursor_blinking && self.next_blink.is_none() {
            self.next_blink = Some(Instant::now() + BLINK);
        } else if !self.cursor_blinking {
            self.next_blink = None;
        }
        Ok(())
    }

    fn reset_blink(&mut self) {
        self.blink_on = true;
        if self.cursor_blinking {
            self.next_blink = Some(Instant::now() + BLINK);
        }
    }

    fn cell_at(&self, x: f64, y: f64) -> (u16, u16) {
        if let Some(g) = &self.geometry {
            // VR: through the lens model to the monitor (green channel).
            let p = g.map_pixel(
                (x.max(0.0) as u32).min(g.screen.width_px - 1),
                (y.max(0.0) as u32).min(g.screen.height_px - 1),
            );
            let cols = self.term.cols() as f32;
            let rows = self.term.rows() as f32;
            return (
                (p.uv[1][0] * cols).clamp(0.0, cols - 1.0) as u16,
                (p.uv[1][1] * rows).clamp(0.0, rows - 1.0) as u16,
            );
        }
        let m = self.cache.metrics();
        let s = self.settings.scale as f64;
        let cx = ((x - self.settings.offset[0] as f64) / (m.cell_width as f64 * s)).floor();
        let cy = ((y - self.settings.offset[1] as f64) / (m.cell_height as f64 * s)).floor();
        (
            cx.clamp(0.0, (self.term.cols() - 1) as f64) as u16,
            cy.clamp(0.0, (self.term.rows() - 1) as f64) as u16,
        )
    }

    fn mouse(&mut self, action: MouseAction) {
        let Some((col, row)) = self.mouse_cell else {
            return;
        };
        let modes = self.term.modes();
        let ev = MouseEvent {
            action,
            col,
            row,
            mods: keys::modifiers(self.mods),
        };
        if let Some(bytes) = encode_mouse(&ev, &modes) {
            self.send(bytes);
        }
    }

    fn wheel(&mut self, lines: i32) {
        if lines == 0 {
            return;
        }
        let modes = self.term.modes();
        let up = lines > 0;
        if modes.mouse != MouseTracking::None && !self.mods.shift_key() {
            let dir = if up {
                WheelDirection::Up
            } else {
                WheelDirection::Down
            };
            for _ in 0..lines.unsigned_abs() {
                self.mouse(MouseAction::Wheel(dir));
            }
        } else if let Some(bytes) = encode_alternate_scroll(up, lines.unsigned_abs(), &modes) {
            self.send(bytes);
        } else {
            self.term.scroll_display(lines);
            self.window.request_redraw();
        }
    }

    fn change_cell_height(&mut self, delta: i32) {
        if self.vr {
            let h = (self.cache.config().cell_height as i32 + delta).clamp(6, 64) as u32;
            self.lens.cell_height = h;
            eprintln!("VR cell height {h}");
            self.relayout();
            self.window.request_redraw();
            return;
        }
        let h = (self.cache.config().cell_height as i32 + delta).clamp(6, 64) as u32;
        self.flat_cell_height = h;
        let cfg = GlyphCacheConfig {
            cell_height: h,
            ..*self.cache.config()
        };
        self.cache.reconfigure(cfg);
        eprintln!("cell height {h}");
        self.relayout();
        self.window.request_redraw();
    }

    /// App hotkeys (with Ctrl+Alt+Shift). `ch` is the key without modifiers (layout-aware,
    /// also what virtual keyboards like wtype produce); `code` the physical key.
    fn hotkey(&mut self, ch: Option<char>, code: Option<KeyCode>) -> bool {
        let code = match ch {
            Some('u') => KeyCode::KeyU,
            Some('l') => KeyCode::KeyL,
            Some('t') => KeyCode::KeyT,
            Some('f') => KeyCode::KeyF,
            Some('c') => KeyCode::KeyC,
            Some('=') | Some('+') => KeyCode::Equal,
            Some('-') => KeyCode::Minus,
            _ => match code {
                Some(c) => c,
                None => return false,
            },
        };
        match code {
            KeyCode::KeyF => {
                self.vr = !self.vr;
                if !self.vr {
                    self.calib = None;
                    self.settings = self.flat_settings;
                    let cfg = GlyphCacheConfig {
                        cell_height: self.flat_cell_height,
                        ..*self.cache.config()
                    };
                    self.cache.reconfigure(cfg);
                }
                eprintln!("{}", if self.vr { "VR" } else { "flat" });
                self.relayout();
                self.renderer.invalidate_terminal();
                self.window.request_redraw();
                return true;
            }
            KeyCode::KeyC => {
                self.toggle_calibration();
                return true;
            }
            _ if self.vr && matches!(code, KeyCode::KeyU | KeyCode::KeyL) => {
                // VR: U = mesh / dense reference map, L = cycle filter.
                if code == KeyCode::KeyU {
                    self.dense_reference = !self.dense_reference;
                } else {
                    self.lens.filter = self.lens.filter.next();
                }
                eprintln!(
                    "VR: {} filter {:?}",
                    if self.dense_reference { "dense UV map" } else { "mesh" },
                    self.lens.filter
                );
                self.relayout();
                self.window.request_redraw();
                return true;
            }
            KeyCode::KeyU => {
                self.settings.mode = match self.settings.mode {
                    CompositeMode::Direct => CompositeMode::UvMap,
                    _ => CompositeMode::Direct,
                };
                eprintln!("composite mode: {:?}", self.settings.mode);
            }
            KeyCode::KeyL => {
                self.settings.filter = match self.settings.filter {
                    Filter::Nearest => Filter::Linear,
                    _ => Filter::Nearest,
                };
                eprintln!("filter: {:?}", self.settings.filter);
            }
            KeyCode::Equal | KeyCode::NumpadAdd => {
                self.change_cell_height(1);
                return true;
            }
            KeyCode::Minus | KeyCode::NumpadSubtract => {
                self.change_cell_height(-1);
                return true;
            }
            KeyCode::KeyT => {
                eprintln!(
                    "frames {}, GPU timings: {:?}",
                    self.frames,
                    self.renderer.gpu_timings()
                );
                return true;
            }
            _ => return false,
        }
        self.renderer.set_composite_settings(self.settings);
        self.window.request_redraw();
        true
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.win.is_some() {
            return;
        }
        match self.init(el) {
            Ok(w) => self.win = Some(w),
            Err(e) => {
                self.error = Some(e);
                el.exit();
            }
        }
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        let Some(w) = &mut self.win else { return };
        if !matches!(cause, StartCause::ResumeTimeReached { .. }) {
            return;
        }
        let now = Instant::now();
        if w.term.sync_deadline().is_some_and(|d| d <= now) {
            w.term.flush_sync();
            w.window.request_redraw();
        }
        if let Some(t) = w.next_blink
            && t <= now
        {
            w.blink_on = !w.blink_on;
            w.next_blink = Some(now + BLINK);
            w.window.request_redraw();
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let Some(w) = &self.win else { return };
        let next = [w.term.sync_deadline(), w.next_blink]
            .into_iter()
            .flatten()
            .min();
        el.set_control_flow(match next {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        let Some(w) = &mut self.win else { return };
        let UserEvent::Ssh(ev) = event;
        match ev {
            SessionEvent::Data(d) => {
                if let Some(f) = &mut w.record {
                    let _ = f.write_all(&d);
                }
                w.feed(&d);
            }
            SessionEvent::Status(s) => {
                eprintln!("ssh: {s:?}");
                if let Status::Disconnected(_) = s {
                    el.exit();
                }
            }
            SessionEvent::Banner(b) => eprintln!("ssh banner: {b}"),
            SessionEvent::KnownHostsChanged => {}
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(w) = &mut self.win else { return };
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                match w.renderer.resize_surface((size.width, size.height)) {
                    Ok(l) => {
                        w.logical = l;
                        w.relayout();
                    }
                    Err(e) => log::warn!("resize: {e}"),
                }
                w.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                if let Err(e) = w.redraw() {
                    self.error = Some(e);
                    el.exit();
                }
            }
            WindowEvent::Focused(f) => {
                w.focused = f;
                if let Some(b) = encode_focus(f, &w.term.modes()) {
                    w.send(b.to_vec());
                }
                w.window.request_redraw();
            }
            WindowEvent::ModifiersChanged(m) => w.mods = m.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state != ElementState::Pressed {
                    return;
                }
                let m = w.mods;
                let bare = match event.key_without_modifiers() {
                    WKey::Character(s) => s.chars().next().map(|c| c.to_ascii_lowercase()),
                    WKey::Named(NamedKey::Space) => Some(' '),
                    _ => None,
                };
                if m.control_key() && m.alt_key() && m.shift_key() {
                    let code = match event.physical_key {
                        PhysicalKey::Code(c) => Some(c),
                        _ => None,
                    };
                    if w.hotkey(bare, code) {
                        return;
                    }
                }
                if w.calib_key(&event.logical_key, m.shift_key()) {
                    return;
                }
                if w.ssh.is_none() {
                    // Demo / replay: a few local keys.
                    match (&event.logical_key, bare) {
                        (WKey::Named(NamedKey::Escape), _) => el.exit(),
                        (_, Some('1')) => w.demo_index = 0,
                        (_, Some('2')) => w.demo_index = 1,
                        (_, Some('3')) => w.demo_index = 2,
                        (_, Some(' ')) => w.demo_index += 1,
                        _ => return,
                    }
                    if w.is_demo {
                        w.load_demo();
                        w.window.request_redraw();
                    }
                    return;
                }
                w.term.scroll_to_bottom();
                w.reset_blink();
                let modes = w.term.modes();
                if let Some(k) = keys::map(&event.logical_key, m) {
                    if let Some(bytes) = encode_key(k, &modes) {
                        w.send(bytes);
                    }
                } else if let Some(text) = &event.text {
                    w.send(text.as_bytes().to_vec());
                }
                w.window.request_redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                w.cursor_pos = Some((position.x, position.y));
                let cell = w.cell_at(position.x, position.y);
                if w.mouse_cell != Some(cell) {
                    w.mouse_cell = Some(cell);
                    let tracking = w.term.modes().mouse;
                    if tracking == MouseTracking::Motion
                        || (tracking == MouseTracking::Drag && w.held.is_some())
                    {
                        let held = w.held;
                        w.mouse(MouseAction::Motion { held });
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let b = match button {
                    winit::event::MouseButton::Left => MouseButton::Left,
                    winit::event::MouseButton::Middle => MouseButton::Middle,
                    winit::event::MouseButton::Right => MouseButton::Right,
                    _ => return,
                };
                match state {
                    ElementState::Pressed => {
                        w.held.get_or_insert(b);
                        w.mouse(MouseAction::Press(b));
                    }
                    ElementState::Released => {
                        if w.held == Some(b) {
                            w.held = None;
                        }
                        w.mouse(MouseAction::Release(b));
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y as f64,
                    MouseScrollDelta::PixelDelta(p) => p.y / w.cache.metrics().cell_height as f64,
                };
                w.wheel_acc += lines;
                let whole = w.wheel_acc.trunc();
                w.wheel_acc -= whole;
                w.wheel(whole as i32);
            }
            _ => {}
        }
    }
}
