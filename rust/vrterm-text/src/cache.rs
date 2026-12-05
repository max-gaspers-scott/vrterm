//! Glyph cache: rasterizes (or procedurally draws) glyphs on demand into the atlas.

use std::collections::HashMap;
use std::fmt;

use swash::scale::{Render, ScaleContext, Source};
use swash::zeno::{Format, Vector};

use crate::atlas::{Atlas, AtlasRect};
use crate::font::{Font, FontSet};
use crate::metrics::CellMetrics;
use crate::procedural;

/// Rasterization knobs for font glyphs (procedural glyphs ignore these).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterOptions {
    /// Use the font's hinting instructions (vertical snapping of x-height, baseline and
    /// horizontal stems). Strongly recommended at small sizes. Default `true`.
    pub hinting: bool,
    /// Stem darkening for every text glyph: vertical stems are widened by this many pixels
    /// (half on each side). Done in raster space on the hinted bitmap, horizontally only,
    /// so baseline/x-height snapping is preserved and it works for any font (swash's
    /// outline embolden depends on contour winding and erases glyphs such as JetBrains
    /// Mono's `i`). Thin strokes at 5–7 px wide cells become noticeably more solid with
    /// 0.3–0.6. Default `0.0`.
    pub embolden: f32,
    /// Additional emboldening used for bold text when the font set has no bold face.
    /// Default `0.8`.
    pub synthetic_bold: f32,
    /// Coverage gamma: `out = coverage^(1/gamma)`. Values > 1 lift partially covered
    /// pixels, making thin anti-aliased strokes darker/more contrasty. Default `1.0`.
    pub coverage_gamma: f32,
}

impl Default for RasterOptions {
    fn default() -> Self {
        RasterOptions {
            hinting: true,
            embolden: 0.0,
            synthetic_bold: 0.8,
            coverage_gamma: 1.0,
        }
    }
}

/// Configuration for a [`GlyphCache`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphCacheConfig {
    /// Target cell height in pixels (of the terminal texture).
    pub cell_height: u32,
    /// Multiplier for the font's natural line height (see [`CellMetrics::with_line_height`]).
    pub line_height: f32,
    pub raster: RasterOptions,
    /// Light line thickness for box drawing; `None` = [`procedural::default_line_thickness`].
    pub line_thickness: Option<u32>,
    /// Atlas width (fixed) and initial / maximum height, in pixels.
    pub atlas_width: u32,
    pub atlas_height: u32,
    pub atlas_max_height: u32,
}

impl GlyphCacheConfig {
    pub fn new(cell_height: u32) -> Self {
        GlyphCacheConfig {
            cell_height,
            ..Default::default()
        }
    }
}

impl Default for GlyphCacheConfig {
    fn default() -> Self {
        GlyphCacheConfig {
            cell_height: 16,
            line_height: 1.0,
            raster: RasterOptions::default(),
            line_thickness: None,
            atlas_width: 1024,
            atlas_height: 256,
            atlas_max_height: 4096,
        }
    }
}

/// Style part of a glyph key. Italic is accepted but currently ignored (rendered upright).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct GlyphStyle {
    pub bold: bool,
    pub italic: bool,
}

impl GlyphStyle {
    pub const REGULAR: GlyphStyle = GlyphStyle {
        bold: false,
        italic: false,
    };
    pub const BOLD: GlyphStyle = GlyphStyle {
        bold: true,
        italic: false,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct GlyphKey {
    ch: char,
    bold: bool,
}

/// What a cached glyph is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphKind {
    /// Nothing to draw (space, control chars, Private Use Area icons, empty outlines).
    Blank,
    /// Rasterized from the font.
    Text,
    /// Drawn procedurally; covers exactly the whole cell (`left == top == 0`, rect = cell size).
    Procedural,
    /// The font lacks this character; a small dim box is drawn instead.
    Placeholder,
}

/// A glyph placed in the atlas.
///
/// To draw it in a cell whose top-left pixel is `(cx, cy)`, copy/blend the atlas texels of
/// `rect` to `(cx + left, cy + top)`; coverage is in the atlas' single channel. Text glyphs
/// can extend outside the cell (e.g. `g`'s descender with a tight `line_height`, or wide
/// glyphs), so clip to the cell or the row if needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph {
    pub rect: AtlasRect,
    /// Offset of the bitmap's left edge from the cell's left edge (pixels, may be negative).
    pub left: i32,
    /// Offset of the bitmap's top edge from the cell's top edge (pixels, may be negative).
    pub top: i32,
    pub kind: GlyphKind,
}

impl Glyph {
    const BLANK: Glyph = Glyph {
        rect: AtlasRect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        },
        left: 0,
        top: 0,
        kind: GlyphKind::Blank,
    };

    /// True if nothing needs to be drawn.
    pub fn is_blank(&self) -> bool {
        self.rect.is_empty()
    }
}

/// Horizontal raster-space emboldening: each pass composites copies of the bitmap shifted
/// one pixel left and right (weighted by the remaining strength) over itself, growing the
/// bitmap by one column on each side. Returns `(data, new_width, columns_added_left)`.
fn darken(mut data: Vec<u8>, mut w: u32, h: u32, strength: f32) -> (Vec<u8>, u32, i32) {
    let mut per_side = (strength / 2.0).max(0.0);
    let mut added = 0;
    while per_side > 1e-3 {
        let k = per_side.min(1.0);
        per_side -= k;
        let nw = w + 2;
        let mut out = vec![0u8; (nw * h) as usize];
        let at = |x: i64, y: u32| -> f32 {
            if x < 0 || x >= w as i64 {
                0.0
            } else {
                data[(y * w) as usize + x as usize] as f32 / 255.0
            }
        };
        for y in 0..h {
            for nx in 0..nw {
                let x = nx as i64 - 1; // source column
                let c = at(x, y);
                let n = at(x - 1, y).max(at(x + 1, y)) * k;
                let v = c + n - c * n; // "over" compositing
                out[(y * nw + nx) as usize] = (v * 255.0).round() as u8;
            }
        }
        data = out;
        w = nw;
        added += 1;
    }
    (data, w, added)
}

/// Private Use Area: Nerd Font icons etc. These render as blank cells, never tofu.
pub fn is_private_use(ch: char) -> bool {
    matches!(ch as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
}

/// Rasterizes glyphs on demand into a shared R8 [`Atlas`].
///
/// Typical renderer loop:
/// 1. For each dirty cell call [`GlyphCache::glyph`].
/// 2. If [`Atlas::generation`] changed during step 1 (the atlas overflowed and was
///    cleared) discard glyphs fetched before the change and redo the frame.
/// 3. If [`Atlas::height`] changed, recreate the GPU texture.
/// 4. Upload [`Atlas::take_dirty`] (a sub-rect; row pitch is [`Atlas::width`]).
pub struct GlyphCache {
    fonts: FontSet,
    config: GlyphCacheConfig,
    metrics: CellMetrics,
    line_thickness: u32,
    atlas: Atlas,
    map: HashMap<GlyphKey, Glyph>,
    scale: ScaleContext,
}

impl fmt::Debug for GlyphCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GlyphCache")
            .field("config", &self.config)
            .field("metrics", &self.metrics)
            .field("glyphs", &self.map.len())
            .field("atlas", &self.atlas)
            .finish()
    }
}

impl GlyphCache {
    fn derive(fonts: &FontSet, config: &GlyphCacheConfig) -> (CellMetrics, u32) {
        let metrics = CellMetrics::with_line_height(&fonts.regular, config.cell_height, config.line_height);
        let line_thickness = config
            .line_thickness
            .unwrap_or_else(|| procedural::default_line_thickness(metrics.cell_width, metrics.cell_height))
            .max(1);
        (metrics, line_thickness)
    }

    pub fn new(fonts: FontSet, config: GlyphCacheConfig) -> Self {
        let (metrics, line_thickness) = Self::derive(&fonts, &config);
        GlyphCache {
            atlas: Atlas::new(config.atlas_width, config.atlas_height, config.atlas_max_height),
            fonts,
            config,
            metrics,
            line_thickness,
            map: HashMap::new(),
            scale: ScaleContext::new(),
        }
    }

    pub fn metrics(&self) -> &CellMetrics {
        &self.metrics
    }

    pub fn config(&self) -> &GlyphCacheConfig {
        &self.config
    }

    pub fn fonts(&self) -> &FontSet {
        &self.fonts
    }

    /// Light box-drawing line thickness in pixels.
    pub fn line_thickness(&self) -> u32 {
        self.line_thickness
    }

    pub fn atlas(&self) -> &Atlas {
        &self.atlas
    }

    pub fn atlas_mut(&mut self) -> &mut Atlas {
        &mut self.atlas
    }

    /// Number of cached glyphs.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Changes size / options. Clears the cache and the atlas (bumping
    /// [`Atlas::generation`]); the atlas keeps its texture size unless `atlas_width` changed.
    pub fn reconfigure(&mut self, config: GlyphCacheConfig) {
        let (metrics, line_thickness) = Self::derive(&self.fonts, &config);
        self.config = config;
        self.metrics = metrics;
        self.line_thickness = line_thickness;
        self.map.clear();
        if self.atlas.width() != config.atlas_width {
            let generation = self.atlas.generation();
            self.atlas = Atlas::new(config.atlas_width, config.atlas_height, config.atlas_max_height);
            self.atlas.set_generation(generation);
        }
        self.atlas.clear();
    }

    /// Replaces the fonts (e.g. a user-imported font) and clears the cache.
    pub fn set_fonts(&mut self, fonts: FontSet) {
        self.fonts = fonts;
        self.reconfigure(self.config);
    }

    /// Rasterizes the printable ASCII range up front for both regular and bold.
    pub fn preload_ascii(&mut self) {
        for style in [GlyphStyle::REGULAR, GlyphStyle::BOLD] {
            for c in ' '..='~' {
                self.glyph(c, style);
            }
        }
    }

    /// Returns the glyph for `ch`, rasterizing it into the atlas on first use.
    /// If the atlas is full it is cleared (see [`Atlas::generation`]) and the glyph is
    /// inserted into the empty atlas.
    pub fn glyph(&mut self, ch: char, style: GlyphStyle) -> Glyph {
        let key = GlyphKey { ch, bold: style.bold };
        if let Some(g) = self.map.get(&key) {
            return *g;
        }
        let (bitmap, w, h, left, top, kind) = match self.rasterize(ch, style.bold) {
            Some(r) => r,
            None => {
                self.map.insert(key, Glyph::BLANK);
                return Glyph::BLANK;
            }
        };
        let rect = match self.atlas.insert(w, h, &bitmap) {
            Ok(r) => r,
            Err(_) => {
                self.map.clear();
                self.atlas.clear();
                // A single glyph wider than the atlas cannot be stored at all.
                self.atlas.insert(w, h, &bitmap).unwrap_or_default()
            }
        };
        let g = if rect.is_empty() {
            Glyph::BLANK
        } else {
            Glyph { rect, left, top, kind }
        };
        self.map.insert(key, g);
        g
    }

    /// Produces `(bitmap, width, height, left, top, kind)` or `None` for blank.
    #[allow(clippy::type_complexity)]
    fn rasterize(&mut self, ch: char, bold: bool) -> Option<(Vec<u8>, u32, u32, i32, i32, GlyphKind)> {
        let m = self.metrics;
        let (cw, chh) = (m.cell_width, m.cell_height);
        if let Some(b) = procedural::render(ch, cw, chh, self.line_thickness) {
            return Some((b, cw, chh, 0, 0, GlyphKind::Procedural));
        }
        if ch.is_whitespace() || ch.is_control() || is_private_use(ch) {
            return None;
        }
        // Pick the face; fall back to regular when the bold face lacks the char.
        let (font, synth): (&Font, bool) = match (&self.fonts.bold, bold) {
            (Some(b), true) if b.has_char(ch) => (b, false),
            (_, true) => (&self.fonts.regular, true),
            _ => (&self.fonts.regular, false),
        };
        let Some(gid) = font.glyph_id(ch) else {
            return Some(self.placeholder());
        };
        let fr = font.as_ref();
        let opts = self.config.raster;
        let advance = fr.glyph_metrics(&[]).scale(m.font_size).advance_width(gid);
        let pen = if advance > 0.0 {
            (cw as f32 - advance) / 2.0
        } else {
            m.pen_x
        };
        let ix = pen.floor();
        let mut scaler = self.scale.builder(fr).size(m.font_size).hint(opts.hinting).build();
        let embolden = opts.embolden + if synth { opts.synthetic_bold } else { 0.0 };
        let img = Render::new(&[Source::Outline])
            .format(Format::Alpha)
            .offset(Vector::new(pen - ix, 0.0))
            .render(&mut scaler, gid)?;
        let p = img.placement;
        if p.width == 0 || p.height == 0 {
            return None;
        }
        let (mut data, width, ox) = darken(img.data, p.width, p.height, embolden);
        if (opts.coverage_gamma - 1.0).abs() > 1e-3 && opts.coverage_gamma > 0.0 {
            let inv = 1.0 / opts.coverage_gamma;
            let lut: Vec<u8> = (0..=255u32)
                .map(|v| ((v as f32 / 255.0).powf(inv) * 255.0).round() as u8)
                .collect();
            for v in &mut data {
                *v = lut[*v as usize];
            }
        }
        let left = p.left + ix as i32 - ox;
        let top = m.baseline as i32 - p.top;
        Some((data, width, p.height, left, top, GlyphKind::Text))
    }

    /// A small, dim, hollow box spanning the x-height region: visibly "something is here"
    /// without the visual noise of full-height tofu.
    fn placeholder(&self) -> (Vec<u8>, u32, u32, i32, i32, GlyphKind) {
        let m = self.metrics;
        let w = m.cell_width;
        let bw = (w * 3 / 5).max(2).min(w);
        let bh = (m.baseline * 3 / 5).max(2).min(m.baseline);
        let x0 = (w - bw) / 2;
        let y0 = m.baseline - bh;
        let mut b = vec![0u8; (bw * bh) as usize];
        const V: u8 = 140;
        for y in 0..bh {
            for x in 0..bw {
                if x == 0 || y == 0 || x == bw - 1 || y == bh - 1 {
                    b[(y * bw + x) as usize] = V;
                }
            }
        }
        (b, bw, bh, x0 as i32, y0 as i32, GlyphKind::Placeholder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache(h: u32) -> GlyphCache {
        GlyphCache::new(FontSet::jetbrains_mono(), GlyphCacheConfig::new(h))
    }

    #[test]
    fn private_use_is_blank() {
        let mut c = cache(14);
        for ch in [
            '\u{E000}',
            '\u{E0A0}',
            '\u{F015}',
            '\u{F8FF}',
            '\u{F0000}',
            '\u{F0001}',
            '\u{10FFFD}',
        ] {
            let g = c.glyph(ch, GlyphStyle::REGULAR);
            assert!(g.is_blank(), "{:X}", ch as u32);
            assert_eq!(g.kind, GlyphKind::Blank);
        }
        // Powerline separators inside the PUA are procedural, not blank.
        let g = c.glyph('\u{E0B0}', GlyphStyle::REGULAR);
        assert_eq!(g.kind, GlyphKind::Procedural);
        assert!(c.atlas().dirty().is_some());
    }

    #[test]
    fn missing_glyph_is_placeholder() {
        let mut c = cache(14);
        // CJK is not in JetBrains Mono.
        let g = c.glyph('漢', GlyphStyle::REGULAR);
        assert_eq!(g.kind, GlyphKind::Placeholder);
        assert!(!g.is_blank());
        let m = *c.metrics();
        assert!(g.left >= 0 && g.left as u32 + g.rect.width <= m.cell_width);
        assert!(g.top >= 0 && g.top as u32 + g.rect.height <= m.baseline);
    }

    #[test]
    fn text_glyphs_sit_on_baseline() {
        let mut c = cache(16);
        let m = *c.metrics();
        for ch in ['H', 'x', 'M', '0'] {
            let g = c.glyph(ch, GlyphStyle::REGULAR);
            assert_eq!(g.kind, GlyphKind::Text);
            // Bottom of a flat-bottomed glyph is on (or within AA of) the baseline.
            let bottom = g.top + g.rect.height as i32;
            assert!(
                (bottom - m.baseline as i32).abs() <= 1,
                "{ch}: bottom {bottom} baseline {}",
                m.baseline
            );
            assert!(g.left >= -1 && g.left + g.rect.width as i32 <= m.cell_width as i32 + 1);
        }
        let g = c.glyph(' ', GlyphStyle::REGULAR);
        assert!(g.is_blank());
    }

    #[test]
    fn caching_and_bold() {
        let mut c = cache(16);
        let a = c.glyph('a', GlyphStyle::REGULAR);
        c.atlas_mut().take_dirty();
        let a2 = c.glyph(
            'a',
            GlyphStyle {
                bold: false,
                italic: true,
            },
        );
        assert_eq!(a, a2);
        assert_eq!(c.atlas().dirty(), None, "cache hit must not dirty the atlas");
        let b = c.glyph('a', GlyphStyle::BOLD);
        assert_ne!(a.rect, b.rect);
        let sum = |g: Glyph, c: &GlyphCache| c.atlas().copy_rect(g.rect).iter().map(|&v| v as u32).sum::<u32>();
        assert!(sum(b, &c) > sum(a, &c), "bold should have more ink");
    }

    #[test]
    fn synthetic_bold_without_bold_face() {
        let mut fs = FontSet::jetbrains_mono();
        fs.bold = None;
        let mut c = GlyphCache::new(fs, GlyphCacheConfig::new(16));
        let a = c.glyph('l', GlyphStyle::REGULAR);
        let b = c.glyph('l', GlyphStyle::BOLD);
        let sum = |g: Glyph, c: &GlyphCache| c.atlas().copy_rect(g.rect).iter().map(|&v| v as u32).sum::<u32>();
        assert!(sum(b, &c) > sum(a, &c));
    }

    #[test]
    fn runtime_font_loading() {
        let bytes: Vec<u8> = crate::font::JETBRAINS_MONO_REGULAR.to_vec();
        let fs = FontSet::from_bytes(bytes, None).unwrap();
        let mut c = GlyphCache::new(fs, GlyphCacheConfig::new(12));
        assert_eq!(c.glyph('A', GlyphStyle::REGULAR).kind, GlyphKind::Text);
        assert!(FontSet::from_bytes(vec![0u8; 100], None).is_err());
    }

    #[test]
    fn atlas_overflow_clears_and_continues() {
        let cfg = GlyphCacheConfig {
            atlas_width: 64,
            atlas_height: 32,
            atlas_max_height: 32,
            ..GlyphCacheConfig::new(16)
        };
        let mut c = GlyphCache::new(FontSet::jetbrains_mono(), cfg);
        for ch in '!'..='~' {
            let g = c.glyph(ch, GlyphStyle::REGULAR);
            assert!(!g.is_blank());
        }
        assert!(c.atlas().generation() > 0);
        assert!(c.len() < 94);
    }

    #[test]
    fn reconfigure_changes_metrics_and_bumps_generation() {
        let mut c = cache(12);
        c.glyph('a', GlyphStyle::REGULAR);
        let g0 = c.atlas().generation();
        c.reconfigure(GlyphCacheConfig::new(20));
        assert_eq!(c.metrics().cell_height, 20);
        assert!(c.atlas().generation() > g0);
        assert!(c.is_empty());
    }
}
