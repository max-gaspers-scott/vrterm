//! Lens + virtual-monitor geometry: screen pixel -> lens distortion (per color channel) ->
//! eye ray -> monitor intersection -> terminal texture UV. Plus the distortion mesh, the
//! dense per-pixel reference map and the terminal grid sizing.

use crate::config::{LensConfig, Screen, VerticalAlignment};

/// Cardboard polynomial radial distortion, `r' = r (1 + k1 r^2 + k2 r^4)`.
///
/// `r` is the tan-angle of a screen point seen from the lens center (screen offset /
/// screen-to-lens distance); `r'` is the tan-angle of the ray the eye sees it along. The
/// pre-distortion we render is therefore barrel shaped (it cancels the lens's pincushion).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Distortion {
    pub k1: f32,
    pub k2: f32,
}

impl Distortion {
    pub fn factor(&self, r2: f64) -> f64 {
        1.0 + r2 * (self.k1 as f64 + r2 * self.k2 as f64)
    }

    /// Screen tan-angle radius -> eye tan-angle radius.
    pub fn distort(&self, r: f64) -> f64 {
        r * self.factor(r * r)
    }

    fn derivative(&self, r: f64) -> f64 {
        let r2 = r * r;
        1.0 + 3.0 * self.k1 as f64 * r2 + 5.0 * self.k2 as f64 * r2 * r2
    }

    /// Eye tan-angle radius -> screen tan-angle radius (inverse of [`distort`]; Newton with a
    /// bisection fallback). Valid on the monotonic part of the polynomial, which covers
    /// every sane coefficient set over the visible range.
    ///
    /// [`distort`]: Self::distort
    pub fn distort_inverse(&self, r_eye: f64) -> f64 {
        if r_eye <= 0.0 {
            return 0.0;
        }
        let mut r = r_eye;
        for _ in 0..40 {
            let e = self.distort(r) - r_eye;
            if e.abs() < 1e-12 {
                return r;
            }
            let d = self.derivative(r);
            if d <= 1e-6 {
                break;
            }
            let next = r - e / d;
            if !(next.is_finite() && next > 0.0) {
                break;
            }
            r = next;
        }
        if (self.distort(r) - r_eye).abs() < 1e-9 {
            return r;
        }
        // Bisection on [0, hi] (monotonic region assumed).
        let (mut lo, mut hi) = (0.0f64, r_eye.max(1.0));
        while self.distort(hi) < r_eye && hi < 1e3 {
            hi *= 2.0;
        }
        for _ in 0..100 {
            let mid = 0.5 * (lo + hi);
            if self.distort(mid) < r_eye {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Eye {
    Left,
    Right,
}

impl Eye {
    pub const BOTH: [Eye; 2] = [Eye::Left, Eye::Right];

    /// -1 for the left eye, +1 for the right eye.
    pub fn sign(self) -> f64 {
        match self {
            Eye::Left => -1.0,
            Eye::Right => 1.0,
        }
    }
}

/// Everything the composite needs to know about one screen point.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PixelMap {
    /// Terminal texture UV per color channel (unclamped; outside `[0, 1]` = off the
    /// monitor).
    pub uv: [[f32; 2]; 3],
    /// Eye tan-angle (green channel) relative to this eye's lens axis; x right, y up.
    pub tan: [f32; 2],
    /// Lens field-of-view mask, 1 inside, 0 outside, soft over ~2 degrees.
    pub mask: f32,
}

impl PixelMap {
    /// Inside the monitor (green channel) and the lens field of view.
    pub fn visible(&self) -> bool {
        let [u, v] = self.uv[1];
        self.mask > 0.5 && (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v)
    }
}

/// One distortion-mesh vertex, laid out for a vertex buffer (11 x f32 = 44 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MeshVertex {
    /// Logical (landscape) pixel position.
    pub pos: [f32; 2],
    pub uv_r: [f32; 2],
    pub uv_g: [f32; 2],
    pub uv_b: [f32; 2],
    /// Green-channel eye tan-angle (calibration pattern).
    pub tan: [f32; 2],
    pub mask: f32,
}

/// Side-by-side distortion mesh: per eye a regular `(n + 1) x (n + 1)` vertex grid over the
/// eye's half of the screen, two triangles per cell (diagonal from the top-right to the
/// bottom-left corner).
#[derive(Clone, Debug, PartialEq)]
pub struct Mesh {
    pub vertices: Vec<MeshVertex>,
    pub indices: Vec<u32>,
    /// Cells per eye per axis.
    pub n: u32,
    /// Logical output size the mesh covers.
    pub width: u32,
    pub height: u32,
}

impl Mesh {
    /// CPU reference of what the rasterizer interpolates at logical point `(x, y)`
    /// (linear interpolation in the containing triangle).
    pub fn interpolate(&self, x: f32, y: f32) -> MeshVertex {
        let half = self.width as f32 / 2.0;
        let (eye, x0) = if x < half { (0, 0.0) } else { (1, half) };
        let n = self.n as usize;
        let fx = ((x - x0) / half * n as f32).clamp(0.0, n as f32 - 1e-4);
        let fy = (y / self.height as f32 * n as f32).clamp(0.0, n as f32 - 1e-4);
        let (i, j) = (fx.floor() as usize, fy.floor() as usize);
        let (tx, ty) = (fx - i as f32, fy - j as f32);
        let base = eye * (n + 1) * (n + 1);
        let at = |ii: usize, jj: usize| self.vertices[base + jj * (n + 1) + ii];
        let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1));
        let lerp = |p: &MeshVertex, q: &MeshVertex, r: &MeshVertex, s: f32, t: f32| {
            // p + s (q - p) + t (r - p)
            let l2 = |p: [f32; 2], q: [f32; 2], r: [f32; 2]| {
                [
                    p[0] + s * (q[0] - p[0]) + t * (r[0] - p[0]),
                    p[1] + s * (q[1] - p[1]) + t * (r[1] - p[1]),
                ]
            };
            MeshVertex {
                pos: l2(p.pos, q.pos, r.pos),
                uv_r: l2(p.uv_r, q.uv_r, r.uv_r),
                uv_g: l2(p.uv_g, q.uv_g, r.uv_g),
                uv_b: l2(p.uv_b, q.uv_b, r.uv_b),
                tan: l2(p.tan, q.tan, r.tan),
                mask: p.mask + s * (q.mask - p.mask) + t * (r.mask - p.mask),
            }
        };
        if tx + ty <= 1.0 {
            lerp(&a, &b, &c, tx, ty)
        } else {
            lerp(&d, &c, &b, 1.0 - tx, 1.0 - ty)
        }
    }
}

/// Lens + monitor geometry for one screen and one terminal texture size.
#[derive(Clone, Debug)]
pub struct VrGeometry {
    pub config: LensConfig,
    pub screen: Screen,
    /// Terminal texture size in texels (sets the monitor aspect).
    pub texture: (u32, u32),
    dist: Distortion,
    ppmm: (f64, f64),
    /// Monitor width / height in the monitor's own units (m; arc length when curved).
    mon_w: f64,
    mon_h: f64,
    /// Cylinder radius (m) or 0 for flat.
    radius: f64,
}

/// Monitor width (m; arc length if curved) for the configured angular width, distance
/// and curvature.
fn monitor_width(c: &LensConfig) -> (f64, f64) {
    let m = &c.monitor;
    let d = m.distance_m as f64;
    let beta = (m.width_deg as f64 / 2.0).to_radians();
    let k = m.curvature as f64;
    if k < 1e-3 {
        return (2.0 * d * beta.tan(), 0.0);
    }
    let r = d / k;
    let cz = r - d;
    let cb = beta.cos();
    let s = -cz * cb + (cz * cz * cb * cb - cz * cz + r * r).sqrt();
    let alpha = (s * beta.sin()).atan2(cz + s * cb);
    (2.0 * r * alpha, r)
}

/// Screen pixels per tan-angle unit at the lens center (horizontal).
pub fn center_px_per_tan(config: &LensConfig, screen: &Screen) -> f32 {
    config.viewer.screen_to_lens_mm * screen.ppmm().0
}

/// Terminal texture width (texels) that gives `config.density` texels per screen pixel at
/// the monitor center.
pub fn target_texture_width(config: &LensConfig, screen: &Screen) -> f32 {
    let (w, _) = monitor_width(config);
    let tan_width = w / config.monitor.distance_m as f64;
    config.density * center_px_per_tan(config, screen) * tan_width as f32
}

/// Terminal grid for VR: `(cols, rows)` for a cell of `cell` texels.
pub fn grid_size(config: &LensConfig, screen: &Screen, cell: (u32, u32)) -> (usize, usize) {
    let tw = target_texture_width(config, screen);
    let th = tw / config.monitor.aspect;
    let cols = (tw / cell.0.max(1) as f32).floor().max(10.0) as usize;
    let rows = (th / cell.1.max(1) as f32).floor().max(4.0) as usize;
    (cols, rows)
}

/// Largest cell height (texels, 6..=64) that still gives at least `target_cols` columns;
/// `cell_width(h)` is the font's cell width at height `h`.
pub fn auto_cell_height(
    config: &LensConfig,
    screen: &Screen,
    cell_width: impl Fn(u32) -> u32,
    target_cols: u32,
) -> u32 {
    let tw = target_texture_width(config, screen);
    (6..=64u32)
        .rev()
        .find(|&h| tw / cell_width(h).max(1) as f32 >= target_cols as f32)
        .unwrap_or(6)
}

impl VrGeometry {
    pub fn new(config: &LensConfig, screen: Screen, texture: (u32, u32)) -> VrGeometry {
        let (mon_w, radius) = monitor_width(config);
        let aspect = texture.0.max(1) as f64 / texture.1.max(1) as f64;
        let (px, py) = screen.ppmm();
        VrGeometry {
            config: config.clone(),
            screen,
            texture,
            dist: Distortion {
                k1: config.viewer.k1,
                k2: config.viewer.k2,
            },
            ppmm: (px as f64, py as f64),
            mon_w,
            mon_h: mon_w / aspect,
            radius,
        }
    }

    /// Logical x range `[x0, x1)` of an eye's viewport.
    pub fn viewport(&self, eye: Eye) -> (f32, f32) {
        let half = self.screen.width_px as f32 / 2.0;
        match eye {
            Eye::Left => (0.0, half),
            Eye::Right => (half, self.screen.width_px as f32),
        }
    }

    /// Lens center in logical pixels (y down).
    pub fn lens_center_px(&self, eye: Eye) -> (f64, f64) {
        let v = &self.config.viewer;
        let w = self.screen.width_px as f64;
        let h = self.screen.height_px as f64;
        let cx = w / 2.0 + eye.sign() * v.inter_lens_mm as f64 / 2.0 * self.ppmm.0;
        let from_edge = (v.tray_to_lens_mm - self.config.bezel_mm) as f64 * self.ppmm.1;
        let cy = match v.alignment {
            VerticalAlignment::Bottom => h - from_edge,
            VerticalAlignment::Center => h / 2.0,
            VerticalAlignment::Top => from_edge,
        };
        (cx, cy)
    }

    /// Undistorted screen tan-angle of logical pixel position `(x, y)` (x right, y up).
    pub fn screen_tan(&self, eye: Eye, x: f64, y: f64) -> [f64; 2] {
        let (cx, cy) = self.lens_center_px(eye);
        let s2l = self.config.viewer.screen_to_lens_mm as f64;
        [
            (x - cx) / self.ppmm.0 / s2l,
            (cy - y) / self.ppmm.1 / s2l,
        ]
    }

    /// Eye (green) tan-angle for logical pixel position `(x, y)`.
    pub fn eye_tan(&self, eye: Eye, x: f64, y: f64) -> [f64; 2] {
        let t = self.screen_tan(eye, x, y);
        let f = self.dist.factor(t[0] * t[0] + t[1] * t[1]);
        [t[0] * f, t[1] * f]
    }

    /// Logical pixel position showing eye tan-angle `t` (inverse of [`eye_tan`]).
    ///
    /// [`eye_tan`]: Self::eye_tan
    pub fn eye_tan_to_px(&self, eye: Eye, t: [f64; 2]) -> (f64, f64) {
        let r = (t[0] * t[0] + t[1] * t[1]).sqrt();
        let s = if r > 0.0 {
            self.dist.distort_inverse(r) / r
        } else {
            1.0
        };
        let (cx, cy) = self.lens_center_px(eye);
        let s2l = self.config.viewer.screen_to_lens_mm as f64;
        (
            cx + t[0] * s * s2l * self.ppmm.0,
            cy - t[1] * s * s2l * self.ppmm.1,
        )
    }

    /// Field-of-view mask for an eye tan-angle (1 inside, 0 outside, 2 degree soft edge).
    pub fn fov_mask(&self, eye: Eye, t: [f64; 2]) -> f32 {
        let f = &self.config.viewer.fov_deg;
        let (left, right) = match eye {
            Eye::Left => (f[0], f[1]),
            Eye::Right => (f[1], f[0]),
        };
        let ax = t[0].atan().to_degrees();
        let ay = t[1].atan().to_degrees();
        let inside = (left as f64 + ax)
            .min(right as f64 - ax)
            .min(f[2] as f64 + ay)
            .min(f[3] as f64 - ay);
        const SOFT: f64 = 2.0;
        let x = (inside / SOFT).clamp(0.0, 1.0);
        (x * x * (3.0 - 2.0 * x)) as f32
    }

    /// Terminal UV hit by the ray from `eye` along eye tan-angle `t` (unclamped).
    pub fn ray_uv(&self, eye: Eye, t: [f64; 2]) -> [f64; 2] {
        let m = &self.config.monitor;
        let d = m.distance_m as f64;
        let ox = eye.sign() * m.eye_separation_mm as f64 / 2000.0;
        let phi = (m.vertical_offset_deg as f64).to_radians();
        let (sp, cp) = phi.sin_cos();
        // Ray direction (t.x, t.y, -1), rotated into the monitor frame (pitch by -phi).
        let dx = t[0];
        let dy = t[1] * cp - sp;
        let mut dz = -t[1] * sp - cp;
        let (x, y) = if self.radius == 0.0 {
            if dz > -1e-4 {
                dz = -1e-4;
            }
            let s = d / -dz;
            (ox + s * dx, s * dy)
        } else {
            let r = self.radius;
            let cz = r - d;
            let a = dx * dx + dz * dz;
            let b = 2.0 * (ox * dx - cz * dz);
            let c = ox * ox + cz * cz - r * r;
            let disc = (b * b - 4.0 * a * c).max(0.0);
            let s = (-b + disc.sqrt()) / (2.0 * a.max(1e-12));
            let px = ox + s * dx;
            let pz = s * dz;
            let alpha = px.atan2(cz - pz);
            (r * alpha, s * dy)
        };
        [x / self.mon_w + 0.5, 0.5 - y / self.mon_h]
    }

    /// Full mapping for logical position `(x, y)` (pixel centers are at `+0.5`).
    pub fn map(&self, eye: Eye, x: f64, y: f64) -> PixelMap {
        let t = self.eye_tan(eye, x, y);
        let v = &self.config.viewer;
        let uv_at = |s: f64| {
            let uv = self.ray_uv(eye, [t[0] * s, t[1] * s]);
            [uv[0] as f32, uv[1] as f32]
        };
        PixelMap {
            uv: [uv_at(v.ca_red as f64), uv_at(1.0), uv_at(v.ca_blue as f64)],
            tan: [t[0] as f32, t[1] as f32],
            mask: self.fov_mask(eye, t),
        }
    }

    /// Mapping for the logical pixel `(px, py)` (its center).
    pub fn map_pixel(&self, px: u32, py: u32) -> PixelMap {
        let eye = if (px as f32) < self.screen.width_px as f32 / 2.0 {
            Eye::Left
        } else {
            Eye::Right
        };
        self.map(eye, px as f64 + 0.5, py as f64 + 0.5)
    }

    /// The distortion mesh with `n x n` cells per eye.
    pub fn mesh(&self, n: u32) -> Mesh {
        let n = n.max(1);
        let h = self.screen.height_px as f64;
        let per_eye = ((n + 1) * (n + 1)) as usize;
        let mut vertices = Vec::with_capacity(2 * per_eye);
        let mut indices = Vec::with_capacity((2 * n * n * 6) as usize);
        for (e, eye) in Eye::BOTH.into_iter().enumerate() {
            let (x0, x1) = self.viewport(eye);
            for j in 0..=n {
                let y = h * j as f64 / n as f64;
                for i in 0..=n {
                    let x = x0 as f64 + (x1 - x0) as f64 * i as f64 / n as f64;
                    let p = self.map(eye, x, y);
                    vertices.push(MeshVertex {
                        pos: [x as f32, y as f32],
                        uv_r: p.uv[0],
                        uv_g: p.uv[1],
                        uv_b: p.uv[2],
                        tan: p.tan,
                        mask: p.mask,
                    });
                }
            }
            let base = (e * per_eye) as u32;
            let idx = |i: u32, j: u32| base + j * (n + 1) + i;
            for j in 0..n {
                for i in 0..n {
                    let (a, b, c, d) = (idx(i, j), idx(i + 1, j), idx(i, j + 1), idx(i + 1, j + 1));
                    indices.extend_from_slice(&[a, b, c, b, d, c]);
                }
            }
        }
        Mesh {
            vertices,
            indices,
            n,
            width: self.screen.width_px,
            height: self.screen.height_px,
        }
    }

    /// Exact per-pixel mapping for the whole screen, row-major (reference / fallback for
    /// the UV-map composite path).
    pub fn dense(&self) -> Vec<PixelMap> {
        let (w, h) = (self.screen.width_px, self.screen.height_px);
        let mut out = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                out.push(self.map_pixel(x, y));
            }
        }
        out
    }

    /// Terminal texels per screen pixel (horizontal) at an eye's monitor-center pixel,
    /// measured numerically.
    pub fn texels_per_pixel_at_center(&self, eye: Eye) -> f64 {
        // Pixel looking at the monitor center: aim the green ray at u = v = 0.5.
        let m = &self.config.monitor;
        let d = m.distance_m as f64;
        let ox = eye.sign() * m.eye_separation_mm as f64 / 2000.0;
        let phi = (m.vertical_offset_deg as f64).to_radians();
        let t = [-ox / d, phi.tan()];
        let (x, y) = self.eye_tan_to_px(eye, t);
        let a = self.map(eye, x - 0.5, y);
        let b = self.map(eye, x + 0.5, y);
        ((b.uv[1][0] - a.uv[1][0]) as f64 * self.texture.0 as f64).abs()
    }
}
