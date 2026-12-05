//! Renders a test sheet at several cell heights and writes PNGs.
//!
//! ```text
//! cargo run --example render_sample -- [OUT_DIR]
//! ```
//!
//! For each cell height it writes `sheet_hNN.png` (native pixels) and
//! `sheet_hNN_x3.png` (nearest-neighbour 3× zoom for inspecting pixel alignment).

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use vrterm_text::{FontSet, GlyphCache, GlyphCacheConfig, GlyphStyle, RasterOptions};

type Rgb = [u8; 3];

const BG: Rgb = [0x12, 0x14, 0x18];
const FG: Rgb = [0xE6, 0xE6, 0xE6];
const DIM: Rgb = [0x8A, 0x90, 0x9A];
const GREEN: Rgb = [0x50, 0xFA, 0x7B];
const YELLOW: Rgb = [0xF1, 0xFA, 0x8C];
const RED: Rgb = [0xFF, 0x55, 0x55];
const BLUE: Rgb = [0x4F, 0x8C, 0xFF];
const STATUS_BG: Rgb = [0x2A, 0x6E, 0x3F];
const BLACK: Rgb = [0, 0, 0];
const WHITE: Rgb = [0xFF, 0xFF, 0xFF];

#[derive(Clone, Copy)]
struct Cell {
    ch: char,
    fg: Rgb,
    bg: Rgb,
    bold: bool,
    variant: usize,
}

struct Sheet {
    cols: usize,
    rows: Vec<Vec<Cell>>,
}

impl Sheet {
    fn new(cols: usize) -> Self {
        Sheet { cols, rows: Vec::new() }
    }

    fn line_ex(&mut self, text: &str, fg: Rgb, bg: Rgb, bold: bool, variant: usize) {
        let mut row: Vec<Cell> = text
            .chars()
            .map(|ch| Cell {
                ch,
                fg,
                bg,
                bold,
                variant,
            })
            .collect();
        row.truncate(self.cols);
        while row.len() < self.cols {
            row.push(Cell {
                ch: ' ',
                fg,
                bg: BG,
                bold,
                variant,
            });
        }
        self.rows.push(row);
    }

    fn line(&mut self, text: &str) {
        self.line_ex(text, FG, BG, false, 0);
    }

    /// Writes `text` with colours into the last row starting at `col`.
    fn put(&mut self, col: usize, text: &str, fg: Rgb, bg: Rgb) {
        let row = self.rows.last_mut().unwrap();
        for (i, ch) in text.chars().enumerate() {
            if let Some(c) = row.get_mut(col + i) {
                *c = Cell {
                    ch,
                    fg,
                    bg,
                    bold: c.bold,
                    variant: c.variant,
                };
            }
        }
    }

    fn blank(&mut self) {
        self.line("");
    }
}

fn to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn to_srgb(l: f32) -> u8 {
    let c = if l <= 0.0031308 {
        l * 12.92
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    };
    (c.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Gamma-correct blend of `fg` over `bg` with coverage `a`.
fn blend(bg: Rgb, fg: Rgb, a: u8) -> Rgb {
    if a == 0 {
        return bg;
    }
    if a == 255 {
        return fg;
    }
    let t = a as f32 / 255.0;
    let mut out = [0; 3];
    for i in 0..3 {
        out[i] = to_srgb(to_linear(bg[i]) * (1.0 - t) + to_linear(fg[i]) * t);
    }
    out
}

fn build_sheet() -> Sheet {
    let mut s = Sheet::new(96);
    s.line_ex("ASCII  (default: hinted, no stem darkening)", DIM, BG, false, 0);
    s.line(" !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~");
    s.line("The quick brown fox jumps over the lazy dog. 0O 1lI| rnm cl d {}[]() ;:,. ~-_=+ <=> !=");
    s.line_ex(
        "The quick brown fox jumps over the lazy dog. 0O 1lI| rnm cl d {}[]() ;:,. (bold)",
        FG,
        BG,
        true,
        0,
    );
    s.line("fn main() { let v = vec![1, 2, 3]; println!(\"{v:?}\"); } // $ ls -la ~/.config | grep -i nvim");
    s.line_ex(
        "fn main() { let v = vec![1, 2, 3]; println!(\"{v:?}\"); }  <- stem darkening 0.35 px",
        FG,
        BG,
        false,
        1,
    );
    s.line_ex(
        "fn main() { let v = vec![1, 2, 3]; println!(\"{v:?}\"); }  <- hinting off",
        FG,
        BG,
        false,
        2,
    );
    s.line_ex(
        "fn main() { let v = vec![1, 2, 3]; println!(\"{v:?}\"); }  <- coverage gamma 1.6",
        FG,
        BG,
        false,
        3,
    );
    s.line("Missing/PUA: [\u{E0A0}\u{F015}\u{F0001}] (blank)  CJK: [漢字] (placeholder)  Latin-1: É ñ ü ß € « » ° ±");
    s.line_ex(
        "Underline/strike rows are drawn by the renderer; this line shows colours: ",
        FG,
        BG,
        false,
        0,
    );
    s.put(75, "red", RED, BG);
    s.put(79, "green", GREEN, BG);
    s.put(85, "blue", BLUE, BG);
    s.blank();

    s.line_ex("tmux-style layout", DIM, BG, false, 0);
    // tmux: left pane 33 cols, right pane 26 cols.
    let pad = |t: &str, n: usize| format!("{t:<n$}");
    let (lw, rw) = (33, 26);
    let hl = |n: usize| "─".repeat(n);
    let tmux = [
        format!("┌{}┬{}┐", hl(lw), hl(rw)),
        format!(
            "│{}│{}│",
            pad(" ~/src/vrterm $ cargo test", lw),
            pad(" nvim src/lib.rs", rw)
        ),
        format!("│{}│{}│", pad(" running 22 tests", lw), pad("  1 pub mod atlas;", rw)),
        format!("├{}┤{}│", hl(lw), pad("  2 pub mod cache;", rw)),
        format!(
            "│{}│{}│",
            pad(" test result: ok. 22 passed", lw),
            pad("  3 pub mod font;", rw)
        ),
        format!("│{}├{}┤", pad(" ~/src/vrterm $ █", lw), hl(rw)),
        format!("│{}│{}│", pad("", lw), pad(" :w", rw)),
        format!("└{}┴{}┘", hl(lw), hl(rw)),
    ];
    let side = [
        "╭─ CPU ──────────╮ ┏━━━━┳━━━━┓",
        "│▁▂▃▅▇█▇▅▃▂▁▂▃▅▇█│ ┃ ab ┃ cd ┃",
        "│⣀⣤⣶⣿⣿⣶⣤⣀⡀⢀⣠⣴⣾⣿⣿⣿│ ┣━━━━╋━━━━┫",
        "╰────────────────╯ ┗━━━━┻━━━━┛",
        "╔════╦════╗ ┌┄┄┄┄┬╌╌╌╌┐ ╱╲╱╲",
        "║ ab ║ cd ║ ┆    ┊    ╎ ╲╱╲╱",
        "╚════╩════╝ └┈┈┈┈┴┈┈┈┈┘ ╳╳╳╳",
        "",
    ];
    for (l, r) in tmux.iter().zip(side) {
        s.line(&format!("{l} {r}"));
    }
    // Powerline status bar.
    s.line_ex("", FG, BG, false, 0);
    s.put(0, " main ", BLACK, GREEN);
    s.put(6, "\u{E0B0}", GREEN, STATUS_BG);
    s.put(7, " 1:zsh \u{E0B1} 2:nvim* \u{E0B1} 3:btop ", WHITE, STATUS_BG);
    s.put(33, "\u{E0B0}", STATUS_BG, BG);
    s.put(76, "\u{E0B2}", BLUE, BG);
    s.put(77, " 12:34 \u{E0B3} host ", WHITE, BLUE);
    s.blank();

    s.line_ex("btop-style meters", DIM, BG, false, 0);
    s.line("");
    s.put(0, "CPU ", FG, BG);
    s.put(4, "██████████████████████▋", GREEN, BG);
    s.put(27, "░░░░░░░░░░░░░░░░", DIM, BG);
    s.put(44, " 52%  MEM ", FG, BG);
    s.put(54, "▕██████████▍         ▏", YELLOW, BG);
    s.put(76, " 9.8G/16G", FG, BG);
    s.line("");
    s.put(0, "GPU ", FG, BG);
    s.put(4, "■■■■■■■■■■■■■", RED, BG);
    s.put(17, "■■■■■■■■■■■■■■■■■■■■■■■■■■", DIM, BG);
    s.put(44, " 33%  shades: ░░░▒▒▒▓▓▓███ ▓▒░", FG, BG);
    // Bar graph with eighths, two rows high.
    let bars = "▁▂▃▄▅▆▇██▇▆▅▄▃▂▁▁▂▃▄▅▆▇█▇▆▅▄▃▂▁▂▃▄▅▆▇█";
    s.line("");
    s.put(0, "NET ", FG, BG);
    s.put(4, bars, BLUE, BG);
    // Braille graph: a sine wave spanning 3 rows, 2 dot columns per cell.
    let rows = 3;
    let width = 88;
    let mut grid = vec![vec![0u8; width]; rows];
    #[allow(clippy::needless_range_loop)]
    for col in 0..width {
        for sub in 0..2 {
            let x = (col * 2 + sub) as f32;
            let yv = ((x / 9.0).sin() * 0.5 + 0.5) * (rows * 4 - 1) as f32;
            let level = yv.round() as usize; // dots from bottom
            for dot in 0..=level {
                let row_from_top = rows * 4 - 1 - dot;
                let (cell_row, r) = (row_from_top / 4, row_from_top % 4);
                let bit = match (sub, r) {
                    (0, 0) => 0x01,
                    (0, 1) => 0x02,
                    (0, 2) => 0x04,
                    (0, 3) => 0x40,
                    (1, 0) => 0x08,
                    (1, 1) => 0x10,
                    (1, 2) => 0x20,
                    _ => 0x80,
                };
                grid[cell_row][col] |= bit;
            }
        }
    }
    for row in &grid {
        let text: String = row
            .iter()
            .map(|&b| char::from_u32(0x2800 + b as u32).unwrap())
            .collect();
        s.line("");
        s.put(0, "    ", FG, BG);
        s.put(4, &text, GREEN, BG);
    }
    s.blank();

    s.line_ex("Box drawing U+2500-257F (spaced, then tiled)", DIM, BG, false, 0);
    for r in 0..4 {
        let spaced: String = (0..32)
            .map(|i| char::from_u32(0x2500 + r * 32 + i).unwrap())
            .flat_map(|c| [c, ' '])
            .collect();
        s.line(&spaced);
    }
    for r in 0..4 {
        let tiled: String = (0..32).map(|i| char::from_u32(0x2500 + r * 32 + i).unwrap()).collect();
        s.line(&format!("{tiled} {tiled}"));
    }
    s.line_ex("Block elements U+2580-259F", DIM, BG, false, 0);
    let blocks: String = (0x2580..=0x259F)
        .map(|c| char::from_u32(c).unwrap())
        .flat_map(|c| [c, ' '])
        .collect();
    s.line(&blocks);
    let blocks_tiled: String = (0x2580..=0x259F).map(|c| char::from_u32(c).unwrap()).collect();
    s.line(&format!("{blocks_tiled}  ▀▄▀▄▀▄▌▐▌▐ ▖▗▘▝▚▞▙▛▜▟"));
    s.line_ex("Braille U+2800-28FF", DIM, BG, false, 0);
    for r in 0..4 {
        let b: String = (0..64).map(|i| char::from_u32(0x2800 + r * 64 + i).unwrap()).collect();
        s.line(&b);
    }
    s.line_ex(
        "Powerline U+E0B0-E0B3:  \u{E0B0} \u{E0B1} \u{E0B2} \u{E0B3}   seam grids:",
        DIM,
        BG,
        false,
        0,
    );
    for _ in 0..3 {
        s.line("┼┼┼┼┼┼┼┼ ╋╋╋╋╋╋╋╋ ╬╬╬╬╬╬╬╬ ████████ ▓▓▓▓▓▓▓▓ ▒▒▒▒▒▒▒▒ ░░░░░░░░ ⣿⣿⣿⣿⣿⣿⣿⣿ ╱╲╱╲╱╲╱╲ ━━━━━━━━ ║║║║║║║║");
    }
    s
}

fn render(sheet: &Sheet, caches: &mut [GlyphCache]) -> (u32, u32, Vec<u8>) {
    let m = *caches[0].metrics();
    let (cw, ch) = (m.cell_width as i32, m.cell_height as i32);
    let pad = 4;
    let w = sheet.cols as i32 * cw + 2 * pad;
    let h = sheet.rows.len() as i32 * ch + 2 * pad;
    let mut img = vec![0u8; (w * h * 3) as usize];
    for px in img.chunks_mut(3) {
        px.copy_from_slice(&BG);
    }
    // Backgrounds first so text overflowing a cell is not overwritten by the neighbour.
    for (r, row) in sheet.rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            let (x0, y0) = (pad + c as i32 * cw, pad + r as i32 * ch);
            for y in y0..y0 + ch {
                for x in x0..x0 + cw {
                    let i = ((y * w + x) * 3) as usize;
                    img[i..i + 3].copy_from_slice(&cell.bg);
                }
            }
        }
    }
    for (r, row) in sheet.rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            let cache = &mut caches[cell.variant];
            let g = cache.glyph(
                cell.ch,
                GlyphStyle {
                    bold: cell.bold,
                    italic: false,
                },
            );
            if g.is_blank() {
                continue;
            }
            let (x0, y0) = (pad + c as i32 * cw, pad + r as i32 * ch);
            let atlas = cache.atlas();
            for gy in 0..g.rect.height as i32 {
                let y = y0 + g.top + gy;
                // Clip to the row: glyphs may overflow horizontally but not into other rows.
                if y < y0 || y >= y0 + ch {
                    continue;
                }
                for gx in 0..g.rect.width as i32 {
                    let x = x0 + g.left + gx;
                    if x < 0 || x >= w {
                        continue;
                    }
                    let a =
                        atlas.pixels()[((g.rect.y as i32 + gy) * atlas.width() as i32 + g.rect.x as i32 + gx) as usize];
                    let i = ((y * w + x) * 3) as usize;
                    let bg = [img[i], img[i + 1], img[i + 2]];
                    img[i..i + 3].copy_from_slice(&blend(bg, cell.fg, a));
                }
            }
        }
    }
    (w as u32, h as u32, img)
}

fn zoom(w: u32, h: u32, img: &[u8], k: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w * k * h * k * 3) as usize];
    for y in 0..h * k {
        for x in 0..w * k {
            let s = (((y / k) * w + x / k) * 3) as usize;
            let d = ((y * w * k + x) * 3) as usize;
            out[d..d + 3].copy_from_slice(&img[s..s + 3]);
        }
    }
    out
}

fn write_png(path: &Path, w: u32, h: u32, rgb: &[u8]) {
    let f = BufWriter::new(File::create(path).expect("create png"));
    let mut enc = png::Encoder::new(f, w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(rgb).unwrap();
}

/// Large-cell sheet of all procedural glyphs on a checkerboard of cell backgrounds, to
/// inspect shapes and cell coverage.
fn procedural_sheet() -> Sheet {
    let mut s = Sheet::new(32);
    let ranges = [
        (0x2500u32, 0x257Fu32),
        (0x2580, 0x259F),
        (0xE0B0, 0xE0B3),
        (0x2800, 0x28FF),
    ];
    let a: Rgb = [0x1C, 0x20, 0x28];
    let b: Rgb = [0x2A, 0x30, 0x3C];
    for (lo, hi) in ranges {
        let chars: Vec<char> = (lo..=hi).filter_map(char::from_u32).collect();
        for chunk in chars.chunks(32) {
            let text: String = chunk.iter().collect();
            s.line(&text);
            let r = s.rows.len();
            for (i, c) in s.rows.last_mut().unwrap().iter_mut().enumerate() {
                c.bg = if (i + r).is_multiple_of(2) { a } else { b };
            }
        }
    }
    s
}

fn main() {
    let out: PathBuf = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("render_sample_out"));
    std::fs::create_dir_all(&out).unwrap();
    {
        let mut caches = vec![GlyphCache::new(FontSet::jetbrains_mono(), GlyphCacheConfig::new(36))];
        let (w, h, img) = render(&procedural_sheet(), &mut caches);
        let p = out.join("procedural_h36.png");
        write_png(&p, w, h, &img);
        println!("{}", p.display());
    }
    let sheet = build_sheet();
    for cell_h in [10u32, 12, 14, 16, 20] {
        let base = GlyphCacheConfig::new(cell_h);
        let variants = [
            RasterOptions::default(),
            RasterOptions {
                embolden: 0.35,
                ..Default::default()
            },
            RasterOptions {
                hinting: false,
                ..Default::default()
            },
            RasterOptions {
                coverage_gamma: 1.6,
                ..Default::default()
            },
        ];
        let mut caches: Vec<GlyphCache> = variants
            .iter()
            .map(|&raster| GlyphCache::new(FontSet::jetbrains_mono(), GlyphCacheConfig { raster, ..base }))
            .collect();
        let m = *caches[0].metrics();
        let (w, h, img) = render(&sheet, &mut caches);
        let p = out.join(format!("sheet_h{cell_h:02}.png"));
        write_png(&p, w, h, &img);
        let k = 3;
        write_png(
            &out.join(format!("sheet_h{cell_h:02}_x{k}.png")),
            w * k,
            h * k,
            &zoom(w, h, &img, k),
        );
        println!(
            "{}: cell {}x{} font {:.2}px baseline {} underline {}+{} strike {} line {}px atlas {}x{} ({} glyphs)",
            p.display(),
            m.cell_width,
            m.cell_height,
            m.font_size,
            m.baseline,
            m.underline_position,
            m.underline_thickness,
            m.strikeout_position,
            caches[0].line_thickness(),
            caches[0].atlas().width(),
            caches[0].atlas().height(),
            caches[0].len(),
        );
    }
}
