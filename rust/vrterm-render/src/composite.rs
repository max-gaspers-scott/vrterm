//! Composite pass: one draw per presented frame that maps the terminal texture onto the
//! output (swapchain image or offscreen target): a fullscreen triangle either directly
//! (scale/offset) or through a per-pixel UV map, or the VR distortion mesh. All with
//! prerotation.

use ash::vk;
use vrterm_lens::{Mesh, MeshVertex};

use crate::error::{Result, VkExt};
use crate::gpu::{Buffer, COLOR_LAYERS, Gpu, Image, image_barrier};
use crate::terminal::graphics_pipeline;
use crate::uvmap::{Rotation, UvMap};

const COMPOSITE_VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/composite.vert.spv"));
const COMPOSITE_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/composite.frag.spv"));
const MESH_VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/mesh.vert.spv"));
const MESH_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/mesh.frag.spv"));

/// How the composite pass finds the terminal texel for an output pixel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompositeMode {
    /// `texel = (logical_px - offset) / scale`, computed in the shader.
    #[default]
    Direct,
    /// Per-pixel lookup in a UV map (the M4 lens path). Without a custom map
    /// ([`crate::Renderer::set_uv_map`]) a flat map equivalent to `Direct` is generated on
    /// the CPU whenever the scale, offset, output or terminal size changes.
    UvMap,
    /// VR: the distortion mesh set with [`crate::Renderer::set_distortion_mesh`] (per
    /// vertex: logical position, per-channel UVs, eye tan-angle, lens mask). Draws black
    /// where there is no mesh.
    Mesh,
}

/// Terminal texture filtering in the composite pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    /// Pixel-exact at integer scale and offset.
    #[default]
    Nearest,
    /// Bilinear on the base level.
    Linear,
    /// Trilinear with mipmaps (generated after each terminal update) and
    /// [`CompositeSettings::lod_bias`].
    Trilinear,
    /// 5-tap Catmull-Rom bicubic on the base level, separately for each color channel's
    /// UV ([`CompositeMode::Mesh`] only; the other modes use bilinear).
    CatmullRom,
}

impl Filter {
    /// Needs the terminal texture's mip chain.
    pub fn uses_mips(self) -> bool {
        self == Filter::Trilinear
    }
}

/// Calibration test pattern drawn by the mesh path in eye tan-angle space: white grid
/// lines every 0.2 tan, a bright crosshair through each lens center, drawn per color
/// channel with the chromatic-aberration scales (so a correct calibration shows no color
/// fringes). The terminal (legend) is composited on top with `max`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pattern {
    pub red_scale: f32,
    pub blue_scale: f32,
}

/// Composite (flat mode) parameters, in logical output pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompositeSettings {
    pub mode: CompositeMode,
    pub filter: Filter,
    /// Output pixels per terminal-texture pixel.
    pub scale: f32,
    /// Position of the terminal texture's top-left corner.
    pub offset: [f32; 2],
    /// Mip LOD bias for [`Filter::Trilinear`] in [`CompositeMode::Mesh`].
    pub lod_bias: f32,
    /// Calibration pattern ([`CompositeMode::Mesh`] only).
    pub pattern: Option<Pattern>,
}

impl Default for CompositeSettings {
    fn default() -> Self {
        CompositeSettings {
            mode: CompositeMode::Direct,
            filter: Filter::Nearest,
            scale: 1.0,
            offset: [0.0, 0.0],
            lod_bias: 0.0,
            pattern: None,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Push {
    m0: [f32; 4],
    m1: [f32; 4],
    term: [f32; 4],
    tex: [f32; 4],
    bg: [f32; 4],
}

struct PassVariant {
    format: vk::Format,
    final_layout: vk::ImageLayout,
    render_pass: vk::RenderPass,
    pipeline: vk::Pipeline,
    mesh_pipeline: vk::Pipeline,
}

pub(crate) struct CompositePass {
    set_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    vs: vk::ShaderModule,
    fs: vk::ShaderModule,
    mesh_vs: vk::ShaderModule,
    mesh_fs: vk::ShaderModule,
    variants: Vec<PassVariant>,
    desc_pool: vk::DescriptorPool,
    /// [nearest, linear, trilinear]
    sets: [vk::DescriptorSet; 3],
    sampler_nearest: vk::Sampler,
    sampler_linear: vk::Sampler,
    sampler_trilinear: vk::Sampler,
    mesh_vertices: Option<Buffer>,
    mesh_indices: Option<Buffer>,
    mesh_index_count: u32,
    map_format: vk::Format,
    maps: Option<[Image; 2]>,
    map_staging: Option<Buffer>,
    map_upload_pending: bool,
    /// Size of the map currently on the GPU (logical pixels).
    pub map_size: (u32, u32),
    /// Terminal texture the descriptor sets point at.
    bound_texture: vk::ImageView,
}

impl CompositePass {
    pub fn new(gpu: &Gpu) -> Result<CompositePass> {
        let d = &gpu.device;
        let bindings: Vec<_> = (0..3)
            .map(|i| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(i)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT)
            })
            .collect();
        let set_layout = unsafe {
            d.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )
        }
        .vk("vkCreateDescriptorSetLayout")?;
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            .offset(0)
            .size(std::mem::size_of::<Push>() as u32)];
        let layouts = [set_layout, set_layout, set_layout];
        let pipeline_layout = unsafe {
            d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&layouts[..1])
                    .push_constant_ranges(&push),
                None,
            )
        }
        .vk("vkCreatePipelineLayout")?;
        let vs = gpu.create_shader(COMPOSITE_VERT)?;
        let fs = gpu.create_shader(COMPOSITE_FRAG)?;
        let mesh_vs = gpu.create_shader(MESH_VERT)?;
        let mesh_fs = gpu.create_shader(MESH_FRAG)?;
        let pool_sizes = [vk::DescriptorPoolSize {
            ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
            descriptor_count: 9,
        }];
        let desc_pool = unsafe {
            d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(3)
                    .pool_sizes(&pool_sizes),
                None,
            )
        }
        .vk("vkCreateDescriptorPool")?;
        let sets = unsafe {
            d.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(desc_pool)
                    .set_layouts(&layouts),
            )
        }
        .vk("vkAllocateDescriptorSets")?;
        let sampler = |f: vk::Filter, mips: bool| {
            unsafe {
                d.create_sampler(
                    &vk::SamplerCreateInfo::default()
                        .mag_filter(f)
                        .min_filter(f)
                        .mipmap_mode(if mips {
                            vk::SamplerMipmapMode::LINEAR
                        } else {
                            vk::SamplerMipmapMode::NEAREST
                        })
                        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .max_lod(if mips { vk::LOD_CLAMP_NONE } else { 0.0 }),
                    None,
                )
            }
            .vk("vkCreateSampler")
        };
        let sampler_nearest = sampler(vk::Filter::NEAREST, false)?;
        let sampler_linear = sampler(vk::Filter::LINEAR, false)?;
        let sampler_trilinear = sampler(vk::Filter::LINEAR, true)?;
        // unorm16 gives 1/65535 UV precision (~0.02 texel on a 1500 px texture); half
        // floats would only give ~0.5 texel near 1.0. Fall back to f32 if needed.
        let map_format = if gpu.format_supports(
            vk::Format::R16G16B16A16_UNORM,
            vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::TRANSFER_DST,
        ) {
            vk::Format::R16G16B16A16_UNORM
        } else {
            vk::Format::R32G32B32A32_SFLOAT
        };
        let mut pass = CompositePass {
            set_layout,
            pipeline_layout,
            vs,
            fs,
            mesh_vs,
            mesh_fs,
            variants: Vec::new(),
            desc_pool,
            sets: [sets[0], sets[1], sets[2]],
            sampler_nearest,
            sampler_linear,
            sampler_trilinear,
            mesh_vertices: None,
            mesh_indices: None,
            mesh_index_count: 0,
            map_format,
            maps: None,
            map_staging: None,
            map_upload_pending: false,
            map_size: (0, 0),
            bound_texture: vk::ImageView::null(),
        };
        // Placeholder 1x1 map (all invalid) so the descriptor sets are always complete.
        pass.prepare_map(
            gpu,
            &UvMap {
                width: 1,
                height: 1,
                texels: vec![Default::default()],
            },
        )?;
        Ok(pass)
    }

    pub fn map_format(&self) -> vk::Format {
        self.map_format
    }

    fn variant(
        &mut self,
        gpu: &Gpu,
        format: vk::Format,
        final_layout: vk::ImageLayout,
    ) -> Result<usize> {
        if let Some(i) = self
            .variants
            .iter()
            .position(|v| v.format == format && v.final_layout == final_layout)
        {
            return Ok(i);
        }
        let d = &gpu.device;
        let attachment = [vk::AttachmentDescription::default()
            .format(format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(final_layout)];
        let color_ref = [vk::AttachmentReference::default()
            .attachment(0)
            .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)];
        let subpass = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&color_ref)];
        let deps = [
            // Wait for the acquire semaphore (signalled at COLOR_ATTACHMENT_OUTPUT) before
            // the layout transition / clear.
            vk::SubpassDependency::default()
                .src_subpass(vk::SUBPASS_EXTERNAL)
                .dst_subpass(0)
                .src_stage_mask(
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        | vk::PipelineStageFlags::TRANSFER,
                )
                .src_access_mask(vk::AccessFlags::empty())
                .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE),
            vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(vk::SUBPASS_EXTERNAL)
                .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_stage_mask(
                    vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                )
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ),
        ];
        let render_pass = unsafe {
            d.create_render_pass(
                &vk::RenderPassCreateInfo::default()
                    .attachments(&attachment)
                    .subpasses(&subpass)
                    .dependencies(&deps),
                None,
            )
        }
        .vk("vkCreateRenderPass")?;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(self.vs)
                .name(c"main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(self.fs)
                .name(c"main"),
        ];
        let vi = vk::PipelineVertexInputStateCreateInfo::default();
        let blend = [vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let pipeline = match graphics_pipeline(
            d,
            render_pass,
            self.pipeline_layout,
            &stages,
            &vi,
            vk::PrimitiveTopology::TRIANGLE_LIST,
            &blend,
        ) {
            Ok(p) => p,
            Err(e) => {
                unsafe { d.destroy_render_pass(render_pass, None) };
                return Err(e);
            }
        };
        let mesh_stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(self.mesh_vs)
                .name(c"main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(self.mesh_fs)
                .name(c"main"),
        ];
        let bindings = [vk::VertexInputBindingDescription {
            binding: 0,
            stride: std::mem::size_of::<MeshVertex>() as u32,
            input_rate: vk::VertexInputRate::VERTEX,
        }];
        let attr = |location: u32, format: vk::Format, offset: usize| {
            vk::VertexInputAttributeDescription {
                location,
                binding: 0,
                format,
                offset: offset as u32,
            }
        };
        let rg = vk::Format::R32G32_SFLOAT;
        let attrs = [
            attr(0, rg, std::mem::offset_of!(MeshVertex, pos)),
            attr(1, rg, std::mem::offset_of!(MeshVertex, uv_r)),
            attr(2, rg, std::mem::offset_of!(MeshVertex, uv_g)),
            attr(3, rg, std::mem::offset_of!(MeshVertex, uv_b)),
            attr(4, rg, std::mem::offset_of!(MeshVertex, tan)),
            attr(
                5,
                vk::Format::R32_SFLOAT,
                std::mem::offset_of!(MeshVertex, mask),
            ),
        ];
        let mesh_vi = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&bindings)
            .vertex_attribute_descriptions(&attrs);
        let mesh_pipeline = match graphics_pipeline(
            d,
            render_pass,
            self.pipeline_layout,
            &mesh_stages,
            &mesh_vi,
            vk::PrimitiveTopology::TRIANGLE_LIST,
            &blend,
        ) {
            Ok(p) => p,
            Err(e) => {
                unsafe {
                    d.destroy_pipeline(pipeline, None);
                    d.destroy_render_pass(render_pass, None);
                }
                return Err(e);
            }
        };
        self.variants.push(PassVariant {
            format,
            final_layout,
            render_pass,
            pipeline,
            mesh_pipeline,
        });
        Ok(self.variants.len() - 1)
    }

    /// Render pass for `format` with the given final layout (created on first use).
    pub fn render_pass(
        &mut self,
        gpu: &Gpu,
        format: vk::Format,
        final_layout: vk::ImageLayout,
    ) -> Result<vk::RenderPass> {
        let i = self.variant(gpu, format, final_layout)?;
        Ok(self.variants[i].render_pass)
    }

    /// Stages a UV map for upload with the next recorded frame (caller has waited for the
    /// previous submission).
    pub fn prepare_map(&mut self, gpu: &Gpu, map: &UvMap) -> Result<()> {
        let d = &gpu.device;
        let (w, h) = (map.width.max(1), map.height.max(1));
        assert_eq!(
            map.texels.len(),
            (w * h) as usize,
            "UvMap texel count must be width * height"
        );
        if self
            .maps
            .as_ref()
            .is_none_or(|m| m[0].width != w || m[0].height != h)
        {
            if let Some(maps) = self.maps.take() {
                for mut m in maps {
                    m.destroy(d);
                }
            }
            if let Some(mut s) = self.map_staging.take() {
                s.destroy(d);
            }
            let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
            let a = gpu.create_image(w, h, self.map_format, usage)?;
            let b = match gpu.create_image(w, h, self.map_format, usage) {
                Ok(b) => b,
                Err(e) => {
                    let mut a = a;
                    a.destroy(d);
                    return Err(e);
                }
            };
            self.maps = Some([a, b]);
            let texel_bytes = if self.map_format == vk::Format::R16G16B16A16_UNORM {
                8
            } else {
                16
            };
            self.map_staging = Some(gpu.create_host_buffer(
                2 * (w * h) as u64 * texel_bytes,
                vk::BufferUsageFlags::TRANSFER_SRC,
            )?);
            self.write_descriptors(d);
        }
        let staging = self.map_staging.as_ref().unwrap();
        let half = (w * h) as usize;
        if self.map_format == vk::Format::R16G16B16A16_UNORM {
            let (a, b) = map.pack_u16();
            staging.write(0, as_bytes(&a));
            staging.write(half * 8, as_bytes(&b));
        } else {
            let (a, b) = map.pack_f32();
            staging.write(0, as_bytes(&a));
            staging.write(half * 16, as_bytes(&b));
        }
        self.map_size = (w, h);
        self.map_upload_pending = true;
        Ok(())
    }

    /// Copies a distortion mesh into the (host-visible) vertex/index buffers (caller has
    /// waited for the previous submission). An empty mesh disables drawing.
    pub fn prepare_mesh(&mut self, gpu: &Gpu, mesh: &Mesh) -> Result<()> {
        let d = &gpu.device;
        let vbytes = as_bytes(&mesh.vertices);
        let ibytes = as_bytes(&mesh.indices);
        if vbytes.is_empty() || ibytes.is_empty() {
            self.mesh_index_count = 0;
            return Ok(());
        }
        for (buf, bytes, usage) in [
            (&mut self.mesh_vertices, vbytes, vk::BufferUsageFlags::VERTEX_BUFFER),
            (&mut self.mesh_indices, ibytes, vk::BufferUsageFlags::INDEX_BUFFER),
        ] {
            if buf.as_ref().is_none_or(|b| (b.size as usize) < bytes.len()) {
                if let Some(mut b) = buf.take() {
                    b.destroy(d);
                }
                *buf = Some(gpu.create_host_buffer(bytes.len() as u64, usage)?);
            }
            buf.as_ref().unwrap().write(0, bytes);
        }
        self.mesh_index_count = mesh.indices.len() as u32;
        Ok(())
    }

    pub fn has_mesh(&self) -> bool {
        self.mesh_index_count > 0
    }

    /// Points the descriptor sets at a (new) terminal texture. Always rewrites: a new
    /// view may reuse the handle value of a destroyed one.
    pub fn bind_texture(&mut self, d: &ash::Device, view: vk::ImageView) {
        self.bound_texture = view;
        self.write_descriptors(d);
    }

    pub fn has_texture(&self) -> bool {
        self.bound_texture != vk::ImageView::null()
    }

    fn write_descriptors(&self, d: &ash::Device) {
        let Some(maps) = &self.maps else { return };
        for (i, set) in self.sets.iter().enumerate() {
            let term_sampler = match i {
                0 => self.sampler_nearest,
                1 => self.sampler_linear,
                _ => self.sampler_trilinear,
            };
            let infos = [
                [vk::DescriptorImageInfo::default()
                    .sampler(term_sampler)
                    .image_view(self.bound_texture)
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)],
                [vk::DescriptorImageInfo::default()
                    .sampler(self.sampler_nearest)
                    .image_view(maps[0].view)
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)],
                [vk::DescriptorImageInfo::default()
                    .sampler(self.sampler_nearest)
                    .image_view(maps[1].view)
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)],
            ];
            let start = if self.bound_texture == vk::ImageView::null() {
                1
            } else {
                0
            };
            let writes: Vec<_> = (start..3)
                .map(|b| {
                    vk::WriteDescriptorSet::default()
                        .dst_set(*set)
                        .dst_binding(b as u32)
                        .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                        .image_info(&infos[b])
                })
                .collect();
            unsafe { d.update_descriptor_sets(&writes, &[]) };
        }
    }

    /// Records a pending UV-map upload (must be outside a render pass).
    pub fn record_uploads(&mut self, d: &ash::Device, cmd: vk::CommandBuffer) {
        if !self.map_upload_pending {
            return;
        }
        self.map_upload_pending = false;
        let (Some(maps), Some(staging)) = (&self.maps, &self.map_staging) else {
            return;
        };
        let texel_bytes = if self.map_format == vk::Format::R16G16B16A16_UNORM {
            8
        } else {
            16
        };
        for (i, m) in maps.iter().enumerate() {
            image_barrier(
                d,
                cmd,
                m.image,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::AccessFlags::empty(),
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::TRANSFER_WRITE,
            );
            let copy = vk::BufferImageCopy {
                buffer_offset: i as u64 * (m.width * m.height) as u64 * texel_bytes,
                buffer_row_length: 0,
                buffer_image_height: 0,
                image_subresource: COLOR_LAYERS,
                image_offset: vk::Offset3D::default(),
                image_extent: vk::Extent3D {
                    width: m.width,
                    height: m.height,
                    depth: 1,
                },
            };
            unsafe {
                d.cmd_copy_buffer_to_image(
                    cmd,
                    staging.buf,
                    m.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[copy],
                )
            };
            image_barrier(
                d,
                cmd,
                m.image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::TRANSFER_WRITE,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::AccessFlags::SHADER_READ,
            );
        }
    }

    /// Records the composite render pass into `framebuffer` (native extent `extent`).
    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &mut self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        format: vk::Format,
        final_layout: vk::ImageLayout,
        framebuffer: vk::Framebuffer,
        extent: (u32, u32),
        rotation: Rotation,
        settings: &CompositeSettings,
        term_size: (u32, u32),
        background: [f32; 3],
    ) -> Result<()> {
        let vi = self.variant(gpu, format, final_layout)?;
        let v = &self.variants[vi];
        let d = &gpu.device;
        let logical = rotation.logical_extent(extent);
        let (m0, m1) = rotation.matrix(logical);
        let encode = !is_srgb(format);
        let mesh = settings.mode == CompositeMode::Mesh;
        let clear_bg = if encode {
            let e = |c: f32| linear_to_srgb(c);
            [e(background[0]), e(background[1]), e(background[2])]
        } else {
            background
        };
        let push = if mesh {
            let (m0, m1) = rotation.inverse_matrix(logical);
            let pattern = settings.pattern;
            Push {
                m0,
                m1,
                term: [
                    settings.lod_bias,
                    if pattern.is_some() { 1.0 } else { 0.0 },
                    pattern.map_or(1.0, |p| p.red_scale),
                    pattern.map_or(1.0, |p| p.blue_scale),
                ],
                tex: [
                    term_size.0 as f32,
                    term_size.1 as f32,
                    match settings.filter {
                        Filter::CatmullRom => 2.0,
                        Filter::Trilinear => 1.0,
                        _ => 0.0,
                    },
                    if encode { 1.0 } else { 0.0 },
                ],
                bg: [0.0, 0.0, 0.0, 1.0],
            }
        } else {
            Push {
            m0,
            m1,
            term: [
                settings.offset[0],
                settings.offset[1],
                1.0 / settings.scale,
                1.0 / settings.scale,
            ],
            tex: [
                term_size.0 as f32,
                term_size.1 as f32,
                if settings.mode == CompositeMode::UvMap {
                    1.0
                } else {
                    0.0
                },
                if encode { 1.0 } else { 0.0 },
            ],
            bg: [background[0], background[1], background[2], 1.0],
        }
        };
        let clear_bg = if mesh { [0.0; 3] } else { clear_bg };
        let clear = [vk::ClearValue {
            color: vk::ClearColorValue {
                float32: [clear_bg[0], clear_bg[1], clear_bg[2], 1.0],
            },
        }];
        let ext = vk::Extent2D {
            width: extent.0,
            height: extent.1,
        };
        let begin = vk::RenderPassBeginInfo::default()
            .render_pass(v.render_pass)
            .framebuffer(framebuffer)
            .render_area(vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: ext,
            })
            .clear_values(&clear);
        let set = match settings.filter {
            Filter::Nearest => self.sets[0],
            Filter::Linear => self.sets[1],
            Filter::Trilinear | Filter::CatmullRom if mesh => self.sets[2],
            Filter::Trilinear | Filter::CatmullRom => self.sets[1],
        };
        let draw = self.has_texture()
            && term_size.0 > 0
            && term_size.1 > 0
            && (!mesh || self.has_mesh());
        unsafe {
            d.cmd_begin_render_pass(cmd, &begin, vk::SubpassContents::INLINE);
            if draw {
                let pipeline = if mesh { v.mesh_pipeline } else { v.pipeline };
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
                d.cmd_set_viewport(
                    cmd,
                    0,
                    &[vk::Viewport {
                        x: 0.0,
                        y: 0.0,
                        width: extent.0 as f32,
                        height: extent.1 as f32,
                        min_depth: 0.0,
                        max_depth: 1.0,
                    }],
                );
                d.cmd_set_scissor(
                    cmd,
                    0,
                    &[vk::Rect2D {
                        offset: vk::Offset2D::default(),
                        extent: ext,
                    }],
                );
                d.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::GRAPHICS,
                    self.pipeline_layout,
                    0,
                    &[set],
                    &[],
                );
                let bytes = std::slice::from_raw_parts(
                    &push as *const Push as *const u8,
                    std::mem::size_of::<Push>(),
                );
                d.cmd_push_constants(
                    cmd,
                    self.pipeline_layout,
                    vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                    0,
                    bytes,
                );
                if mesh {
                    let vb = self.mesh_vertices.as_ref().unwrap().buf;
                    let ib = self.mesh_indices.as_ref().unwrap().buf;
                    d.cmd_bind_vertex_buffers(cmd, 0, &[vb], &[0]);
                    d.cmd_bind_index_buffer(cmd, ib, 0, vk::IndexType::UINT32);
                    d.cmd_draw_indexed(cmd, self.mesh_index_count, 1, 0, 0, 0);
                } else {
                    d.cmd_draw(cmd, 3, 1, 0, 0);
                }
            }
            d.cmd_end_render_pass(cmd);
        }
        Ok(())
    }

    pub fn destroy(&mut self, d: &ash::Device) {
        unsafe {
            for v in self.variants.drain(..) {
                d.destroy_pipeline(v.pipeline, None);
                d.destroy_pipeline(v.mesh_pipeline, None);
                d.destroy_render_pass(v.render_pass, None);
            }
            if let Some(maps) = self.maps.take() {
                for mut m in maps {
                    m.destroy(d);
                }
            }
            if let Some(mut s) = self.map_staging.take() {
                s.destroy(d);
            }
            d.destroy_sampler(self.sampler_nearest, None);
            d.destroy_sampler(self.sampler_linear, None);
            d.destroy_sampler(self.sampler_trilinear, None);
            for b in [self.mesh_vertices.take(), self.mesh_indices.take()]
                .into_iter()
                .flatten()
            {
                let mut b = b;
                b.destroy(d);
            }
            d.destroy_descriptor_pool(self.desc_pool, None);
            d.destroy_shader_module(self.vs, None);
            d.destroy_shader_module(self.fs, None);
            d.destroy_shader_module(self.mesh_vs, None);
            d.destroy_shader_module(self.mesh_fs, None);
            d.destroy_pipeline_layout(self.pipeline_layout, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

pub(crate) fn is_srgb(f: vk::Format) -> bool {
    matches!(
        f,
        vk::Format::B8G8R8A8_SRGB | vk::Format::R8G8B8A8_SRGB | vk::Format::A8B8G8R8_SRGB_PACK32
    )
}

pub(crate) fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn as_bytes<T: Copy>(v: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}
