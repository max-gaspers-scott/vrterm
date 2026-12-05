//! CPU side of the terminal layer: turns dirty rows of a [`Frame`] into instanced quads.
//!
//! Each row is drawn in this order (one instanced draw for all dirty rows, instance order
//! = draw order): background runs, block cursor, glyphs, underline/strikeout, overlay
//! cursor shapes (beam / underline / hollow). Glyph quads are clipped vertically to their
//! row, so a dirty row never touches pixels of a row that is not redrawn.

use vrterm_core::{Cell, CellFlags, CursorShape, Frame, Rgb};
use vrterm_text::{CellMetrics, GlyphCache, GlyphKind, GlyphStyle};

/// One quad. Matches the vertex input of `terminal.vert` (36 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Instance {
    /// x0, y0, x1, y1 in terminal-texture pixels.
    pub rect: [f32; 4],
    /// Atlas texel of the rect's top-left corner; row clip y0, y1.
    pub uv_clip: [f32; 4],
    /// sRGB color; alpha 255 = solid rect, 0 = atlas glyph.
    pub color: [u8; 4],
}

pub(crate) const INSTANCE_SIZE: usize = std::mem::size_of::<Instance>();

impl Instance {
    fn solid(x0: u32, y0: u32, x1: u32, y1: u32, c: Rgb) -> Instance {
        Instance {
            rect: [x0 as f32, y0 as f32, x1 as f32, y1 as f32],
            uv_clip: [0.0, 0.0, y0 as f32, y1 as f32],
            color: [c.r, c.g, c.b, 255],
        }
    }
}

/// How the cursor should currently be shown (blink phase and window focus are decided by
/// the caller; the terminal only says whether the application wants blinking).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorDisplay {
    /// `false` during the "off" phase of blinking: the cursor is not drawn.
    pub blink_on: bool,
    /// Unfocused windows show a hollow block instead of a filled one.
    pub focused: bool,
}

impl Default for CursorDisplay {
    fn default() -> Self {
        CursorDisplay {
            blink_on: true,
            focused: true,
        }
    }
}

/// What is (or should be) drawn for the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CursorDraw {
    row: usize,
    col: usize,
    cells: usize,
    shape: CursorShape,
    color: Rgb,
}

/// Result of [`crate::Renderer::update_terminal`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UpdateStats {
    /// Rows whose quads were (re)built in this call (includes rows still pending from an
    /// earlier update that was not yet rendered).
    pub rows: u32,
    /// Quads pending for the next terminal pass.
    pub instances: u32,
    /// Bytes of glyph atlas copied to the staging buffer.
    pub atlas_upload_bytes: u64,
    /// Everything was redrawn (first frame, resize, cell size or atlas generation change).
    pub full_redraw: bool,
}

impl UpdateStats {
    /// True if this update produced no GPU work at all.
    pub fn is_noop(&self) -> bool {
        self.rows == 0 && self.atlas_upload_bytes == 0 && !self.full_redraw
    }
}

pub(crate) struct Layout {
    pub cols: usize,
    pub rows: usize,
    pub metrics: Option<CellMetrics>,
    /// Rows that must be redrawn by the next terminal pass.
    pub pending: Vec<bool>,
    /// The texture contents are undefined (new size): clear + redraw everything.
    pub texture_invalid: bool,
    /// Redraw every row with the next update (see `Renderer::invalidate_terminal`).
    pub force_full: bool,
    /// Cursor as it will look after the pending rows are drawn.
    drawn_cursor: Option<CursorDraw>,
    pub cursor_display: CursorDisplay,
    /// Mouse pointer cell `(row, col)` to outline, if any.
    pub pointer: Option<(usize, usize)>,
    /// Pointer as it will look after the pending rows are drawn.
    drawn_pointer: Option<(usize, usize)>,
    generation: Option<u64>,
    pub instances: Vec<Instance>,
    pub background: Rgb,
}

impl Layout {
    pub fn new() -> Layout {
        Layout {
            cols: 0,
            rows: 0,
            metrics: None,
            pending: Vec::new(),
            texture_invalid: true,
            force_full: false,
            drawn_cursor: None,
            cursor_display: CursorDisplay::default(),
            pointer: None,
            drawn_pointer: None,
            generation: None,
            instances: Vec::new(),
            background: Rgb::new(0, 0, 0),
        }
    }

    pub fn size_px(&self) -> (u32, u32) {
        match self.metrics {
            Some(m) => (
                self.cols as u32 * m.cell_width,
                self.rows as u32 * m.cell_height,
            ),
            None => (0, 0),
        }
    }

    pub fn has_pending(&self) -> bool {
        self.pending.iter().any(|p| *p)
    }

    fn wanted_cursor(&self, frame: &Frame) -> Option<CursorDraw> {
        let c = frame.cursor;
        if !c.visible
            || !self.cursor_display.blink_on
            || c.row >= frame.rows()
            || c.col >= frame.cols()
        {
            return None;
        }
        let shape = match c.shape {
            CursorShape::Block if !self.cursor_display.focused => CursorShape::HollowBlock,
            s => s,
        };
        Some(CursorDraw {
            row: c.row,
            col: c.col,
            cells: if c.wide { 2 } else { 1 }.min(frame.cols() - c.col),
            shape,
            color: frame.cursor_color,
        })
    }

    /// Marks rows dirty according to `frame` and rebuilds the quads of all pending rows.
    /// Returns `(rows_built, full_redraw)`; `rows_built == 0` means nothing to do.
    pub fn update(&mut self, frame: &Frame, cache: &mut GlyphCache) -> (u32, bool) {
        let m = *cache.metrics();
        let mut full = false;
        let resized = frame.cols() != self.cols
            || frame.rows() != self.rows
            || self.metrics.is_none_or(|old| {
                old.cell_width != m.cell_width || old.cell_height != m.cell_height
            });
        if resized {
            self.cols = frame.cols();
            self.rows = frame.rows();
            self.texture_invalid = true;
            self.drawn_cursor = None;
            self.drawn_pointer = None;
        }
        if self.metrics != Some(m) {
            // Same cell size but other metrics (font, underline position...) still need a
            // full redraw.
            self.metrics = Some(m);
            full = true;
        }
        if resized || self.generation != Some(cache.atlas().generation()) || self.force_full {
            full = true;
            self.force_full = false;
        }
        if frame.background != self.background {
            self.background = frame.background;
        }
        if full {
            self.pending.clear();
            self.pending.resize(self.rows, true);
        } else {
            for r in frame.dirty_rows() {
                self.pending[r] = true;
            }
        }
        let want = self.wanted_cursor(frame);
        if want != self.drawn_cursor {
            for c in [self.drawn_cursor, want].into_iter().flatten() {
                self.pending[c.row] = true;
            }
        }
        let pointer = self
            .pointer
            .filter(|&(r, c)| r < self.rows && c < self.cols);
        if pointer != self.drawn_pointer {
            for (r, _) in [self.drawn_pointer, pointer].into_iter().flatten() {
                if r < self.rows {
                    self.pending[r] = true;
                }
            }
        }
        if !self.has_pending() {
            return (0, false);
        }

        // Build; if the atlas was cleared while rasterizing new glyphs, every glyph fetched
        // before is invalid: redraw everything with the fresh atlas (at most one retry is
        // normally needed; a second overflow would mean one screen does not fit at all).
        let mut rows_built;
        let mut attempts = 0;
        loop {
            let gen0 = cache.atlas().generation();
            self.instances.clear();
            rows_built = 0;
            for r in 0..self.rows {
                if self.pending[r] {
                    self.build_row(frame, cache, r, want, pointer);
                    rows_built += 1;
                }
            }
            if cache.atlas().generation() == gen0 || attempts >= 2 {
                break;
            }
            attempts += 1;
            full = true;
            self.pending.iter_mut().for_each(|p| *p = true);
        }
        self.generation = Some(cache.atlas().generation());
        self.drawn_cursor = want;
        self.drawn_pointer = pointer;
        (rows_built, full)
    }

    /// Called after the pending quads were recorded into a terminal pass.
    pub fn mark_rendered(&mut self) {
        self.pending.iter_mut().for_each(|p| *p = false);
        self.texture_invalid = false;
        self.instances.clear();
    }

    fn build_row(
        &mut self,
        frame: &Frame,
        cache: &mut GlyphCache,
        r: usize,
        cursor: Option<CursorDraw>,
        pointer: Option<(usize, usize)>,
    ) {
        let m = *cache.metrics();
        let (cw, ch) = (m.cell_width, m.cell_height);
        let y0 = r as u32 * ch;
        let y1 = y0 + ch;
        let cells = frame.row(r);
        let cursor = cursor.filter(|c| c.row == r);
        let block = cursor.filter(|c| c.shape == CursorShape::Block);
        let in_block = |col: usize| block.is_some_and(|c| col >= c.col && col < c.col + c.cells);

        // 1. Background runs.
        let mut start = 0;
        while start < cells.len() {
            let bg = cells[start].bg;
            let mut end = start + 1;
            while end < cells.len() && cells[end].bg == bg {
                end += 1;
            }
            self.instances.push(Instance::solid(
                start as u32 * cw,
                y0,
                end as u32 * cw,
                y1,
                bg,
            ));
            start = end;
        }
        // 2. Block cursor (under the glyph, which is then drawn in the cell's bg color).
        if let Some(c) = block {
            self.instances.push(Instance::solid(
                c.col as u32 * cw,
                y0,
                (c.col + c.cells) as u32 * cw,
                y1,
                c.color,
            ));
        }
        // 3. Glyphs.
        for (col, cell) in cells.iter().enumerate() {
            if cell.ch == ' ' || cell.flags.contains(CellFlags::WIDE_SPACER) {
                continue;
            }
            let style = GlyphStyle {
                bold: cell.flags.contains(CellFlags::BOLD),
                italic: cell.flags.contains(CellFlags::ITALIC),
            };
            let g = cache.glyph(cell.ch, style);
            if g.is_blank() {
                continue;
            }
            let mut x = (col as u32 * cw) as i32 + g.left;
            if cell.flags.contains(CellFlags::WIDE) && g.kind != GlyphKind::Procedural {
                // Center single-cell-advance glyphs in the double-width cell.
                x += (cw / 2) as i32;
            }
            let y = y0 as i32 + g.top;
            let fg = if in_block(col) { cell.bg } else { cell.fg };
            self.instances.push(Instance {
                rect: [
                    x as f32,
                    y as f32,
                    (x + g.rect.width as i32) as f32,
                    (y + g.rect.height as i32) as f32,
                ],
                uv_clip: [g.rect.x as f32, g.rect.y as f32, y0 as f32, y1 as f32],
                color: [fg.r, fg.g, fg.b, 0],
            });
        }
        // 4. Underline / strikeout (clamped to the row: tiny cells may not fit them).
        let deco_start = self.instances.len();
        for (col, cell) in cells.iter().enumerate() {
            if cell
                .flags
                .intersects(CellFlags::ANY_UNDERLINE | CellFlags::STRIKETHROUGH)
            {
                let x0 = col as u32 * cw;
                let under = if in_block(col) {
                    cell.bg
                } else {
                    cell.underline
                };
                let strike = if in_block(col) { cell.bg } else { cell.fg };
                decorations(&mut self.instances, cell, &m, x0, y0, under, strike);
            }
        }
        for i in &mut self.instances[deco_start..] {
            i.uv_clip[2] = y0 as f32;
            i.uv_clip[3] = y1 as f32;
        }
        // 5. Overlay cursor shapes.
        if let Some(c) = cursor {
            let x0 = c.col as u32 * cw;
            let x1 = (c.col + c.cells) as u32 * cw;
            let col = c.color;
            match c.shape {
                CursorShape::Block => {}
                CursorShape::Beam => {
                    let w = (cw as f32 * 0.12).round().max(1.0) as u32;
                    self.instances
                        .push(Instance::solid(x0, y0, x0 + w, y1, col));
                }
                CursorShape::Underline => {
                    let t = m.underline_thickness.max(ch / 12).max(1);
                    self.instances
                        .push(Instance::solid(x0, y1 - t, x1, y1, col));
                }
                CursorShape::HollowBlock => {
                    let t = (cw / 10).max(1);
                    self.instances
                        .push(Instance::solid(x0, y0, x1, y0 + t, col));
                    self.instances
                        .push(Instance::solid(x0, y1 - t, x1, y1, col));
                    self.instances
                        .push(Instance::solid(x0, y0 + t, x0 + t, y1 - t, col));
                    self.instances
                        .push(Instance::solid(x1 - t, y0 + t, x1, y1 - t, col));
                }
            }
        }
        // 6. Mouse pointer: a hollow cell outline in a fixed, high-visibility color.
        if let Some((_, pc)) = pointer.filter(|p| p.0 == r) {
            let col = Rgb::new(255, 196, 0);
            let t = (cw / 8).max(1);
            let x0 = pc as u32 * cw;
            let x1 = x0 + cw;
            self.instances.push(Instance::solid(x0, y0, x1, y0 + t, col));
            self.instances.push(Instance::solid(x0, y1 - t, x1, y1, col));
            self.instances
                .push(Instance::solid(x0, y0 + t, x0 + t, y1 - t, col));
            self.instances
                .push(Instance::solid(x1 - t, y0 + t, x1, y1 - t, col));
        }
    }
}

fn decorations(
    out: &mut Vec<Instance>,
    cell: &Cell,
    m: &CellMetrics,
    x0: u32,
    y0: u32,
    under: Rgb,
    strike: Rgb,
) {
    let (cw, ch) = (m.cell_width, m.cell_height);
    let t = m.underline_thickness.max(1);
    let pos = m.underline_position.min(ch.saturating_sub(t));
    let f = cell.flags;
    if f.contains(CellFlags::UNDERLINE) {
        out.push(Instance::solid(x0, y0 + pos, x0 + cw, y0 + pos + t, under));
    }
    if f.contains(CellFlags::DOUBLE_UNDERLINE) {
        let top = pos.min(ch.saturating_sub(3 * t));
        out.push(Instance::solid(x0, y0 + top, x0 + cw, y0 + top + t, under));
        out.push(Instance::solid(
            x0,
            y0 + top + 2 * t,
            x0 + cw,
            y0 + top + 3 * t,
            under,
        ));
    }
    if f.contains(CellFlags::DOTTED_UNDERLINE) {
        let mut x = 0;
        while x < cw {
            out.push(Instance::solid(
                x0 + x,
                y0 + pos,
                x0 + (x + t).min(cw),
                y0 + pos + t,
                under,
            ));
            x += 2 * t;
        }
    }
    if f.contains(CellFlags::DASHED_UNDERLINE) {
        let dash = (cw * 2).div_ceil(3).max(1);
        out.push(Instance::solid(
            x0,
            y0 + pos,
            x0 + dash,
            y0 + pos + t,
            under,
        ));
    }
    if f.contains(CellFlags::UNDERCURL) {
        // Triangle wave, one period per cell, amplitude ~t, kept inside the cell.
        let amp = t.max(1);
        let top = pos.min(ch.saturating_sub(t + amp * 2));
        let half = (cw as f32 / 2.0).max(1.0);
        let mut run_start = 0;
        let mut run_y = u32::MAX;
        for x in 0..=cw {
            let y = if x == cw {
                u32::MAX
            } else {
                let phase = x as f32 + 0.5;
                let tri = 1.0 - ((phase % (2.0 * half)) - half).abs() / half; // 0..1..0
                top + ((1.0 - tri) * (2 * amp) as f32).round() as u32
            };
            if y != run_y {
                if run_y != u32::MAX {
                    out.push(Instance::solid(
                        x0 + run_start,
                        y0 + run_y,
                        x0 + x,
                        y0 + run_y + t,
                        under,
                    ));
                }
                run_start = x;
                run_y = y;
            }
        }
    }
    if f.contains(CellFlags::STRIKETHROUGH) {
        let p = m.strikeout_position;
        out.push(Instance::solid(x0, y0 + p, x0 + cw, y0 + p + t, strike));
    }
}
