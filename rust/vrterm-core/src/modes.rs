//! Terminal modes relevant to input encoding.

use alacritty_terminal::term::TermMode;

/// Which mouse events the application asked to receive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MouseTracking {
    /// No mouse reporting: the wheel should scroll local scrollback.
    #[default]
    None,
    /// `?1000h`: press and release (and wheel).
    Click,
    /// `?1002h`: like `Click`, plus motion while a button is held.
    Drag,
    /// `?1003h`: like `Drag`, plus motion with no button held.
    Motion,
}

/// How mouse reports are encoded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MouseEncoding {
    /// Legacy X10/normal `CSI M b x y` with single bytes (coordinates up to 223).
    #[default]
    X10,
    /// `?1005h`: like X10 but values are UTF-8 encoded (coordinates up to 2015).
    Utf8,
    /// `?1006h`: `CSI < b ; x ; y M/m`.
    Sgr,
}

/// Snapshot of the terminal modes the input encoders need.
///
/// Obtain one from [`crate::Terminal::modes`]; it is `Copy` so it can be cached by an
/// input thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modes {
    /// DECCKM (`?1h`): arrows/Home/End send `SS3` instead of `CSI`.
    pub app_cursor: bool,
    /// DECKPAM (`ESC =`): application keypad.
    pub app_keypad: bool,
    /// `?2004h`: wrap pastes in `CSI 200~` / `CSI 201~`.
    pub bracketed_paste: bool,
    /// `?1004h`: report focus in/out.
    pub focus_events: bool,
    /// `?1049h` etc.: alternate screen active.
    pub alt_screen: bool,
    /// `?1007h` (on by default): in the alternate screen with no mouse tracking, the wheel
    /// should send arrow keys.
    pub alternate_scroll: bool,
    /// Mouse tracking level.
    pub mouse: MouseTracking,
    /// Mouse report encoding.
    pub mouse_encoding: MouseEncoding,
}

impl From<TermMode> for Modes {
    fn from(m: TermMode) -> Self {
        let mouse = if m.contains(TermMode::MOUSE_MOTION) {
            MouseTracking::Motion
        } else if m.contains(TermMode::MOUSE_DRAG) {
            MouseTracking::Drag
        } else if m.contains(TermMode::MOUSE_REPORT_CLICK) {
            MouseTracking::Click
        } else {
            MouseTracking::None
        };
        let mouse_encoding = if m.contains(TermMode::SGR_MOUSE) {
            MouseEncoding::Sgr
        } else if m.contains(TermMode::UTF8_MOUSE) {
            MouseEncoding::Utf8
        } else {
            MouseEncoding::X10
        };
        Self {
            app_cursor: m.contains(TermMode::APP_CURSOR),
            app_keypad: m.contains(TermMode::APP_KEYPAD),
            bracketed_paste: m.contains(TermMode::BRACKETED_PASTE),
            focus_events: m.contains(TermMode::FOCUS_IN_OUT),
            alt_screen: m.contains(TermMode::ALT_SCREEN),
            alternate_scroll: m.contains(TermMode::ALTERNATE_SCROLL),
            mouse,
            mouse_encoding,
        }
    }
}
