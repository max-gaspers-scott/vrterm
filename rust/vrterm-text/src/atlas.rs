//! Single-channel (R8) glyph atlas with a shelf packer and dirty-region tracking.

use std::fmt;

/// A rectangle in atlas pixel coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AtlasRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl AtlasRect {
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    fn union(self, o: AtlasRect) -> AtlasRect {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return self;
        }
        let x0 = self.x.min(o.x);
        let y0 = self.y.min(o.y);
        let x1 = (self.x + self.width).max(o.x + o.width);
        let y1 = (self.y + self.height).max(o.y + o.height);
        AtlasRect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        }
    }

    /// Whether the two rectangles overlap.
    pub fn intersects(&self, o: &AtlasRect) -> bool {
        self.x < o.x + o.width && o.x < self.x + self.width && self.y < o.y + o.height && o.y < self.y + self.height
    }
}

/// The atlas has reached its maximum size and cannot fit the requested rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasFull;

impl fmt::Display for AtlasFull {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("glyph atlas is full")
    }
}

impl std::error::Error for AtlasFull {}

#[derive(Clone, Copy, Debug)]
struct Shelf {
    y: u32,
    height: u32,
    x: u32,
}

/// Gap left between packed rectangles so linear sampling never bleeds between glyphs.
const PADDING: u32 = 1;

/// An R8 (one byte per pixel, row-major, row pitch = `width`) texture atlas.
///
/// Packing uses shelves (rows): every glyph of a given font/cell size has a similar
/// height, so shelves waste very little space. When the atlas runs out of rows it
/// doubles its height (keeping existing content at the same coordinates) up to
/// `max_height`; after that [`Atlas::insert`] returns [`AtlasFull`].
pub struct Atlas {
    width: u32,
    height: u32,
    max_height: u32,
    pixels: Vec<u8>,
    shelves: Vec<Shelf>,
    next_y: u32,
    dirty: Option<AtlasRect>,
    generation: u64,
}

impl fmt::Debug for Atlas {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Atlas")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("max_height", &self.max_height)
            .field("shelves", &self.shelves.len())
            .field("dirty", &self.dirty)
            .field("generation", &self.generation)
            .finish()
    }
}

impl Atlas {
    /// Creates an empty (all zero) atlas. `max_height` is clamped to at least `height`.
    pub fn new(width: u32, height: u32, max_height: u32) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        Atlas {
            width,
            height,
            max_height: max_height.max(height),
            pixels: vec![0; (width * height) as usize],
            shelves: Vec::new(),
            next_y: 0,
            dirty: None,
            generation: 0,
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    /// Current height. If this changes, the GPU texture must be recreated and fully re-uploaded
    /// (the dirty rect then covers the whole atlas).
    pub fn height(&self) -> u32 {
        self.height
    }

    /// All pixels, row-major with a row pitch of [`Atlas::width`] bytes.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Incremented by [`Atlas::clear`]; any rects handed out before are invalid afterwards.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn set_generation(&mut self, generation: u64) {
        self.generation = generation;
    }

    /// Fraction of rows in use (0..=1), useful for diagnostics.
    pub fn usage(&self) -> f32 {
        self.next_y as f32 / self.max_height as f32
    }

    /// Returns (and resets) the bounding rectangle of all pixels modified since the last call.
    pub fn take_dirty(&mut self) -> Option<AtlasRect> {
        self.dirty.take()
    }

    /// Peeks at the pending dirty rectangle without resetting it.
    pub fn dirty(&self) -> Option<AtlasRect> {
        self.dirty
    }

    /// Copies a rectangle into a tightly packed buffer (row pitch = `rect.width`).
    /// Not needed with Vulkan if you set `bufferRowLength = atlas.width()`.
    pub fn copy_rect(&self, rect: AtlasRect) -> Vec<u8> {
        let mut out = Vec::with_capacity((rect.width * rect.height) as usize);
        for y in rect.y..rect.y + rect.height {
            let start = (y * self.width + rect.x) as usize;
            out.extend_from_slice(&self.pixels[start..start + rect.width as usize]);
        }
        out
    }

    /// Removes everything, keeps the current size, marks the whole atlas dirty and bumps
    /// [`Atlas::generation`].
    pub fn clear(&mut self) {
        self.pixels.fill(0);
        self.shelves.clear();
        self.next_y = 0;
        self.generation += 1;
        self.mark_dirty(AtlasRect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        });
    }

    fn mark_dirty(&mut self, r: AtlasRect) {
        if r.is_empty() {
            return;
        }
        self.dirty = Some(match self.dirty {
            Some(d) => d.union(r),
            None => r,
        });
    }

    fn grow(&mut self, needed_bottom: u32) -> bool {
        let mut new_h = self.height;
        while new_h < needed_bottom {
            if new_h >= self.max_height {
                return false;
            }
            new_h = (new_h * 2).min(self.max_height);
        }
        self.pixels.resize((self.width * new_h) as usize, 0);
        self.height = new_h;
        self.mark_dirty(AtlasRect {
            x: 0,
            y: 0,
            width: self.width,
            height: new_h,
        });
        true
    }

    /// Reserves a `width`×`height` rectangle. Zero-sized requests succeed without using space.
    pub fn allocate(&mut self, width: u32, height: u32) -> Result<AtlasRect, AtlasFull> {
        if width == 0 || height == 0 {
            return Ok(AtlasRect::default());
        }
        if width > self.width {
            return Err(AtlasFull);
        }
        // Best fit among shelves that are tall enough but not wastefully tall.
        let mut best: Option<(usize, u32)> = None;
        for (i, s) in self.shelves.iter().enumerate() {
            if s.height >= height && s.height <= height + height / 2 + 2 && s.x + width <= self.width {
                let waste = s.height - height;
                if best.is_none_or(|(_, w)| waste < w) {
                    best = Some((i, waste));
                }
            }
        }
        let shelf = match best {
            Some((i, _)) => i,
            None => {
                let y = self.next_y;
                if y + height > self.height && !self.grow(y + height) {
                    return Err(AtlasFull);
                }
                self.shelves.push(Shelf { y, height, x: 0 });
                self.next_y = y + height + PADDING;
                self.shelves.len() - 1
            }
        };
        let s = &mut self.shelves[shelf];
        let rect = AtlasRect {
            x: s.x,
            y: s.y,
            width,
            height,
        };
        s.x += width + PADDING;
        Ok(rect)
    }

    /// Writes `data` (tightly packed, `rect.width * rect.height` bytes) into `rect`.
    pub fn write(&mut self, rect: AtlasRect, data: &[u8]) {
        assert_eq!(
            data.len(),
            (rect.width * rect.height) as usize,
            "atlas write size mismatch"
        );
        assert!(rect.x + rect.width <= self.width && rect.y + rect.height <= self.height);
        for row in 0..rect.height {
            let dst = ((rect.y + row) * self.width + rect.x) as usize;
            let src = (row * rect.width) as usize;
            self.pixels[dst..dst + rect.width as usize].copy_from_slice(&data[src..src + rect.width as usize]);
        }
        self.mark_dirty(rect);
    }

    /// Allocates space for a bitmap and copies it in.
    pub fn insert(&mut self, width: u32, height: u32, data: &[u8]) -> Result<AtlasRect, AtlasFull> {
        let rect = self.allocate(width, height)?;
        if !rect.is_empty() {
            self.write(rect, data);
        }
        Ok(rect)
    }

    #[cfg(test)]
    pub(crate) fn overlaps_any(rects: &[AtlasRect]) -> bool {
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                if a.intersects(b) {
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_without_overlap_and_within_bounds() {
        let mut a = Atlas::new(64, 32, 1024);
        let mut rects = Vec::new();
        for i in 0..200u32 {
            let w = 3 + i % 7;
            let h = 8 + i % 5;
            let data = vec![(i % 255) as u8 + 1; (w * h) as usize];
            let r = a.insert(w, h, &data).unwrap();
            assert_eq!((r.width, r.height), (w, h));
            assert!(r.x + r.width <= a.width() && r.y + r.height <= a.height());
            rects.push((r, (i % 255) as u8 + 1));
        }
        let only: Vec<_> = rects.iter().map(|(r, _)| *r).collect();
        assert!(!Atlas::overlaps_any(&only));
        // Content survived all the growing.
        for (r, v) in rects {
            assert!(a.copy_rect(r).iter().all(|&p| p == v));
        }
        assert!(a.height() > 32);
    }

    #[test]
    fn dirty_tracking_unions_and_resets() {
        let mut a = Atlas::new(64, 64, 64);
        assert_eq!(a.take_dirty(), None);
        let r1 = a.insert(4, 4, &[1; 16]).unwrap();
        let r2 = a.insert(5, 4, &[2; 20]).unwrap();
        let d = a.take_dirty().unwrap();
        assert_eq!(d, r1.union(r2));
        assert_eq!(a.take_dirty(), None);
        // Zero-sized inserts don't dirty anything.
        a.insert(0, 0, &[]).unwrap();
        assert_eq!(a.take_dirty(), None);
    }

    #[test]
    fn growth_dirties_everything_and_full_is_reported() {
        let mut a = Atlas::new(16, 8, 16);
        a.insert(16, 8, &[1; 128]).unwrap();
        a.take_dirty();
        a.insert(16, 7, &[1; 112]).unwrap();
        assert_eq!(a.height(), 16);
        assert_eq!(
            a.take_dirty(),
            Some(AtlasRect {
                x: 0,
                y: 0,
                width: 16,
                height: 16
            })
        );
        assert_eq!(a.insert(16, 8, &[1; 128]), Err(AtlasFull));
        a.clear();
        assert_eq!(a.generation(), 1);
        assert!(a.pixels().iter().all(|&p| p == 0));
        assert!(a.insert(16, 8, &[1; 128]).is_ok());
    }

    #[test]
    fn padding_between_neighbours() {
        let mut a = Atlas::new(32, 32, 32);
        let r1 = a.allocate(4, 4).unwrap();
        let r2 = a.allocate(4, 4).unwrap();
        assert_eq!(r2.x, r1.x + 4 + PADDING);
        assert_eq!(r1.y, r2.y);
    }
}
