//! RGB colors, the 256-color palette and the default theme.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor};

/// An 8-bit-per-channel sRGB color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    /// Construct from components.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Construct from `0xRRGGBB`.
    pub const fn hex(v: u32) -> Self {
        Self::new((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    /// Color scaled to 2/3 brightness (used for SGR 2 "dim/faint").
    pub const fn dim(self) -> Self {
        const fn f(c: u8) -> u8 {
            ((c as u16 * 2) / 3) as u8
        }
        Self::new(f(self.r), f(self.g), f(self.b))
    }
}

impl From<alacritty_terminal::vte::ansi::Rgb> for Rgb {
    fn from(c: alacritty_terminal::vte::ansi::Rgb) -> Self {
        Self::new(c.r, c.g, c.b)
    }
}

impl From<Rgb> for alacritty_terminal::vte::ansi::Rgb {
    fn from(c: Rgb) -> Self {
        Self {
            r: c.r,
            g: c.g,
            b: c.b,
        }
    }
}

/// Terminal color theme: default fg/bg/cursor and the 16 ANSI colors.
///
/// Colors 16..=255 are always the standard xterm 6x6x6 cube and grayscale ramp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    /// ANSI colors 0..=15 (normal 0..=7, bright 8..=15).
    pub ansi: [Rgb; 16],
    /// Render bold text in palette colors 0..=7 with the bright variant (classic xterm).
    pub bold_is_bright: bool,
}

impl Default for Theme {
    fn default() -> Self {
        Self::high_contrast()
    }
}

impl Theme {
    /// High-contrast theme tuned for low pixel density: pure white on pure black and
    /// saturated, bright ANSI colors that stay legible on black.
    pub fn high_contrast() -> Self {
        Self {
            foreground: Rgb::hex(0xffffff),
            background: Rgb::hex(0x000000),
            cursor: Rgb::hex(0xffcc00),
            ansi: [
                Rgb::hex(0x000000),
                Rgb::hex(0xff4545),
                Rgb::hex(0x3fe03f),
                Rgb::hex(0xf0e040),
                Rgb::hex(0x5c9cff),
                Rgb::hex(0xe060ff),
                Rgb::hex(0x40e0e0),
                Rgb::hex(0xd0d0d0),
                Rgb::hex(0x808080),
                Rgb::hex(0xff8080),
                Rgb::hex(0x80ff80),
                Rgb::hex(0xffff80),
                Rgb::hex(0xa0c8ff),
                Rgb::hex(0xffa0ff),
                Rgb::hex(0x80ffff),
                Rgb::hex(0xffffff),
            ],
            bold_is_bright: false,
        }
    }

    /// The full 256-color palette for this theme.
    pub fn palette(&self) -> [Rgb; 256] {
        let mut p = [Rgb::default(); 256];
        p[..16].copy_from_slice(&self.ansi);
        for (i, slot) in p.iter_mut().enumerate().skip(16) {
            *slot = xterm_color(i as u8);
        }
        p
    }
}

/// Standard xterm color for indices 16..=255 (6x6x6 cube and grayscale ramp).
/// Indices below 16 are theme colors and return black here.
pub fn xterm_color(i: u8) -> Rgb {
    match i {
        16..=231 => {
            let i = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Rgb::new(level(i / 36), level((i / 6) % 6), level(i % 6))
        }
        232..=255 => {
            let v = 8 + (i - 232) * 10;
            Rgb::new(v, v, v)
        }
        _ => Rgb::default(),
    }
}

/// Resolves alacritty colors to RGB using theme, palette and OSC 4/10/11/12 overrides.
pub(crate) struct Resolver<'a> {
    pub theme: &'a Theme,
    pub palette: &'a [Rgb; 256],
    pub overrides: &'a Colors,
}

impl Resolver<'_> {
    /// Resolve a color-table index (0..=255 palette, 256 fg, 257 bg, 258 cursor, ...).
    pub fn index(&self, idx: usize) -> Rgb {
        if let Some(c) = self.overrides[idx] {
            return c.into();
        }
        match idx {
            0..=255 => self.palette[idx],
            256 => self.theme.foreground,
            257 => self.theme.background,
            258 => self.theme.cursor,
            // Dim ANSI colors 259..=266 map to dimmed 0..=7.
            259..=266 => self.index(idx - 259).dim(),
            // BrightForeground.
            267 => self.theme.foreground,
            // DimForeground.
            268 => self.index(256).dim(),
            _ => self.theme.foreground,
        }
    }

    pub fn named(&self, n: NamedColor) -> Rgb {
        self.index(n as usize)
    }

    pub fn color(&self, c: Color) -> Rgb {
        match c {
            Color::Spec(rgb) => rgb.into(),
            Color::Indexed(i) => self.index(i as usize),
            Color::Named(n) => self.named(n),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_and_grays() {
        assert_eq!(xterm_color(16), Rgb::new(0, 0, 0));
        assert_eq!(xterm_color(196), Rgb::new(255, 0, 0));
        assert_eq!(xterm_color(21), Rgb::new(0, 0, 255));
        assert_eq!(xterm_color(67), Rgb::new(95, 135, 175));
        assert_eq!(xterm_color(231), Rgb::new(255, 255, 255));
        assert_eq!(xterm_color(232), Rgb::new(8, 8, 8));
        assert_eq!(xterm_color(255), Rgb::new(238, 238, 238));
    }

    #[test]
    fn palette_uses_theme_for_ansi() {
        let t = Theme::high_contrast();
        let p = t.palette();
        assert_eq!(p[1], t.ansi[1]);
        assert_eq!(p[15], t.ansi[15]);
        assert_eq!(p[16], xterm_color(16));
    }

    #[test]
    fn dim_scales() {
        assert_eq!(Rgb::new(255, 30, 0).dim(), Rgb::new(170, 20, 0));
    }
}
