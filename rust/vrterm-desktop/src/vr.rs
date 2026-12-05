//! `--vr`: lens configuration from the command line.

use vrterm_lens::{LensConfig, TextureFilter, preset};
use vrterm_render::Filter;

use crate::Options;

/// Lens config from `--lens FILE` / `--preset NAME`, with `--cell-height` and `--filter`
/// overrides.
pub fn lens_config(o: &Options) -> Result<LensConfig, String> {
    let mut cfg = if let Some(path) = &o.lens {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("reading {}: {e}", path.display()))?;
        LensConfig::from_kv(&text)
    } else if let Some(name) = &o.preset {
        let p = preset(name).ok_or_else(|| {
            format!(
                "unknown preset {name:?}; one of {:?}",
                vrterm_lens::presets()
                    .iter()
                    .map(|p| p.name)
                    .collect::<Vec<_>>()
            )
        })?;
        LensConfig::from_preset(&p)
    } else {
        LensConfig::default()
    };
    if o.cell_height_set {
        cfg.cell_height = o.cell_height;
    }
    if o.filter_set {
        cfg.filter = match o.filter {
            Filter::Nearest | Filter::Linear => TextureFilter::Bilinear,
            Filter::Trilinear => TextureFilter::Trilinear,
            Filter::CatmullRom => TextureFilter::CatmullRom,
        };
    }
    Ok(cfg)
}
