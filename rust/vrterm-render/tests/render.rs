//! Offscreen rendering tests (golden images, composite paths, prerotation, dirty-row
//! tracking). They need a Vulkan device (lavapipe is fine) and skip with a message if
//! there is none.
//!
//! Regenerate the golden PNGs with `VRTERM_BLESS=1 cargo test -p vrterm-render`.

use std::path::PathBuf;

use vrterm_core::Terminal;
use vrterm_render::{
    CompositeMode, CompositeSettings, Filter, Renderer, RendererConfig, RgbaImage, Rotation,
    validation_error_count,
};
use vrterm_text::{FontSet, GlyphCache, GlyphCacheConfig};

fn renderer() -> Option<Renderer> {
    match Renderer::new(RendererConfig::default()) {
        Ok(r) => Some(r),
        Err(e) => {
            eprintln!("SKIPPED: no usable Vulkan device ({e})");
            None
        }
    }
}

fn cache(h: u32) -> GlyphCache {
    GlyphCache::new(FontSet::jetbrains_mono(), GlyphCacheConfig::new(h))
}

/// A compact test page: text, colors, attributes, box drawing, blocks, braille, cursor.
fn page() -> Vec<u8> {
    let mut s = String::from("\x1b[H\x1b[2J");
    s += "\x1b[1mvrterm\x1b[0m golden page  The quick brown fox 0O1lI| gjpqy {}[]()\r\n";
    for i in 0..16 {
        let bg = if i < 8 { 40 + i } else { 100 + i - 8 };
        s += &format!("\x1b[{bg};30m{i:>2}\x1b[0m");
    }
    s += " \x1b[31mred\x1b[32m green\x1b[34m blue\x1b[0m\r\n";
    for x in 0..60 {
        let v = x * 255 / 59;
        s += &format!(
            "\x1b[38;2;{v};{};200m\x1b[48;2;20;{v};{}m\u{2580}",
            255 - v,
            255 - v
        );
    }
    s += "\x1b[0m\r\n";
    s += "\x1b[4munder\x1b[0m \x1b[4:2mdouble\x1b[0m \x1b[4:3m\x1b[58;2;255;0;0mcurl\x1b[0m \x1b[4:4mdots\x1b[0m \x1b[4:5mdash\x1b[0m \x1b[9mstrike\x1b[0m \x1b[7minverse\x1b[0m \x1b[2mdim\x1b[0m\r\n";
    s += "\u{256d}\u{2500}\u{2500}\u{2500}\u{252c}\u{2500}\u{2500}\u{2500}\u{256e} \u{250f}\u{2501}\u{2533}\u{2501}\u{2513} \u{2554}\u{2550}\u{2566}\u{2550}\u{2557} \u{2581}\u{2582}\u{2583}\u{2584}\u{2585}\u{2586}\u{2587}\u{2588} \u{2591}\u{2592}\u{2593} \u{28ff}\u{28f6}\u{28e4}\u{28c0}\u{2840}\r\n";
    s += "\u{2502} a \u{2502} b \u{2502} \u{2523}\u{2501}\u{254b}\u{2501}\u{252b} \u{2560}\u{2550}\u{256c}\u{2550}\u{2563} \u{258f}\u{258e}\u{258d}\u{258c}\u{258b}\u{258a}\u{2589} \u{2596}\u{2597}\u{2598}\u{259d}\u{259a}\u{259e}\r\n";
    s += "\u{2570}\u{2500}\u{2500}\u{2500}\u{2534}\u{2500}\u{2500}\u{2500}\u{256f} \u{2517}\u{2501}\u{253b}\u{2501}\u{251b} \u{255a}\u{2550}\u{2569}\u{2550}\u{255d} caf\u{e9} \u{2192} \u{2264} [\u{f015}]\r\n";
    s += "\x1b[48;2;140;170;238;38;2;35;38;52m NORMAL \x1b[38;2;140;170;238;48;2;81;87;109m\u{e0b0}\x1b[38;2;198;208;245m main \x1b[0m\r\n";
    s += "$ ls -la";
    s.into_bytes()
}

const COLS: usize = 64;
const ROWS: usize = 9;

fn page_terminal() -> Terminal {
    let mut t = Terminal::new(COLS, ROWS);
    t.advance(&page());
    t
}

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn load_png(path: &PathBuf) -> Option<RgbaImage> {
    let f = std::fs::File::open(path).ok()?;
    let mut reader = png::Decoder::new(std::io::BufReader::new(f))
        .read_info()
        .ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let pixels = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => buf[..info.buffer_size()]
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        _ => return None,
    };
    Some(RgbaImage {
        width: info.width,
        height: info.height,
        pixels,
    })
}

fn save_png(path: &PathBuf, img: &RgbaImage) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let f = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), img.width, img.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .unwrap()
        .write_image_data(&img.pixels)
        .unwrap();
}

/// (max channel difference, number of channel values differing by more than `tol`)
fn diff(a: &RgbaImage, b: &RgbaImage, tol: i32) -> (i32, usize) {
    assert_eq!(
        (a.width, a.height),
        (b.width, b.height),
        "image sizes differ"
    );
    let mut worst = 0;
    let mut bad = 0;
    for (x, y) in a.pixels.iter().zip(&b.pixels) {
        let d = (*x as i32 - *y as i32).abs();
        worst = worst.max(d);
        if d > tol {
            bad += 1;
        }
    }
    (worst, bad)
}

fn check_golden(name: &str, img: &RgbaImage) {
    let path = golden_dir().join(format!("{name}.png"));
    let bless = std::env::var_os("VRTERM_BLESS").is_some();
    match load_png(&path) {
        Some(golden) if !bless => {
            // Small tolerance for rasterizer/rounding differences between drivers.
            let (worst, bad) = diff(img, &golden, 2);
            let limit = img.pixels.len() / 1000; // 0.1 %
            if bad > limit {
                let actual = std::env::temp_dir().join(format!("vrterm-{name}-actual.png"));
                save_png(&actual, img);
                panic!(
                    "{name}: {bad} channel values differ by > 2 (worst {worst}); actual written to {}",
                    actual.display()
                );
            }
        }
        _ => {
            save_png(&path, img);
            eprintln!("wrote golden image {}", path.display());
        }
    }
}

fn settings(
    mode: CompositeMode,
    filter: Filter,
    scale: f32,
    offset: [f32; 2],
) -> CompositeSettings {
    CompositeSettings {
        mode,
        filter,
        scale,
        offset,
        ..Default::default()
    }
}

#[test]
fn golden_page() {
    let Some(mut r) = renderer() else { return };
    // One renderer for all sizes: also exercises terminal texture recreation.
    for h in [10, 14, 20] {
        let mut term = page_terminal();
        let mut c = cache(h);
        r.update_terminal(term.frame(), &mut c).unwrap();
        let (tw, th) = r.terminal_size_px();
        // Margins on every side show the background color.
        r.set_composite_settings(settings(
            CompositeMode::Direct,
            Filter::Nearest,
            1.0,
            [5.0, 3.0],
        ));
        let (img, stats) = r
            .render_offscreen((tw + 9, th + 7), Rotation::Identity)
            .unwrap();
        assert!(stats.terminal_quads > 0);
        check_golden(&format!("page_h{h}"), &img);
    }
    assert_eq!(validation_error_count(), 0);
}

#[test]
fn uv_map_path_matches_direct_path() {
    let Some(mut r) = renderer() else { return };
    let mut term = page_terminal();
    let mut c = cache(14);
    r.update_terminal(term.frame(), &mut c).unwrap();
    let (tw, th) = r.terminal_size_px();
    // (filter, scale, offset, max allowed channel difference)
    //
    // Nearest at integer scale must be identical. With linear filtering the unorm16 UV
    // quantization (<= 0.005 texel here) plus the sampler's sub-texel precision can give
    // a dark pixel next to a bright one a tiny linear-light weight, which the sRGB
    // encoding amplifies (0.4 % linear ~ 12/255 sRGB near black), so only the mean error
    // is held tight there.
    for (filter, scale, offset, worst_allowed) in [
        (Filter::Nearest, 1.0, [4.0, 2.0], 0),
        (Filter::Nearest, 2.0, [3.0, 5.0], 0),
        (Filter::Linear, 1.0, [0.0, 0.0], 16),
        (Filter::Linear, 1.37, [7.5, 1.25], 16),
    ] {
        let size = (
            (tw as f32 * scale) as u32 + 12,
            (th as f32 * scale) as u32 + 8,
        );
        r.set_composite_settings(settings(CompositeMode::Direct, filter, scale, offset));
        let (direct, _) = r.render_offscreen(size, Rotation::Identity).unwrap();
        r.set_composite_settings(settings(CompositeMode::UvMap, filter, scale, offset));
        let (mapped, stats) = r.render_offscreen(size, Rotation::Identity).unwrap();
        assert!(stats.uv_map_uploaded);
        let (worst, _) = diff(&direct, &mapped, 0);
        let mean = direct
            .pixels
            .iter()
            .zip(&mapped.pixels)
            .map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs() as f64)
            .sum::<f64>()
            / direct.pixels.len() as f64;
        assert!(
            worst <= worst_allowed && mean < 0.1,
            "{filter:?} x{scale}: worst {worst}, mean {mean:.4}"
        );
        // Same settings again: the map is not regenerated.
        let (_, stats) = r.render_offscreen(size, Rotation::Identity).unwrap();
        assert!(!stats.uv_map_uploaded);
    }
}

#[test]
fn nearest_scale_2_is_pixel_replication() {
    let Some(mut r) = renderer() else { return };
    let mut term = page_terminal();
    let mut c = cache(12);
    r.update_terminal(term.frame(), &mut c).unwrap();
    let (tw, th) = r.terminal_size_px();
    let (one, _) = r.render_offscreen((tw, th), Rotation::Identity).unwrap();
    r.set_composite_settings(settings(
        CompositeMode::Direct,
        Filter::Nearest,
        2.0,
        [0.0, 0.0],
    ));
    let (two, _) = r
        .render_offscreen((tw * 2, th * 2), Rotation::Identity)
        .unwrap();
    for y in 0..th * 2 {
        for x in 0..tw * 2 {
            assert_eq!(two.pixel(x, y), one.pixel(x / 2, y / 2), "at {x},{y}");
        }
    }
}

#[test]
fn prerotation_rotates_content_clockwise() {
    let Some(mut r) = renderer() else { return };
    let mut term = page_terminal();
    let mut c = cache(11);
    r.update_terminal(term.frame(), &mut c).unwrap();
    let (tw, th) = r.terminal_size_px();
    let size = (tw + 6, th + 4);
    for mode in [CompositeMode::Direct, CompositeMode::UvMap] {
        r.set_composite_settings(settings(mode, Filter::Nearest, 1.0, [3.0, 2.0]));
        let (base, _) = r.render_offscreen(size, Rotation::Identity).unwrap();
        let (w, h) = (base.width, base.height);
        for rot in [Rotation::Rotate90, Rotation::Rotate180, Rotation::Rotate270] {
            let (img, _) = r.render_offscreen(size, rot).unwrap();
            assert_eq!((img.width, img.height), rot.native_extent((w, h)));
            for y in 0..h {
                for x in 0..w {
                    // Where logical pixel (x, y) lands in the native image.
                    let (nx, ny) = match rot {
                        Rotation::Rotate90 => (h - 1 - y, x),
                        Rotation::Rotate180 => (w - 1 - x, h - 1 - y),
                        Rotation::Rotate270 => (y, w - 1 - x),
                        Rotation::Identity => (x, y),
                    };
                    assert_eq!(
                        img.pixel(nx, ny),
                        base.pixel(x, y),
                        "{mode:?} {rot:?} at {x},{y}"
                    );
                }
            }
        }
    }
}

#[test]
fn update_without_changes_records_no_work() {
    let Some(mut r) = renderer() else { return };
    let mut term = page_terminal();
    let mut c = cache(14);
    let first = r.update_terminal(term.frame(), &mut c).unwrap();
    assert!(first.full_redraw && first.rows == ROWS as u32 && first.atlas_upload_bytes > 0);
    assert!(r.has_pending_terminal_work());
    let (tw, th) = r.terminal_size_px();
    let (_, stats) = r.render_offscreen((tw, th), Rotation::Identity).unwrap();
    assert!(stats.terminal_quads > 0);
    assert!(!r.has_pending_terminal_work());

    // Nothing changed: the update is a no-op and the next frame records no terminal pass.
    let second = r.update_terminal(term.frame(), &mut c).unwrap();
    assert!(second.is_noop(), "{second:?}");
    assert_eq!(second.instances, 0);
    assert!(!r.has_pending_terminal_work());
    let (_, stats) = r.render_offscreen((tw, th), Rotation::Identity).unwrap();
    assert_eq!(stats.terminal_quads, 0);

    // Same bytes rewritten (screen content identical): still nothing to do.
    term.advance(b"\x1b[1;1H\x1b[1mvrterm\x1b[0m\x1b[9;9H");
    let third = r.update_terminal(term.frame(), &mut c).unwrap();
    assert!(third.is_noop(), "{third:?}");
}

#[test]
fn cursor_move_redraws_only_old_and_new_rows() {
    let Some(mut r) = renderer() else { return };
    let mut term = page_terminal();
    let mut c = cache(14);
    r.update_terminal(term.frame(), &mut c).unwrap();
    let (tw, th) = r.terminal_size_px();
    r.render_offscreen((tw, th), Rotation::Identity).unwrap();
    term.advance(b"\x1b[3;5H"); // cursor from row 8 to row 2, no content change
    let frame = term.frame();
    assert!(!frame.any_dirty());
    let stats = r.update_terminal(frame, &mut c).unwrap();
    assert_eq!(stats.rows, 2);
    assert!(!stats.full_redraw);
    // Blink-off phase hides the cursor: one row.
    r.render_offscreen((tw, th), Rotation::Identity).unwrap();
    r.set_cursor_display(vrterm_render::CursorDisplay {
        blink_on: false,
        focused: true,
    });
    let stats = r.update_terminal(term.frame(), &mut c).unwrap();
    assert_eq!(stats.rows, 1);
}

/// Replays `bytes` into a new terminal and renders it with a brand-new renderer + cache
/// (full redraw).
fn fresh_render(cols: usize, rows: usize, bytes: &[u8], cfg: GlyphCacheConfig) -> RgbaImage {
    let mut term = Terminal::new(cols, rows);
    term.advance(bytes);
    let mut r = renderer().unwrap();
    let mut c = GlyphCache::new(FontSet::jetbrains_mono(), cfg);
    r.update_terminal(term.frame(), &mut c).unwrap();
    r.read_terminal_texture().unwrap().unwrap()
}

#[test]
fn incremental_updates_match_full_redraw() {
    let Some(mut r) = renderer() else { return };
    let mut term = page_terminal();
    let mut history = page();
    let cfg = GlyphCacheConfig::new(13);
    let mut c = GlyphCache::new(FontSet::jetbrains_mono(), cfg);
    r.update_terminal(term.frame(), &mut c).unwrap();
    let (tw, th) = r.terminal_size_px();
    r.render_offscreen((tw, th), Rotation::Identity).unwrap();

    let steps: &[&[u8]] = &[
        b"\x1b[2;3H\x1b[45mX\x1b[0m",            // one cell, color change
        b"\x1b[9;1H\r\nscrolled \x1b[1mbold\x1b[0m", // scroll the whole screen
        b"\x1b[4 q\x1b[5;10H",                    // cursor shape + move only
        "\x1b[1;1H\x1b[2K\u{2554}\u{2550}\u{2557} new glyphs: \u{2603}\u{263a} \u{3b1}\u{3b2}\u{3b3}".as_bytes(),
        b"\x1b[?25l",                             // hide cursor
        b"\x1b[?25h\x1b[6 q\x1b[7;20H\x1b[31;43mtail\x1b[0m",
    ];
    for (i, step) in steps.iter().enumerate() {
        term.advance(step);
        history.extend_from_slice(step);
        let stats = r.update_terminal(term.frame(), &mut c).unwrap();
        assert!(!stats.full_redraw, "step {i} caused a full redraw");
        // Render every other step only, so multiple updates accumulate before a frame.
        if i % 2 == 1 {
            r.render_offscreen((tw, th), Rotation::Identity).unwrap();
        }
        let incremental = r.read_terminal_texture().unwrap().unwrap();
        let full = fresh_render(COLS, ROWS, &history, cfg);
        let (worst, bad) = diff(&incremental, &full, 0);
        assert_eq!(
            bad, 0,
            "step {i}: incremental differs from full redraw (worst {worst})"
        );
    }
}

fn chars(range: std::ops::RangeInclusive<char>, cols: usize) -> String {
    let mut s = String::from("\x1b[H\x1b[2J");
    for (i, ch) in range.enumerate() {
        if i > 0 && i % cols == 0 {
            s += "\r\n";
        }
        s.push(ch);
    }
    s
}

#[test]
fn atlas_overflow_and_growth_are_handled() {
    let Some(mut r) = renderer() else { return };
    let cols = 64;
    // Atlas for ~170 glyphs at this size. Screen A fills it with ~150 glyphs, screen B
    // needs 128 different ones: the atlas overflows (and is cleared) in the middle of
    // building B's quads, which must then be rebuilt against the fresh atlas.
    let a = chars('!'..='\u{b6}', cols);
    let b = chars('\u{2500}'..='\u{257f}', cols);
    // Measure how many atlas rows screen A needs, then size the atlas to just that.
    let rows_needed = |text: &str| {
        let cfg = GlyphCacheConfig {
            atlas_width: 256,
            atlas_height: 4096,
            atlas_max_height: 4096,
            ..GlyphCacheConfig::new(16)
        };
        let mut c = GlyphCache::new(FontSet::jetbrains_mono(), cfg);
        let mut t = Terminal::new(cols, 4);
        t.advance(text.as_bytes());
        let f = t.frame();
        for row in 0..f.rows() {
            for cell in f.row(row) {
                c.glyph(cell.ch, vrterm_text::GlyphStyle::REGULAR);
            }
        }
        (c.atlas().usage() * 4096.0).ceil() as u32
    };
    let (need_a, need_b) = (rows_needed(&a), rows_needed(&b));
    let max = need_a.max(need_b) + 4;
    assert!(max < need_a + need_b, "screens too small for this test");
    let small = GlyphCacheConfig {
        atlas_width: 256,
        atlas_height: 16,
        atlas_max_height: max,
        ..GlyphCacheConfig::new(16)
    };
    let mut c = GlyphCache::new(FontSet::jetbrains_mono(), small);
    let mut term = Terminal::new(cols, 4);
    term.advance(a.as_bytes());
    r.update_terminal(term.frame(), &mut c).unwrap();
    assert_eq!(c.atlas().generation(), 0, "screen A alone must fit");
    assert!(c.atlas().height() > 16, "screen A must grow the atlas");
    let got = r.read_terminal_texture().unwrap().unwrap();
    let big = GlyphCacheConfig::new(16);
    assert_eq!(
        diff(&got, &fresh_render(cols, 4, a.as_bytes(), big), 0).1,
        0,
        "after growth"
    );

    term.advance(b.as_bytes());
    let stats = r.update_terminal(term.frame(), &mut c).unwrap();
    assert!(
        c.atlas().generation() > 0,
        "test did not overflow the atlas"
    );
    assert!(stats.full_redraw);
    let got = r.read_terminal_texture().unwrap().unwrap();
    let mut both = a.clone().into_bytes();
    both.extend_from_slice(b.as_bytes());
    let (worst, bad) = diff(&got, &fresh_render(cols, 4, &both, big), 0);
    assert_eq!(bad, 0, "after overflow: worst {worst}");

    // Back to A: every glyph must be re-rasterized into the cleared atlas.
    term.advance(a.as_bytes());
    r.update_terminal(term.frame(), &mut c).unwrap();
    let got = r.read_terminal_texture().unwrap().unwrap();
    both.extend_from_slice(a.as_bytes());
    assert_eq!(
        diff(&got, &fresh_render(cols, 4, &both, big), 0).1,
        0,
        "after re-fill"
    );
}
