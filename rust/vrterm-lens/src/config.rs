//! Viewer (lens) parameters, virtual-monitor parameters, presets and `key=value`
//! serialization.

use std::fmt::Write as _;

/// Where the lens centers sit vertically relative to the phone screen (Cardboard
/// `vertical_alignment`). In landscape the "bottom" is the screen edge resting in the
/// viewer's tray.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerticalAlignment {
    /// Lens centers `tray_to_lens_mm` above the tray (minus the bottom bezel). Cardboard.
    Bottom,
    /// Lens centers at the vertical center of the screen (clamp-style headsets).
    Center,
    /// Lens centers `tray_to_lens_mm` below the top edge (rare).
    Top,
}

impl VerticalAlignment {
    pub fn name(self) -> &'static str {
        match self {
            VerticalAlignment::Bottom => "bottom",
            VerticalAlignment::Center => "center",
            VerticalAlignment::Top => "top",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "bottom" => VerticalAlignment::Bottom,
            "center" => VerticalAlignment::Center,
            "top" => VerticalAlignment::Top,
            _ => return None,
        })
    }

    pub fn next(self) -> Self {
        match self {
            VerticalAlignment::Bottom => VerticalAlignment::Center,
            VerticalAlignment::Center => VerticalAlignment::Top,
            VerticalAlignment::Top => VerticalAlignment::Bottom,
        }
    }

    pub fn prev(self) -> Self {
        self.next().next()
    }
}

/// Physical viewer parameters (the Cardboard viewer-profile model).
#[derive(Clone, Debug, PartialEq)]
pub struct ViewerParams {
    /// Distance between the two lens centers (mm).
    pub inter_lens_mm: f32,
    /// Screen to lens distance (mm). Sets the magnification / field of view.
    pub screen_to_lens_mm: f32,
    /// Tray (bottom screen edge support) to lens center (mm), for `Bottom`/`Top`.
    pub tray_to_lens_mm: f32,
    pub alignment: VerticalAlignment,
    /// Lens field-of-view limits per eye in degrees: `[outer (temple), inner (nose), down,
    /// up]`. Anything beyond is blacked out (soft edge).
    pub fov_deg: [f32; 4],
    /// Radial distortion `r' = r (1 + k1 r^2 + k2 r^4)`, `r` = screen tan-angle from the lens
    /// center, `r'` = tan-angle of the ray the eye sees (Cardboard convention).
    pub k1: f32,
    pub k2: f32,
    /// Lateral chromatic aberration: radial scale of the red / blue eye ray relative to
    /// green (1.0 = no correction; blue > 1 when the lens magnifies blue more).
    pub ca_red: f32,
    pub ca_blue: f32,
}

/// Head-locked virtual monitor.
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorParams {
    /// Angular width as seen from between the eyes (degrees).
    pub width_deg: f32,
    /// Distance from the eyes to the monitor center (m). Only affects stereo
    /// convergence (where the two eye images fuse), not the angular size.
    pub distance_m: f32,
    /// 0 = flat; 1 = cylinder centered on the head (every column at the same distance).
    pub curvature: f32,
    /// Elevation of the monitor center (degrees, + = up).
    pub vertical_offset_deg: f32,
    /// Eye separation used for the stereo views (mm). Usually your IPD.
    pub eye_separation_mm: f32,
    /// Target width/height used to choose the number of rows (the drawn monitor always has
    /// the terminal texture's exact aspect).
    pub aspect: f32,
}

/// How the terminal texture is filtered in VR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureFilter {
    /// Bilinear on the base level only.
    Bilinear,
    /// Trilinear (mipmaps) with LOD bias. Default.
    Trilinear,
    /// 5-tap Catmull-Rom bicubic per channel on the base level (sharper, M5 comparison).
    CatmullRom,
}

impl TextureFilter {
    pub fn name(self) -> &'static str {
        match self {
            TextureFilter::Bilinear => "bilinear",
            TextureFilter::Trilinear => "trilinear",
            TextureFilter::CatmullRom => "catmullrom",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "bilinear" => TextureFilter::Bilinear,
            "trilinear" => TextureFilter::Trilinear,
            "catmullrom" | "bicubic" => TextureFilter::CatmullRom,
            _ => return None,
        })
    }

    pub fn next(self) -> Self {
        match self {
            TextureFilter::Bilinear => TextureFilter::Trilinear,
            TextureFilter::Trilinear => TextureFilter::CatmullRom,
            TextureFilter::CatmullRom => TextureFilter::Bilinear,
        }
    }

    pub fn prev(self) -> Self {
        self.next().next()
    }
}

/// Everything persisted for VR mode.
#[derive(Clone, Debug, PartialEq)]
pub struct LensConfig {
    /// Name of the preset the viewer parameters started from.
    pub preset: String,
    pub viewer: ViewerParams,
    pub monitor: MonitorParams,
    /// Physical screen size override (mm, landscape). 0 = use the display's DPI.
    pub screen_width_mm: f32,
    pub screen_height_mm: f32,
    /// Bottom bezel: screen edge to the tray surface (mm), for `Bottom` alignment.
    pub bezel_mm: f32,
    /// Terminal texels per screen pixel at the monitor center.
    pub density: f32,
    /// Mip LOD bias for trilinear filtering (negative = sharper).
    pub lod_bias: f32,
    pub filter: TextureFilter,
    /// Terminal cell height in texels in VR; 0 = automatic (about 80 columns).
    pub cell_height: u32,
}

/// A named viewer preset.
#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: &'static str,
    pub viewer: ViewerParams,
}

/// Built-in viewer presets; the first is the default. "Generic headset" is an approximate
/// starting point for plastic phone-holder headsets with a centered clamp and (often)
/// adjustable lenses; calibrate it. The Cardboard values are Google's published viewer
/// profiles (Cardboard SDK / viewer profile generator): v1 = the 2014 Cardboard, v2 = the
/// 2015 "I/O 2015" Cardboard.
pub fn presets() -> Vec<Preset> {
    vec![
        Preset {
            name: "Generic headset",
            viewer: ViewerParams {
                inter_lens_mm: 63.0,
                screen_to_lens_mm: 40.0,
                tray_to_lens_mm: 35.0,
                alignment: VerticalAlignment::Center,
                fov_deg: [50.0, 50.0, 50.0, 50.0],
                k1: 0.25,
                k2: 0.20,
                ca_red: 0.996,
                ca_blue: 1.010,
            },
        },
        Preset {
            name: "Cardboard v2",
            viewer: ViewerParams {
                inter_lens_mm: 64.0,
                screen_to_lens_mm: 39.0,
                tray_to_lens_mm: 35.0,
                alignment: VerticalAlignment::Bottom,
                fov_deg: [60.0, 60.0, 60.0, 60.0],
                k1: 0.34,
                k2: 0.55,
                ca_red: 1.0,
                ca_blue: 1.0,
            },
        },
        Preset {
            name: "Cardboard v1",
            viewer: ViewerParams {
                inter_lens_mm: 60.0,
                screen_to_lens_mm: 42.0,
                tray_to_lens_mm: 35.0,
                alignment: VerticalAlignment::Bottom,
                fov_deg: [40.0, 40.0, 40.0, 40.0],
                k1: 0.441,
                k2: 0.156,
                ca_red: 1.0,
                ca_blue: 1.0,
            },
        },
    ]
}

pub fn preset(name: &str) -> Option<Preset> {
    presets().into_iter().find(|p| p.name.eq_ignore_ascii_case(name))
}

impl Default for MonitorParams {
    fn default() -> Self {
        MonitorParams {
            width_deg: 60.0,
            distance_m: 1.5,
            curvature: 0.0,
            vertical_offset_deg: 0.0,
            eye_separation_mm: 63.0,
            aspect: 1.5,
        }
    }
}

impl Default for LensConfig {
    fn default() -> Self {
        LensConfig::from_preset(&presets()[0])
    }
}

impl LensConfig {
    pub fn from_preset(p: &Preset) -> Self {
        LensConfig {
            preset: p.name.to_string(),
            viewer: p.viewer.clone(),
            monitor: MonitorParams::default(),
            screen_width_mm: 0.0,
            screen_height_mm: 0.0,
            bezel_mm: 3.5,
            density: 1.5,
            lod_bias: -0.5,
            filter: TextureFilter::Trilinear,
            cell_height: 0,
        }
    }

    /// The physical screen for a `width_px` x `height_px` landscape surface, from the
    /// display's DPI unless overridden.
    pub fn screen(&self, width_px: u32, height_px: u32, xdpi: f32, ydpi: f32) -> Screen {
        let from_dpi = |px: u32, dpi: f32| {
            if dpi.is_finite() && dpi > 50.0 {
                px as f32 / dpi * 25.4
            } else {
                // Unknown DPI: assume ~270 dpi (moto g 5G 2024).
                px as f32 / 270.0 * 25.4
            }
        };
        let w = if self.screen_width_mm > 1.0 {
            self.screen_width_mm
        } else {
            from_dpi(width_px, xdpi)
        };
        let h = if self.screen_height_mm > 1.0 {
            self.screen_height_mm
        } else if self.screen_width_mm > 1.0 {
            // Width overridden only: keep square pixels.
            w * height_px as f32 / width_px.max(1) as f32
        } else {
            from_dpi(height_px, ydpi)
        };
        Screen {
            width_px,
            height_px,
            width_mm: w,
            height_mm: h,
        }
    }

    /// Clamps every parameter into its sane range (after parsing or editing).
    pub fn sanitize(&mut self) {
        let v = &mut self.viewer;
        v.inter_lens_mm = clampf(v.inter_lens_mm, 40.0, 80.0, 64.0);
        v.screen_to_lens_mm = clampf(v.screen_to_lens_mm, 20.0, 80.0, 39.0);
        v.tray_to_lens_mm = clampf(v.tray_to_lens_mm, 0.0, 80.0, 35.0);
        for f in &mut v.fov_deg {
            *f = clampf(*f, 10.0, 89.0, 60.0);
        }
        v.k1 = clampf(v.k1, -0.5, 2.0, 0.0);
        v.k2 = clampf(v.k2, -0.5, 2.0, 0.0);
        v.ca_red = clampf(v.ca_red, 0.9, 1.1, 1.0);
        v.ca_blue = clampf(v.ca_blue, 0.9, 1.1, 1.0);
        let m = &mut self.monitor;
        m.width_deg = clampf(m.width_deg, 10.0, 140.0, 60.0);
        m.distance_m = clampf(m.distance_m, 0.25, 20.0, 1.5);
        m.curvature = clampf(m.curvature, 0.0, 1.0, 0.0);
        m.vertical_offset_deg = clampf(m.vertical_offset_deg, -40.0, 40.0, 0.0);
        m.eye_separation_mm = clampf(m.eye_separation_mm, 0.0, 80.0, 63.0);
        m.aspect = clampf(m.aspect, 0.5, 4.0, 1.5);
        self.screen_width_mm = clampf(self.screen_width_mm, 0.0, 400.0, 0.0);
        self.screen_height_mm = clampf(self.screen_height_mm, 0.0, 300.0, 0.0);
        self.bezel_mm = clampf(self.bezel_mm, 0.0, 30.0, 3.5);
        self.density = clampf(self.density, 0.5, 4.0, 1.5);
        self.lod_bias = clampf(self.lod_bias, -3.0, 3.0, 0.0);
        self.cell_height = self.cell_height.min(128);
        if self.cell_height != 0 {
            self.cell_height = self.cell_height.max(6);
        }
    }

    /// `key=value` lines (stable, human readable).
    pub fn to_kv(&self) -> String {
        let v = &self.viewer;
        let m = &self.monitor;
        let mut s = String::new();
        let mut kv = |k: &str, val: String| {
            let _ = writeln!(s, "{k}={val}");
        };
        kv("version", "1".into());
        kv("preset", self.preset.replace(['\n', '='], " "));
        kv("inter_lens_mm", f(v.inter_lens_mm));
        kv("screen_to_lens_mm", f(v.screen_to_lens_mm));
        kv("tray_to_lens_mm", f(v.tray_to_lens_mm));
        kv("alignment", v.alignment.name().into());
        kv("fov_outer_deg", f(v.fov_deg[0]));
        kv("fov_inner_deg", f(v.fov_deg[1]));
        kv("fov_down_deg", f(v.fov_deg[2]));
        kv("fov_up_deg", f(v.fov_deg[3]));
        kv("k1", f(v.k1));
        kv("k2", f(v.k2));
        kv("ca_red", f(v.ca_red));
        kv("ca_blue", f(v.ca_blue));
        kv("monitor_width_deg", f(m.width_deg));
        kv("monitor_distance_m", f(m.distance_m));
        kv("monitor_curvature", f(m.curvature));
        kv("monitor_vertical_offset_deg", f(m.vertical_offset_deg));
        kv("eye_separation_mm", f(m.eye_separation_mm));
        kv("monitor_aspect", f(m.aspect));
        kv("screen_width_mm", f(self.screen_width_mm));
        kv("screen_height_mm", f(self.screen_height_mm));
        kv("bezel_mm", f(self.bezel_mm));
        kv("density", f(self.density));
        kv("lod_bias", f(self.lod_bias));
        kv("filter", self.filter.name().into());
        kv("cell_height", self.cell_height.to_string());
        s
    }

    /// Parses [`to_kv`](Self::to_kv) output. Unknown keys and malformed values are ignored
    /// (defaults: the named preset, else Cardboard v2); the result is sanitized.
    pub fn from_kv(text: &str) -> LensConfig {
        let pairs: Vec<(&str, &str)> = text
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim(), v.trim()))
            .collect();
        let get = |key: &str| pairs.iter().rev().find(|(k, _)| *k == key).map(|p| p.1);
        let mut c = get("preset")
            .and_then(preset)
            .map(|p| LensConfig::from_preset(&p))
            .unwrap_or_default();
        if let Some(p) = get("preset")
            && !p.is_empty()
        {
            c.preset = p.to_string();
        }
        let num = |key: &str, dst: &mut f32| {
            if let Some(v) = get(key).and_then(|v| v.parse::<f32>().ok())
                && v.is_finite()
            {
                *dst = v;
            }
        };
        let v = &mut c.viewer;
        num("inter_lens_mm", &mut v.inter_lens_mm);
        num("screen_to_lens_mm", &mut v.screen_to_lens_mm);
        num("tray_to_lens_mm", &mut v.tray_to_lens_mm);
        if let Some(a) = get("alignment").and_then(VerticalAlignment::parse) {
            v.alignment = a;
        }
        num("fov_outer_deg", &mut v.fov_deg[0]);
        num("fov_inner_deg", &mut v.fov_deg[1]);
        num("fov_down_deg", &mut v.fov_deg[2]);
        num("fov_up_deg", &mut v.fov_deg[3]);
        num("k1", &mut v.k1);
        num("k2", &mut v.k2);
        num("ca_red", &mut v.ca_red);
        num("ca_blue", &mut v.ca_blue);
        let m = &mut c.monitor;
        num("monitor_width_deg", &mut m.width_deg);
        num("monitor_distance_m", &mut m.distance_m);
        num("monitor_curvature", &mut m.curvature);
        num("monitor_vertical_offset_deg", &mut m.vertical_offset_deg);
        num("eye_separation_mm", &mut m.eye_separation_mm);
        num("monitor_aspect", &mut m.aspect);
        num("screen_width_mm", &mut c.screen_width_mm);
        num("screen_height_mm", &mut c.screen_height_mm);
        num("bezel_mm", &mut c.bezel_mm);
        num("density", &mut c.density);
        num("lod_bias", &mut c.lod_bias);
        if let Some(fl) = get("filter").and_then(TextureFilter::parse) {
            c.filter = fl;
        }
        if let Some(h) = get("cell_height").and_then(|v| v.parse::<u32>().ok()) {
            c.cell_height = h;
        }
        c.sanitize();
        c
    }
}

/// Physical screen (landscape, logical orientation).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub width_px: u32,
    pub height_px: u32,
    pub width_mm: f32,
    pub height_mm: f32,
}

impl Screen {
    /// Pixels per millimeter (x, y).
    pub fn ppmm(&self) -> (f32, f32) {
        (
            self.width_px as f32 / self.width_mm,
            self.height_px as f32 / self.height_mm,
        )
    }
}

fn clampf(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() { v.clamp(lo, hi) } else { fallback }
}

fn f(v: f32) -> String {
    // Shortest representation that round-trips.
    format!("{v}")
}
