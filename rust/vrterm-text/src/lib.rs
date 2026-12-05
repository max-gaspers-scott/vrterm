//! CPU-side text rasterization for vrterm.
//!
//! * [`FontSet`] / [`Font`]: the bundled JetBrains Mono (Regular + Bold, OFL) or fonts loaded
//!   from bytes at runtime.
//! * [`CellMetrics`]: integer, pixel-snapped cell size, baseline, underline and strikeout
//!   for a target cell height.
//! * [`GlyphCache`]: rasterizes glyphs on demand (swash, hinted grayscale, optional stem
//!   darkening) into an R8 [`Atlas`] with dirty-region tracking.
//! * [`procedural`]: box drawing, block elements, braille and powerline glyphs drawn at
//!   exact cell size so neighbouring cells join seamlessly.
//!
//! Nothing here depends on Vulkan or Android; the renderer uploads [`Atlas::pixels`].

pub mod atlas;
pub mod cache;
pub mod font;
pub mod metrics;
pub mod procedural;

pub use atlas::{Atlas, AtlasFull, AtlasRect};
pub use cache::{Glyph, GlyphCache, GlyphCacheConfig, GlyphKind, GlyphStyle, RasterOptions, is_private_use};
pub use font::{Font, FontError, FontSet};
pub use metrics::CellMetrics;
