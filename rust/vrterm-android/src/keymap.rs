//! Android `KeyEvent` / mouse `MotionEvent` fields → vrterm-core input events.
//!
//! Pure functions with no Android dependency, so they are unit-tested on the host
//! (`cargo test -p vrterm-android`).
//!
//! Kotlin passes `keyCode`, `metaState` and `unicodeChar`, where `unicodeChar` is
//! `KeyEvent.getUnicodeChar(metaState & ~(CTRL|ALT|META))`: the character the layout
//! produces with Shift/CapsLock applied but Ctrl/Alt/Meta removed (e.g. `'c'` for
//! Ctrl+C, `'A'` for Shift+a, `'!'` for Shift+1). It is 0 for non-printing keys.

use vrterm_core::{Key, KeyEvent, Modifiers, MouseButton};
use vrterm_lens::calib::CalibKey;

/// `android.view.KeyEvent` constants used here.
pub mod kc {
    pub const ACTION_DOWN: i32 = 0;
    pub const ACTION_UP: i32 = 1;

    pub const KEYCODE_BACK: i32 = 4;
    pub const KEYCODE_DPAD_UP: i32 = 19;
    pub const KEYCODE_DPAD_DOWN: i32 = 20;
    pub const KEYCODE_DPAD_LEFT: i32 = 21;
    pub const KEYCODE_DPAD_RIGHT: i32 = 22;
    pub const KEYCODE_DPAD_CENTER: i32 = 23;
    pub const KEYCODE_A: i32 = 29;
    pub const KEYCODE_C: i32 = 31;
    pub const KEYCODE_F: i32 = 34;
    pub const KEYCODE_G: i32 = 35;
    pub const KEYCODE_P: i32 = 44;
    pub const KEYCODE_Q: i32 = 45;
    pub const KEYCODE_R: i32 = 46;
    pub const KEYCODE_V: i32 = 50;
    pub const KEYCODE_Z: i32 = 54;
    pub const KEYCODE_ALT_LEFT: i32 = 57;
    pub const KEYCODE_ALT_RIGHT: i32 = 58;
    pub const KEYCODE_SHIFT_LEFT: i32 = 59;
    pub const KEYCODE_SHIFT_RIGHT: i32 = 60;
    pub const KEYCODE_TAB: i32 = 61;
    pub const KEYCODE_SPACE: i32 = 62;
    pub const KEYCODE_ENTER: i32 = 66;
    /// Backspace.
    pub const KEYCODE_DEL: i32 = 67;
    pub const KEYCODE_MINUS: i32 = 69;
    pub const KEYCODE_EQUALS: i32 = 70;
    pub const KEYCODE_PLUS: i32 = 81;
    pub const KEYCODE_PAGE_UP: i32 = 92;
    pub const KEYCODE_PAGE_DOWN: i32 = 93;
    pub const KEYCODE_ESCAPE: i32 = 111;
    /// Delete (forward).
    pub const KEYCODE_FORWARD_DEL: i32 = 112;
    pub const KEYCODE_CTRL_LEFT: i32 = 113;
    pub const KEYCODE_CTRL_RIGHT: i32 = 114;
    pub const KEYCODE_CAPS_LOCK: i32 = 115;
    pub const KEYCODE_SCROLL_LOCK: i32 = 116;
    pub const KEYCODE_META_LEFT: i32 = 117;
    pub const KEYCODE_META_RIGHT: i32 = 118;
    pub const KEYCODE_FUNCTION: i32 = 119;
    pub const KEYCODE_MOVE_HOME: i32 = 122;
    pub const KEYCODE_MOVE_END: i32 = 123;
    pub const KEYCODE_INSERT: i32 = 124;
    pub const KEYCODE_F1: i32 = 131;
    pub const KEYCODE_F12: i32 = 142;
    pub const KEYCODE_NUM_LOCK: i32 = 143;
    pub const KEYCODE_NUMPAD_SUBTRACT: i32 = 156;
    pub const KEYCODE_NUMPAD_ADD: i32 = 157;
    pub const KEYCODE_NUMPAD_ENTER: i32 = 160;

    pub const META_SHIFT_ON: i32 = 0x1;
    pub const META_ALT_ON: i32 = 0x2;
    pub const META_CTRL_ON: i32 = 0x1000;
    pub const META_META_ON: i32 = 0x10000;
    pub const META_CAPS_LOCK_ON: i32 = 0x100000;
    pub const META_NUM_LOCK_ON: i32 = 0x200000;

    /// `KeyCharacterMap.COMBINING_ACCENT`: set on dead keys.
    pub const COMBINING_ACCENT: i32 = 0x8000_0000_u32 as i32;
}

/// `android.view.MotionEvent` constants used here.
pub mod mc {
    pub const ACTION_SCROLL: i32 = 8;
    pub const BUTTON_PRIMARY: i32 = 1;
    pub const BUTTON_SECONDARY: i32 = 2;
    pub const BUTTON_TERTIARY: i32 = 4;
}

/// Modifiers from `KeyEvent.getMetaState()`.
pub fn modifiers(meta: i32) -> Modifiers {
    let mut m = Modifiers::empty();
    if meta & kc::META_SHIFT_ON != 0 {
        m |= Modifiers::SHIFT;
    }
    if meta & kc::META_ALT_ON != 0 {
        m |= Modifiers::ALT;
    }
    if meta & kc::META_CTRL_ON != 0 {
        m |= Modifiers::CTRL;
    }
    if meta & kc::META_META_ON != 0 {
        m |= Modifiers::META;
    }
    m
}

/// True for keys that only change modifier / lock state.
pub fn is_modifier_key(key_code: i32) -> bool {
    use kc::*;
    matches!(
        key_code,
        KEYCODE_ALT_LEFT
            | KEYCODE_ALT_RIGHT
            | KEYCODE_SHIFT_LEFT
            | KEYCODE_SHIFT_RIGHT
            | KEYCODE_CTRL_LEFT
            | KEYCODE_CTRL_RIGHT
            | KEYCODE_META_LEFT
            | KEYCODE_META_RIGHT
            | KEYCODE_CAPS_LOCK
            | KEYCODE_NUM_LOCK
            | KEYCODE_SCROLL_LOCK
            | KEYCODE_FUNCTION
    )
}

/// Maps an Android key press to a terminal key event (US layout). Returns `None` for
/// modifier-only keys, BACK (mouse right-click without pointer capture), dead keys and
/// keys the terminal has no encoding for.
pub fn map_key(key_code: i32, meta: i32, unicode_char: i32) -> Option<KeyEvent> {
    use kc::*;
    if is_modifier_key(key_code) {
        return None;
    }
    let key = match key_code {
        KEYCODE_ENTER | KEYCODE_NUMPAD_ENTER | KEYCODE_DPAD_CENTER => Key::Enter,
        KEYCODE_TAB => Key::Tab,
        KEYCODE_DEL => Key::Backspace,
        KEYCODE_FORWARD_DEL => Key::Delete,
        KEYCODE_ESCAPE => Key::Escape,
        KEYCODE_DPAD_UP => Key::Up,
        KEYCODE_DPAD_DOWN => Key::Down,
        KEYCODE_DPAD_LEFT => Key::Left,
        KEYCODE_DPAD_RIGHT => Key::Right,
        KEYCODE_MOVE_HOME => Key::Home,
        KEYCODE_MOVE_END => Key::End,
        KEYCODE_PAGE_UP => Key::PageUp,
        KEYCODE_PAGE_DOWN => Key::PageDown,
        KEYCODE_INSERT => Key::Insert,
        KEYCODE_F1..=KEYCODE_F12 => Key::F((key_code - KEYCODE_F1 + 1) as u8),
        KEYCODE_SPACE => Key::Char(' '),
        KEYCODE_BACK => return None,
        _ => {
            if unicode_char == 0 || unicode_char & COMBINING_ACCENT != 0 {
                return None;
            }
            let c = char::from_u32(unicode_char as u32)?;
            if c.is_control() {
                // Should not happen for printable keys; let encode_key normalize CR/LF,
                // TAB, BS and ESC, drop the rest.
                return matches!(c, '\r' | '\n' | '\t' | '\x08' | '\x7f' | '\x1b')
                    .then(|| KeyEvent::new(Key::Char(c), modifiers(meta)));
            }
            Key::Char(c)
        }
    };
    Some(KeyEvent::new(key, modifiers(meta)))
}

/// App hotkeys, all with the Ctrl+Alt+Shift prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hotkey {
    /// `=` / `+`: cell height + 1 px.
    CellBigger,
    /// `-`: cell height - 1 px.
    CellSmaller,
    /// `R`: reconnect now.
    Reconnect,
    /// `Q`: disconnect and return to the connection screen.
    Quit,
    /// `V`: paste the Android clipboard.
    Paste,
    /// `G`: toggle GPU/fps stats (continuous rendering + log).
    Stats,
    /// `C`: in-VR viewer calibration on/off.
    Calibrate,
    /// `F`: flat <-> VR.
    ToggleVr,
}

/// Detects an app hotkey (by key code, so it does not depend on what Shift does to the
/// character).
pub fn hotkey(key_code: i32, meta: i32) -> Option<Hotkey> {
    use kc::*;
    let prefix = META_CTRL_ON | META_ALT_ON | META_SHIFT_ON;
    if meta & prefix != prefix {
        return None;
    }
    Some(match key_code {
        KEYCODE_EQUALS | KEYCODE_PLUS | KEYCODE_NUMPAD_ADD => Hotkey::CellBigger,
        KEYCODE_MINUS | KEYCODE_NUMPAD_SUBTRACT => Hotkey::CellSmaller,
        KEYCODE_R => Hotkey::Reconnect,
        KEYCODE_Q => Hotkey::Quit,
        KEYCODE_V => Hotkey::Paste,
        KEYCODE_G => Hotkey::Stats,
        KEYCODE_C => Hotkey::Calibrate,
        KEYCODE_F => Hotkey::ToggleVr,
        _ => return None,
    })
}

/// Calibration-screen key (no hotkey prefix) and whether Shift (coarse steps) is held.
pub fn calib_key(key_code: i32, meta: i32) -> Option<(CalibKey, bool)> {
    use kc::*;
    let k = match key_code {
        KEYCODE_DPAD_UP => CalibKey::Up,
        KEYCODE_DPAD_DOWN => CalibKey::Down,
        KEYCODE_DPAD_LEFT => CalibKey::Left,
        KEYCODE_DPAD_RIGHT => CalibKey::Right,
        KEYCODE_P => CalibKey::NextPreset,
        KEYCODE_DEL => CalibKey::Reset,
        KEYCODE_ENTER | KEYCODE_NUMPAD_ENTER | KEYCODE_DPAD_CENTER => CalibKey::Save,
        KEYCODE_ESCAPE => CalibKey::Cancel,
        _ => return None,
    };
    Some((k, meta & META_SHIFT_ON != 0))
}

/// Terminal mouse buttons and their `MotionEvent.getButtonState()` bits.
pub const MOUSE_BUTTONS: [(i32, MouseButton); 3] = [
    (mc::BUTTON_PRIMARY, MouseButton::Left),
    (mc::BUTTON_TERTIARY, MouseButton::Middle),
    (mc::BUTTON_SECONDARY, MouseButton::Right),
];

/// Button presses/releases between two button states: `(button, pressed)`.
pub fn button_changes(old: i32, new: i32) -> Vec<(MouseButton, bool)> {
    MOUSE_BUTTONS
        .iter()
        .filter(|(bit, _)| (old ^ new) & bit != 0)
        .map(|&(bit, b)| (b, new & bit != 0))
        .collect()
}

/// Cell geometry of the flat layout, in logical (landscape) pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub logical: (u32, u32),
    pub cell: (u32, u32),
    pub cols: usize,
    pub rows: usize,
    /// Top-left of the terminal texture on screen.
    pub offset: (u32, u32),
}

impl Grid {
    /// Largest grid of `cell`-sized cells that fits `logical`, centered (integer offset,
    /// so the composite pass maps texels 1:1 to pixels).
    pub fn fit(logical: (u32, u32), cell: (u32, u32)) -> Grid {
        let (cw, ch) = (cell.0.max(1), cell.1.max(1));
        let cols = (logical.0 / cw).max(2) as usize;
        let rows = (logical.1 / ch).max(1) as usize;
        let offset = (
            logical.0.saturating_sub(cols as u32 * cw) / 2,
            logical.1.saturating_sub(rows as u32 * ch) / 2,
        );
        Grid {
            logical,
            cell: (cw, ch),
            cols,
            rows,
            offset,
        }
    }

    /// VR: the grid *is* the terminal texture (`logical` = texture size, no offset); pointer
    /// positions are in texture pixels, i.e. on the virtual monitor.
    pub fn vr(cols: usize, rows: usize, cell: (u32, u32)) -> Grid {
        let (cw, ch) = (cell.0.max(1), cell.1.max(1));
        Grid {
            logical: (cols as u32 * cw, rows as u32 * ch),
            cell: (cw, ch),
            cols,
            rows,
            offset: (0, 0),
        }
    }

    /// Cell `(col, row)` under a logical pixel position, clamped to the grid.
    pub fn cell_at(&self, x: f32, y: f32) -> (u16, u16) {
        let cx = ((x - self.offset.0 as f32) / self.cell.0 as f32).floor();
        let cy = ((y - self.offset.1 as f32) / self.cell.1 as f32).floor();
        (
            cx.clamp(0.0, (self.cols - 1) as f32) as u16,
            cy.clamp(0.0, (self.rows - 1) as f32) as u16,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::kc::*;
    use super::*;
    use vrterm_core::{Modes, encode_key};

    const CTRL: i32 = META_CTRL_ON | 0x2000; // + META_CTRL_LEFT_ON
    const ALT: i32 = META_ALT_ON | 0x10; // + META_ALT_LEFT_ON
    const SHIFT: i32 = META_SHIFT_ON | 0x40; // + META_SHIFT_LEFT_ON
    const META: i32 = META_META_ON | 0x20000;

    fn bytes(key_code: i32, meta: i32, ch: char) -> Option<Vec<u8>> {
        let uc = if ch == '\0' { 0 } else { ch as i32 };
        map_key(key_code, meta, uc).and_then(|k| encode_key(k, &Modes::default()))
    }

    fn app_cursor() -> Modes {
        Modes {
            app_cursor: true,
            ..Modes::default()
        }
    }

    #[test]
    fn printable() {
        assert_eq!(bytes(KEYCODE_A, 0, 'a').unwrap(), b"a");
        assert_eq!(bytes(KEYCODE_A, SHIFT, 'A').unwrap(), b"A");
        // CapsLock is already reflected in unicodeChar.
        assert_eq!(
            bytes(KEYCODE_A, META_CAPS_LOCK_ON, 'A').unwrap(),
            b"A".to_vec()
        );
        // Shift+1 -> '!' (KEYCODE_1 = 8).
        assert_eq!(bytes(8, SHIFT, '!').unwrap(), b"!");
        assert_eq!(bytes(KEYCODE_SPACE, 0, ' ').unwrap(), b" ");
        // Numpad digit with NumLock (KEYCODE_NUMPAD_5 = 149).
        assert_eq!(bytes(149, META_NUM_LOCK_ON, '5').unwrap(), b"5");
        // Non-ASCII.
        assert_eq!(bytes(KEYCODE_A, 0, 'é').unwrap(), "é".as_bytes());
    }

    #[test]
    fn ctrl_and_alt() {
        assert_eq!(bytes(KEYCODE_A + 2, CTRL, 'c').unwrap(), [0x03]);
        assert_eq!(bytes(KEYCODE_A, CTRL | SHIFT, 'A').unwrap(), [0x01]);
        assert_eq!(bytes(KEYCODE_SPACE, CTRL, ' ').unwrap(), [0x00]);
        // Ctrl+[ (KEYCODE_LEFT_BRACKET = 71) = ESC.
        assert_eq!(bytes(71, CTRL, '[').unwrap(), [0x1b]);
        assert_eq!(bytes(KEYCODE_A + 23, ALT, 'x').unwrap(), b"\x1bx");
        assert_eq!(bytes(KEYCODE_A + 23, ALT | SHIFT, 'X').unwrap(), b"\x1bX");
        assert_eq!(bytes(KEYCODE_A + 23, CTRL | ALT, 'x').unwrap(), b"\x1b\x18");
        // Meta acts like Alt for characters.
        assert_eq!(bytes(KEYCODE_A + 23, META, 'x').unwrap(), b"\x1bx");
    }

    #[test]
    fn special_keys() {
        assert_eq!(bytes(KEYCODE_ENTER, 0, '\n').unwrap(), b"\r");
        assert_eq!(bytes(KEYCODE_NUMPAD_ENTER, 0, '\n').unwrap(), b"\r");
        assert_eq!(bytes(KEYCODE_TAB, 0, '\t').unwrap(), b"\t");
        assert_eq!(bytes(KEYCODE_TAB, SHIFT, '\t').unwrap(), b"\x1b[Z");
        assert_eq!(bytes(KEYCODE_DEL, 0, '\0').unwrap(), [0x7f]);
        assert_eq!(bytes(KEYCODE_DEL, CTRL, '\0').unwrap(), [0x08]);
        assert_eq!(bytes(KEYCODE_DEL, ALT, '\0').unwrap(), b"\x1b\x7f");
        assert_eq!(bytes(KEYCODE_ESCAPE, 0, '\0').unwrap(), b"\x1b");
        assert_eq!(bytes(KEYCODE_FORWARD_DEL, 0, '\0').unwrap(), b"\x1b[3~");
        assert_eq!(bytes(KEYCODE_INSERT, 0, '\0').unwrap(), b"\x1b[2~");
        assert_eq!(bytes(KEYCODE_PAGE_UP, 0, '\0').unwrap(), b"\x1b[5~");
        assert_eq!(bytes(KEYCODE_PAGE_DOWN, SHIFT, '\0').unwrap(), b"\x1b[6;2~");
        assert_eq!(bytes(KEYCODE_MOVE_HOME, 0, '\0').unwrap(), b"\x1b[H");
        assert_eq!(bytes(KEYCODE_MOVE_END, 0, '\0').unwrap(), b"\x1b[F");
    }

    #[test]
    fn arrows() {
        assert_eq!(bytes(KEYCODE_DPAD_UP, 0, '\0').unwrap(), b"\x1b[A");
        assert_eq!(bytes(KEYCODE_DPAD_DOWN, 0, '\0').unwrap(), b"\x1b[B");
        assert_eq!(bytes(KEYCODE_DPAD_RIGHT, 0, '\0').unwrap(), b"\x1b[C");
        assert_eq!(bytes(KEYCODE_DPAD_LEFT, 0, '\0').unwrap(), b"\x1b[D");
        assert_eq!(bytes(KEYCODE_DPAD_LEFT, CTRL, '\0').unwrap(), b"\x1b[1;5D");
        assert_eq!(bytes(KEYCODE_DPAD_UP, ALT | SHIFT, '\0').unwrap(), b"\x1b[1;4A");
        let k = map_key(KEYCODE_DPAD_UP, 0, 0).unwrap();
        assert_eq!(encode_key(k, &app_cursor()).unwrap(), b"\x1bOA");
    }

    #[test]
    fn function_keys() {
        let f = |n: i32, meta| bytes(KEYCODE_F1 + n - 1, meta, '\0').unwrap();
        assert_eq!(f(1, 0), b"\x1bOP");
        assert_eq!(f(4, 0), b"\x1bOS");
        assert_eq!(f(5, 0), b"\x1b[15~");
        assert_eq!(f(12, 0), b"\x1b[24~");
        assert_eq!(f(5, CTRL), b"\x1b[15;5~");
        assert_eq!(f(1, SHIFT), b"\x1b[1;2P");
        assert_eq!(
            map_key(KEYCODE_F12, 0, 0).unwrap().key,
            vrterm_core::Key::F(12)
        );
    }

    #[test]
    fn ignored_keys() {
        for k in [
            KEYCODE_SHIFT_LEFT,
            KEYCODE_CTRL_RIGHT,
            KEYCODE_ALT_LEFT,
            KEYCODE_META_LEFT,
            KEYCODE_CAPS_LOCK,
            KEYCODE_NUM_LOCK,
            KEYCODE_BACK,
        ] {
            assert_eq!(map_key(k, 0, 0), None, "keycode {k}");
        }
        // Unknown key without a character.
        assert_eq!(map_key(250, 0, 0), None);
        // Dead key.
        assert_eq!(map_key(KEYCODE_A, 0, COMBINING_ACCENT | 0x301), None);
    }

    #[test]
    fn modifier_bits() {
        assert_eq!(modifiers(0), Modifiers::empty());
        assert_eq!(
            modifiers(CTRL | ALT | SHIFT | META | META_CAPS_LOCK_ON),
            Modifiers::CTRL | Modifiers::ALT | Modifiers::SHIFT | Modifiers::META
        );
    }

    #[test]
    fn hotkeys() {
        let p = CTRL | ALT | SHIFT;
        assert_eq!(hotkey(KEYCODE_EQUALS, p), Some(Hotkey::CellBigger));
        assert_eq!(hotkey(KEYCODE_MINUS, p), Some(Hotkey::CellSmaller));
        assert_eq!(hotkey(KEYCODE_R, p), Some(Hotkey::Reconnect));
        assert_eq!(hotkey(KEYCODE_Q, p | META_CAPS_LOCK_ON), Some(Hotkey::Quit));
        assert_eq!(hotkey(KEYCODE_V, p), Some(Hotkey::Paste));
        assert_eq!(hotkey(KEYCODE_G, p), Some(Hotkey::Stats));
        assert_eq!(hotkey(KEYCODE_C, p), Some(Hotkey::Calibrate));
        assert_eq!(hotkey(KEYCODE_F, p), Some(Hotkey::ToggleVr));
        assert_eq!(hotkey(KEYCODE_R, CTRL | ALT), None);
        assert_eq!(hotkey(KEYCODE_R, CTRL | SHIFT), None);
        assert_eq!(hotkey(KEYCODE_A, p), None);
    }

    #[test]
    fn buttons() {
        use mc::*;
        assert_eq!(
            button_changes(0, BUTTON_PRIMARY),
            vec![(MouseButton::Left, true)]
        );
        assert_eq!(
            button_changes(BUTTON_PRIMARY, BUTTON_SECONDARY),
            vec![(MouseButton::Left, false), (MouseButton::Right, true)]
        );
        assert_eq!(
            button_changes(BUTTON_TERTIARY, 0),
            vec![(MouseButton::Middle, false)]
        );
        // Back/forward buttons are ignored.
        assert!(button_changes(0, 8 | 16).is_empty());
    }

    #[test]
    fn calibration_keys() {
        assert_eq!(calib_key(KEYCODE_DPAD_UP, 0), Some((CalibKey::Up, false)));
        assert_eq!(
            calib_key(KEYCODE_DPAD_RIGHT, SHIFT),
            Some((CalibKey::Right, true))
        );
        assert_eq!(calib_key(KEYCODE_P, 0), Some((CalibKey::NextPreset, false)));
        assert_eq!(calib_key(KEYCODE_DEL, 0), Some((CalibKey::Reset, false)));
        assert_eq!(calib_key(KEYCODE_ENTER, 0), Some((CalibKey::Save, false)));
        assert_eq!(calib_key(KEYCODE_ESCAPE, 0), Some((CalibKey::Cancel, false)));
        assert_eq!(calib_key(KEYCODE_A, 0), None);
    }

    #[test]
    fn vr_grid_is_texture_space() {
        let g = Grid::vr(89, 26, (8, 18));
        assert_eq!(g.logical, (712, 468));
        assert_eq!(g.offset, (0, 0));
        assert_eq!(g.cell_at(711.0, 467.0), (88, 25));
        assert_eq!(g.cell_at(8.0, 18.0), (1, 1));
    }

    #[test]
    fn grid_fit_and_hit() {
        let g = Grid::fit((1612, 720), (10, 16));
        assert_eq!((g.cols, g.rows), (161, 45));
        assert_eq!(g.offset, (1, 0));
        assert_eq!(g.cell_at(0.0, 0.0), (0, 0));
        assert_eq!(g.cell_at(11.0, 16.0), (1, 1));
        assert_eq!(g.cell_at(5000.0, 5000.0), (160, 44));
        assert_eq!(g.cell_at(-5.0, -5.0), (0, 0));
        let g = Grid::fit((1612, 720), (9, 17));
        assert_eq!((g.cols, g.rows), (179, 42));
        assert_eq!(g.offset, (0, 3));
    }
}
