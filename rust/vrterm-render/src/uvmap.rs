//! Per-pixel UV lookup maps for the composite pass.

/// One UV-map texel: where the R, G and B subpixels of this output pixel sample the
/// terminal texture (normalized `[0, 1]` texture coordinates), or `valid == false` to show
/// the background color.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UvTexel {
    pub r: [f32; 2],
    pub g: [f32; 2],
    pub b: [f32; 2],
    pub valid: bool,
}

/// A UV map covering the *logical* output (presentation orientation, before prerotation),
/// one texel per output pixel, row-major.
///
/// The composite pass in [`crate::CompositeMode::UvMap`] does exactly one map lookup per
/// pixel (two texels: R/G and B/mask) and one terminal-texture sample per color channel,
/// regardless of how complex the mapping is. Flat mode uses [`UvMap::flat`]; the lens pass
/// (M4) will compute a distortion + chromatic-aberration map on the CPU whenever the
/// calibration changes and hand it to [`crate::Renderer::set_uv_map`].
#[derive(Clone, Debug, PartialEq)]
pub struct UvMap {
    pub width: u32,
    pub height: u32,
    pub texels: Vec<UvTexel>,
}

impl UvMap {
    /// Map equivalent to the direct path: terminal texel `(p - offset) / scale` for the
    /// logical pixel center `p`; all three channels sample the same position.
    pub fn flat(
        width: u32,
        height: u32,
        tex_w: u32,
        tex_h: u32,
        scale: f32,
        offset: [f32; 2],
    ) -> UvMap {
        let mut texels = Vec::with_capacity((width * height) as usize);
        let inv = 1.0 / scale;
        for y in 0..height {
            for x in 0..width {
                let tx = (x as f32 + 0.5 - offset[0]) * inv;
                let ty = (y as f32 + 0.5 - offset[1]) * inv;
                let valid = tx >= 0.0 && ty >= 0.0 && tx < tex_w as f32 && ty < tex_h as f32;
                let uv = [tx / tex_w as f32, ty / tex_h as f32];
                texels.push(UvTexel {
                    r: uv,
                    g: uv,
                    b: uv,
                    valid,
                });
            }
        }
        UvMap {
            width,
            height,
            texels,
        }
    }

    /// Dense reference map from the lens model's per-pixel mapping
    /// (`vrterm_lens::VrGeometry::dense`): valid where the green channel hits the monitor
    /// inside the lens field of view. No soft edges (that is what the mesh path adds).
    pub fn from_lens(width: u32, height: u32, pixels: &[vrterm_lens::PixelMap]) -> UvMap {
        assert_eq!(pixels.len(), (width * height) as usize);
        UvMap {
            width,
            height,
            texels: pixels
                .iter()
                .map(|p| UvTexel {
                    r: p.uv[0],
                    g: p.uv[1],
                    b: p.uv[2],
                    valid: p.visible(),
                })
                .collect(),
        }
    }

    /// Packs into the two RGBA texture layers used by the shader as unorm16.
    pub(crate) fn pack_u16(&self) -> (Vec<u16>, Vec<u16>) {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 65535.0).round() as u16;
        let mut a = Vec::with_capacity(self.texels.len() * 4);
        let mut b = Vec::with_capacity(self.texels.len() * 4);
        for t in &self.texels {
            a.extend_from_slice(&[q(t.r[0]), q(t.r[1]), q(t.g[0]), q(t.g[1])]);
            b.extend_from_slice(&[q(t.b[0]), q(t.b[1]), if t.valid { 65535 } else { 0 }, 0]);
        }
        (a, b)
    }

    /// Packs into the two RGBA texture layers as f32 (fallback format).
    pub(crate) fn pack_f32(&self) -> (Vec<f32>, Vec<f32>) {
        let mut a = Vec::with_capacity(self.texels.len() * 4);
        let mut b = Vec::with_capacity(self.texels.len() * 4);
        for t in &self.texels {
            a.extend_from_slice(&[t.r[0], t.r[1], t.g[0], t.g[1]]);
            b.extend_from_slice(&[t.b[0], t.b[1], if t.valid { 1.0 } else { 0.0 }, 0.0]);
        }
        (a, b)
    }
}

/// Prerotation applied in the composite pass, matching `VkSurfaceTransformFlagBitsKHR`
/// (clockwise rotation of the content relative to the presentation engine's native
/// orientation). On Android pass the swapchain's `currentTransform`; the renderer does this
/// automatically for swapchains.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Rotation {
    #[default]
    Identity,
    Rotate90,
    Rotate180,
    Rotate270,
}

impl Rotation {
    pub fn swaps_axes(self) -> bool {
        matches!(self, Rotation::Rotate90 | Rotation::Rotate270)
    }

    /// Image (native) extent for a logical extent.
    pub fn native_extent(self, logical: (u32, u32)) -> (u32, u32) {
        if self.swaps_axes() {
            (logical.1, logical.0)
        } else {
            logical
        }
    }

    /// Logical extent for a native (swapchain image) extent.
    pub fn logical_extent(self, native: (u32, u32)) -> (u32, u32) {
        self.native_extent(native)
    }

    /// Rows of the affine map from normalized native coordinates `(u, v, 1)` to logical
    /// pixels.
    pub(crate) fn matrix(self, logical: (u32, u32)) -> ([f32; 4], [f32; 4]) {
        let (w, h) = (logical.0 as f32, logical.1 as f32);
        match self {
            Rotation::Identity => ([w, 0.0, 0.0, 0.0], [0.0, h, 0.0, 0.0]),
            // Native (u, v) shows logical (v, 1 - u): content rotated 90° clockwise.
            Rotation::Rotate90 => ([0.0, w, 0.0, 0.0], [-h, 0.0, h, 0.0]),
            Rotation::Rotate180 => ([-w, 0.0, w, 0.0], [0.0, -h, h, 0.0]),
            Rotation::Rotate270 => ([0.0, -w, w, 0.0], [h, 0.0, 0.0, 0.0]),
        }
    }

    /// Inverse of [`matrix`](Self::matrix): rows of the affine map from logical pixels
    /// `(x, y, 1)` to normalized native coordinates `(u, v)` (mesh vertex shader).
    pub(crate) fn inverse_matrix(self, logical: (u32, u32)) -> ([f32; 4], [f32; 4]) {
        let (iw, ih) = (1.0 / logical.0.max(1) as f32, 1.0 / logical.1.max(1) as f32);
        match self {
            Rotation::Identity => ([iw, 0.0, 0.0, 0.0], [0.0, ih, 0.0, 0.0]),
            Rotation::Rotate90 => ([0.0, -ih, 1.0, 0.0], [iw, 0.0, 0.0, 0.0]),
            Rotation::Rotate180 => ([-iw, 0.0, 1.0, 0.0], [0.0, -ih, 1.0, 0.0]),
            Rotation::Rotate270 => ([0.0, ih, 0.0, 0.0], [-iw, 0.0, 1.0, 0.0]),
        }
    }

    pub(crate) fn from_vk(t: ash::vk::SurfaceTransformFlagsKHR) -> Rotation {
        use ash::vk::SurfaceTransformFlagsKHR as T;
        if t.contains(T::ROTATE_90) {
            Rotation::Rotate90
        } else if t.contains(T::ROTATE_180) {
            Rotation::Rotate180
        } else if t.contains(T::ROTATE_270) {
            Rotation::Rotate270
        } else {
            Rotation::Identity
        }
    }

    pub(crate) fn to_vk(self) -> ash::vk::SurfaceTransformFlagsKHR {
        use ash::vk::SurfaceTransformFlagsKHR as T;
        match self {
            Rotation::Identity => T::IDENTITY,
            Rotation::Rotate90 => T::ROTATE_90,
            Rotation::Rotate180 => T::ROTATE_180,
            Rotation::Rotate270 => T::ROTATE_270,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Rotation;

    #[test]
    fn inverse_matrix_inverts_matrix() {
        let logical = (1612, 720);
        for r in [
            Rotation::Identity,
            Rotation::Rotate90,
            Rotation::Rotate180,
            Rotation::Rotate270,
        ] {
            let (m0, m1) = r.matrix(logical);
            let (i0, i1) = r.inverse_matrix(logical);
            for (u, v) in [(0.0f32, 0.0f32), (0.25, 0.75), (1.0, 0.5)] {
                let x = m0[0] * u + m0[1] * v + m0[2];
                let y = m1[0] * u + m1[1] * v + m1[2];
                let bu = i0[0] * x + i0[1] * y + i0[2];
                let bv = i1[0] * x + i1[1] * y + i1[2];
                assert!((bu - u).abs() < 1e-5 && (bv - v).abs() < 1e-5, "{r:?}");
            }
        }
    }
}
