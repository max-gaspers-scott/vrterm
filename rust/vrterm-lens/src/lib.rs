//! `vrterm-lens`: the Cardboard-style viewer model and the head-locked virtual monitor
//! (pure Rust, no GPU, unit-tested on the host).
//!
//! * [`LensConfig`] — viewer parameters (inter-lens distance, screen-to-lens distance,
//!   vertical alignment, field-of-view limits, radial distortion `k1`/`k2`, per-channel
//!   chromatic-aberration scales), monitor parameters (angular width, distance, curvature,
//!   vertical offset, eye separation, aspect), texture density / filter. Presets
//!   ([`presets`]) and `key=value` persistence ([`LensConfig::to_kv`] /
//!   [`LensConfig::from_kv`]).
//! * [`VrGeometry`] — per eye: screen pixel → lens distortion (per color channel) → eye
//!   ray → monitor intersection (flat or cylindrical) → terminal-texture UV. Builds the
//!   [`Mesh`] (the composite pass draws it) and the exact per-pixel map (reference /
//!   fallback for the UV-map path).
//! * [`grid_size`] / [`auto_cell_height`] — terminal size so one texel is about
//!   `1 / density` screen pixels at the monitor center.
//! * [`calib`] — the in-VR calibration screen (parameters, keys, legend text).
//!
//! Conventions: logical pixels are landscape with y down; the left eye uses the left half
//! of the screen. Tan-angles are x right, y up; the eye looks along -z.

pub mod calib;
mod config;
mod model;

pub use config::{
    LensConfig, MonitorParams, Preset, Screen, TextureFilter, VerticalAlignment, ViewerParams,
    preset, presets,
};
pub use model::{
    Distortion, Eye, Mesh, MeshVertex, PixelMap, VrGeometry, auto_cell_height,
    center_px_per_tan, grid_size, target_texture_width,
};

/// Default distortion-mesh resolution (cells per eye per axis).
///
/// 64 keeps the interpolation error of the UVs below ~0.35 texel (~0.25 screen px at the
/// default density) against the exact per-pixel mapping; 48 gives ~0.55 texel. Vertex cost
/// is negligible either way (2 x 65 x 65 vertices).
pub const MESH_CELLS: u32 = 64;

#[cfg(test)]
mod tests {
    use super::calib::{CalibKey, CalibOutcome, Calibration, PARAMS, Param};
    use super::*;

    /// moto g 5G (2024): 1612x720, ~269 dpi.
    fn phone(cfg: &LensConfig) -> Screen {
        cfg.screen(1612, 720, 268.9, 269.4)
    }

    fn geometry(cfg: &LensConfig) -> VrGeometry {
        let s = phone(cfg);
        let (cols, rows) = grid_size(cfg, &s, (9, 20));
        VrGeometry::new(cfg, s, (cols as u32 * 9, rows as u32 * 20))
    }

    #[test]
    fn distortion_inverse_round_trip() {
        for p in presets() {
            let d = Distortion {
                k1: p.viewer.k1,
                k2: p.viewer.k2,
            };
            for i in 0..=300 {
                let r = i as f64 * 0.005; // up to tan 1.5 (56 deg) on the screen
                let e = d.distort(r);
                let back = d.distort_inverse(e);
                assert!((back - r).abs() < 1e-9, "{}: r {r} -> {e} -> {back}", p.name);
            }
        }
        // Pincushion lens => barrel pre-distortion: eye radius grows faster than linear.
        let d = Distortion { k1: 0.34, k2: 0.55 };
        assert!(d.distort(1.0) > 1.8);
        assert_eq!(d.distort_inverse(0.0), 0.0);
        // Negative k (barrel lens) still inverts on its monotonic range.
        let d = Distortion { k1: -0.2, k2: 0.05 };
        for i in 1..100 {
            let r = i as f64 * 0.01;
            assert!((d.distort_inverse(d.distort(r)) - r).abs() < 1e-9);
        }
    }

    #[test]
    fn screen_to_eye_round_trip() {
        let g = geometry(&LensConfig::default());
        for eye in Eye::BOTH {
            for (x, y) in [(100.5, 50.5), (400.0, 360.0), (700.25, 600.75), (1300.0, 100.0)] {
                let t = g.eye_tan(eye, x, y);
                let (bx, by) = g.eye_tan_to_px(eye, t);
                assert!((bx - x).abs() < 1e-6 && (by - y).abs() < 1e-6, "{eye:?} {x},{y}");
            }
        }
    }

    #[test]
    fn lens_centers_follow_viewer_parameters() {
        let cfg = LensConfig::from_preset(&preset("Cardboard v2").unwrap()); // 64 mm, bottom, 35 mm tray
        let g = geometry(&cfg);
        let (ppx, ppy) = g.screen.ppmm();
        let (lx, ly) = g.lens_center_px(Eye::Left);
        let (rx, ry) = g.lens_center_px(Eye::Right);
        assert!(((rx - lx) / ppx as f64 - 64.0).abs() < 1e-4);
        assert!(((lx + rx) / 2.0 - 806.0).abs() < 1e-4);
        assert_eq!(ly, ry);
        assert!(((720.0 - ly) / ppy as f64 - (35.0 - 3.5)).abs() < 1e-4);
        // The lens center sees straight ahead.
        let t = g.eye_tan(Eye::Left, lx, ly);
        assert!(t[0].abs() < 1e-12 && t[1].abs() < 1e-12);
        let mut c = cfg.clone();
        c.viewer.alignment = VerticalAlignment::Center;
        assert_eq!(geometry(&c).lens_center_px(Eye::Right).1, 360.0);
    }

    #[test]
    fn per_channel_scaling() {
        let mut cfg = LensConfig::default();
        cfg.viewer.ca_red = 0.99;
        cfg.viewer.ca_blue = 1.02;
        cfg.monitor.eye_separation_mm = 0.0; // eye on the monitor axis: radial in UV too
        let g = geometry(&cfg);
        let (cx, cy) = g.lens_center_px(Eye::Left);
        for (dx, dy) in [(80.0, 0.0), (-150.0, 90.0), (30.0, -200.0)] {
            let p = g.map(Eye::Left, cx + dx, cy + dy);
            for (c, s) in [(0usize, 0.99f32), (2, 1.02)] {
                for a in 0..2 {
                    let got = p.uv[c][a] - 0.5;
                    let want = (p.uv[1][a] - 0.5) * s;
                    // Flat monitor, eye on axis: uv - 0.5 is linear in tan.
                    assert!((got - want).abs() < 1e-5, "ch {c} axis {a}: {got} vs {want}");
                }
            }
        }
        // Red samples closer to the center, blue further out.
        let p = g.map(Eye::Left, cx + 200.0, cy);
        assert!(p.uv[0][0] < p.uv[1][0] && p.uv[1][0] < p.uv[2][0]);
    }

    #[test]
    fn ray_monitor_intersection() {
        let mut cfg = LensConfig::default();
        cfg.monitor.width_deg = 60.0;
        cfg.monitor.distance_m = 2.0;
        cfg.monitor.eye_separation_mm = 0.0;
        for curvature in [0.0, 0.5, 1.0] {
            cfg.monitor.curvature = curvature;
            let g = VrGeometry::new(&cfg, phone(&cfg), (1000, 500));
            let half = 30f64.to_radians().tan();
            let c = g.ray_uv(Eye::Left, [0.0, 0.0]);
            assert!((c[0] - 0.5).abs() < 1e-9 && (c[1] - 0.5).abs() < 1e-9);
            // The edges subtend exactly the configured angle from the viewer.
            let r = g.ray_uv(Eye::Left, [half, 0.0]);
            let l = g.ray_uv(Eye::Right, [-half, 0.0]);
            assert!((r[0] - 1.0).abs() < 1e-9, "curv {curvature}: {r:?}");
            assert!(l[0].abs() < 1e-9, "curv {curvature}: {l:?}");
            // Up is up (v decreases).
            assert!(g.ray_uv(Eye::Left, [0.0, 0.1])[1] < 0.5);
        }
        // Flat: height from the texture aspect (2:1 -> half the width).
        cfg.monitor.curvature = 0.0;
        let g = VrGeometry::new(&cfg, phone(&cfg), (1000, 500));
        let w = 2.0 * 2.0 * 30f64.to_radians().tan();
        let top = g.ray_uv(Eye::Left, [0.0, (w / 4.0) / 2.0]);
        assert!(top[1].abs() < 1e-9, "{top:?}");
        // Curved: equal arc per angle at the cylinder center (kappa = 1).
        cfg.monitor.curvature = 1.0;
        let g = VrGeometry::new(&cfg, phone(&cfg), (1000, 500));
        let a = g.ray_uv(Eye::Left, [10f64.to_radians().tan(), 0.0])[0];
        let b = g.ray_uv(Eye::Left, [20f64.to_radians().tan(), 0.0])[0];
        assert!(((b - 0.5) - 2.0 * (a - 0.5)).abs() < 1e-9);
        // Stereo: each eye's ray to the monitor center is turned inward.
        cfg.monitor.curvature = 0.0;
        cfg.monitor.eye_separation_mm = 64.0;
        let g = VrGeometry::new(&cfg, phone(&cfg), (1000, 500));
        let t = 0.032 / 2.0;
        assert!((g.ray_uv(Eye::Left, [t, 0.0])[0] - 0.5).abs() < 1e-9);
        assert!((g.ray_uv(Eye::Right, [-t, 0.0])[0] - 0.5).abs() < 1e-9);
        // Vertical offset: the monitor center is up at the offset angle.
        cfg.monitor.vertical_offset_deg = 10.0;
        let g = VrGeometry::new(&cfg, phone(&cfg), (1000, 500));
        let c = g.ray_uv(
            Eye::Left,
            [t / 10f64.to_radians().cos(), 10f64.to_radians().tan()],
        );
        assert!((c[0] - 0.5).abs() < 1e-9 && (c[1] - 0.5).abs() < 1e-9, "{c:?}");
    }

    #[test]
    fn fov_mask_is_soft_and_bounded() {
        let mut cfg = LensConfig::default();
        cfg.viewer.fov_deg = [40.0, 30.0, 35.0, 45.0];
        let g = geometry(&cfg);
        let tan = |deg: f64| deg.to_radians().tan();
        assert_eq!(g.fov_mask(Eye::Left, [0.0, 0.0]), 1.0);
        assert_eq!(g.fov_mask(Eye::Left, [tan(-41.0), 0.0]), 0.0);
        assert_eq!(g.fov_mask(Eye::Left, [tan(-37.0), 0.0]), 1.0);
        assert!((g.fov_mask(Eye::Left, [tan(-39.0), 0.0]) - 0.5).abs() < 1e-6);
        // Mirrored for the right eye (outer = +x).
        assert_eq!(g.fov_mask(Eye::Right, [tan(37.0), 0.0]), 1.0);
        assert_eq!(g.fov_mask(Eye::Right, [tan(-31.0), 0.0]), 0.0);
        assert_eq!(g.fov_mask(Eye::Right, [0.0, tan(-36.0)]), 0.0);
        assert!((g.fov_mask(Eye::Right, [0.0, tan(44.0)]) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn texel_density_matches_target_at_center() {
        for density in [1.0f32, 1.5, 2.0] {
            let cfg = LensConfig {
                density,
                ..Default::default()
            };
            let s = phone(&cfg);
            let tw = target_texture_width(&cfg, &s);
            let tex = (tw.round() as u32, (tw / 1.5).round() as u32);
            let g = VrGeometry::new(&cfg, s, tex);
            for eye in Eye::BOTH {
                let d = g.texels_per_pixel_at_center(eye);
                assert!((d - density as f64).abs() / (density as f64) < 0.02, "{density}: {d}");
            }
        }
        // Grid: ~80 columns with the auto cell height.
        let cfg = LensConfig::default();
        let s = phone(&cfg);
        let width = |h: u32| (h as f32 * 0.4545).round() as u32;
        let h = auto_cell_height(&cfg, &s, width, 80);
        let (cols, rows) = grid_size(&cfg, &s, (width(h), h));
        assert!((80..=90).contains(&cols), "{cols}x{rows} at height {h}");
        let (c2, _) = grid_size(&cfg, &s, (width(h + 1), h + 1));
        assert!(c2 < 80, "h + 1 would still fit 80 columns");
        assert!(rows >= 15, "{cols}x{rows}");
    }

    /// Worst UV error (in texels) of the mesh interpolation vs the exact per-pixel map, in
    /// the visible (monitor and lens) area, split into the central +-25 deg and the rest.
    fn mesh_error(cfg: &LensConfig, n: u32) -> (f64, f64, usize) {
        let g = geometry(cfg);
        let mesh = g.mesh(n);
        let (tw, th) = (g.texture.0 as f64, g.texture.1 as f64);
        let (mut center, mut edge, mut count) = (0f64, 0f64, 0usize);
        let center_tan = 25f64.to_radians().tan() as f32;
        for y in (0..720).step_by(3) {
            for x in (0..1612).step_by(3) {
                let exact = g.map_pixel(x, y);
                if !exact.visible() || exact.mask < 0.99 {
                    continue;
                }
                count += 1;
                let m = mesh.interpolate(x as f32 + 0.5, y as f32 + 0.5);
                let mut err = 0f64;
                for (c, uv) in [m.uv_r, m.uv_g, m.uv_b].iter().enumerate() {
                    let du = (uv[0] - exact.uv[c][0]) as f64 * tw;
                    let dv = (uv[1] - exact.uv[c][1]) as f64 * th;
                    err = err.max(du.hypot(dv));
                }
                if exact.tan[0].abs() < center_tan && exact.tan[1].abs() < center_tan {
                    center = center.max(err);
                } else {
                    edge = edge.max(err);
                }
            }
        }
        (center, edge, count)
    }

    #[test]
    fn mesh_agrees_with_dense_map() {
        let mut cfg = LensConfig::default();
        cfg.viewer.ca_red = 0.995;
        cfg.viewer.ca_blue = 1.012;
        for (curv, voff) in [(0.0, 0.0), (0.6, 5.0)] {
            cfg.monitor.curvature = curv;
            cfg.monitor.vertical_offset_deg = voff;
            let (center, edge, count) = mesh_error(&cfg, MESH_CELLS);
            eprintln!("mesh {MESH_CELLS}: curvature {curv}: center {center:.3} texel, edge {edge:.3} texel ({count} samples)");
            assert!(count > 10_000);
            assert!(center < 0.4, "center error {center} texel");
            assert!(edge < 0.5, "edge error {edge} texel");
        }
        // A coarser mesh is measurably worse (the test can tell).
        let (c8, _, _) = mesh_error(&cfg, 8);
        assert!(c8 > 0.1, "{c8}");
    }

    #[test]
    fn mesh_layout() {
        let g = geometry(&LensConfig::default());
        let m = g.mesh(4);
        assert_eq!(m.vertices.len(), 2 * 25);
        assert_eq!(m.indices.len(), 2 * 16 * 6);
        assert!(m.indices.iter().all(|&i| (i as usize) < m.vertices.len()));
        // Corners of both eye grids cover the screen exactly.
        assert_eq!(m.vertices[0].pos, [0.0, 0.0]);
        assert_eq!(m.vertices[24].pos, [806.0, 720.0]);
        assert_eq!(m.vertices[25].pos, [806.0, 0.0]);
        assert_eq!(m.vertices[49].pos, [1612.0, 720.0]);
        assert_eq!(std::mem::size_of::<MeshVertex>(), 44);
        // Interpolation reproduces vertex values exactly at vertices.
        let v = m.vertices[25 + 6];
        let i = m.interpolate(v.pos[0], v.pos[1]);
        assert!((i.uv_g[0] - v.uv_g[0]).abs() < 1e-6 && (i.mask - v.mask).abs() < 1e-6);
    }

    #[test]
    fn kv_round_trip_and_tolerance() {
        let mut c = LensConfig::from_preset(&presets()[1]);
        c.viewer.k1 = 0.123;
        c.viewer.alignment = VerticalAlignment::Top;
        c.monitor.curvature = 0.35;
        c.screen_width_mm = 151.2;
        c.filter = TextureFilter::CatmullRom;
        c.cell_height = 17;
        let text = c.to_kv();
        assert_eq!(LensConfig::from_kv(&text), c);
        // Garbage, unknown keys and out-of-range values.
        let d = LensConfig::from_kv("k1=abc\nfoo=bar\nmonitor_width_deg=1000\nnonsense\nk2=nan");
        let def = LensConfig::default();
        assert_eq!(d.viewer.k1, def.viewer.k1);
        assert_eq!(d.viewer.k2, def.viewer.k2);
        assert_eq!(d.monitor.width_deg, 140.0);
        assert_eq!(LensConfig::from_kv(""), def);
        // Preset name picks the preset's values as the base.
        let v1 = LensConfig::from_kv("preset=Cardboard v1\n");
        assert_eq!(v1.viewer, preset("Cardboard v1").unwrap().viewer);
    }

    #[test]
    fn screen_size_override() {
        let mut c = LensConfig::default();
        let s = c.screen(1612, 720, 268.9, 269.4);
        assert!((s.width_mm - 152.27).abs() < 0.05 && (s.height_mm - 67.89).abs() < 0.05);
        c.screen_width_mm = 150.0;
        let s = c.screen(1612, 720, 268.9, 269.4);
        assert_eq!(s.width_mm, 150.0);
        assert!((s.height_mm - 150.0 * 720.0 / 1612.0).abs() < 1e-4);
        // Bogus DPI falls back to ~270.
        let s = LensConfig::default().screen(1612, 720, 0.0, f32::NAN);
        assert!((s.width_mm - 151.6).abs() < 0.2);
    }

    #[test]
    fn calibration_keys() {
        let mut cal = Calibration::new(LensConfig::default(), (152.3, 67.9));
        assert_eq!(cal.param(), Param::InterLens);
        assert_eq!(cal.key(CalibKey::Right, false), CalibOutcome::Changed);
        assert_eq!(cal.config.viewer.inter_lens_mm, 63.5);
        cal.key(CalibKey::Left, true);
        assert_eq!(cal.config.viewer.inter_lens_mm, 58.5);
        cal.key(CalibKey::Reset, false);
        assert_eq!(cal.config.viewer.inter_lens_mm, 63.0);
        // Wraps around.
        assert_eq!(cal.key(CalibKey::Up, false), CalibOutcome::Redraw);
        assert_eq!(cal.key(CalibKey::Up, false), CalibOutcome::Redraw);
        assert_eq!(cal.param(), *PARAMS.last().unwrap());
        // Preset cycling.
        cal.key(CalibKey::NextPreset, false);
        assert_eq!(cal.config.preset, "Cardboard v2");
        assert_eq!(cal.config.viewer, preset("Cardboard v2").unwrap().viewer);
        // Every parameter can be adjusted both ways without leaving its range.
        for i in 0..PARAMS.len() {
            cal.selected = i;
            for _ in 0..200 {
                cal.key(CalibKey::Right, true);
            }
            for _ in 0..400 {
                cal.key(CalibKey::Left, true);
            }
            let mut s = cal.config.clone();
            s.sanitize();
            assert_eq!(s, cal.config, "{:?}", cal.param());
            cal.key(CalibKey::Reset, false);
        }
        // Screen width starts from the DPI-derived value.
        cal.selected = PARAMS.iter().position(|p| *p == Param::ScreenWidth).unwrap();
        cal.config.screen_width_mm = 0.0;
        cal.key(CalibKey::Right, false);
        assert!((cal.config.screen_width_mm - 152.5).abs() < 0.01);
        assert_eq!(cal.key(CalibKey::Save, false), CalibOutcome::Save);
        assert_eq!(cal.key(CalibKey::Cancel, false), CalibOutcome::Cancel);
        assert_eq!(cal.original(), &LensConfig::default());
    }

    #[test]
    fn legend_fits_terminal() {
        let cal = Calibration::new(LensConfig::default(), (152.3, 67.9));
        for (cols, rows) in [(80, 24), (100, 30), (40, 10), (20, 6)] {
            let mut t = vrterm_core_free_check::Checker::default();
            t.feed(&cal.legend(cols, rows));
            assert!(t.max_col <= cols && t.max_row <= rows, "{cols}x{rows}: {t:?}");
        }
        let s = String::from_utf8(cal.legend(80, 24)).unwrap();
        assert!(s.contains("Inter-lens dist."));
        assert!(s.contains("63.0 mm"));
    }

    /// Tiny CSI-position tracker (no terminal emulator dependency here).
    mod vrterm_core_free_check {
        #[derive(Debug, Default)]
        pub struct Checker {
            pub max_row: usize,
            pub max_col: usize,
        }

        impl Checker {
            pub fn feed(&mut self, bytes: &[u8]) {
                let s = std::str::from_utf8(bytes).unwrap();
                let mut row = 1;
                let mut col = 1;
                let mut it = s.chars().peekable();
                while let Some(c) = it.next() {
                    if c == '\x1b' {
                        let mut seq = String::new();
                        for d in it.by_ref() {
                            seq.push(d);
                            if d.is_ascii_alphabetic() && d != '[' {
                                break;
                            }
                        }
                        if let Some(p) = seq.strip_prefix('[')
                            && let Some(p) = p.strip_suffix('H')
                            && let Some((r, c)) = p.split_once(';')
                        {
                            row = r.parse().unwrap();
                            col = c.parse().unwrap();
                        }
                        continue;
                    }
                    self.max_row = self.max_row.max(row);
                    self.max_col = self.max_col.max(col);
                    col += 1;
                }
            }
        }
    }
}
