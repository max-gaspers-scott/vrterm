//! Keyboard, mouse, paste and focus encoding to xterm byte sequences.
//!
//! Pure functions; the only state they need is a [`Modes`] snapshot.

use bitflags::bitflags;

use crate::modes::{Modes, MouseEncoding, MouseTracking};

bitflags! {
    /// Keyboard modifiers.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Modifiers: u8 {
        const SHIFT = 1 << 0;
        const ALT   = 1 << 1;
        const CTRL  = 1 << 2;
        /// Super/Windows/Meta key. For characters it acts like Alt (ESC prefix); for
        /// special keys it sets the xterm "meta" bit (8) in the modifier parameter.
        const META  = 1 << 3;
    }
}

impl Modifiers {
    /// xterm modifier parameter: `1 + shift*1 + alt*2 + ctrl*4 + meta*8`.
    pub fn xterm_param(self) -> u8 {
        1 + self.bits()
    }
}

/// Logical key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// A printable character, as produced by the keyboard layout with Shift applied but
    /// Ctrl/Alt/Meta *not* applied (e.g. `Char('A')` for Shift+a, `Char('c')` for Ctrl+c).
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// Function key F1..=F12. Other numbers produce no output.
    F(u8),
}

/// A key press (key-down or auto-repeat). Key releases produce no output and should not
/// be passed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyEvent {
    pub key: Key,
    pub mods: Modifiers,
}

impl KeyEvent {
    pub fn new(key: Key, mods: Modifiers) -> Self {
        Self { key, mods }
    }

    /// Unmodified key.
    pub fn plain(key: Key) -> Self {
        Self {
            key,
            mods: Modifiers::empty(),
        }
    }
}

const ESC: u8 = 0x1b;

/// Control byte for Ctrl+`c` per xterm/VT conventions, if any.
fn ctrl_byte(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' | 'A'..='Z' => (c as u8) & 0x1f,
        ' ' | '@' | '2' | '`' => 0x00,
        '[' | '3' | '{' => 0x1b,
        '\\' | '4' | '|' => 0x1c,
        ']' | '5' | '}' => 0x1d,
        '^' | '6' | '~' => 0x1e,
        '_' | '7' | '/' | '-' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

fn push_utf8(out: &mut Vec<u8>, c: char) {
    let mut buf = [0u8; 4];
    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
}

/// `CSI <n> ~` or `CSI <n> ; <mod> ~`.
fn tilde(out: &mut Vec<u8>, n: u8, mods: Modifiers) {
    out.extend_from_slice(b"\x1b[");
    out.extend_from_slice(n.to_string().as_bytes());
    if !mods.is_empty() {
        out.push(b';');
        out.extend_from_slice(mods.xterm_param().to_string().as_bytes());
    }
    out.push(b'~');
}

/// Cursor-style key: unmodified `SS3 X` (if `ss3`) or `CSI X`; modified `CSI 1 ; <mod> X`.
fn letter(out: &mut Vec<u8>, x: u8, mods: Modifiers, ss3: bool) {
    if mods.is_empty() {
        out.extend_from_slice(if ss3 { b"\x1bO" } else { b"\x1b[" });
    } else {
        out.extend_from_slice(b"\x1b[1;");
        out.extend_from_slice(mods.xterm_param().to_string().as_bytes());
    }
    out.push(x);
}

/// Encode a key press as the bytes an xterm (TERM=xterm-256color) would send.
///
/// Returns `None` for keys that produce no output (e.g. `F(13)`).
pub fn encode_key(event: KeyEvent, modes: &Modes) -> Option<Vec<u8>> {
    let mods = event.mods;
    let alt = mods.intersects(Modifiers::ALT | Modifiers::META);
    let ctrl = mods.contains(Modifiers::CTRL);
    let shift = mods.contains(Modifiers::SHIFT);
    // Normalize control characters that a platform layer may deliver as `Char`.
    let key = match event.key {
        Key::Char('\r' | '\n') => Key::Enter,
        Key::Char('\t') => Key::Tab,
        Key::Char('\x08' | '\x7f') => Key::Backspace,
        Key::Char('\x1b') => Key::Escape,
        k => k,
    };
    let mut out = Vec::with_capacity(8);
    let esc_prefix = |out: &mut Vec<u8>| {
        if alt {
            out.push(ESC);
        }
    };
    match key {
        Key::Char(c) => {
            if c.is_control() {
                return None;
            }
            esc_prefix(&mut out);
            match ctrl.then(|| ctrl_byte(c)).flatten() {
                Some(b) => out.push(b),
                None => push_utf8(&mut out, c),
            }
        }
        Key::Enter => {
            esc_prefix(&mut out);
            out.push(b'\r');
        }
        Key::Tab => {
            if shift {
                esc_prefix(&mut out);
                out.extend_from_slice(b"\x1b[Z");
            } else {
                esc_prefix(&mut out);
                out.push(b'\t');
            }
        }
        Key::Backspace => {
            esc_prefix(&mut out);
            out.push(if ctrl { 0x08 } else { 0x7f });
        }
        Key::Escape => {
            esc_prefix(&mut out);
            out.push(ESC);
        }
        Key::Up => letter(&mut out, b'A', mods, modes.app_cursor),
        Key::Down => letter(&mut out, b'B', mods, modes.app_cursor),
        Key::Right => letter(&mut out, b'C', mods, modes.app_cursor),
        Key::Left => letter(&mut out, b'D', mods, modes.app_cursor),
        Key::Home => letter(&mut out, b'H', mods, modes.app_cursor),
        Key::End => letter(&mut out, b'F', mods, modes.app_cursor),
        Key::Insert => tilde(&mut out, 2, mods),
        Key::Delete => tilde(&mut out, 3, mods),
        Key::PageUp => tilde(&mut out, 5, mods),
        Key::PageDown => tilde(&mut out, 6, mods),
        Key::F(n @ 1..=4) => letter(&mut out, b'P' + (n - 1), mods, true),
        Key::F(n @ 5..=12) => {
            const CODES: [u8; 8] = [15, 17, 18, 19, 20, 21, 23, 24];
            tilde(&mut out, CODES[(n - 5) as usize], mods);
        }
        Key::F(_) => return None,
    }
    Some(out)
}

/// Mouse buttons that can be pressed/held.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

/// Wheel direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WheelDirection {
    Up,
    Down,
    Left,
    Right,
}

/// What happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseAction {
    Press(MouseButton),
    Release(MouseButton),
    /// The pointer moved to a new cell. `held` is the (first) button held, if any.
    /// Only send this when the cell actually changed.
    Motion {
        held: Option<MouseButton>,
    },
    /// One wheel notch.
    Wheel(WheelDirection),
}

/// A mouse event in 0-based viewport cell coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MouseEvent {
    pub action: MouseAction,
    pub col: u16,
    pub row: u16,
    pub mods: Modifiers,
}

/// Encode a mouse event for the remote according to the active mouse mode.
///
/// Returns `None` when the application has not asked for this kind of event (in
/// particular, always `None` when mouse tracking is off: the caller should then use the
/// wheel for local scrollback / [`encode_alternate_scroll`]), or when the coordinates
/// cannot be represented in the legacy encodings.
pub fn encode_mouse(event: &MouseEvent, modes: &Modes) -> Option<Vec<u8>> {
    let base = |b: MouseButton| match b {
        MouseButton::Left => 0u32,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (mut code, release) = match (event.action, modes.mouse) {
        (_, MouseTracking::None) => return None,
        (MouseAction::Press(b), _) => (base(b), false),
        (MouseAction::Release(b), _) => (base(b), true),
        (MouseAction::Wheel(d), _) => (
            match d {
                WheelDirection::Up => 64,
                WheelDirection::Down => 65,
                WheelDirection::Left => 66,
                WheelDirection::Right => 67,
            },
            false,
        ),
        (MouseAction::Motion { held: Some(b) }, MouseTracking::Drag | MouseTracking::Motion) => {
            (base(b) + 32, false)
        }
        (MouseAction::Motion { held: None }, MouseTracking::Motion) => (3 + 32, false),
        (MouseAction::Motion { .. }, _) => return None,
    };
    let m = event.mods;
    if m.contains(Modifiers::SHIFT) {
        code += 4;
    }
    if m.intersects(Modifiers::ALT | Modifiers::META) {
        code += 8;
    }
    if m.contains(Modifiers::CTRL) {
        code += 16;
    }
    let x = u32::from(event.col) + 1;
    let y = u32::from(event.row) + 1;

    let mut out = Vec::with_capacity(16);
    match modes.mouse_encoding {
        MouseEncoding::Sgr => {
            out.extend_from_slice(format!("\x1b[<{code};{x};{y}").as_bytes());
            out.push(if release { b'm' } else { b'M' });
        }
        enc => {
            if release {
                // Legacy encodings cannot say which button was released.
                code = (code & !0b11) | 3;
            }
            out.extend_from_slice(b"\x1b[M");
            for v in [code, x, y] {
                let v = v + 32;
                match enc {
                    MouseEncoding::X10 => out.push(u8::try_from(v).ok()?),
                    _ => {
                        // 1005: values up to 2047 as UTF-8 (xterm limits coords to 2015).
                        if v >= 0x800 {
                            return None;
                        }
                        push_utf8(&mut out, char::from_u32(v)?);
                    }
                }
            }
        }
    }
    Some(out)
}

/// Wheel handling for the alternate screen when mouse tracking is off ("alternate scroll",
/// `?1007`, default on): returns `lines` Up/Down arrow sequences so `less`, `man` etc.
/// scroll. Returns `None` if this does not apply; the caller should then scroll local
/// scrollback (primary screen) or do nothing.
pub fn encode_alternate_scroll(up: bool, lines: u32, modes: &Modes) -> Option<Vec<u8>> {
    if !(modes.alt_screen && modes.alternate_scroll && modes.mouse == MouseTracking::None) {
        return None;
    }
    let seq: &[u8] = match (up, modes.app_cursor) {
        (true, true) => b"\x1bOA",
        (true, false) => b"\x1b[A",
        (false, true) => b"\x1bOB",
        (false, false) => b"\x1b[B",
    };
    Some(seq.repeat(lines as usize))
}

/// Focus change report (`CSI I` / `CSI O`), if the application enabled `?1004`.
pub fn encode_focus(focused: bool, modes: &Modes) -> Option<&'static [u8]> {
    modes
        .focus_events
        .then_some(if focused { b"\x1b[I" } else { b"\x1b[O" })
}

/// Encode pasted text.
///
/// With bracketed paste enabled the text is wrapped in `CSI 200~ … CSI 201~` and any ESC
/// bytes are removed so the paste cannot terminate the bracket early or inject sequences.
/// Without it, line endings are normalized to CR (what the Enter key sends).
pub fn encode_paste(text: &str, modes: &Modes) -> Vec<u8> {
    if modes.bracketed_paste {
        let mut out = Vec::with_capacity(text.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        out.extend(text.bytes().filter(|&b| b != ESC));
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Modifiers = Modifiers::SHIFT;
    const A: Modifiers = Modifiers::ALT;
    const C: Modifiers = Modifiers::CTRL;
    const M: Modifiers = Modifiers::META;
    const N: Modifiers = Modifiers::empty();

    fn k(key: Key, mods: Modifiers) -> Vec<u8> {
        encode_key(KeyEvent::new(key, mods), &Modes::default()).unwrap()
    }

    fn k_app(key: Key, mods: Modifiers) -> Vec<u8> {
        let modes = Modes {
            app_cursor: true,
            ..Modes::default()
        };
        encode_key(KeyEvent::new(key, mods), &modes).unwrap()
    }

    #[test]
    fn plain_chars() {
        assert_eq!(k(Key::Char('a'), N), b"a");
        assert_eq!(k(Key::Char('A'), S), b"A");
        assert_eq!(k(Key::Char(' '), N), b" ");
        assert_eq!(k(Key::Char(' '), S), b" ");
        assert_eq!(k(Key::Char('é'), N), "é".as_bytes());
        assert_eq!(k(Key::Char('€'), N), "€".as_bytes());
    }

    #[test]
    fn ctrl_letters() {
        assert_eq!(k(Key::Char('a'), C), [0x01]);
        assert_eq!(k(Key::Char('c'), C), [0x03]);
        assert_eq!(k(Key::Char('z'), C), [0x1a]);
        assert_eq!(k(Key::Char('A'), C | S), [0x01]);
        assert_eq!(k(Key::Char('h'), C), [0x08]);
    }

    #[test]
    fn ctrl_punct() {
        assert_eq!(k(Key::Char(' '), C), [0x00]);
        assert_eq!(k(Key::Char('@'), C | S), [0x00]);
        assert_eq!(k(Key::Char('2'), C), [0x00]);
        assert_eq!(k(Key::Char('['), C), [0x1b]);
        assert_eq!(k(Key::Char('\\'), C), [0x1c]);
        assert_eq!(k(Key::Char(']'), C), [0x1d]);
        assert_eq!(k(Key::Char('^'), C | S), [0x1e]);
        assert_eq!(k(Key::Char('6'), C), [0x1e]);
        assert_eq!(k(Key::Char('_'), C | S), [0x1f]);
        assert_eq!(k(Key::Char('/'), C), [0x1f]);
        assert_eq!(k(Key::Char('-'), C), [0x1f]);
        assert_eq!(k(Key::Char('?'), C | S), [0x7f]);
        assert_eq!(k(Key::Char('8'), C), [0x7f]);
        // No control mapping: char passes through.
        assert_eq!(k(Key::Char('1'), C), b"1");
        assert_eq!(k(Key::Char(';'), C), b";");
    }

    #[test]
    fn alt_prefix() {
        assert_eq!(k(Key::Char('x'), A), b"\x1bx");
        assert_eq!(k(Key::Char('X'), A | S), b"\x1bX");
        assert_eq!(k(Key::Char('x'), M), b"\x1bx");
        assert_eq!(k(Key::Char('c'), C | A), b"\x1b\x03");
        assert_eq!(k(Key::Char('['), C | A), b"\x1b\x1b");
        assert_eq!(k(Key::Char('.'), A), b"\x1b.");
        assert_eq!(k(Key::Enter, A), b"\x1b\r");
        assert_eq!(k(Key::Backspace, A), b"\x1b\x7f");
        assert_eq!(k(Key::Escape, A), b"\x1b\x1b");
        assert_eq!(k(Key::Tab, A), b"\x1b\t");
    }

    #[test]
    fn basic_specials() {
        assert_eq!(k(Key::Enter, N), b"\r");
        assert_eq!(k(Key::Enter, S), b"\r");
        assert_eq!(k(Key::Enter, C), b"\r");
        assert_eq!(k(Key::Tab, N), b"\t");
        assert_eq!(k(Key::Tab, S), b"\x1b[Z");
        assert_eq!(k(Key::Backspace, N), [0x7f]);
        assert_eq!(k(Key::Backspace, C), [0x08]);
        assert_eq!(k(Key::Backspace, C | A), b"\x1b\x08");
        assert_eq!(k(Key::Escape, N), b"\x1b");
    }

    #[test]
    fn control_chars_normalized() {
        assert_eq!(k(Key::Char('\r'), N), b"\r");
        assert_eq!(k(Key::Char('\n'), N), b"\r");
        assert_eq!(k(Key::Char('\t'), S), b"\x1b[Z");
        assert_eq!(k(Key::Char('\x7f'), N), [0x7f]);
        assert_eq!(k(Key::Char('\x1b'), N), b"\x1b");
        assert_eq!(
            encode_key(KeyEvent::plain(Key::Char('\x01')), &Modes::default()),
            None
        );
    }

    #[test]
    fn arrows_normal_and_app_mode() {
        assert_eq!(k(Key::Up, N), b"\x1b[A");
        assert_eq!(k(Key::Down, N), b"\x1b[B");
        assert_eq!(k(Key::Right, N), b"\x1b[C");
        assert_eq!(k(Key::Left, N), b"\x1b[D");
        assert_eq!(k(Key::Home, N), b"\x1b[H");
        assert_eq!(k(Key::End, N), b"\x1b[F");
        assert_eq!(k_app(Key::Up, N), b"\x1bOA");
        assert_eq!(k_app(Key::Down, N), b"\x1bOB");
        assert_eq!(k_app(Key::Right, N), b"\x1bOC");
        assert_eq!(k_app(Key::Left, N), b"\x1bOD");
        assert_eq!(k_app(Key::Home, N), b"\x1bOH");
        assert_eq!(k_app(Key::End, N), b"\x1bOF");
    }

    #[test]
    fn modified_arrows() {
        assert_eq!(k(Key::Up, S), b"\x1b[1;2A");
        assert_eq!(k(Key::Up, A), b"\x1b[1;3A");
        assert_eq!(k(Key::Up, S | A), b"\x1b[1;4A");
        assert_eq!(k(Key::Right, C), b"\x1b[1;5C");
        assert_eq!(k(Key::Left, C | S), b"\x1b[1;6D");
        assert_eq!(k(Key::Down, C | A), b"\x1b[1;7B");
        assert_eq!(k(Key::Down, C | A | S), b"\x1b[1;8B");
        assert_eq!(k(Key::Up, M), b"\x1b[1;9A");
        assert_eq!(k(Key::Home, C), b"\x1b[1;5H");
        assert_eq!(k(Key::End, S), b"\x1b[1;2F");
        // Modified keys ignore DECCKM.
        assert_eq!(k_app(Key::Up, C), b"\x1b[1;5A");
    }

    #[test]
    fn tilde_keys() {
        assert_eq!(k(Key::Insert, N), b"\x1b[2~");
        assert_eq!(k(Key::Delete, N), b"\x1b[3~");
        assert_eq!(k(Key::PageUp, N), b"\x1b[5~");
        assert_eq!(k(Key::PageDown, N), b"\x1b[6~");
        assert_eq!(k(Key::Delete, C), b"\x1b[3;5~");
        assert_eq!(k(Key::PageUp, S), b"\x1b[5;2~");
        assert_eq!(k(Key::PageDown, A), b"\x1b[6;3~");
        assert_eq!(k_app(Key::Delete, N), b"\x1b[3~");
    }

    #[test]
    fn function_keys() {
        let expect: [&[u8]; 12] = [
            b"\x1bOP",
            b"\x1bOQ",
            b"\x1bOR",
            b"\x1bOS",
            b"\x1b[15~",
            b"\x1b[17~",
            b"\x1b[18~",
            b"\x1b[19~",
            b"\x1b[20~",
            b"\x1b[21~",
            b"\x1b[23~",
            b"\x1b[24~",
        ];
        for (i, e) in expect.iter().enumerate() {
            assert_eq!(k(Key::F(i as u8 + 1), N), *e, "F{}", i + 1);
        }
        assert_eq!(k(Key::F(1), S), b"\x1b[1;2P");
        assert_eq!(k(Key::F(4), C), b"\x1b[1;5S");
        assert_eq!(k(Key::F(5), C), b"\x1b[15;5~");
        assert_eq!(k(Key::F(12), S), b"\x1b[24;2~");
        assert_eq!(
            encode_key(KeyEvent::plain(Key::F(13)), &Modes::default()),
            None
        );
        assert_eq!(
            encode_key(KeyEvent::plain(Key::F(0)), &Modes::default()),
            None
        );
    }

    fn mouse_modes(mouse: MouseTracking, enc: MouseEncoding) -> Modes {
        Modes {
            mouse,
            mouse_encoding: enc,
            ..Modes::default()
        }
    }

    fn ev(action: MouseAction, col: u16, row: u16, mods: Modifiers) -> MouseEvent {
        MouseEvent {
            action,
            col,
            row,
            mods,
        }
    }

    #[test]
    fn mouse_off_returns_none() {
        let m = Modes::default();
        let e = ev(MouseAction::Press(MouseButton::Left), 0, 0, N);
        assert_eq!(encode_mouse(&e, &m), None);
        let e = ev(MouseAction::Wheel(WheelDirection::Up), 0, 0, N);
        assert_eq!(encode_mouse(&e, &m), None);
    }

    #[test]
    fn mouse_sgr() {
        let m = mouse_modes(MouseTracking::Click, MouseEncoding::Sgr);
        let enc = |a, c, r, mods| encode_mouse(&ev(a, c, r, mods), &m);
        assert_eq!(
            enc(MouseAction::Press(MouseButton::Left), 0, 0, N).unwrap(),
            b"\x1b[<0;1;1M"
        );
        assert_eq!(
            enc(MouseAction::Release(MouseButton::Left), 9, 4, N).unwrap(),
            b"\x1b[<0;10;5m"
        );
        assert_eq!(
            enc(MouseAction::Press(MouseButton::Middle), 1, 1, N).unwrap(),
            b"\x1b[<1;2;2M"
        );
        assert_eq!(
            enc(MouseAction::Release(MouseButton::Right), 1, 1, N).unwrap(),
            b"\x1b[<2;2;2m"
        );
        assert_eq!(
            enc(MouseAction::Wheel(WheelDirection::Up), 4, 2, N).unwrap(),
            b"\x1b[<64;5;3M"
        );
        assert_eq!(
            enc(MouseAction::Wheel(WheelDirection::Down), 4, 2, N).unwrap(),
            b"\x1b[<65;5;3M"
        );
        assert_eq!(
            enc(MouseAction::Wheel(WheelDirection::Right), 0, 0, N).unwrap(),
            b"\x1b[<67;1;1M"
        );
        // Modifiers.
        assert_eq!(
            enc(MouseAction::Press(MouseButton::Left), 0, 0, S).unwrap(),
            b"\x1b[<4;1;1M"
        );
        assert_eq!(
            enc(MouseAction::Press(MouseButton::Left), 0, 0, A).unwrap(),
            b"\x1b[<8;1;1M"
        );
        assert_eq!(
            enc(MouseAction::Press(MouseButton::Left), 0, 0, C).unwrap(),
            b"\x1b[<16;1;1M"
        );
        assert_eq!(
            enc(MouseAction::Wheel(WheelDirection::Up), 0, 0, C).unwrap(),
            b"\x1b[<80;1;1M"
        );
        // Large coordinates work in SGR.
        assert_eq!(
            enc(MouseAction::Press(MouseButton::Left), 299, 499, N).unwrap(),
            b"\x1b[<0;300;500M"
        );
        // Motion is not reported in click mode.
        assert_eq!(
            enc(
                MouseAction::Motion {
                    held: Some(MouseButton::Left)
                },
                3,
                3,
                N
            ),
            None
        );
        assert_eq!(enc(MouseAction::Motion { held: None }, 3, 3, N), None);
    }

    #[test]
    fn mouse_drag_and_motion_modes() {
        let drag = mouse_modes(MouseTracking::Drag, MouseEncoding::Sgr);
        let any = mouse_modes(MouseTracking::Motion, MouseEncoding::Sgr);
        let held = ev(
            MouseAction::Motion {
                held: Some(MouseButton::Left),
            },
            2,
            3,
            N,
        );
        let free = ev(MouseAction::Motion { held: None }, 2, 3, N);
        assert_eq!(encode_mouse(&held, &drag).unwrap(), b"\x1b[<32;3;4M");
        assert_eq!(encode_mouse(&free, &drag), None);
        assert_eq!(encode_mouse(&held, &any).unwrap(), b"\x1b[<32;3;4M");
        assert_eq!(encode_mouse(&free, &any).unwrap(), b"\x1b[<35;3;4M");
        let rdrag = ev(
            MouseAction::Motion {
                held: Some(MouseButton::Right),
            },
            0,
            0,
            C,
        );
        assert_eq!(encode_mouse(&rdrag, &drag).unwrap(), b"\x1b[<50;1;1M");
    }

    #[test]
    fn mouse_x10_legacy() {
        let m = mouse_modes(MouseTracking::Click, MouseEncoding::X10);
        let p = ev(MouseAction::Press(MouseButton::Left), 0, 0, N);
        assert_eq!(encode_mouse(&p, &m).unwrap(), b"\x1b[M !!");
        let p = ev(MouseAction::Press(MouseButton::Right), 9, 4, N);
        assert_eq!(encode_mouse(&p, &m).unwrap(), b"\x1b[M\"*%");
        // Release is button 3.
        let r = ev(MouseAction::Release(MouseButton::Right), 9, 4, N);
        assert_eq!(encode_mouse(&r, &m).unwrap(), b"\x1b[M#*%");
        // Release keeps modifiers.
        let r = ev(MouseAction::Release(MouseButton::Left), 0, 0, C);
        assert_eq!(
            encode_mouse(&r, &m).unwrap(),
            [0x1b, b'[', b'M', 32 + 19, 33, 33]
        );
        let w = ev(MouseAction::Wheel(WheelDirection::Down), 0, 0, N);
        assert_eq!(
            encode_mouse(&w, &m).unwrap(),
            [0x1b, b'[', b'M', 32 + 65, 33, 33]
        );
        // Max encodable coordinate is 223 (byte 255).
        let edge = ev(MouseAction::Press(MouseButton::Left), 222, 0, N);
        assert_eq!(
            encode_mouse(&edge, &m).unwrap(),
            [0x1b, b'[', b'M', 32, 255, 33]
        );
        let too_far = ev(MouseAction::Press(MouseButton::Left), 223, 0, N);
        assert_eq!(encode_mouse(&too_far, &m), None);
        // Motion with button in 1002.
        let m2 = mouse_modes(MouseTracking::Drag, MouseEncoding::X10);
        let d = ev(
            MouseAction::Motion {
                held: Some(MouseButton::Left),
            },
            1,
            1,
            N,
        );
        assert_eq!(encode_mouse(&d, &m2).unwrap(), b"\x1b[M@\"\"");
    }

    #[test]
    fn mouse_utf8() {
        let m = mouse_modes(MouseTracking::Click, MouseEncoding::Utf8);
        let p = ev(MouseAction::Press(MouseButton::Left), 0, 0, N);
        assert_eq!(encode_mouse(&p, &m).unwrap(), b"\x1b[M !!");
        let p = ev(MouseAction::Press(MouseButton::Left), 299, 0, N);
        let mut expect = b"\x1b[M ".to_vec();
        expect.extend_from_slice(char::from_u32(300 + 32).unwrap().to_string().as_bytes());
        expect.push(b'!');
        assert_eq!(encode_mouse(&p, &m).unwrap(), expect);
        let far = ev(MouseAction::Press(MouseButton::Left), 2100, 0, N);
        assert_eq!(encode_mouse(&far, &m), None);
    }

    #[test]
    fn alternate_scroll() {
        let mut m = Modes {
            alt_screen: true,
            alternate_scroll: true,
            ..Modes::default()
        };
        assert_eq!(
            encode_alternate_scroll(true, 3, &m).unwrap(),
            b"\x1b[A\x1b[A\x1b[A"
        );
        assert_eq!(encode_alternate_scroll(false, 1, &m).unwrap(), b"\x1b[B");
        m.app_cursor = true;
        assert_eq!(
            encode_alternate_scroll(true, 2, &m).unwrap(),
            b"\x1bOA\x1bOA"
        );
        m.mouse = MouseTracking::Click;
        assert_eq!(encode_alternate_scroll(true, 1, &m), None);
        let primary = Modes {
            alternate_scroll: true,
            ..Modes::default()
        };
        assert_eq!(encode_alternate_scroll(true, 1, &primary), None);
    }

    #[test]
    fn focus() {
        let off = Modes::default();
        assert_eq!(encode_focus(true, &off), None);
        let on = Modes {
            focus_events: true,
            ..Modes::default()
        };
        assert_eq!(encode_focus(true, &on).unwrap(), b"\x1b[I");
        assert_eq!(encode_focus(false, &on).unwrap(), b"\x1b[O");
    }

    #[test]
    fn paste() {
        let off = Modes::default();
        assert_eq!(encode_paste("a\nb\r\nc", &off), b"a\rb\rc");
        let on = Modes {
            bracketed_paste: true,
            ..Modes::default()
        };
        assert_eq!(encode_paste("ls\n", &on), b"\x1b[200~ls\n\x1b[201~");
        // Embedded end marker cannot escape the bracket.
        assert_eq!(
            encode_paste("x\x1b[201~rm", &on),
            b"\x1b[200~x[201~rm\x1b[201~"
        );
    }
}
