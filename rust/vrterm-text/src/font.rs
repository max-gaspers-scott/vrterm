//! Font loading: the bundled JetBrains Mono faces and runtime-loaded fonts.

use std::fmt;
use std::sync::Arc;

use swash::{CacheKey, FontRef};

/// JetBrains Mono Regular (v2.304, SIL Open Font License 1.1, see `fonts/OFL.txt`).
pub static JETBRAINS_MONO_REGULAR: &[u8] = include_bytes!("../fonts/JetBrainsMono-Regular.ttf");
/// JetBrains Mono Bold (v2.304, SIL Open Font License 1.1, see `fonts/OFL.txt`).
pub static JETBRAINS_MONO_BOLD: &[u8] = include_bytes!("../fonts/JetBrainsMono-Bold.ttf");
/// The OFL license text that must accompany redistributed copies of the bundled fonts.
pub static JETBRAINS_MONO_LICENSE: &str = include_str!("../fonts/OFL.txt");

/// Error returned when font bytes cannot be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontError {
    /// The data is not a TrueType/OpenType font (or collection), or the index is out of range.
    InvalidFont,
    /// The font has no `cmap` mapping for basic Latin, so it is unusable as a terminal font.
    NoLatinGlyphs,
}

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FontError::InvalidFont => f.write_str("data is not a valid TrueType/OpenType font"),
            FontError::NoLatinGlyphs => f.write_str("font has no glyphs for basic Latin"),
        }
    }
}

impl std::error::Error for FontError {}

#[derive(Clone)]
enum Bytes {
    Static(&'static [u8]),
    Shared(Arc<[u8]>),
}

impl Bytes {
    fn as_slice(&self) -> &[u8] {
        match self {
            Bytes::Static(s) => s,
            Bytes::Shared(s) => s,
        }
    }
}

/// One font face (owned or `'static` bytes) that can be handed to swash.
#[derive(Clone)]
pub struct Font {
    data: Bytes,
    offset: u32,
    key: CacheKey,
}

impl fmt::Debug for Font {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Font")
            .field("len", &self.data.as_slice().len())
            .field("offset", &self.offset)
            .finish()
    }
}

impl Font {
    fn new(data: Bytes, index: usize) -> Result<Self, FontError> {
        let r = FontRef::from_index(data.as_slice(), index).ok_or(FontError::InvalidFont)?;
        let (offset, key) = (r.offset, r.key);
        let font = Font { data, offset, key };
        if !font.has_char('M') || !font.has_char('0') {
            return Err(FontError::NoLatinGlyphs);
        }
        Ok(font)
    }

    /// Wraps `'static` font bytes (e.g. from `include_bytes!`) without copying.
    pub fn from_static(data: &'static [u8], index: usize) -> Result<Self, FontError> {
        Font::new(Bytes::Static(data), index)
    }

    /// Loads a font from bytes at runtime (e.g. a user-imported TTF/OTF/TTC).
    /// `index` selects the face inside a collection; use 0 for plain font files.
    pub fn from_bytes(data: impl Into<Arc<[u8]>>, index: usize) -> Result<Self, FontError> {
        Font::new(Bytes::Shared(data.into()), index)
    }

    /// Borrows this font as a swash [`FontRef`].
    pub fn as_ref(&self) -> FontRef<'_> {
        FontRef {
            data: self.data.as_slice(),
            offset: self.offset,
            key: self.key,
        }
    }

    /// Glyph id for `ch`, or `None` if the font does not cover it.
    pub fn glyph_id(&self, ch: char) -> Option<u16> {
        match self.as_ref().charmap().map(ch) {
            0 => None,
            id => Some(id),
        }
    }

    /// Whether the font has a glyph for `ch`.
    pub fn has_char(&self, ch: char) -> bool {
        self.glyph_id(ch).is_some()
    }
}

/// The faces used by the terminal: a regular face and an optional bold face.
/// If no bold face is given, bold is synthesized by emboldening the regular face.
#[derive(Clone, Debug)]
pub struct FontSet {
    pub regular: Font,
    pub bold: Option<Font>,
}

impl FontSet {
    /// The bundled JetBrains Mono Regular + Bold.
    pub fn jetbrains_mono() -> Self {
        FontSet {
            regular: Font::from_static(JETBRAINS_MONO_REGULAR, 0).expect("bundled regular font"),
            bold: Some(Font::from_static(JETBRAINS_MONO_BOLD, 0).expect("bundled bold font")),
        }
    }

    /// Builds a font set from runtime-loaded bytes.
    pub fn from_bytes(regular: impl Into<Arc<[u8]>>, bold: Option<Arc<[u8]>>) -> Result<Self, FontError> {
        Ok(FontSet {
            regular: Font::from_bytes(regular, 0)?,
            bold: bold.map(|b| Font::from_bytes(b, 0)).transpose()?,
        })
    }
}

impl Default for FontSet {
    fn default() -> Self {
        FontSet::jetbrains_mono()
    }
}
