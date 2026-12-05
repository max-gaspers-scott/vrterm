//! Integer, pixel-snapped cell metrics derived from a target cell height.

use crate::font::Font;

/// Pixel-snapped metrics of one terminal cell. All `u32` positions are measured in
/// whole pixels from the **top** edge of the cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellMetrics {
    /// Cell width in pixels (the monospace advance, rounded).
    pub cell_width: u32,
    /// Cell height in pixels (exactly the requested height).
    pub cell_height: u32,
    /// Baseline row: glyph pixels with `y < baseline` are above the baseline.
    pub baseline: u32,
    /// First row of the underline.
    pub underline_position: u32,
    /// Underline (and strikeout) thickness, at least 1.
    pub underline_thickness: u32,
    /// First row of the strikeout line.
    pub strikeout_position: u32,
    /// Font size (pixels per em) used for rasterization.
    pub font_size: f32,
    /// Unrounded advance width of the font at `font_size`.
    pub advance: f32,
    /// Horizontal pen position inside the cell, `(cell_width - advance) / 2`; glyphs are
    /// rasterized at this (possibly fractional) offset so they are centered in the cell.
    pub pen_x: f32,
}

impl CellMetrics {
    /// Metrics for `cell_height` using the font's natural line height (ascent + descent +
    /// line gap), i.e. the font is scaled so one line exactly fills the cell.
    pub fn new(font: &Font, cell_height: u32) -> Self {
        Self::with_line_height(font, cell_height, 1.0)
    }

    /// Like [`CellMetrics::new`], but `line_height` scales the font's natural line height:
    /// values below 1.0 make glyphs larger relative to the cell (tighter lines), values
    /// above 1.0 smaller. Tall glyphs may then extend past the cell; the renderer clips.
    pub fn with_line_height(font: &Font, cell_height: u32, line_height: f32) -> Self {
        let cell_height = cell_height.max(2);
        let fr = font.as_ref();
        let m = fr.metrics(&[]);
        let upem = m.units_per_em.max(1) as f32;
        let natural = (m.ascent + m.descent + m.leading).max(1.0) / upem; // in em
        let line_height = if line_height.is_finite() && line_height > 0.1 {
            line_height
        } else {
            1.0
        };
        let font_size = cell_height as f32 / (natural * line_height);
        let s = font_size / upem;

        let gid = font.glyph_id('0').or_else(|| font.glyph_id('M')).unwrap_or(0);
        let advance = fr.glyph_metrics(&[]).scale(font_size).advance_width(gid);
        let cell_width = (advance.round() as u32).max(1);
        let pen_x = (cell_width as f32 - advance) / 2.0;

        // Distribute any extra space (line gap / line_height) evenly above and below.
        let ascent = m.ascent * s;
        let descent = m.descent * s;
        let extra = cell_height as f32 - (ascent + descent);
        let baseline = (ascent + extra / 2.0).round().clamp(1.0, cell_height as f32 - 1.0) as u32;

        let underline_thickness = ((m.stroke_size * s).round() as u32).clamp(1, (cell_height / 6).max(1));
        // swash reports the underline offset as the (usually negative) distance from the
        // baseline to the top of the stroke.
        let below = (-m.underline_offset * s).round().max(1.0) as u32;
        let underline_position = (baseline + below).min(cell_height - underline_thickness);

        let strike_center = if m.strikeout_offset > 0.0 {
            m.strikeout_offset * s
        } else {
            m.x_height * s / 2.0
        };
        let strikeout_position = (baseline as f32 - strike_center - underline_thickness as f32 / 2.0)
            .round()
            .clamp(0.0, (cell_height - underline_thickness) as f32) as u32;

        CellMetrics {
            cell_width,
            cell_height,
            baseline,
            underline_position,
            underline_thickness,
            strikeout_position,
            font_size,
            advance,
            pen_x,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::FontSet;

    #[test]
    fn metrics_are_sane_for_many_sizes() {
        let fs = FontSet::jetbrains_mono();
        for h in 6..=48 {
            let m = CellMetrics::new(&fs.regular, h);
            assert_eq!(m.cell_height, h);
            assert!(m.cell_width >= 1 && m.cell_width < h, "{m:?}");
            assert!(m.baseline > 0 && m.baseline < h);
            assert!(m.underline_position >= m.baseline);
            assert!(m.underline_position + m.underline_thickness <= h);
            assert!(m.strikeout_position < m.baseline);
            assert!(m.pen_x.abs() <= 0.5 + 1e-4);
        }
    }

    #[test]
    fn line_height_scales_font() {
        let fs = FontSet::jetbrains_mono();
        let a = CellMetrics::new(&fs.regular, 14);
        let b = CellMetrics::with_line_height(&fs.regular, 14, 0.85);
        assert!(b.font_size > a.font_size);
        assert_eq!(b.cell_height, 14);
    }
}
