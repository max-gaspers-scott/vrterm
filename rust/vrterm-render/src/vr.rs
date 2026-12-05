//! VR-mode glue shared by the Android app and the desktop harness: terminal grid sizing
//! from the lens model, and installing the distortion mesh + composite settings.

use vrterm_lens::{
    LensConfig, MESH_CELLS, Screen, TextureFilter, VrGeometry, auto_cell_height, grid_size,
};
use vrterm_text::{CellMetrics, GlyphCache};

use crate::composite::{CompositeMode, CompositeSettings, Filter, Pattern};
use crate::renderer::Renderer;
use crate::uvmap::UvMap;

/// Columns the automatic VR cell height aims for.
pub const AUTO_COLUMNS: u32 = 80;

/// Terminal size for VR mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VrLayout {
    pub screen: Screen,
    /// Cell size in terminal texels.
    pub cell: (u32, u32),
    pub cols: usize,
    pub rows: usize,
}

impl VrLayout {
    /// Cell height from `config.cell_height` (0 = automatic, about [`AUTO_COLUMNS`]
    /// columns), grid from the monitor size and texel density. `logical` is the output
    /// size (landscape), `dpi` the display's (x, y) DPI. Cell widths come from the font
    /// of `cache` (the cache itself is not changed).
    pub fn compute(
        config: &LensConfig,
        logical: (u32, u32),
        dpi: (f32, f32),
        cache: &GlyphCache,
    ) -> VrLayout {
        let screen = config.screen(logical.0, logical.1, dpi.0, dpi.1);
        let font = &cache.fonts().regular;
        let line_height = cache.config().line_height;
        let width = |h: u32| CellMetrics::with_line_height(font, h, line_height).cell_width;
        let h = if config.cell_height > 0 {
            config.cell_height
        } else {
            auto_cell_height(config, &screen, width, AUTO_COLUMNS)
        };
        let cell = (width(h), h);
        let (cols, rows) = grid_size(config, &screen, cell);
        VrLayout {
            screen,
            cell,
            cols,
            rows,
        }
    }

    pub fn texture_size(&self) -> (u32, u32) {
        (self.cols as u32 * self.cell.0, self.rows as u32 * self.cell.1)
    }

    pub fn geometry(&self, config: &LensConfig) -> VrGeometry {
        VrGeometry::new(config, self.screen, self.texture_size())
    }
}

pub fn texture_filter(f: TextureFilter) -> Filter {
    match f {
        TextureFilter::Bilinear => Filter::Linear,
        TextureFilter::Trilinear => Filter::Trilinear,
        TextureFilter::CatmullRom => Filter::CatmullRom,
    }
}

/// Composite settings for VR mode (mesh, the config's filter and LOD bias, calibration
/// pattern if `calibration`).
pub fn vr_settings(config: &LensConfig, calibration: bool) -> CompositeSettings {
    CompositeSettings {
        mode: CompositeMode::Mesh,
        filter: texture_filter(config.filter),
        lod_bias: config.lod_bias,
        pattern: calibration.then_some(Pattern {
            red_scale: config.viewer.ca_red,
            blue_scale: config.viewer.ca_blue,
        }),
        ..Default::default()
    }
}

/// Installs VR mode on `r`: the distortion mesh for `geometry` (or, with
/// `dense_reference`, the exact per-pixel UV map through the UV-map path — slower, for
/// comparison) and the matching composite settings.
pub fn apply_vr(r: &mut Renderer, geometry: &VrGeometry, calibration: bool, dense_reference: bool) {
    let mut settings = vr_settings(&geometry.config, calibration);
    if dense_reference {
        let (w, h) = (geometry.screen.width_px, geometry.screen.height_px);
        r.set_uv_map(Some(UvMap::from_lens(w, h, &geometry.dense())));
        settings.mode = CompositeMode::UvMap;
        settings.filter = match settings.filter {
            Filter::Nearest => Filter::Nearest,
            _ => Filter::Linear,
        };
    } else {
        r.set_distortion_mesh(Some(geometry.mesh(MESH_CELLS)));
    }
    r.set_composite_settings(settings);
}
