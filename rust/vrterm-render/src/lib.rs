//! `vrterm-render`: Vulkan 1.1 renderer for vrterm (ash; core 1.1 + `VK_KHR_swapchain`
//! only, nothing an Adreno 619 might lack).
//!
//! # Structure
//!
//! * **Terminal layer** — an RGBA8 sRGB texture of `cols * cell_width` x
//!   `rows * cell_height` pixels. [`Renderer::update_terminal`] rebuilds instanced quads
//!   for the dirty rows only (+ old/new cursor rows): background runs, glyph quads
//!   sampling the R8 glyph atlas (blended in linear light by the sRGB attachment),
//!   underline/strikeout rects and the cursor. Only the atlas region touched since the
//!   last upload (`Atlas::take_dirty`) is copied; atlas growth and generation changes
//!   (clears) are handled. One instanced draw per terminal update.
//! * **Composite pass** — runs for every presented frame: a fullscreen triangle that maps
//!   the terminal texture to the output either directly (scale/offset, nearest or linear,
//!   [`CompositeMode::Direct`]) or through a per-pixel UV map ([`CompositeMode::UvMap`],
//!   one lookup per color channel — the M4 lens pass only needs to supply a different
//!   [`UvMap`]), or — VR, [`CompositeMode::Mesh`] — a distortion mesh from `vrterm-lens`
//!   with per-channel UVs per vertex ([`Renderer::set_distortion_mesh`]), trilinear
//!   (mipmapped) or Catmull-Rom filtering and an optional calibration pattern. Prerotation ([`Rotation`], Android `preTransform`) is an affine transform
//!   in the vertex shader, so the compositor never has to rotate.
//! * **Render on demand** — the caller decides when to [`Renderer::present`]. Between
//!   changes the GPU is idle; a present without terminal changes costs one fullscreen
//!   pass. One frame in flight; GPU time per frame via timestamp queries
//!   ([`Renderer::gpu_timings`]).
//!
//! # Usage
//!
//! ```no_run
//! # use vrterm_render::*;
//! # fn surface_extensions() -> Vec<std::ffi::CString> { vec![] }
//! # fn create_surface(_: &ash::Entry, _: &ash::Instance) -> std::result::Result<ash::vk::SurfaceKHR, ash::vk::Result> { todo!() }
//! let mut term = vrterm_core::Terminal::new(80, 24);
//! let mut cache = vrterm_text::GlyphCache::new(
//!     vrterm_text::FontSet::jetbrains_mono(),
//!     vrterm_text::GlyphCacheConfig::new(14),
//! );
//! let mut r = Renderer::new(RendererConfig {
//!     instance_extensions: surface_extensions(),
//!     ..Default::default()
//! })?;
//! let (w, h) = r.attach_surface(create_surface, (1280, 720))?;
//! // ... compute cols/rows from (w, h) and the cell size, term.resize(cols, rows) ...
//! loop {
//!     // feed bytes: term.advance(&bytes);
//!     let stats = r.update_terminal(term.frame(), &mut cache)?;
//!     if !stats.is_noop() {
//!         r.present()?;
//!     }
//!     # break;
//! }
//! # Ok::<(), Error>(())
//! ```
//!
//! # Shaders
//!
//! GLSL sources live in `shaders/`; `build.rs` compiles them to SPIR-V with `glslc`
//! (`$GLSLC`, `PATH`, or the Android NDK's `shader-tools`) and the crate embeds the result.

mod composite;
mod error;
mod gpu;
mod layout;
mod renderer;
mod swapchain;
mod terminal;
mod uvmap;
pub mod vr;

pub use ash;
pub use composite::{CompositeMode, CompositeSettings, Filter, Pattern};
pub use error::{Error, Result};
pub use gpu::validation_error_count;
pub use layout::{CursorDisplay, UpdateStats};
pub use renderer::{FrameStats, GpuTimings, Renderer, RendererConfig, RgbaImage};
pub use uvmap::{Rotation, UvMap, UvTexel};
pub use vrterm_lens;

#[cfg(test)]
mod tests;
