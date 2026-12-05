//! In-VR calibration screen: parameter list, keyboard handling and the legend text (ANSI
//! bytes for a local terminal that is shown on the virtual monitor while the composite
//! pass draws the test pattern around it).

use std::fmt::Write as _;

use crate::config::{
    LensConfig, MonitorParams, VerticalAlignment, preset, presets,
};

/// Calibration keys (already decoded from the platform's key events).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalibKey {
    Up,
    Down,
    Left,
    Right,
    /// `P`: next viewer preset.
    NextPreset,
    /// Backspace: selected parameter back to its preset / default value.
    Reset,
    /// Enter: save and leave.
    Save,
    /// Esc: discard changes and leave.
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalibOutcome {
    Nothing,
    /// The config changed: rebuild the mesh / layout and redraw the legend.
    Changed,
    /// Selection moved: redraw the legend only.
    Redraw,
    Save,
    Cancel,
}

/// Calibratable parameters, in screen order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Param {
    Preset,
    InterLens,
    ScreenToLens,
    Alignment,
    TrayToLens,
    K1,
    K2,
    CaRed,
    CaBlue,
    Fov,
    MonitorWidth,
    MonitorDistance,
    Curvature,
    VerticalOffset,
    EyeSeparation,
    Aspect,
    ScreenWidth,
    Density,
    Filter,
    LodBias,
}

pub const PARAMS: [Param; 20] = [
    Param::Preset,
    Param::InterLens,
    Param::ScreenToLens,
    Param::Alignment,
    Param::TrayToLens,
    Param::K1,
    Param::K2,
    Param::CaRed,
    Param::CaBlue,
    Param::Fov,
    Param::MonitorWidth,
    Param::MonitorDistance,
    Param::Curvature,
    Param::VerticalOffset,
    Param::EyeSeparation,
    Param::Aspect,
    Param::ScreenWidth,
    Param::Density,
    Param::Filter,
    Param::LodBias,
];

impl Param {
    pub fn label(self) -> &'static str {
        match self {
            Param::Preset => "Viewer preset",
            Param::InterLens => "Inter-lens dist.",
            Param::ScreenToLens => "Screen-to-lens",
            Param::Alignment => "Lens vert. align",
            Param::TrayToLens => "Tray-to-lens",
            Param::K1 => "Distortion k1",
            Param::K2 => "Distortion k2",
            Param::CaRed => "Chroma red scale",
            Param::CaBlue => "Chroma blue scale",
            Param::Fov => "Lens FOV limit",
            Param::MonitorWidth => "Monitor width",
            Param::MonitorDistance => "Monitor distance",
            Param::Curvature => "Monitor curvature",
            Param::VerticalOffset => "Monitor vert. off.",
            Param::EyeSeparation => "Eye separation",
            Param::Aspect => "Monitor aspect",
            Param::ScreenWidth => "Screen width",
            Param::Density => "Text density",
            Param::Filter => "Texture filter",
            Param::LodBias => "Mip LOD bias",
        }
    }

    /// What to look at while adjusting this parameter.
    pub fn hint(self) -> &'static str {
        match self {
            Param::Preset => "P / Left / Right: pick the closest viewer, then fine-tune below.",
            Param::InterLens => "Close one eye: the bright cross must sit in the middle of each lens.",
            Param::ScreenToLens => "Changes the overall magnification. Use the lens's printed value if known.",
            Param::Alignment => "Bottom: lenses at a fixed height above the tray. Center: clamp headsets.",
            Param::TrayToLens => "One eye: move the cross vertically into the lens center.",
            Param::K1 => "Lines straight? Pinched (pincushion): increase. Bulging (barrel): decrease.",
            Param::K2 => "Grid lines must stay straight at the edges of the view.",
            Param::CaRed => "Look at white lines near the edge: remove the red fringe.",
            Param::CaBlue => "Look at white lines near the edge: remove the blue fringe.",
            Param::Fov => "Blacks out what the lens can't show sharply (all four sides).",
            Param::MonitorWidth => "Size of the terminal. Smaller = sharper corners, fewer columns.",
            Param::MonitorDistance => "Where both eyes' images fuse into one monitor (stereo depth).",
            Param::Curvature => "0 = flat. Curving keeps edge columns as wide as center ones.",
            Param::VerticalOffset => "Moves the monitor up/down to the sharpest part of the lens.",
            Param::EyeSeparation => "Your IPD. The monitor's frame must not look doubled.",
            Param::Aspect => "Width/height of the monitor (sets the number of rows).",
            Param::ScreenWidth => "Physical screen width (0 = from the display's DPI).",
            Param::Density => "Texels per screen pixel. Ctrl+Alt+Shift +/- change the font size.",
            Param::Filter => "trilinear (mipmaps), catmullrom (sharper), bilinear.",
            Param::LodBias => "Trilinear only: negative = sharper but more shimmer.",
        }
    }

    /// `(fine, coarse)` step for Left/Right (coarse with Shift).
    fn steps(self) -> (f32, f32) {
        match self {
            Param::InterLens
            | Param::ScreenToLens
            | Param::TrayToLens
            | Param::VerticalOffset
            | Param::EyeSeparation => (0.5, 5.0),
            Param::K1 | Param::K2 => (0.01, 0.1),
            Param::CaRed | Param::CaBlue => (0.001, 0.01),
            Param::Fov | Param::MonitorWidth => (1.0, 10.0),
            Param::MonitorDistance => (0.1, 1.0),
            Param::Curvature => (0.05, 0.5),
            Param::Aspect | Param::Density => (0.05, 0.5),
            Param::ScreenWidth => (0.2, 2.0),
            Param::LodBias => (0.1, 1.0),
            Param::Preset | Param::Alignment | Param::Filter => (1.0, 1.0),
        }
    }
}

/// Calibration session state.
#[derive(Clone, Debug)]
pub struct Calibration {
    pub config: LensConfig,
    original: LensConfig,
    pub selected: usize,
    /// Physical screen size derived from the display DPI (mm), shown for "auto".
    auto_screen_mm: (f32, f32),
}

impl Calibration {
    pub fn new(config: LensConfig, auto_screen_mm: (f32, f32)) -> Self {
        Calibration {
            original: config.clone(),
            config,
            selected: 1,
            auto_screen_mm,
        }
    }

    /// The config as it was when calibration started (Cancel).
    pub fn original(&self) -> &LensConfig {
        &self.original
    }

    pub fn param(&self) -> Param {
        PARAMS[self.selected]
    }

    pub fn key(&mut self, key: CalibKey, coarse: bool) -> CalibOutcome {
        match key {
            CalibKey::Up => {
                self.selected = (self.selected + PARAMS.len() - 1) % PARAMS.len();
                CalibOutcome::Redraw
            }
            CalibKey::Down => {
                self.selected = (self.selected + 1) % PARAMS.len();
                CalibOutcome::Redraw
            }
            CalibKey::Left => self.adjust(-1.0, coarse),
            CalibKey::Right => self.adjust(1.0, coarse),
            CalibKey::NextPreset => {
                self.cycle_preset(1);
                CalibOutcome::Changed
            }
            CalibKey::Reset => {
                self.reset_selected();
                CalibOutcome::Changed
            }
            CalibKey::Save => CalibOutcome::Save,
            CalibKey::Cancel => CalibOutcome::Cancel,
        }
    }

    fn cycle_preset(&mut self, dir: i32) {
        let all = presets();
        let cur = all
            .iter()
            .position(|p| p.name == self.config.preset)
            .map_or(if dir > 0 { -1 } else { 0 }, |i| i as i32);
        let next = (cur + dir).rem_euclid(all.len() as i32) as usize;
        self.config.viewer = all[next].viewer.clone();
        self.config.preset = all[next].name.to_string();
    }

    fn adjust(&mut self, dir: f32, coarse: bool) -> CalibOutcome {
        let p = self.param();
        let (fine, big) = p.steps();
        let d = dir * if coarse { big } else { fine };
        let c = &mut self.config;
        let v = &mut c.viewer;
        let m = &mut c.monitor;
        match p {
            Param::Preset => {
                self.cycle_preset(dir as i32);
                return CalibOutcome::Changed;
            }
            Param::InterLens => v.inter_lens_mm += d,
            Param::ScreenToLens => v.screen_to_lens_mm += d,
            Param::Alignment => {
                v.alignment = if dir > 0.0 {
                    v.alignment.next()
                } else {
                    v.alignment.prev()
                }
            }
            Param::TrayToLens => v.tray_to_lens_mm += d,
            Param::K1 => v.k1 += d,
            Param::K2 => v.k2 += d,
            Param::CaRed => v.ca_red += d,
            Param::CaBlue => v.ca_blue += d,
            Param::Fov => {
                let f = (v.fov_deg.iter().sum::<f32>() / 4.0 + d).round();
                v.fov_deg = [f; 4];
            }
            Param::MonitorWidth => m.width_deg += d,
            Param::MonitorDistance => m.distance_m += d,
            Param::Curvature => m.curvature += d,
            Param::VerticalOffset => m.vertical_offset_deg += d,
            Param::EyeSeparation => m.eye_separation_mm += d,
            Param::Aspect => m.aspect += d,
            Param::ScreenWidth => {
                let cur = if c.screen_width_mm > 1.0 {
                    c.screen_width_mm
                } else {
                    self.auto_screen_mm.0
                };
                c.screen_width_mm = cur + d;
                c.screen_height_mm = 0.0;
            }
            Param::Density => c.density += d,
            Param::Filter => {
                c.filter = if dir > 0.0 {
                    c.filter.next()
                } else {
                    c.filter.prev()
                }
            }
            Param::LodBias => c.lod_bias += d,
        }
        // Avoid 0.30000001-style drift in the display.
        round_params(c);
        c.sanitize();
        CalibOutcome::Changed
    }

    fn reset_selected(&mut self) {
        let base = preset(&self.config.preset)
            .map(|p| LensConfig::from_preset(&p))
            .unwrap_or_default();
        let bv = &base.viewer;
        let md = MonitorParams::default();
        let param = self.param();
        let c = &mut self.config;
        let v = &mut c.viewer;
        let m = &mut c.monitor;
        match param {
            Param::Preset => {
                c.viewer = base.viewer.clone();
            }
            Param::InterLens => v.inter_lens_mm = bv.inter_lens_mm,
            Param::ScreenToLens => v.screen_to_lens_mm = bv.screen_to_lens_mm,
            Param::Alignment => v.alignment = bv.alignment,
            Param::TrayToLens => v.tray_to_lens_mm = bv.tray_to_lens_mm,
            Param::K1 => v.k1 = bv.k1,
            Param::K2 => v.k2 = bv.k2,
            Param::CaRed => v.ca_red = bv.ca_red,
            Param::CaBlue => v.ca_blue = bv.ca_blue,
            Param::Fov => v.fov_deg = bv.fov_deg,
            Param::MonitorWidth => m.width_deg = md.width_deg,
            Param::MonitorDistance => m.distance_m = md.distance_m,
            Param::Curvature => m.curvature = md.curvature,
            Param::VerticalOffset => m.vertical_offset_deg = md.vertical_offset_deg,
            Param::EyeSeparation => m.eye_separation_mm = md.eye_separation_mm,
            Param::Aspect => m.aspect = md.aspect,
            Param::ScreenWidth => {
                c.screen_width_mm = 0.0;
                c.screen_height_mm = 0.0;
            }
            Param::Density => c.density = base.density,
            Param::Filter => c.filter = base.filter,
            Param::LodBias => c.lod_bias = base.lod_bias,
        }
    }

    /// Current value of a parameter as display text.
    pub fn value_text(&self, p: Param) -> String {
        let c = &self.config;
        let v = &c.viewer;
        let m = &c.monitor;
        match p {
            Param::Preset => {
                let known = preset(&c.preset).is_some_and(|pr| pr.viewer == c.viewer);
                if known {
                    c.preset.clone()
                } else {
                    format!("{} (modified)", c.preset)
                }
            }
            Param::InterLens => format!("{:.1} mm", v.inter_lens_mm),
            Param::ScreenToLens => format!("{:.1} mm", v.screen_to_lens_mm),
            Param::Alignment => v.alignment.name().to_string(),
            Param::TrayToLens => match v.alignment {
                VerticalAlignment::Center => format!("({:.1} mm)", v.tray_to_lens_mm),
                _ => format!("{:.1} mm", v.tray_to_lens_mm),
            },
            Param::K1 => format!("{:.3}", v.k1),
            Param::K2 => format!("{:.3}", v.k2),
            Param::CaRed => format!("{:.3}", v.ca_red),
            Param::CaBlue => format!("{:.3}", v.ca_blue),
            Param::Fov => {
                let f = v.fov_deg;
                if f.iter().all(|x| *x == f[0]) {
                    format!("{:.0} deg", f[0])
                } else {
                    format!("{:.0}/{:.0}/{:.0}/{:.0}", f[0], f[1], f[2], f[3])
                }
            }
            Param::MonitorWidth => format!("{:.0} deg", m.width_deg),
            Param::MonitorDistance => format!("{:.1} m", m.distance_m),
            Param::Curvature => format!("{:.2}", m.curvature),
            Param::VerticalOffset => format!("{:+.1} deg", m.vertical_offset_deg),
            Param::EyeSeparation => format!("{:.1} mm", m.eye_separation_mm),
            Param::Aspect => format!("{:.2}", m.aspect),
            Param::ScreenWidth => {
                if c.screen_width_mm > 1.0 {
                    format!("{:.1} mm", c.screen_width_mm)
                } else {
                    format!("auto {:.1} mm", self.auto_screen_mm.0)
                }
            }
            Param::Density => format!("{:.2} tx/px", c.density),
            Param::Filter => c.filter.name().to_string(),
            Param::LodBias => format!("{:+.1}", c.lod_bias),
        }
    }

    /// The legend as terminal input for a `cols` x `rows` terminal: a frame around the
    /// whole monitor, the parameter list (selected one highlighted), the hint for the
    /// selected parameter and the key help. The middle rows are left mostly empty so the
    /// lens-center crosshairs stay visible.
    pub fn legend(&self, cols: usize, rows: usize) -> Vec<u8> {
        let mut s = String::new();
        // Hide cursor, reset, clear, no autowrap.
        s.push_str("\x1b[?25l\x1b[?7l\x1b[0m\x1b[H\x1b[2J");
        let cols = cols.max(20);
        let rows = rows.max(6);
        let put = |s: &mut String, row: usize, col: usize, sgr: &str, text: &str| {
            let _ = write!(s, "\x1b[{};{}H\x1b[0;{}m{}", row + 1, col + 1, sgr, text);
        };
        // Frame (shows the monitor's edges and curvature).
        let inner = cols - 2;
        put(&mut s, 0, 0, "97", &format!("\u{256d}{}\u{256e}", "\u{2500}".repeat(inner)));
        for r in 1..rows - 1 {
            put(&mut s, r, 0, "97", "\u{2502}");
            put(&mut s, r, cols - 1, "97", "\u{2502}");
        }
        put(&mut s, rows - 1, 0, "97", &format!("\u{2570}{}\u{256f}", "\u{2500}".repeat(inner)));
        let title = " vrterm viewer calibration ";
        if title.chars().count() + 4 < cols {
            put(&mut s, 0, (cols - title.len()) / 2, "1;97", title);
        }
        // Monitor center marker.
        put(&mut s, rows / 2, cols / 2, "93", "\u{253c}");

        // Parameter list: two columns when wide enough.
        let two = cols >= 64;
        let per_col = if two { PARAMS.len().div_ceil(2) } else { PARAMS.len() };
        let col_w = if two { (cols - 4) / 2 } else { cols - 4 };
        let avail = rows.saturating_sub(5).max(1);
        // Window of rows around the selection if the list does not fit.
        let first = if per_col <= avail {
            0
        } else {
            let sel_row = self.selected % per_col;
            sel_row.saturating_sub(avail / 2).min(per_col - avail)
        };
        for (i, p) in PARAMS.iter().enumerate() {
            let (c, r) = (i / per_col, i % per_col);
            if r < first || r >= first + avail {
                continue;
            }
            let row = 1 + r - first;
            let x = 2 + c * (col_w + 1);
            let label = p.label();
            let value = self.value_text(*p);
            let lw = label.chars().count();
            let vw = value.chars().count();
            let gap = col_w.saturating_sub(lw + vw + 2).max(1);
            let mut line = format!(" {label}{}{value} ", " ".repeat(gap));
            line = line.chars().take(col_w).collect();
            let sgr = if i == self.selected { "30;103" } else { "37" };
            put(&mut s, row, x, sgr, &line);
        }
        // Hint + keys at the bottom.
        let fit = |t: &str| -> String { t.chars().take(cols - 4).collect() };
        if rows >= 8 {
            put(&mut s, rows - 3, 2, "96", &fit(self.param().hint()));
        }
        put(
            &mut s,
            rows - 2,
            2,
            "90",
            &fit(
                "\u{2191}\u{2193} select  \u{2190}\u{2192} adjust (Shift x10)  P preset  Bksp reset  Enter save  Esc cancel",
            ),
        );
        s.push_str("\x1b[0m");
        s.into_bytes()
    }
}

fn round_params(c: &mut LensConfig) {
    let r = |v: &mut f32, q: f32| *v = (*v / q).round() * q;
    let v = &mut c.viewer;
    r(&mut v.inter_lens_mm, 0.1);
    r(&mut v.screen_to_lens_mm, 0.1);
    r(&mut v.tray_to_lens_mm, 0.1);
    r(&mut v.k1, 0.001);
    r(&mut v.k2, 0.001);
    r(&mut v.ca_red, 0.0001);
    r(&mut v.ca_blue, 0.0001);
    let m = &mut c.monitor;
    r(&mut m.width_deg, 0.1);
    r(&mut m.distance_m, 0.01);
    r(&mut m.curvature, 0.01);
    r(&mut m.vertical_offset_deg, 0.1);
    r(&mut m.eye_separation_mm, 0.1);
    r(&mut m.aspect, 0.01);
    r(&mut c.screen_width_mm, 0.1);
    r(&mut c.density, 0.01);
    r(&mut c.lod_bias, 0.01);
}

impl Default for Calibration {
    fn default() -> Self {
        Calibration::new(LensConfig::default(), (150.0, 68.0))
    }
}
