//! Procedurally generated glyphs, drawn directly at cell size and pixel-aligned.
//!
//! Every glyph here is a full-cell coverage bitmap (`width * height` bytes, row-major,
//! 0 = background, 255 = foreground). Because every cell of a grid has identical
//! geometry, a line that leaves one cell at a given row/column enters the neighbour
//! at exactly the same row/column, so tmux borders, btop frames and meters join
//! without gaps or double-thick seams.
//!
//! Covered ranges:
//! * Box drawing `U+2500..=U+257F` (all 128)
//! * Block elements `U+2580..=U+259F` (all 32)
//! * Braille patterns `U+2800..=U+28FF` (all 256)
//! * Powerline separators `U+E0B0..=U+E0B3`
//!
//! ## Shades (`░▒▓`)
//! Shades are drawn as **uniform coverage** (25 % / 50 % / 75 %), not as dither
//! patterns. At ~7 px cells a dither pattern has a period of 1–2 texels; the terminal
//! texture is then mip-mapped and resampled through the lens, which turns pixel-level
//! checkerboards into moiré or shimmering, whereas a flat tone stays flat, tiles
//! seamlessly across cells and reads exactly like the intended "lighter/darker"
//! level (that is what btop and similar tools use them for).
//!
//! ## Eighth blocks
//! Partial blocks (`▁▂▃▄▅▆▇`, `▏▎▍▌▋▊▉`, `▔▕`) are pixel-snapped with hard edges
//! (no fractional anti-aliased row) to keep them crisp; sizes are `round(n * k / 8)`,
//! at least one pixel, monotonic in `k`. The lower/upper and left/right halves are exact
//! complements so `▀`/`▄` half-block "pixel art" tiles without overlap.

/// Unicode block ranges handled here.
pub const BOX_DRAWING: std::ops::RangeInclusive<u32> = 0x2500..=0x257F;
pub const BLOCK_ELEMENTS: std::ops::RangeInclusive<u32> = 0x2580..=0x259F;
pub const BRAILLE: std::ops::RangeInclusive<u32> = 0x2800..=0x28FF;
pub const POWERLINE: std::ops::RangeInclusive<u32> = 0xE0B0..=0xE0B3;

/// Whether `ch` is generated procedurally instead of taken from the font.
pub fn is_procedural(ch: char) -> bool {
    let c = ch as u32;
    BOX_DRAWING.contains(&c) || BLOCK_ELEMENTS.contains(&c) || BRAILLE.contains(&c) || POWERLINE.contains(&c)
}

/// Default light line thickness for a cell: roughly the stem width of a regular-weight
/// monospace font at that size, never less than 1, and small enough that a double
/// line (3 × thickness) fits in the cell width.
pub fn default_line_thickness(cell_width: u32, cell_height: u32) -> u32 {
    let t = (cell_height as f32 * 0.07).round() as u32;
    t.clamp(1, (cell_width / 3).max(1))
}

/// Renders `ch` as a `width × height` coverage bitmap, or `None` if `ch` is not procedural.
/// `light` is the light line thickness in pixels (see [`default_line_thickness`]).
pub fn render(ch: char, width: u32, height: u32, light: u32) -> Option<Vec<u8>> {
    if !is_procedural(ch) || width == 0 || height == 0 {
        return None;
    }
    let mut c = Canvas::new(width, height);
    let cp = ch as u32;
    let g = Geom::new(width, height, light.max(1));
    if BOX_DRAWING.contains(&cp) {
        draw_box(&mut c, &g, cp);
    } else if BLOCK_ELEMENTS.contains(&cp) {
        draw_block(&mut c, cp);
    } else if BRAILLE.contains(&cp) {
        draw_braille(&mut c, (cp - 0x2800) as u8);
    } else {
        draw_powerline(&mut c, &g, cp);
    }
    Some(c.px)
}

// ---------------------------------------------------------------------------------------
// Canvas

struct Canvas {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

impl Canvas {
    fn new(w: u32, h: u32) -> Self {
        Canvas {
            w,
            h,
            px: vec![0; (w * h) as usize],
        }
    }

    /// Fills `[x0, x1) × [y0, y1)` (clamped) with `v`, keeping the maximum coverage.
    fn rect_v(&mut self, x0: u32, y0: u32, x1: u32, y1: u32, v: u8) {
        let (x1, y1) = (x1.min(self.w), y1.min(self.h));
        for y in y0..y1 {
            for x in x0..x1 {
                let p = &mut self.px[(y * self.w + x) as usize];
                *p = (*p).max(v);
            }
        }
    }

    fn rect(&mut self, x0: u32, y0: u32, x1: u32, y1: u32) {
        self.rect_v(x0, y0, x1, y1, 255);
    }

    /// Anti-aliased fill: coverage is the fraction of an 8×8 grid of samples inside the
    /// shape. Edges lying on pixel boundaries therefore produce exactly 0 or 255, which
    /// keeps straight parts identical to [`Canvas::rect`] fills.
    fn shape(&mut self, inside: impl Fn(f32, f32) -> bool) {
        const N: u32 = 8;
        for y in 0..self.h {
            for x in 0..self.w {
                let mut hits = 0u32;
                for sy in 0..N {
                    for sx in 0..N {
                        let fx = x as f32 + (sx as f32 + 0.5) / N as f32;
                        let fy = y as f32 + (sy as f32 + 0.5) / N as f32;
                        if inside(fx, fy) {
                            hits += 1;
                        }
                    }
                }
                let v = ((hits * 255 + (N * N) / 2) / (N * N)) as u8;
                let p = &mut self.px[(y * self.w + x) as usize];
                *p = (*p).max(v);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Box drawing

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ln {
    No,
    Light,
    Heavy,
    Double,
}

/// Line positions for one cell. Ranges are half-open `(start, end)` pixel intervals.
struct Geom {
    w: u32,
    h: u32,
    t: u32,
    /// Vertical strokes (x ranges): light, heavy, double rails (left, right).
    vl: (u32, u32),
    vh: (u32, u32),
    vd: [(u32, u32); 2],
    /// Horizontal strokes (y ranges): light, heavy, double rails (top, bottom).
    hl: (u32, u32),
    hh: (u32, u32),
    hd: [(u32, u32); 2],
}

fn centered(dim: u32, th: u32) -> (u32, u32) {
    let th = th.min(dim).max(1);
    let s = (dim - th) / 2;
    (s, s + th)
}

fn rails(dim: u32, t: u32) -> [(u32, u32); 2] {
    // Two rails of thickness t separated by a gap of t, centred.
    let (s, _) = centered(dim, 3 * t);
    let a = (s, (s + t).min(dim));
    let b = ((s + 2 * t).min(dim.saturating_sub(1)), (s + 3 * t).min(dim));
    [a, b]
}

impl Geom {
    fn new(w: u32, h: u32, t: u32) -> Self {
        let heavy = 2 * t;
        Geom {
            w,
            h,
            t,
            vl: centered(w, t),
            vh: centered(w, heavy),
            vd: rails(w, t),
            hl: centered(h, t),
            hh: centered(h, heavy),
            hd: rails(h, t),
        }
    }

    /// x range of a single (light/heavy) vertical stroke.
    fn vx(&self, l: Ln) -> (u32, u32) {
        match l {
            Ln::Heavy => self.vh,
            Ln::Double => (self.vd[0].0, self.vd[1].1),
            _ => self.vl,
        }
    }

    /// y range of a single (light/heavy) horizontal stroke.
    fn hy(&self, l: Ln) -> (u32, u32) {
        match l {
            Ln::Heavy => self.hh,
            Ln::Double => (self.hd[0].0, self.hd[1].1),
            _ => self.hl,
        }
    }
}

fn parse_arms(s: &str) -> [Ln; 4] {
    let mut out = [Ln::No; 4];
    for (i, b) in s.bytes().enumerate() {
        out[i] = match b {
            b'1' => Ln::Light,
            b'2' => Ln::Heavy,
            b'3' => Ln::Double,
            _ => Ln::No,
        };
    }
    out
}

/// Arms (up, right, down, left) for U+2500..=U+257F; `None` for the special glyphs
/// (dashes, arcs, diagonals). Digits: 0 none, 1 light, 2 heavy, 3 double.
fn arms_for(cp: u32) -> Option<[Ln; 4]> {
    #[rustfmt::skip]
    const TABLE: [&str; 128] = [
        // 2500
        "0101", "0202", "1010", "2020", "", "", "", "", "", "", "", "", "0110", "0210", "0120", "0220",
        // 2510
        "0011", "0012", "0021", "0022", "1100", "1200", "2100", "2200", "1001", "1002", "2001", "2002", "1110", "1210", "2110", "1120",
        // 2520
        "2120", "2210", "1220", "2220", "1011", "1012", "2011", "1021", "2021", "2012", "1022", "2022", "0111", "0112", "0211", "0212",
        // 2530
        "0121", "0122", "0221", "0222", "1101", "1102", "1201", "1202", "2101", "2102", "2201", "2202", "1111", "1112", "1211", "1212",
        // 2540
        "2111", "1121", "2121", "2112", "2211", "1122", "1221", "2212", "1222", "2122", "2221", "2222", "", "", "", "",
        // 2550
        "0303", "3030", "0310", "0130", "0330", "0013", "0031", "0033", "1300", "3100", "3300", "1003", "3001", "3003", "1310", "3130",
        // 2560
        "3330", "1013", "3031", "3033", "0313", "0131", "0333", "1303", "3101", "3303", "1313", "3131", "3333", "", "", "",
        // 2570
        "", "", "", "", "0001", "1000", "0100", "0010", "0002", "2000", "0200", "0020", "0201", "1020", "0102", "2010",
    ];
    let s = TABLE[(cp - 0x2500) as usize];
    if s.is_empty() { None } else { Some(parse_arms(s)) }
}

fn draw_box(c: &mut Canvas, g: &Geom, cp: u32) {
    if let Some(arms) = arms_for(cp) {
        draw_arms(c, g, arms);
        return;
    }
    match cp {
        // Dashed lines: (horizontal?, heavy?, segments)
        0x2504 => dashed(c, g, true, Ln::Light, 3),
        0x2505 => dashed(c, g, true, Ln::Heavy, 3),
        0x2506 => dashed(c, g, false, Ln::Light, 3),
        0x2507 => dashed(c, g, false, Ln::Heavy, 3),
        0x2508 => dashed(c, g, true, Ln::Light, 4),
        0x2509 => dashed(c, g, true, Ln::Heavy, 4),
        0x250A => dashed(c, g, false, Ln::Light, 4),
        0x250B => dashed(c, g, false, Ln::Heavy, 4),
        0x254C => dashed(c, g, true, Ln::Light, 2),
        0x254D => dashed(c, g, true, Ln::Heavy, 2),
        0x254E => dashed(c, g, false, Ln::Light, 2),
        0x254F => dashed(c, g, false, Ln::Heavy, 2),
        0x256D..=0x2570 => arc(c, g, cp),
        0x2571..=0x2573 => diagonal(c, g, cp),
        _ => unreachable!("unhandled box drawing char {cp:X}"),
    }
}

fn draw_arms(c: &mut Canvas, g: &Geom, [u, r, d, l]: [Ln; 4]) {
    let (w, h) = (g.w, g.h);
    let present = |x: Ln| x != Ln::No;
    let single = |x: Ln| x == Ln::Light || x == Ln::Heavy;
    let dbl = |x: Ln| x == Ln::Double;

    // Extent of the perpendicular single strokes, plus the arm's own centre stroke.
    let v_max = |own: Ln| {
        [own, u, d]
            .iter()
            .filter(|&&x| single(x))
            .map(|&x| g.vx(x).1)
            .max()
            .unwrap_or(g.vl.1)
    };
    let v_min = |own: Ln| {
        [own, u, d]
            .iter()
            .filter(|&&x| single(x))
            .map(|&x| g.vx(x).0)
            .min()
            .unwrap_or(g.vl.0)
    };
    let h_max = |own: Ln| {
        [own, l, r]
            .iter()
            .filter(|&&x| single(x))
            .map(|&x| g.hy(x).1)
            .max()
            .unwrap_or(g.hl.1)
    };
    let h_min = |own: Ln| {
        [own, l, r]
            .iter()
            .filter(|&&x| single(x))
            .map(|&x| g.hy(x).0)
            .min()
            .unwrap_or(g.hl.0)
    };

    // --- single (light / heavy) arms -------------------------------------------------
    if single(l) {
        let (y0, y1) = g.hy(l);
        let end = if dbl(u) || dbl(d) {
            if dbl(u) && dbl(d) && !present(r) {
                g.vd[0].1
            } else {
                g.vd[1].1
            }
        } else {
            v_max(l)
        };
        c.rect(0, y0, end, y1);
    }
    if single(r) {
        let (y0, y1) = g.hy(r);
        let start = if dbl(u) || dbl(d) {
            if dbl(u) && dbl(d) && !present(l) {
                g.vd[1].0
            } else {
                g.vd[0].0
            }
        } else {
            v_min(r)
        };
        c.rect(start, y0, w, y1);
    }
    if single(u) {
        let (x0, x1) = g.vx(u);
        let end = if dbl(l) || dbl(r) {
            if dbl(l) && dbl(r) && !present(d) {
                g.hd[0].1
            } else {
                g.hd[1].1
            }
        } else {
            h_max(u)
        };
        c.rect(x0, 0, x1, end);
    }
    if single(d) {
        let (x0, x1) = g.vx(d);
        let start = if dbl(l) || dbl(r) {
            if dbl(l) && dbl(r) && !present(u) {
                g.hd[1].0
            } else {
                g.hd[0].0
            }
        } else {
            h_min(d)
        };
        c.rect(x0, start, x1, h);
    }

    // --- double arms -------------------------------------------------------------------
    let vs_end = || {
        [u, d]
            .iter()
            .filter(|&&x| single(x))
            .map(|&x| g.vx(x).1)
            .max()
            .unwrap_or(g.vl.1)
    };
    let vs_start = || {
        [u, d]
            .iter()
            .filter(|&&x| single(x))
            .map(|&x| g.vx(x).0)
            .min()
            .unwrap_or(g.vl.0)
    };
    let hs_end = || {
        [l, r]
            .iter()
            .filter(|&&x| single(x))
            .map(|&x| g.hy(x).1)
            .max()
            .unwrap_or(g.hl.1)
    };
    let hs_start = || {
        [l, r]
            .iter()
            .filter(|&&x| single(x))
            .map(|&x| g.hy(x).0)
            .min()
            .unwrap_or(g.hl.0)
    };

    if dbl(l) {
        let top = if dbl(u) {
            g.vd[0].1
        } else if dbl(d) {
            g.vd[1].1
        } else {
            vs_end()
        };
        let bot = if dbl(d) {
            g.vd[0].1
        } else if dbl(u) {
            g.vd[1].1
        } else {
            vs_end()
        };
        c.rect(0, g.hd[0].0, top, g.hd[0].1);
        c.rect(0, g.hd[1].0, bot, g.hd[1].1);
    }
    if dbl(r) {
        let top = if dbl(u) {
            g.vd[1].0
        } else if dbl(d) {
            g.vd[0].0
        } else {
            vs_start()
        };
        let bot = if dbl(d) {
            g.vd[1].0
        } else if dbl(u) {
            g.vd[0].0
        } else {
            vs_start()
        };
        c.rect(top, g.hd[0].0, w, g.hd[0].1);
        c.rect(bot, g.hd[1].0, w, g.hd[1].1);
    }
    if dbl(u) {
        let left = if dbl(l) {
            g.hd[0].1
        } else if dbl(r) {
            g.hd[1].1
        } else {
            hs_end()
        };
        let right = if dbl(r) {
            g.hd[0].1
        } else if dbl(l) {
            g.hd[1].1
        } else {
            hs_end()
        };
        c.rect(g.vd[0].0, 0, g.vd[0].1, left);
        c.rect(g.vd[1].0, 0, g.vd[1].1, right);
    }
    if dbl(d) {
        let left = if dbl(l) {
            g.hd[1].0
        } else if dbl(r) {
            g.hd[0].0
        } else {
            hs_start()
        };
        let right = if dbl(r) {
            g.hd[1].0
        } else if dbl(l) {
            g.hd[0].0
        } else {
            hs_start()
        };
        c.rect(g.vd[0].0, left, g.vd[0].1, h);
        c.rect(g.vd[1].0, right, g.vd[1].1, h);
    }
}

/// Splits `len` into `n` dash segments; each dash is centred in its segment so the gap at
/// a cell edge is shared half/half with the neighbour, giving an even rhythm across cells.
fn dashed(c: &mut Canvas, g: &Geom, horizontal: bool, weight: Ln, n: u32) {
    let len = if horizontal { g.w } else { g.h };
    // Each segment needs at least 2 px (1 dash + 1 gap) to be visible as a dash.
    let n = n.min(len / 2).max(1);
    for i in 0..n {
        let s = (i * len + n / 2) / n;
        let e = ((i + 1) * len + n / 2) / n;
        let seg = e - s;
        let gap = ((seg as f32 * 0.4).round() as u32).clamp(1, seg.saturating_sub(1).max(1));
        let a = s + gap / 2;
        let b = e - (gap - gap / 2);
        if horizontal {
            let (y0, y1) = g.hy(weight);
            c.rect(a, y0, b, y1);
        } else {
            let (x0, x1) = g.vx(weight);
            c.rect(x0, a, x1, b);
        }
    }
}

fn seg_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (qx, qy) = (ax + t * dx - px, ay + t * dy - py);
    (qx * qx + qy * qy).sqrt()
}

/// Rounded corners ╭╮╯╰: a quarter circle joined to straight stubs that reach the cell
/// edges exactly where the straight light lines are, so they connect seamlessly.
fn arc(c: &mut Canvas, g: &Geom, cp: u32) {
    let (w, h) = (g.w as f32, g.h as f32);
    let cx = (g.vl.0 + g.vl.1) as f32 / 2.0;
    let cy = (g.hl.0 + g.hl.1) as f32 / 2.0;
    let half = g.t as f32 / 2.0;
    // (sx, sy): direction of the horizontal and vertical arms.
    let (sx, sy) = match cp {
        0x256D => (1.0, 1.0),   // ╭ down and right
        0x256E => (-1.0, 1.0),  // ╮ down and left
        0x256F => (-1.0, -1.0), // ╯ up and left
        _ => (1.0, -1.0),       // ╰ up and right
    };
    let room_x = if sx > 0.0 { w - cx } else { cx };
    let room_y = if sy > 0.0 { h - cy } else { cy };
    // Keep the last pixel before each edge straight so it matches the neighbouring line.
    let r = (room_x.min(room_y) - 1.0).max(half + 0.5);
    let (ox, oy) = (cx + sx * r, cy + sy * r); // arc centre
    let far_x = if sx > 0.0 { w + 1.0 } else { -1.0 };
    let far_y = if sy > 0.0 { h + 1.0 } else { -1.0 };
    c.shape(|px, py| {
        let d_h = seg_dist(px, py, ox, cy, far_x, cy);
        let d_v = seg_dist(px, py, cx, oy, cx, far_y);
        let (rx, ry) = (px - ox, py - oy);
        let d_arc = if rx * sx <= 0.0 && ry * sy <= 0.0 {
            ((rx * rx + ry * ry).sqrt() - r).abs()
        } else {
            f32::INFINITY
        };
        d_h.min(d_v).min(d_arc) <= half
    });
}

/// Diagonals ╱╲╳ run corner to corner (as infinite lines clipped to the cell) so
/// diagonal neighbours continue the same line.
fn diagonal(c: &mut Canvas, g: &Geom, cp: u32) {
    let (w, h) = (g.w as f32, g.h as f32);
    let half = g.t as f32 / 2.0 + 0.15; // a touch heavier: AA diagonals look thinner than axis lines
    let len = (w * w + h * h).sqrt();
    let rising = cp == 0x2571 || cp == 0x2573; // ╱ from bottom-left to top-right
    let falling = cp == 0x2572 || cp == 0x2573; // ╲ from top-left to bottom-right
    c.shape(|px, py| {
        // Distance to line through (0,h)-(w,0): |h*x + w*y - w*h| / len
        let d1 = (h * px + w * py - w * h).abs() / len;
        // Distance to line through (0,0)-(w,h): |h*x - w*y| / len
        let d2 = (h * px - w * py).abs() / len;
        (rising && d1 <= half) || (falling && d2 <= half)
    });
}

// ---------------------------------------------------------------------------------------
// Block elements

/// Pixel size of k/8 of `n`, at least 1 for k > 0.
fn eighths(n: u32, k: u32) -> u32 {
    if k == 0 { 0 } else { ((n * k + 4) / 8).clamp(1, n) }
}

fn draw_block(c: &mut Canvas, cp: u32) {
    let (w, h) = (c.w, c.h);
    // Split points shared by halves and quadrants (lower half = eighths(h, 4)).
    let mid_y = h - eighths(h, 4);
    let mid_x = eighths(w, 4);
    match cp {
        0x2580 => c.rect(0, 0, w, mid_y),                                  // ▀
        0x2581..=0x2588 => c.rect(0, h - eighths(h, cp - 0x2580), w, h),   // ▁..█
        0x2589..=0x258F => c.rect(0, 0, eighths(w, 8 - (cp - 0x2588)), h), // ▉..▏
        0x2590 => c.rect(mid_x, 0, w, h),                                  // ▐
        0x2591 => c.rect_v(0, 0, w, h, 64),                                // ░
        0x2592 => c.rect_v(0, 0, w, h, 128),                               // ▒
        0x2593 => c.rect_v(0, 0, w, h, 191),                               // ▓
        0x2594 => c.rect(0, 0, w, eighths(h, 1)),                          // ▔
        0x2595 => c.rect(w - eighths(w, 1), 0, w, h),                      // ▕
        0x2596..=0x259F => {
            // Quadrant bits: UL, UR, LL, LR
            let q: u8 = match cp {
                0x2596 => 0b0010, // ▖ LL
                0x2597 => 0b0001, // ▗ LR
                0x2598 => 0b1000, // ▘ UL
                0x2599 => 0b1011, // ▙ UL LL LR
                0x259A => 0b1001, // ▚ UL LR
                0x259B => 0b1110, // ▛ UL UR LL
                0x259C => 0b1101, // ▜ UL UR LR
                0x259D => 0b0100, // ▝ UR
                0x259E => 0b0110, // ▞ UR LL
                _ => 0b0111,      // ▟ UR LL LR
            };
            if q & 0b1000 != 0 {
                c.rect(0, 0, mid_x, mid_y);
            }
            if q & 0b0100 != 0 {
                c.rect(mid_x, 0, w, mid_y);
            }
            if q & 0b0010 != 0 {
                c.rect(0, mid_y, mid_x, h);
            }
            if q & 0b0001 != 0 {
                c.rect(mid_x, mid_y, w, h);
            }
        }
        _ => unreachable!(),
    }
}

// ---------------------------------------------------------------------------------------
// Braille

/// Integer dot geometry: dots are squares of `d` pixels centred on a 2×4 grid of slots
/// (slot centres at `(i + 0.5) * n / cols`), so spacing is as even as the cell allows.
fn draw_braille(c: &mut Canvas, bits: u8) {
    let (w, h) = (c.w, c.h);
    let slot = (w / 2).min(h / 4).max(1);
    let d = if slot <= 2 { 1 } else { slot.div_ceil(2).min(slot - 1) };
    let pos = |i: u32, n: u32, cols: u32| -> u32 {
        let center = (2 * i + 1) as f32 * n as f32 / (2 * cols) as f32;
        ((center - d as f32 / 2.0).round().max(0.0) as u32).min(n.saturating_sub(d))
    };
    // Bit -> (column, row), Unicode braille numbering.
    const DOTS: [(u32, u32); 8] = [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3)];
    for (bit, &(col, row)) in DOTS.iter().enumerate() {
        if bits & (1 << bit) != 0 {
            let x = pos(col, w, 2);
            let y = pos(row, h, 4);
            c.rect(x, y, x + d, y + d);
        }
    }
}

// ---------------------------------------------------------------------------------------
// Powerline

fn draw_powerline(c: &mut Canvas, g: &Geom, cp: u32) {
    let (w, h) = (g.w as f32, g.h as f32);
    let mirror = cp == 0xE0B2 || cp == 0xE0B3;
    let half = g.t as f32 / 2.0 + 0.15;
    let solid = cp == 0xE0B0 || cp == 0xE0B2;
    c.shape(|px, py| {
        let x = if mirror { w - px } else { px };
        if solid {
            // Triangle (0,0) (w,h/2) (0,h): inside if x <= w * (1 - |2y/h - 1|)
            x <= w * (1.0 - (2.0 * py / h - 1.0).abs())
        } else {
            let d = seg_dist(x, py, 0.0, 0.0, w, h / 2.0).min(seg_dist(x, py, w, h / 2.0, 0.0, h));
            d <= half
        }
    });
}

// ---------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [(u32, u32); 7] = [(4, 8), (5, 10), (6, 12), (7, 14), (8, 16), (10, 20), (13, 27)];

    fn all_procedural() -> impl Iterator<Item = char> {
        BOX_DRAWING
            .chain(BLOCK_ELEMENTS)
            .chain(BRAILLE)
            .chain(POWERLINE)
            .map(|c| char::from_u32(c).unwrap())
    }

    fn px(b: &[u8], w: u32, x: u32, y: u32) -> u8 {
        b[(y * w + x) as usize]
    }

    #[test]
    fn every_codepoint_renders_at_every_size() {
        for (w, h) in SIZES {
            let t = default_line_thickness(w, h);
            for ch in all_procedural() {
                assert!(is_procedural(ch));
                let b = render(ch, w, h, t).unwrap_or_else(|| panic!("{ch} not rendered"));
                assert_eq!(b.len(), (w * h) as usize);
                let empty = ch == '\u{2800}'; // blank braille pattern
                assert_eq!(
                    b.iter().all(|&p| p == 0),
                    empty,
                    "{ch:?} U+{:04X} at {w}x{h}",
                    ch as u32
                );
            }
        }
        assert!(render('a', 8, 16, 1).is_none());
        assert!(!is_procedural('a'));
    }

    #[test]
    fn distinct_box_glyphs_are_distinct() {
        // At a moderately small size every box drawing char should still be unique
        // (except weight/dash variants that legitimately collapse in tiny cells).
        let (w, h) = (8, 16);
        let t = default_line_thickness(w, h);
        let mut seen = std::collections::HashMap::new();
        for cp in BOX_DRAWING {
            let b = render(char::from_u32(cp).unwrap(), w, h, t).unwrap();
            if let Some(prev) = seen.insert(b, cp) {
                panic!("U+{prev:04X} and U+{cp:04X} render identically");
            }
        }
    }

    /// Edge pixels of a glyph's right column must equal the left column of the glyph that
    /// continues the line to the right, and similarly for top/bottom.
    #[test]
    fn horizontal_and_vertical_seams_match() {
        // Characters whose left and right edges carry the same horizontal line(s).
        let h_cont = "─━═┼╋╬┬┴┿╪┯┷╤╧╦╩╫╂";
        // Characters whose top and bottom edges carry the same vertical line(s).
        let v_cont = "│┃║┼╋╬├┤╂╫┠┨╟╢╠╣╪┿";
        // Below 5 px a double line (3 px) necessarily touches the cell edge.
        for (w, h) in SIZES.into_iter().filter(|&(w, _)| w >= 5) {
            let t = default_line_thickness(w, h);
            let hs: Vec<(char, Vec<u8>)> = h_cont.chars().map(|c| (c, render(c, w, h, t).unwrap())).collect();
            for (a, ba) in &hs {
                for (b, bb) in &hs {
                    let same_family = |c: char| match c {
                        '─' | '┼' | '┬' | '┴' | '╂' | '╫' => 0,
                        '━' | '╋' | '┿' | '┯' | '┷' => 1,
                        _ => 2,
                    };
                    if same_family(*a) != same_family(*b) {
                        continue;
                    }
                    for y in 0..h {
                        assert_eq!(
                            px(ba, w, w - 1, y) > 0,
                            px(bb, w, 0, y) > 0,
                            "{a}{b} seam at row {y} ({w}x{h})"
                        );
                    }
                }
            }
            let vs: Vec<(char, Vec<u8>)> = v_cont.chars().map(|c| (c, render(c, w, h, t).unwrap())).collect();
            for (a, ba) in &vs {
                for (b, bb) in &vs {
                    let fam = |c: char| match c {
                        '│' | '┼' | '├' | '┤' | '╪' | '┿' => 0,
                        '┃' | '╋' | '╂' | '┠' | '┨' => 1,
                        _ => 2,
                    };
                    if fam(*a) != fam(*b) {
                        continue;
                    }
                    for x in 0..w {
                        assert_eq!(
                            px(ba, w, x, h - 1) > 0,
                            px(bb, w, x, 0) > 0,
                            "{a} over {b} seam at col {x} ({w}x{h})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn corners_and_arcs_meet_straight_lines() {
        for (w, h) in SIZES {
            let t = default_line_thickness(w, h);
            let hline = render('─', w, h, t).unwrap();
            let vline = render('│', w, h, t).unwrap();
            for corner in ['┌', '╭', '└', '╰'] {
                let b = render(corner, w, h, t).unwrap();
                for y in 0..h {
                    // right edge of the corner matches left edge of ─
                    assert_eq!(
                        px(&b, w, w - 1, y) > 128,
                        px(&hline, w, 0, y) > 128,
                        "{corner} {w}x{h} y={y}"
                    );
                }
            }
            for corner in ['┌', '╭', '┐', '╮'] {
                let b = render(corner, w, h, t).unwrap();
                for x in 0..w {
                    assert_eq!(
                        px(&b, w, x, h - 1) > 128,
                        px(&vline, w, x, 0) > 128,
                        "{corner} {w}x{h} x={x}"
                    );
                }
            }
        }
    }

    #[test]
    fn lines_are_crisp() {
        // Axis-aligned box lines use only 0 or 255 coverage.
        for (w, h) in SIZES {
            let t = default_line_thickness(w, h);
            for ch in "─│┼━┃╋═║╬╔╗╚╝┌┐└┘├┤┬┴".chars() {
                let b = render(ch, w, h, t).unwrap();
                assert!(b.iter().all(|&p| p == 0 || p == 255), "{ch} at {w}x{h}");
            }
        }
    }

    #[test]
    fn blocks_tile_and_are_monotonic() {
        for (w, h) in SIZES {
            let full = render('█', w, h, 1).unwrap();
            assert!(full.iter().all(|&p| p == 255));
            let up = render('▀', w, h, 1).unwrap();
            let lo = render('▄', w, h, 1).unwrap();
            assert!(up.iter().zip(&lo).all(|(a, b)| (*a == 255) ^ (*b == 255)));
            let left = render('▌', w, h, 1).unwrap();
            let right = render('▐', w, h, 1).unwrap();
            assert!(left.iter().zip(&right).all(|(a, b)| (*a == 255) ^ (*b == 255)));
            let count = |c: char| render(c, w, h, 1).unwrap().iter().filter(|&&p| p == 255).count();
            let lower: Vec<usize> = "▁▂▃▄▅▆▇█".chars().map(count).collect();
            assert!(lower.windows(2).all(|p| p[0] <= p[1]), "{lower:?}");
            let lefts: Vec<usize> = "▏▎▍▌▋▊▉█".chars().map(count).collect();
            assert!(lefts.windows(2).all(|p| p[0] <= p[1]), "{lefts:?}");
            // Quadrants are disjoint and cover the cell.
            let quads: Vec<Vec<u8>> = "▘▝▖▗".chars().map(|c| render(c, w, h, 1).unwrap()).collect();
            for i in 0..(w * h) as usize {
                assert_eq!(quads.iter().filter(|q| q[i] == 255).count(), 1);
            }
        }
    }

    #[test]
    fn braille_dots_are_disjoint_and_complete() {
        for (w, h) in SIZES {
            let all = render('\u{28FF}', w, h, 1).unwrap();
            let mut union = vec![0u8; (w * h) as usize];
            let mut sizes = Vec::new();
            for bit in 0..8 {
                let b = render(char::from_u32(0x2800 + (1 << bit)).unwrap(), w, h, 1).unwrap();
                let n = b.iter().filter(|&&p| p == 255).count();
                sizes.push(n);
                for (i, &p) in b.iter().enumerate() {
                    assert!(!(p > 0 && union[i] > 0), "braille dots overlap at {w}x{h}");
                    union[i] = union[i].max(p);
                }
            }
            assert_eq!(union, all);
            assert!(
                sizes.iter().all(|&s| s == sizes[0] && s > 0),
                "dots differ in size {sizes:?}"
            );
        }
    }

    #[test]
    fn powerline_triangles_fill_height() {
        let (w, h) = (8, 16);
        let b = render('\u{E0B0}', w, h, 1).unwrap();
        // Leftmost column fully covered, tip reaches the right edge near the middle.
        assert!((1..h - 1).all(|y| px(&b, w, 0, y) > 200));
        assert!(px(&b, w, w - 1, h / 2) > 0 || px(&b, w, w - 1, h / 2 - 1) > 0);
        let m = render('\u{E0B2}', w, h, 1).unwrap();
        for y in 0..h {
            for x in 0..w {
                assert_eq!(px(&b, w, x, y), px(&m, w, w - 1 - x, y));
            }
        }
    }
}
