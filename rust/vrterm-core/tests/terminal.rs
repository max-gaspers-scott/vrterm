//! Golden tests: feed byte strings into `Terminal` and check the resolved frame.

use vrterm_core::color::xterm_color;
use vrterm_core::{
    CellFlags, CursorShape, Key, KeyEvent, Modifiers, MouseAction, MouseButton, MouseEncoding,
    MouseEvent, MouseTracking, Rgb, TermEvent, Terminal, Theme, encode_key, encode_mouse,
};

fn term(cols: usize, rows: usize, input: &[u8]) -> Terminal {
    let mut t = Terminal::new(cols, rows);
    t.advance(input);
    t
}

fn text(t: &mut Terminal) -> Vec<String> {
    let f = t.frame();
    (0..f.rows())
        .map(|r| f.row_text(r).trim_end().to_owned())
        .collect()
}

fn dirty(t: &mut Terminal) -> Vec<usize> {
    t.frame().dirty_rows().collect()
}

#[test]
fn plain_text_and_newlines() {
    let mut t = term(10, 3, b"hello\r\nworld");
    assert_eq!(text(&mut t), ["hello", "world", ""]);
    let f = t.frame();
    assert_eq!((f.cursor.row, f.cursor.col), (1, 5));
    assert!(f.cursor.visible);
    assert_eq!(f.cursor.shape, CursorShape::Block);
}

#[test]
fn line_wrap_and_scroll() {
    let mut t = term(4, 2, b"abcdefgh\r\nij");
    assert_eq!(text(&mut t), ["efgh", "ij"]);
    // History holds the scrolled-off line.
    t.scroll_display(1);
    assert_eq!(t.display_offset(), 1);
    assert_eq!(text(&mut t), ["abcd", "efgh"]);
    // Cursor (on bottom row) is now out of view.
    assert!(!t.frame().cursor.visible);
    t.scroll_to_bottom();
    assert_eq!(text(&mut t), ["efgh", "ij"]);
}

#[test]
fn cursor_movement() {
    let mut t = term(10, 5, b"\x1b[3;4HX\x1b[1;1HY\x1b[2B\x1b[3CZ");
    let rows = text(&mut t);
    assert_eq!(rows, ["Y", "", "   XZ", "", ""]);
    let f = t.frame();
    assert_eq!((f.cursor.row, f.cursor.col), (2, 5));
}

#[test]
fn erase_sequences() {
    let mut t = term(6, 2, b"abcdef\r\nghijkl\x1b[1;3H\x1b[K\x1b[2;3H\x1b[1K");
    assert_eq!(text(&mut t), ["ab", "   jkl"]);
    t.advance(b"\x1b[2J");
    assert_eq!(text(&mut t), ["", ""]);
}

#[test]
fn default_colors_from_theme() {
    let mut t = term(4, 1, b"a");
    let theme = Theme::high_contrast();
    let f = t.frame();
    let c = f.cell(0, 0);
    assert_eq!(c.ch, 'a');
    assert_eq!(c.fg, theme.foreground);
    assert_eq!(c.bg, theme.background);
    assert_eq!(c.flags, CellFlags::empty());
    assert_eq!(f.background, theme.background);
    assert_eq!(f.cursor_color, theme.cursor);
}

#[test]
fn ansi_256_and_truecolor() {
    let theme = Theme::high_contrast();
    let mut t = term(
        8,
        1,
        b"\x1b[31ma\x1b[42mb\x1b[0m\x1b[91mc\x1b[38;5;196md\x1b[48;5;240me\
          \x1b[0m\x1b[38;2;1;2;3;48;2;250;251;252mf\x1b[39;49mg",
    );
    let f = t.frame();
    let row = f.row(0);
    assert_eq!(row[0].fg, theme.ansi[1]);
    assert_eq!(row[1].fg, theme.ansi[1]);
    assert_eq!(row[1].bg, theme.ansi[2]);
    assert_eq!(row[2].fg, theme.ansi[9]);
    assert_eq!(row[2].bg, theme.background);
    assert_eq!(row[3].fg, Rgb::new(255, 0, 0));
    assert_eq!(row[4].bg, xterm_color(240));
    assert_eq!(row[5].fg, Rgb::new(1, 2, 3));
    assert_eq!(row[5].bg, Rgb::new(250, 251, 252));
    assert_eq!(row[6].fg, theme.foreground);
    assert_eq!(row[6].bg, theme.background);
}

#[test]
fn indexed_low_colors_use_theme() {
    let theme = Theme::high_contrast();
    let mut t = term(2, 1, b"\x1b[38;5;4ma");
    assert_eq!(t.frame().cell(0, 0).fg, theme.ansi[4]);
}

#[test]
fn attributes() {
    let mut t = term(
        10,
        1,
        b"\x1b[1ma\x1b[0;3mb\x1b[0;4mc\x1b[0;9md\x1b[0;2me\x1b[0;7mf\x1b[0;4:3mg\x1b[0;4:2mh\x1b[0;8mi",
    );
    let theme = Theme::high_contrast();
    let f = t.frame();
    let r = f.row(0);
    assert_eq!(r[0].flags, CellFlags::BOLD);
    assert_eq!(r[1].flags, CellFlags::ITALIC);
    assert_eq!(r[2].flags, CellFlags::UNDERLINE);
    assert_eq!(r[3].flags, CellFlags::STRIKETHROUGH);
    assert_eq!(r[4].flags, CellFlags::DIM);
    assert_eq!(r[4].fg, theme.foreground.dim());
    assert_eq!(r[5].flags, CellFlags::INVERSE);
    assert_eq!(r[5].fg, theme.background);
    assert_eq!(r[5].bg, theme.foreground);
    assert_eq!(r[6].flags, CellFlags::UNDERCURL);
    assert_eq!(r[7].flags, CellFlags::DOUBLE_UNDERLINE);
    assert!(r[6].flags.intersects(CellFlags::ANY_UNDERLINE));
    assert_eq!(r[8].flags, CellFlags::HIDDEN);
    assert_eq!(r[8].ch, ' ');
    assert_eq!(r[8].fg, r[8].bg);
}

#[test]
fn underline_color() {
    let mut t = term(4, 1, b"\x1b[4;58;2;10;20;30ma\x1b[59mb");
    let f = t.frame();
    assert_eq!(f.cell(0, 0).underline, Rgb::new(10, 20, 30));
    assert_eq!(f.cell(0, 1).underline, f.cell(0, 1).fg);
}

#[test]
fn bold_is_bright_option() {
    let mut theme = Theme::high_contrast();
    theme.bold_is_bright = true;
    let mut t = Terminal::with_options(
        4,
        1,
        vrterm_core::TerminalOptions {
            theme: theme.clone(),
            ..Default::default()
        },
    );
    t.advance(b"\x1b[1;31ma\x1b[22mb");
    let f = t.frame();
    assert_eq!(f.cell(0, 0).fg, theme.ansi[9]);
    assert_eq!(f.cell(0, 1).fg, theme.ansi[1]);
}

#[test]
fn wide_chars() {
    let mut t = term(6, 2, "a中b".as_bytes());
    let f = t.frame();
    let r = f.row(0);
    assert_eq!(r[0].ch, 'a');
    assert_eq!(r[1].ch, '中');
    assert!(r[1].flags.contains(CellFlags::WIDE));
    assert_eq!(r[2].ch, ' ');
    assert!(r[2].flags.contains(CellFlags::WIDE_SPACER));
    assert_eq!(r[3].ch, 'b');
    assert_eq!(f.row_text(0).trim_end(), "a中b");
    assert_eq!(f.cursor.col, 4);

    // Cursor on a wide char reports the wide flag.
    t.advance(b"\x1b[1;2H");
    let f = t.frame();
    assert!(f.cursor.wide);
    assert_eq!(f.cursor.col, 1);

    // Wide char that doesn't fit wraps to the next line.
    let mut t = term(4, 2, "abc中".as_bytes());
    assert_eq!(text(&mut t), ["abc", "中"]);
    assert!(t.frame().cell(1, 0).flags.contains(CellFlags::WIDE));
}

#[test]
fn box_drawing_and_blocks() {
    let mut t = term(5, 3, "┌─┐\r\n│▀│\r\n└─╯".as_bytes());
    assert_eq!(text(&mut t), ["┌─┐", "│▀│", "└─╯"]);
    // Single width.
    assert_eq!(t.frame().cell(0, 1).ch, '─');
    assert_eq!(t.frame().cell(0, 1).flags, CellFlags::empty());
    // Braille.
    t.advance("\x1b[1;4H⣿".as_bytes());
    assert_eq!(t.frame().cell(0, 3).ch, '⣿');
}

#[test]
fn dec_special_graphics() {
    // ESC ( 0 selects DEC line drawing: q = ─, x = │, l = ┌.
    let mut t = term(5, 1, b"\x1b(0lqx\x1b(Bq");
    assert_eq!(text(&mut t), ["┌─│q"]);
}

#[test]
fn alternate_screen() {
    let mut t = term(5, 2, b"main");
    assert!(!t.modes().alt_screen);
    t.advance(b"\x1b[?1049h\x1b[H\x1b[2Jalt");
    assert!(t.modes().alt_screen);
    assert_eq!(text(&mut t), ["alt", ""]);
    t.advance(b"\x1b[?1049l");
    assert!(!t.modes().alt_screen);
    assert_eq!(text(&mut t), ["main", ""]);
    let f = t.frame();
    assert_eq!((f.cursor.row, f.cursor.col), (0, 4));
}

#[test]
fn cursor_visibility_and_shape() {
    let mut t = term(5, 2, b"\x1b[?25l");
    assert!(!t.frame().cursor.visible);
    t.advance(b"\x1b[?25h\x1b[6 q");
    let c = t.frame().cursor;
    assert!(c.visible);
    assert_eq!(c.shape, CursorShape::Beam);
    assert!(!c.blinking);
    t.advance(b"\x1b[3 q");
    let c = t.frame().cursor;
    assert_eq!(c.shape, CursorShape::Underline);
    assert!(c.blinking);
    t.advance(b"\x1b[2 q");
    assert_eq!(t.frame().cursor.shape, CursorShape::Block);
}

#[test]
fn dirty_rows_tracking() {
    let mut t = term(10, 4, b"");
    // First frame: everything dirty.
    assert_eq!(dirty(&mut t), [0, 1, 2, 3]);
    // Nothing changed.
    assert_eq!(dirty(&mut t), Vec::<usize>::new());
    assert!(!t.frame().any_dirty());
    // Write to row 2 only.
    t.advance(b"\x1b[3;1Hhi");
    assert_eq!(dirty(&mut t), [2]);
    // Cursor move alone doesn't dirty rows.
    t.advance(b"\x1b[1;1H");
    assert_eq!(dirty(&mut t), Vec::<usize>::new());
    // Overwrite with identical content is not dirty.
    t.advance(b"\x1b[3;1Hhi");
    assert_eq!(dirty(&mut t), Vec::<usize>::new());
    // Color change on row 0, and row 3.
    t.advance(b"\x1b[1;1H\x1b[31mx\x1b[4;5Hy");
    assert_eq!(dirty(&mut t), [0, 3]);
    // Scroll: all rows with content shift.
    t.advance(b"\x1b[4;1H\n");
    assert_eq!(dirty(&mut t), [0, 1, 2, 3]);
    // Resize: all dirty and dims updated.
    t.resize(12, 5);
    let f = t.frame();
    assert_eq!((f.cols(), f.rows()), (12, 5));
    assert_eq!(f.dirty_rows().count(), 5);
    assert_eq!(dirty(&mut t), Vec::<usize>::new());
    // Theme change: all dirty.
    t.set_theme(Theme::high_contrast());
    assert_eq!(dirty(&mut t).len(), 5);
}

#[test]
fn palette_override_osc4_dirties() {
    let mut t = term(4, 2, b"\x1b[31ma");
    let _ = t.frame();
    t.advance(b"\x1b]4;1;rgb:12/34/56\x07");
    assert_eq!(dirty(&mut t), [0]);
    assert_eq!(t.frame().cell(0, 0).fg, Rgb::new(0x12, 0x34, 0x56));
    // OSC 11 background.
    t.advance(b"\x1b]11;rgb:01/02/03\x07");
    let f = t.frame();
    assert_eq!(f.background, Rgb::new(1, 2, 3));
    assert_eq!(f.cell(1, 0).bg, Rgb::new(1, 2, 3));
}

#[test]
fn mode_toggles() {
    let mut t = term(10, 2, b"");
    let m = t.modes();
    assert!(!m.app_cursor && !m.bracketed_paste && !m.focus_events);
    assert_eq!(m.mouse, MouseTracking::None);
    assert_eq!(m.mouse_encoding, MouseEncoding::X10);
    assert!(m.alternate_scroll);

    t.advance(b"\x1b[?1h");
    assert!(t.modes().app_cursor);
    t.advance(b"\x1b[?1l");
    assert!(!t.modes().app_cursor);

    t.advance(b"\x1b[?2004h\x1b[?1004h\x1b=");
    let m = t.modes();
    assert!(m.bracketed_paste && m.focus_events && m.app_keypad);

    t.advance(b"\x1b[?1000h");
    assert_eq!(t.modes().mouse, MouseTracking::Click);
    t.advance(b"\x1b[?1002h");
    assert_eq!(t.modes().mouse, MouseTracking::Drag);
    t.advance(b"\x1b[?1003h");
    assert_eq!(t.modes().mouse, MouseTracking::Motion);
    t.advance(b"\x1b[?1006h");
    assert_eq!(t.modes().mouse_encoding, MouseEncoding::Sgr);
    t.advance(b"\x1b[?1006l\x1b[?1005h");
    assert_eq!(t.modes().mouse_encoding, MouseEncoding::Utf8);
    t.advance(b"\x1b[?1003l");
    assert_eq!(t.modes().mouse, MouseTracking::None);
    t.advance(b"\x1b[?2004l\x1b[?1004l");
    let m = t.modes();
    assert!(!m.bracketed_paste && !m.focus_events);
}

#[test]
fn modes_drive_encoders() {
    // What nvim does on startup: DECCKM + SGR mouse.
    let mut t = term(80, 24, b"\x1b[?1h\x1b[?1000h\x1b[?1002h\x1b[?1006h");
    let m = t.modes();
    assert_eq!(encode_key(KeyEvent::plain(Key::Up), &m).unwrap(), b"\x1bOA");
    let e = MouseEvent {
        action: MouseAction::Press(MouseButton::Left),
        col: 4,
        row: 2,
        mods: Modifiers::empty(),
    };
    assert_eq!(encode_mouse(&e, &m).unwrap(), b"\x1b[<0;5;3M");
    t.advance(b"\x1b[?1l\x1b[?1002l\x1b[?1000l");
    let m = t.modes();
    assert_eq!(encode_key(KeyEvent::plain(Key::Up), &m).unwrap(), b"\x1b[A");
    assert_eq!(encode_mouse(&e, &m), None);
}

#[test]
fn device_attribute_replies() {
    let mut t = term(80, 24, b"\x1b[c");
    assert_eq!(t.take_pty_writes(), b"\x1b[?6c");
    assert!(t.take_pty_writes().is_empty());
    t.advance(b"\x1b[3;5H\x1b[6n");
    assert_eq!(t.take_pty_writes(), b"\x1b[3;5R");
    t.advance(b"\x1b[5n");
    assert_eq!(t.take_pty_writes(), b"\x1b[0n");
    t.advance(b"\x1b[18t");
    assert_eq!(t.take_pty_writes(), b"\x1b[8;24;80t");
    // DECRQM for DECCKM (reset -> 2).
    t.advance(b"\x1b[?1$p");
    assert_eq!(t.take_pty_writes(), b"\x1b[?1;2$y");
}

#[test]
fn color_query_replies() {
    let theme = Theme::high_contrast();
    let mut t = term(10, 2, b"\x1b]11;?\x07");
    let bg = theme.background;
    let expect = format!(
        "\x1b]11;rgb:{0:02x}{0:02x}/{1:02x}{1:02x}/{2:02x}{2:02x}\x07",
        bg.r, bg.g, bg.b
    );
    assert_eq!(String::from_utf8(t.take_pty_writes()).unwrap(), expect);
    t.advance(b"\x1b]4;196;?\x1b\\");
    assert_eq!(
        String::from_utf8(t.take_pty_writes()).unwrap(),
        "\x1b]4;196;rgb:ffff/0000/0000\x1b\\"
    );
}

#[test]
fn title_and_clipboard_events() {
    let mut t = term(10, 2, b"\x1b]2;my title\x07");
    assert_eq!(t.title(), Some("my title"));
    t.advance(b"\x1b]0;other\x1b\\");
    // OSC 52: "hello" base64 = aGVsbG8=
    t.advance(b"\x1b]52;c;aGVsbG8=\x07\x07");
    let ev = t.take_events();
    assert_eq!(
        ev,
        [
            TermEvent::Title("my title".into()),
            TermEvent::Title("other".into()),
            TermEvent::ClipboardSet {
                primary: false,
                text: "hello".into()
            },
            TermEvent::Bell,
        ]
    );
    assert!(t.take_events().is_empty());
    // Clipboard read requests are refused (no reply).
    t.advance(b"\x1b]52;c;?\x07");
    assert!(t.take_pty_writes().is_empty());
    assert!(t.take_events().is_empty());
}

#[test]
fn split_escape_sequences_across_advances() {
    let mut t = term(10, 1, b"\x1b[3");
    t.advance(b"1mR\x1b");
    t.advance(b"[0mN");
    let f = t.frame();
    assert_eq!(f.row_text(0).trim_end(), "RN");
    assert_eq!(f.cell(0, 0).fg, Theme::high_contrast().ansi[1]);
    assert_eq!(f.cell(0, 1).fg, Theme::high_contrast().foreground);
    // Split UTF-8.
    let s = "中".as_bytes();
    t.advance(&s[..1]);
    t.advance(&s[1..]);
    assert_eq!(t.frame().row_text(0).trim_end(), "RN中");
}

#[test]
fn synchronized_update_buffers_until_end() {
    let mut t = term(10, 1, b"\x1b[?2026hab");
    assert!(t.sync_deadline().is_some());
    assert_eq!(text(&mut t), [""]);
    t.advance(b"\x1b[?2026l");
    assert!(t.sync_deadline().is_none());
    assert_eq!(text(&mut t), ["ab"]);
    // Forced flush.
    t.advance(b"\x1b[?2026hcd");
    t.flush_sync();
    assert_eq!(text(&mut t), ["abcd"]);
}

#[test]
fn resize_reflows_and_clamps() {
    let mut t = term(10, 3, b"0123456789abc");
    t.resize(5, 3);
    assert_eq!((t.cols(), t.rows()), (5, 3));
    // Reflowed; the first line was pushed into scrollback.
    assert_eq!(text(&mut t), ["56789", "abc", ""]);
    t.scroll_display(1);
    assert_eq!(text(&mut t)[0], "01234");
    t.scroll_to_bottom();
    t.resize(0, 0);
    assert_eq!(
        (t.cols(), t.rows()),
        (Terminal::MIN_COLS, Terminal::MIN_ROWS)
    );
    // Must not panic on input after clamping.
    t.advance("中中中abc\r\n".as_bytes());
    let _ = t.frame();
}

#[test]
fn terminal_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<Terminal>();
}
