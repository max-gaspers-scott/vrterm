//! Terminal model: a thin wrapper around `alacritty_terminal` with a renderer-friendly
//! snapshot ([`Frame`]) and per-row dirty tracking.

use std::mem;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags as AFlags;
use alacritty_terminal::term::{ClipboardType, Config, Osc52, Term, TermMode};
use alacritty_terminal::vte::ansi::{CursorShape as ACursorShape, NamedColor, Processor};
use bitflags::bitflags;

use crate::color::{Resolver, Rgb, Theme};
use crate::modes::Modes;

bitflags! {
    /// Per-cell rendering attributes.
    ///
    /// `INVERSE`, `DIM` and `HIDDEN` are already applied to [`Cell::fg`]/[`Cell::bg`] and
    /// are reported only for information.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct CellFlags: u16 {
        const BOLD             = 1 << 0;
        const ITALIC           = 1 << 1;
        /// Single underline (SGR 4).
        const UNDERLINE        = 1 << 2;
        const DOUBLE_UNDERLINE = 1 << 3;
        /// Curly underline (SGR 4:3), used by nvim diagnostics.
        const UNDERCURL        = 1 << 4;
        const DOTTED_UNDERLINE = 1 << 5;
        const DASHED_UNDERLINE = 1 << 6;
        const STRIKETHROUGH    = 1 << 7;
        const DIM              = 1 << 8;
        const INVERSE          = 1 << 9;
        const HIDDEN           = 1 << 10;
        /// First cell of a double-width character; the glyph spans this and the next cell.
        const WIDE             = 1 << 11;
        /// Second cell of a double-width character. Draw only its background.
        const WIDE_SPACER      = 1 << 12;
        /// Any of the underline styles.
        const ANY_UNDERLINE    = Self::UNDERLINE.bits() | Self::DOUBLE_UNDERLINE.bits()
                               | Self::UNDERCURL.bits() | Self::DOTTED_UNDERLINE.bits()
                               | Self::DASHED_UNDERLINE.bits();
    }
}

/// One resolved screen cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Cell {
    /// Character to draw. `' '` for blanks, wide-char spacers and hidden text.
    /// Combining characters (zero-width) are not included.
    pub ch: char,
    /// Final foreground color (inverse/dim/hidden/bold-bright already applied).
    pub fg: Rgb,
    /// Final background color (inverse already applied).
    pub bg: Rgb,
    /// Underline color (SGR 58), or `fg` if none was set.
    pub underline: Rgb,
    pub flags: CellFlags,
}

impl Cell {
    fn blank(theme: &Theme) -> Self {
        Self {
            ch: ' ',
            fg: theme.foreground,
            bg: theme.background,
            underline: theme.foreground,
            flags: CellFlags::empty(),
        }
    }
}

/// Cursor shape requested by the application (DECSCUSR).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Beam,
    HollowBlock,
}

/// Cursor state in viewport coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Cursor {
    /// Viewport row (0 = top). Only meaningful when `visible`.
    pub row: usize,
    /// Viewport column. If the cursor is on a wide-char spacer this points at the wide char.
    pub col: usize,
    pub shape: CursorShape,
    /// `false` if hidden by `?25l` or scrolled out of view.
    pub visible: bool,
    /// Blinking requested (DECSCUSR odd values or `?12h`).
    pub blinking: bool,
    /// The cursor sits on a double-width character (draw it two cells wide).
    pub wide: bool,
}

/// Events from the remote application that the host app may act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TermEvent {
    /// OSC 0/2 window title.
    Title(String),
    /// Title reset to default.
    ResetTitle,
    /// OSC 52 clipboard set request (already base64-decoded).
    /// `primary` is true for the `p`/`s` selection targets, false for `c`.
    ClipboardSet { primary: bool, text: String },
    /// BEL.
    Bell,
}

/// Renderer-facing snapshot of the visible screen.
///
/// Returned by [`Terminal::frame`]. Rows are stored contiguously, row-major.
#[derive(Clone, Debug, Default)]
pub struct Frame {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
    dirty: Vec<bool>,
    /// Cursor state.
    pub cursor: Cursor,
    /// Cursor color (theme or OSC 12 override).
    pub cursor_color: Rgb,
    /// Default background (theme or OSC 11 override); use it to clear margins.
    pub background: Rgb,
    /// Default foreground (theme or OSC 10 override).
    pub foreground: Rgb,
    /// Lines scrolled back into history (0 = live view).
    pub display_offset: usize,
}

impl Frame {
    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Cells of viewport row `row`. Panics if out of range.
    pub fn row(&self, row: usize) -> &[Cell] {
        &self.cells[row * self.cols..(row + 1) * self.cols]
    }

    /// Cell at (`row`, `col`). Panics if out of range.
    pub fn cell(&self, row: usize, col: usize) -> &Cell {
        &self.row(row)[col]
    }

    /// Whether `row` changed since the previous [`Terminal::frame`] call.
    pub fn is_dirty(&self, row: usize) -> bool {
        self.dirty[row]
    }

    /// Indices of rows that changed since the previous [`Terminal::frame`] call.
    pub fn dirty_rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.dirty
            .iter()
            .enumerate()
            .filter(|(_, d)| **d)
            .map(|(i, _)| i)
    }

    /// True if any row is dirty.
    pub fn any_dirty(&self) -> bool {
        self.dirty.iter().any(|d| *d)
    }

    /// Text of a row (wide-char spacers skipped, trailing spaces kept). Mostly for tests
    /// and debugging.
    pub fn row_text(&self, row: usize) -> String {
        self.row(row)
            .iter()
            .filter(|c| !c.flags.contains(CellFlags::WIDE_SPACER))
            .map(|c| c.ch)
            .collect()
    }
}

/// Construction options for [`Terminal`].
#[derive(Clone, Debug)]
pub struct TerminalOptions {
    /// Lines of scrollback history kept for the primary screen.
    pub scrollback: usize,
    pub theme: Theme,
}

impl Default for TerminalOptions {
    fn default() -> Self {
        Self {
            scrollback: 10_000,
            theme: Theme::default(),
        }
    }
}

#[derive(Clone, Default)]
struct Listener(Arc<Mutex<Vec<Event>>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup | Event::MouseCursorDirty | Event::CursorBlinkingChange => {}
            e => self.0.lock().unwrap_or_else(|p| p.into_inner()).push(e),
        }
    }
}

struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// A terminal emulator instance (screen state + parser).
///
/// Typical loop:
/// 1. feed remote output with [`advance`](Self::advance);
/// 2. send [`take_pty_writes`](Self::take_pty_writes) back to the remote;
/// 3. handle [`take_events`](Self::take_events);
/// 4. when rendering, call [`frame`](Self::frame) and re-rasterize its dirty rows.
///
/// `Terminal` is `Send`; share it between the network and render threads behind a mutex.
pub struct Terminal {
    term: Term<Listener>,
    parser: Processor,
    listener: Listener,
    theme: Theme,
    palette: [Rgb; 256],
    frame: Frame,
    force_full: bool,
    scratch: Vec<Cell>,
    pty_out: Vec<u8>,
    events: Vec<TermEvent>,
    title: Option<String>,
    cell_px: (u16, u16),
}

impl Terminal {
    /// Minimum supported size; smaller requests are clamped.
    pub const MIN_COLS: usize = 2;
    pub const MIN_ROWS: usize = 1;

    /// New terminal with default options (10k lines scrollback, high-contrast theme).
    pub fn new(cols: usize, rows: usize) -> Self {
        Self::with_options(cols, rows, TerminalOptions::default())
    }

    pub fn with_options(cols: usize, rows: usize, options: TerminalOptions) -> Self {
        let size = Size {
            cols: cols.max(Self::MIN_COLS),
            rows: rows.max(Self::MIN_ROWS),
        };
        let config = Config {
            scrolling_history: options.scrollback,
            osc52: Osc52::OnlyCopy,
            kitty_keyboard: false,
            ..Config::default()
        };
        let listener = Listener::default();
        let term = Term::new(config, &size, listener.clone());
        let palette = options.theme.palette();
        Self {
            term,
            parser: Processor::new(),
            listener,
            theme: options.theme,
            palette,
            frame: Frame::default(),
            force_full: true,
            scratch: Vec::new(),
            pty_out: Vec::new(),
            events: Vec::new(),
            title: None,
            cell_px: (0, 0),
        }
    }

    pub fn cols(&self) -> usize {
        self.term.columns()
    }

    pub fn rows(&self) -> usize {
        self.term.screen_lines()
    }

    /// Feed bytes received from the remote.
    pub fn advance(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
        self.process_events();
    }

    /// If the remote started a synchronized update (`?2026h`) and has not finished it, the
    /// bytes are being buffered until this deadline. Call [`flush_sync`](Self::flush_sync)
    /// once it passes (if no more bytes arrive in the meantime).
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// Force the end of a pending synchronized update, applying buffered bytes.
    pub fn flush_sync(&mut self) {
        self.parser.stop_sync(&mut self.term);
        self.process_events();
    }

    /// Resize the grid (reflowing the primary screen). The caller must also send the new
    /// size to the remote (SSH `window-change`).
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let size = Size {
            cols: cols.max(Self::MIN_COLS),
            rows: rows.max(Self::MIN_ROWS),
        };
        self.term.resize(size);
        self.force_full = true;
    }

    /// Cell size in pixels, used only to answer `CSI 14 t` queries.
    pub fn set_cell_pixel_size(&mut self, width: u16, height: u16) {
        self.cell_px = (width, height);
    }

    /// Replace the theme. Marks everything dirty.
    pub fn set_theme(&mut self, theme: Theme) {
        self.palette = theme.palette();
        self.theme = theme;
        self.force_full = true;
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Current input-relevant modes.
    pub fn modes(&self) -> Modes {
        Modes::from(*self.term.mode())
    }

    /// Last title set via OSC 0/2, if any.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// Bytes the terminal wants sent back to the remote (device attribute / status
    /// reports, color query replies, ...). Drains the queue.
    pub fn take_pty_writes(&mut self) -> Vec<u8> {
        mem::take(&mut self.pty_out)
    }

    /// Pending events (title, OSC 52 clipboard, bell). Drains the queue.
    pub fn take_events(&mut self) -> Vec<TermEvent> {
        mem::take(&mut self.events)
    }

    /// Scroll the view into history by `lines` (positive = older content, negative =
    /// towards the live screen). No-op in the alternate screen.
    pub fn scroll_display(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    /// Return the view to the live screen (e.g. on key press).
    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    /// Lines currently scrolled back (0 = live view).
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// Update and return the renderer snapshot.
    ///
    /// Dirty flags describe which rows differ from the snapshot returned by the previous
    /// call (all rows are dirty on the first call, after resize and after a theme change).
    /// The comparison is done on resolved cells, so it is exact: rows whose content did
    /// not visibly change are never reported. The cursor is not part of row content;
    /// compare [`Frame::cursor`] between frames to detect cursor changes.
    pub fn frame(&mut self) -> &Frame {
        let cols = self.term.columns();
        let rows = self.term.screen_lines();
        let full = self.force_full || self.frame.cols != cols || self.frame.rows != rows;
        self.force_full = false;
        let blank = Cell::blank(&self.theme);
        if full {
            self.frame.cols = cols;
            self.frame.rows = rows;
            self.frame.cells.clear();
            self.frame.cells.resize(cols * rows, blank);
            self.frame.dirty.clear();
            self.frame.dirty.resize(rows, true);
        }

        let res = Resolver {
            theme: &self.theme,
            palette: &self.palette,
            overrides: self.term.colors(),
        };
        let grid = self.term.grid();
        let offset = grid.display_offset();
        self.scratch.resize(cols, blank);

        for r in 0..rows {
            let line = &grid[Line(r as i32 - offset as i32)];
            for (c, out) in self.scratch.iter_mut().enumerate() {
                *out = resolve_cell(&line[Column(c)], &res);
            }
            let dst = &mut self.frame.cells[r * cols..(r + 1) * cols];
            if full {
                dst.copy_from_slice(&self.scratch);
            } else if dst != self.scratch.as_slice() {
                dst.copy_from_slice(&self.scratch);
                self.frame.dirty[r] = true;
            } else {
                self.frame.dirty[r] = false;
            }
        }

        // Cursor.
        let mode = *self.term.mode();
        let style = self.term.cursor_style();
        let point = grid.cursor.point;
        let mut col = point.column.0;
        let row_i = point.line.0 + offset as i32;
        let in_view = row_i >= 0 && (row_i as usize) < rows;
        let mut wide = false;
        if in_view {
            let cell = &grid[point.line][Column(col)];
            if cell.flags.contains(AFlags::WIDE_CHAR_SPACER) && col > 0 {
                col -= 1;
                wide = true;
            } else if cell.flags.contains(AFlags::WIDE_CHAR) {
                wide = true;
            }
        }
        let shape = match style.shape {
            ACursorShape::Block | ACursorShape::Hidden => CursorShape::Block,
            ACursorShape::Underline => CursorShape::Underline,
            ACursorShape::Beam => CursorShape::Beam,
            ACursorShape::HollowBlock => CursorShape::HollowBlock,
        };
        self.frame.cursor = Cursor {
            row: if in_view { row_i as usize } else { 0 },
            col,
            shape,
            visible: in_view
                && mode.contains(TermMode::SHOW_CURSOR)
                && style.shape != ACursorShape::Hidden,
            blinking: style.blinking,
            wide,
        };
        self.frame.cursor_color = res.named(NamedColor::Cursor);
        self.frame.background = res.named(NamedColor::Background);
        self.frame.foreground = res.named(NamedColor::Foreground);
        self.frame.display_offset = offset;
        &self.frame
    }

    fn process_events(&mut self) {
        let pending = mem::take(&mut *self.listener.0.lock().unwrap_or_else(|p| p.into_inner()));
        if pending.is_empty() {
            return;
        }
        let res = Resolver {
            theme: &self.theme,
            palette: &self.palette,
            overrides: self.term.colors(),
        };
        for ev in pending {
            match ev {
                Event::PtyWrite(s) => self.pty_out.extend_from_slice(s.as_bytes()),
                Event::ColorRequest(idx, fmt) => self
                    .pty_out
                    .extend_from_slice(fmt(res.index(idx).into()).as_bytes()),
                Event::TextAreaSizeRequest(fmt) => {
                    let ws = WindowSize {
                        num_lines: self.term.screen_lines() as u16,
                        num_cols: self.term.columns() as u16,
                        cell_width: self.cell_px.0,
                        cell_height: self.cell_px.1,
                    };
                    self.pty_out.extend_from_slice(fmt(ws).as_bytes());
                }
                Event::Title(t) => {
                    self.title = Some(t.clone());
                    self.events.push(TermEvent::Title(t));
                }
                Event::ResetTitle => {
                    self.title = None;
                    self.events.push(TermEvent::ResetTitle);
                }
                Event::ClipboardStore(ty, text) => self.events.push(TermEvent::ClipboardSet {
                    primary: matches!(ty, ClipboardType::Selection),
                    text,
                }),
                Event::Bell => self.events.push(TermEvent::Bell),
                _ => {}
            }
        }
    }
}

fn resolve_cell(cell: &alacritty_terminal::term::cell::Cell, res: &Resolver<'_>) -> Cell {
    let f = cell.flags;
    let mut flags = CellFlags::empty();
    for (a, b) in [
        (AFlags::BOLD, CellFlags::BOLD),
        (AFlags::ITALIC, CellFlags::ITALIC),
        (AFlags::UNDERLINE, CellFlags::UNDERLINE),
        (AFlags::DOUBLE_UNDERLINE, CellFlags::DOUBLE_UNDERLINE),
        (AFlags::UNDERCURL, CellFlags::UNDERCURL),
        (AFlags::DOTTED_UNDERLINE, CellFlags::DOTTED_UNDERLINE),
        (AFlags::DASHED_UNDERLINE, CellFlags::DASHED_UNDERLINE),
        (AFlags::STRIKEOUT, CellFlags::STRIKETHROUGH),
        (AFlags::DIM, CellFlags::DIM),
        (AFlags::INVERSE, CellFlags::INVERSE),
        (AFlags::HIDDEN, CellFlags::HIDDEN),
        (AFlags::WIDE_CHAR, CellFlags::WIDE),
        (AFlags::WIDE_CHAR_SPACER, CellFlags::WIDE_SPACER),
    ] {
        if f.contains(a) {
            flags |= b;
        }
    }

    // Foreground, with optional bold-as-bright for the 8 base colors.
    let fg_color = match cell.fg {
        alacritty_terminal::vte::ansi::Color::Named(n)
            if res.theme.bold_is_bright && f.contains(AFlags::BOLD) && (n as usize) < 8 =>
        {
            alacritty_terminal::vte::ansi::Color::Named(n.to_bright())
        }
        alacritty_terminal::vte::ansi::Color::Indexed(i)
            if res.theme.bold_is_bright && f.contains(AFlags::BOLD) && i < 8 =>
        {
            alacritty_terminal::vte::ansi::Color::Indexed(i + 8)
        }
        c => c,
    };
    let mut fg = res.color(fg_color);
    let mut bg = res.color(cell.bg);
    if f.contains(AFlags::DIM) {
        fg = fg.dim();
    }
    let underline = cell.underline_color().map_or(fg, |c| res.color(c));
    if f.contains(AFlags::INVERSE) {
        mem::swap(&mut fg, &mut bg);
    }
    let mut ch = cell.c;
    if f.contains(AFlags::HIDDEN) {
        fg = bg;
        ch = ' ';
    }
    if f.intersects(AFlags::WIDE_CHAR_SPACER | AFlags::LEADING_WIDE_CHAR_SPACER) || ch == '\0' {
        ch = ' ';
    }
    Cell {
        ch,
        fg,
        bg,
        underline,
        flags,
    }
}
