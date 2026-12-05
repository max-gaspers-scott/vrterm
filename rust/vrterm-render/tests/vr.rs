//! VR composite tests (distortion mesh vs dense UV map, prerotation, mipmaps, calibration
//! pattern). Need a Vulkan device (lavapipe is fine); skip with a message otherwise.

use vrterm_core::Terminal;
use vrterm_lens::{Eye, LensConfig, MESH_CELLS, VrGeometry, grid_size};
use vrterm_render::{
    CompositeMode, CompositeSettings, Filter, Pattern, Renderer, RendererConfig, RgbaImage,
    Rotation, UvMap, validation_error_count,
};
use vrterm_text::{FontSet, GlyphCache, GlyphCacheConfig};

const W: u32 = 1612;
const H: u32 = 720;

fn renderer() -> Option<Renderer> {
    match Renderer::new(RendererConfig::default()) {
        Ok(r) => Some(r),
        Err(e) => {
            eprintln!("SKIPPED: no usable Vulkan device ({e})");
            None
        }
    }
}

/// Renderer with a text page sized for the default lens config; returns the geometry.
fn setup(r: &mut Renderer, cfg: &LensConfig, text: &[u8]) -> (VrGeometry, Terminal, GlyphCache) {
    let mut cache = GlyphCache::new(FontSet::jetbrains_mono(), GlyphCacheConfig::new(18));
    let m = *cache.metrics();
    let screen = cfg.screen(W, H, 268.9, 269.4);
    let (cols, rows) = grid_size(cfg, &screen, (m.cell_width, m.cell_height));
    let mut term = Terminal::new(cols, rows);
    term.advance(text);
    r.update_terminal(term.frame(), &mut cache).unwrap();
    let tex = r.terminal_size_px();
    (VrGeometry::new(cfg, screen, tex), term, cache)
}

fn page(cols: usize, rows: usize) -> Vec<u8> {
    let mut s = String::from("\x1b[H\x1b[2J");
    for r in 0..rows {
        let line: String = (0..cols)
            .map(|c| (b'!' + ((r * 7 + c) % 90) as u8) as char)
            .collect();
        s += &format!("\x1b[{};1H\x1b[3{}m{}", r + 1, 1 + r % 7, line);
    }
    s.into_bytes()
}

fn mesh_settings(filter: Filter) -> CompositeSettings {
    CompositeSettings {
        mode: CompositeMode::Mesh,
        filter,
        ..Default::default()
    }
}

fn px(img: &RgbaImage, x: u32, y: u32) -> [i32; 3] {
    let p = img.pixel(x, y);
    [p[0] as i32, p[1] as i32, p[2] as i32]
}

#[test]
fn mesh_matches_dense_uv_map() {
    let Some(mut r) = renderer() else { return };
    let mut cfg = LensConfig::default();
    cfg.viewer.ca_red = 0.996;
    cfg.viewer.ca_blue = 1.01;
    let (g, _term, _cache) = setup(&mut r, &cfg, &page(200, 60));
    r.set_distortion_mesh(Some(g.mesh(MESH_CELLS)));
    r.set_composite_settings(mesh_settings(Filter::Linear));
    let (mesh_img, _) = r.render_offscreen((W, H), Rotation::Identity).unwrap();
    let dense = g.dense();
    r.set_uv_map(Some(UvMap::from_lens(W, H, &dense)));
    r.set_composite_settings(CompositeSettings {
        mode: CompositeMode::UvMap,
        filter: Filter::Linear,
        ..Default::default()
    });
    let (map_img, stats) = r.render_offscreen((W, H), Rotation::Identity).unwrap();
    assert!(stats.uv_map_uploaded);
    let mut diffs = Vec::new();
    for y in 2..H - 2 {
        for x in 2..W - 2 {
            // Compare well inside the monitor and the lens field (no soft edges).
            let inside = (-2i32..=2).all(|d| {
                let a = &dense[(y * W + (x as i32 + d) as u32) as usize];
                let b = &dense[(((y as i32 + d) as u32) * W + x) as usize];
                a.visible() && b.visible() && a.mask > 0.999 && b.mask > 0.999
            });
            if !inside {
                continue;
            }
            let (a, b) = (px(&mesh_img, x, y), px(&map_img, x, y));
            diffs.push((0..3).map(|c| (a[c] - b[c]).abs()).max().unwrap());
        }
    }
    assert!(diffs.len() > 200_000, "{} compared pixels", diffs.len());
    diffs.sort_unstable();
    let mean = diffs.iter().map(|&d| d as f64).sum::<f64>() / diffs.len() as f64;
    let p99 = diffs[diffs.len() * 99 / 100];
    eprintln!(
        "mesh vs dense map: {} px, mean {mean:.2}, p99 {p99}, max {}",
        diffs.len(),
        diffs.last().unwrap()
    );
    // Sub-texel UV differences on high-contrast text edges: small on average.
    assert!(mean < 6.0 && p99 < 80, "mean {mean}, p99 {p99}");
    // Outside the monitor both are black.
    assert_eq!(px(&mesh_img, 1, 1), [0, 0, 0]);
    assert_eq!(px(&map_img, 1, 1), [0, 0, 0]);
    assert_eq!(validation_error_count(), 0);
}

#[test]
fn mesh_prerotation() {
    let Some(mut r) = renderer() else { return };
    let cfg = LensConfig::default();
    let (g, _t, _c) = setup(&mut r, &cfg, &page(200, 60));
    r.set_distortion_mesh(Some(g.mesh(MESH_CELLS)));
    r.set_composite_settings(mesh_settings(Filter::Linear));
    let (base, _) = r.render_offscreen((W, H), Rotation::Identity).unwrap();
    let (rot, _) = r.render_offscreen((W, H), Rotation::Rotate90).unwrap();
    assert_eq!((rot.width, rot.height), (H, W));
    // Rotate90: native (u, v) shows logical (v, 1 - u) -> native pixel (X, Y) shows
    // logical (Y, H - 1 - X).
    // Interpolation round-off differs between the two orientations, so allow tiny
    // differences on a few text edges.
    let (mut bad, mut total, mut worst) = (0, 0, 0);
    for y in (0..H).step_by(7) {
        for x in (0..W).step_by(7) {
            let (a, b) = (px(&base, x, y), px(&rot, H - 1 - y, x));
            let d = (0..3).map(|c| (a[c] - b[c]).abs()).max().unwrap();
            worst = worst.max(d);
            total += 1;
            if d > 2 {
                bad += 1;
            }
        }
    }
    eprintln!("prerotation: {bad}/{total} pixels differ by > 2, worst {worst}");
    assert!(bad * 500 < total, "{bad}/{total} pixels differ (worst {worst})");
}

#[test]
fn trilinear_uses_generated_mipmaps() {
    let Some(mut r) = renderer() else { return };
    let cfg = LensConfig::default();
    let (g, _t, _c) = setup(&mut r, &cfg, &page(200, 60));
    r.set_distortion_mesh(Some(g.mesh(MESH_CELLS)));
    let mut s = mesh_settings(Filter::Trilinear);
    s.lod_bias = 0.0;
    r.set_composite_settings(s);
    let (sharp, _) = r.render_offscreen((W, H), Rotation::Identity).unwrap();
    // Huge bias: everything samples the 1x1 level -> uniform color inside the monitor.
    s.lod_bias = 16.0;
    r.set_composite_settings(s);
    let (flat, _) = r.render_offscreen((W, H), Rotation::Identity).unwrap();
    let (cx, cy) = g.eye_tan_to_px(Eye::Left, [0.0, 0.0]);
    let (cx, cy) = (cx as u32, cy as u32);
    let mut seen_flat = std::collections::HashSet::new();
    let mut seen_sharp = std::collections::HashSet::new();
    for dy in -20i32..20 {
        for dx in -20i32..20 {
            let (x, y) = ((cx as i32 + dx) as u32, (cy as i32 + dy) as u32);
            seen_flat.insert(flat.pixel(x, y));
            seen_sharp.insert(sharp.pixel(x, y));
        }
    }
    assert!(seen_flat.len() <= 3, "{} colors at max LOD", seen_flat.len());
    assert!(seen_sharp.len() > 50, "{} colors at LOD 0", seen_sharp.len());
    // The average is neither black nor the text color.
    let p = flat.pixel(cx, cy);
    assert!(p[0] > 5 && p[0] < 250, "{p:?}");
    assert_eq!(validation_error_count(), 0);
}

#[test]
fn calibration_pattern_marks_lens_centers() {
    let Some(mut r) = renderer() else { return };
    let cfg = LensConfig::default();
    let (g, _t, _c) = setup(&mut r, &cfg, b"\x1b[2J");
    r.set_distortion_mesh(Some(g.mesh(MESH_CELLS)));
    let mut s = mesh_settings(Filter::Trilinear);
    s.pattern = Some(Pattern {
        red_scale: 1.0,
        blue_scale: 1.0,
    });
    r.set_composite_settings(s);
    let (img, _) = r.render_offscreen((W, H), Rotation::Identity).unwrap();
    for eye in Eye::BOTH {
        let (cx, cy) = g.eye_tan_to_px(eye, [0.0, 0.0]);
        // Crosshair: bright on the axes (dimmed behind the legend), dark in between.
        let on = img.pixel(cx as u32, (cy - 30.0) as u32);
        assert!(on[1] > 150, "{eye:?} vertical axis {on:?}");
        let on = img.pixel((cx + 30.0) as u32, cy as u32);
        assert!(on[1] > 150, "{eye:?} horizontal axis {on:?}");
        // Between grid lines (0.05 tan off both axes) it is black.
        let (bx, by) = g.eye_tan_to_px(eye, [0.05, 0.05]);
        assert_eq!(px(&img, bx as u32, by as u32), [0, 0, 0], "{eye:?}");
        // A grid line at tan 0.2 is straight in eye space: hit at several heights.
        for ty in [-0.3, 0.0, 0.25] {
            let (lx, ly) = g.eye_tan_to_px(eye, [0.2, ty]);
            let p = img.pixel(lx.round() as u32, ly as u32).max(img.pixel(lx.round() as u32 - 1, ly as u32));
            assert!(p[1] > 60, "{eye:?} line at tan 0.2, {ty}: {p:?}");
        }
    }
    // Chromatic-aberration scales move the red/blue lines apart from green.
    s.pattern = Some(Pattern {
        red_scale: 0.98,
        blue_scale: 1.02,
    });
    r.set_composite_settings(s);
    let (ca, _) = r.render_offscreen((W, H), Rotation::Identity).unwrap();
    let (lx, ly) = g.eye_tan_to_px(Eye::Left, [0.6, 0.0]);
    let (lx, ly) = (lx.round() as u32, ly as u32 - 40);
    let row: Vec<[u8; 4]> = (lx - 12..lx + 12).map(|x| ca.pixel(x, ly)).collect();
    let argmax = |c: usize| (0..row.len()).max_by_key(|&i| row[i][c]).unwrap();
    assert!(argmax(0) != argmax(2), "red and blue lines coincide: {row:?}");
    assert_eq!(validation_error_count(), 0);
}
