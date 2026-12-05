//! `vrterm-core`: terminal model and xterm input encoding for vrterm.
//!
//! * [`Terminal`] wraps `alacritty_terminal`: feed it remote output with
//!   [`Terminal::advance`], read a resolved, renderer-friendly [`Frame`] with per-row dirty
//!   flags via [`Terminal::frame`], collect reply bytes with [`Terminal::take_pty_writes`]
//!   and host events (title, OSC 52, bell) with [`Terminal::take_events`].
//! * [`input`] turns platform-neutral key/mouse/paste/focus events into the bytes an
//!   xterm would send, given the current [`Modes`].
//!
//! No platform dependencies; everything here is unit-tested on desktop.

pub mod color;
pub mod input;
pub mod modes;
mod terminal;

pub use color::{Rgb, Theme};
pub use input::{
    Key, KeyEvent, Modifiers, MouseAction, MouseButton, MouseEvent, WheelDirection,
    encode_alternate_scroll, encode_focus, encode_key, encode_mouse, encode_paste,
};
pub use modes::{Modes, MouseEncoding, MouseTracking};
pub use terminal::{
    Cell, CellFlags, Cursor, CursorShape, Frame, TermEvent, Terminal, TerminalOptions,
};
