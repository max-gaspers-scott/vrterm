//! GPU side of the terminal layer: R8 glyph atlas (+ staging mirror), RGBA8 sRGB terminal
//! texture, render pass/pipeline drawing the instanced quads built by [`crate::layout`].

use ash::vk;
use vrterm_text::{AtlasRect, GlyphCache};

use crate::error::{Result, VkExt};
use crate::gpu::{
    Buffer, COLOR_LAYERS, Gpu, Image, color_levels, image_barrier, image_barrier_range,
};
use crate::layout::{INSTANCE_SIZE, Instance, Layout};

pub(crate) const TERMINAL_FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;

const TERMINAL_VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/terminal.vert.spv"));
const TERMINAL_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/terminal.frag.spv"));

pub(crate) struct TerminalGpu {
    render_pass: vk::RenderPass,
    set_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    desc_pool: vk::DescriptorPool,
    desc_set: vk::DescriptorSet,
    sampler: vk::Sampler,

    atlas: Option<Image>,
    atlas_staging: Option<Buffer>,
    /// Atlas image layout is UNDEFINED: upload everything.
    atlas_fresh: bool,
    atlas_pending: Option<AtlasRect>,

    pub texture: Option<Image>,
    /// Level-0 view of `texture` (render target).
    rt_view: vk::ImageView,
    framebuffer: vk::Framebuffer,
    /// Mip levels 1.. match level 0 (only meaningful with more than one level).
    mips_valid: bool,
    /// Blit-based mip generation is supported for the terminal format.
    can_mip: bool,

    instance_buf: Option<Buffer>,
    instance_count: u32,
}

impl TerminalGpu {
    pub fn new(gpu: &Gpu) -> Result<TerminalGpu> {
        let d = &gpu.device;
        let attachment = [vk::AttachmentDescription::default()
            .format(TERMINAL_FORMAT)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .final_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let color_ref = [vk::AttachmentReference::default()
            .attachment(0)
            .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)];
        let subpass = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&color_ref)];
        let deps = [
            vk::SubpassDependency::default()
                .src_subpass(vk::SUBPASS_EXTERNAL)
                .dst_subpass(0)
                .src_stage_mask(
                    vk::PipelineStageFlags::FRAGMENT_SHADER
                        | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        | vk::PipelineStageFlags::TRANSFER,
                )
                .src_access_mask(
                    vk::AccessFlags::COLOR_ATTACHMENT_WRITE | vk::AccessFlags::TRANSFER_WRITE,
                )
                .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                .dst_access_mask(
                    vk::AccessFlags::COLOR_ATTACHMENT_READ
                        | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                ),
            vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(vk::SUBPASS_EXTERNAL)
                .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_stage_mask(
                    vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::TRANSFER,
                )
                .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::TRANSFER_READ),
        ];
        let rp_info = vk::RenderPassCreateInfo::default()
            .attachments(&attachment)
            .subpasses(&subpass)
            .dependencies(&deps);
        let render_pass =
            unsafe { d.create_render_pass(&rp_info, None) }.vk("vkCreateRenderPass")?;

        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        let set_layout = unsafe {
            d.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )
        }
        .vk("vkCreateDescriptorSetLayout")?;
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX)
            .offset(0)
            .size(8)];
        let layouts = [set_layout];
        let pipeline_layout = unsafe {
            d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&layouts)
                    .push_constant_ranges(&push),
                None,
            )
        }
        .vk("vkCreatePipelineLayout")?;

        let vs = gpu.create_shader(TERMINAL_VERT)?;
        let fs = gpu.create_shader(TERMINAL_FRAG)?;
        let pipeline = create_terminal_pipeline(d, render_pass, pipeline_layout, vs, fs);
        unsafe {
            d.destroy_shader_module(vs, None);
            d.destroy_shader_module(fs, None);
        }
        let pipeline = pipeline?;

        let pool_sizes = [vk::DescriptorPoolSize {
            ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
            descriptor_count: 1,
        }];
        let desc_pool = unsafe {
            d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&pool_sizes),
                None,
            )
        }
        .vk("vkCreateDescriptorPool")?;
        let desc_set = unsafe {
            d.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(desc_pool)
                    .set_layouts(&layouts),
            )
        }
        .vk("vkAllocateDescriptorSets")?[0];
        let sampler = unsafe {
            d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::NEAREST)
                    .min_filter(vk::Filter::NEAREST)
                    .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .max_lod(0.0),
                None,
            )
        }
        .vk("vkCreateSampler")?;

        Ok(TerminalGpu {
            render_pass,
            set_layout,
            pipeline_layout,
            pipeline,
            desc_pool,
            desc_set,
            sampler,
            atlas: None,
            atlas_staging: None,
            atlas_fresh: true,
            atlas_pending: None,
            texture: None,
            rt_view: vk::ImageView::null(),
            framebuffer: vk::Framebuffer::null(),
            mips_valid: false,
            can_mip: gpu.format_supports(
                TERMINAL_FORMAT,
                vk::FormatFeatureFlags::BLIT_SRC
                    | vk::FormatFeatureFlags::BLIT_DST
                    | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
            ),
            instance_buf: None,
            instance_count: 0,
        })
    }

    /// Copies CPU-side state into GPU-visible memory and (re)creates resources whose size
    /// changed. The caller must have waited for the previous submission. Returns
    /// `(atlas_bytes_staged, texture_recreated)`.
    pub fn prepare(
        &mut self,
        gpu: &Gpu,
        layout: &Layout,
        cache: &mut GlyphCache,
    ) -> Result<(u64, bool)> {
        let d = &gpu.device;
        // Atlas.
        let atlas = cache.atlas_mut();
        let (aw, ah) = (atlas.width(), atlas.height());
        let mut staged = 0u64;
        if self
            .atlas
            .as_ref()
            .is_none_or(|a| a.width != aw || a.height != ah)
        {
            if let Some(mut a) = self.atlas.take() {
                a.destroy(d);
            }
            if let Some(mut b) = self.atlas_staging.take() {
                b.destroy(d);
            }
            let img = gpu.create_image(
                aw,
                ah,
                vk::Format::R8_UNORM,
                vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            )?;
            self.atlas = Some(img);
            let staging =
                gpu.create_host_buffer((aw * ah) as u64, vk::BufferUsageFlags::TRANSFER_SRC)?;
            staging.write(0, atlas.pixels());
            self.atlas_staging = Some(staging);
            staged += (aw * ah) as u64;
            self.atlas_fresh = true;
            self.atlas_pending = None;
            atlas.take_dirty();
            self.write_descriptor(d);
        } else if let Some(r) = atlas.take_dirty() {
            let staging = self.atlas_staging.as_ref().expect("staging");
            let px = atlas.pixels();
            for y in r.y..r.y + r.height {
                let off = (y * aw + r.x) as usize;
                staging.write(off, &px[off..off + r.width as usize]);
            }
            staged += (r.width * r.height) as u64;
            self.atlas_pending = Some(match self.atlas_pending {
                None => r,
                Some(p) => union(p, r),
            });
        }

        // Terminal texture.
        let (tw, th) = layout.size_px();
        let mut recreated = false;
        if tw > 0
            && th > 0
            && self
                .texture
                .as_ref()
                .is_none_or(|t| t.width != tw || t.height != th)
        {
            self.destroy_texture(d);
            // Full mip chain (for the VR composite's trilinear filtering); generated by
            // blits only when a frame needs it.
            let levels = if self.can_mip {
                32 - tw.max(th).leading_zeros()
            } else {
                1
            };
            let mut tex = gpu.create_image_levels(
                tw,
                th,
                TERMINAL_FORMAT,
                vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST,
                levels,
            )?;
            let rt_view = unsafe {
                d.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(tex.image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(TERMINAL_FORMAT)
                        .subresource_range(color_levels(0, 1)),
                    None,
                )
            };
            let rt_view = match rt_view {
                Ok(v) => v,
                Err(e) => {
                    tex.destroy(d);
                    return Err(crate::Error::Vk(e, "vkCreateImageView"));
                }
            };
            self.rt_view = rt_view;
            self.mips_valid = false;
            let views = [rt_view];
            self.framebuffer = unsafe {
                d.create_framebuffer(
                    &vk::FramebufferCreateInfo::default()
                        .render_pass(self.render_pass)
                        .attachments(&views)
                        .width(tw)
                        .height(th)
                        .layers(1),
                    None,
                )
            }
            .vk("vkCreateFramebuffer")?;
            self.texture = Some(tex);
            recreated = true;
        }

        // Instances.
        let bytes = layout.instances.len() * INSTANCE_SIZE;
        if self
            .instance_buf
            .as_ref()
            .is_none_or(|b| (b.size as usize) < bytes)
        {
            if let Some(mut b) = self.instance_buf.take() {
                b.destroy(d);
            }
            let size = bytes.next_power_of_two().max(64 * 1024);
            self.instance_buf =
                Some(gpu.create_host_buffer(size as u64, vk::BufferUsageFlags::VERTEX_BUFFER)?);
        }
        let data =
            unsafe { std::slice::from_raw_parts(layout.instances.as_ptr() as *const u8, bytes) };
        self.instance_buf.as_ref().unwrap().write(0, data);
        self.instance_count = layout.instances.len() as u32;
        Ok((staged, recreated))
    }

    fn write_descriptor(&self, d: &ash::Device) {
        let Some(atlas) = &self.atlas else { return };
        let info = [vk::DescriptorImageInfo::default()
            .sampler(self.sampler)
            .image_view(atlas.view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let w = [vk::WriteDescriptorSet::default()
            .dst_set(self.desc_set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .image_info(&info)];
        unsafe { d.update_descriptor_sets(&w, &[]) };
    }

    fn destroy_texture(&mut self, d: &ash::Device) {
        if self.framebuffer != vk::Framebuffer::null() {
            unsafe { d.destroy_framebuffer(self.framebuffer, None) };
            self.framebuffer = vk::Framebuffer::null();
        }
        if self.rt_view != vk::ImageView::null() {
            unsafe { d.destroy_image_view(self.rt_view, None) };
            self.rt_view = vk::ImageView::null();
        }
        if let Some(mut t) = self.texture.take() {
            t.destroy(d);
        }
    }

    /// Whether `record` would record anything.
    pub fn has_work(&self, layout: &Layout) -> bool {
        self.atlas_fresh
            || self.atlas_pending.is_some()
            || layout.texture_invalid
            || self.instance_count > 0
    }

    /// Records atlas upload, texture init and the terminal pass. Returns the number of quads
    /// drawn (0 = no render pass was recorded).
    pub fn record(&mut self, d: &ash::Device, cmd: vk::CommandBuffer, layout: &Layout) -> u32 {
        // Atlas upload.
        if let (Some(atlas), Some(staging)) = (&self.atlas, &self.atlas_staging) {
            let region = if self.atlas_fresh {
                Some(AtlasRect {
                    x: 0,
                    y: 0,
                    width: atlas.width,
                    height: atlas.height,
                })
            } else {
                self.atlas_pending
            };
            if let Some(r) = region {
                let old = if self.atlas_fresh {
                    vk::ImageLayout::UNDEFINED
                } else {
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
                };
                image_barrier(
                    d,
                    cmd,
                    atlas.image,
                    old,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                    vk::AccessFlags::empty(),
                    vk::PipelineStageFlags::TRANSFER,
                    vk::AccessFlags::TRANSFER_WRITE,
                );
                let copy = vk::BufferImageCopy {
                    buffer_offset: (r.y * atlas.width + r.x) as u64,
                    buffer_row_length: atlas.width,
                    buffer_image_height: 0,
                    image_subresource: COLOR_LAYERS,
                    image_offset: vk::Offset3D {
                        x: r.x as i32,
                        y: r.y as i32,
                        z: 0,
                    },
                    image_extent: vk::Extent3D {
                        width: r.width,
                        height: r.height,
                        depth: 1,
                    },
                };
                unsafe {
                    d.cmd_copy_buffer_to_image(
                        cmd,
                        staging.buf,
                        atlas.image,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        &[copy],
                    )
                };
                image_barrier(
                    d,
                    cmd,
                    atlas.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::AccessFlags::TRANSFER_WRITE,
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                    vk::AccessFlags::SHADER_READ,
                );
            }
            self.atlas_fresh = false;
            self.atlas_pending = None;
        }

        let Some(tex) = &self.texture else { return 0 };
        if layout.texture_invalid {
            // New texture: define its contents (all rows are pending and get redrawn, but
            // the render pass loads, so the initial layout must be valid). All mip levels
            // get a defined layout (they are regenerated before use).
            let all = color_levels(0, tex.levels);
            self.mips_valid = false;
            image_barrier_range(
                d,
                cmd,
                tex.image,
                all,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::AccessFlags::empty(),
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::TRANSFER_WRITE,
            );
            let bg = layout.background;
            let lin = |c: u8| srgb_to_linear(c);
            let clear = vk::ClearColorValue {
                float32: [lin(bg.r), lin(bg.g), lin(bg.b), 1.0],
            };
            unsafe {
                d.cmd_clear_color_image(
                    cmd,
                    tex.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &clear,
                    &[all],
                )
            };
            image_barrier_range(
                d,
                cmd,
                tex.image,
                all,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::TRANSFER_WRITE,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                    | vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::AccessFlags::COLOR_ATTACHMENT_READ
                    | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                    | vk::AccessFlags::SHADER_READ,
            );
        }
        let n = self.instance_count;
        if n == 0 {
            return 0;
        }
        self.mips_valid = false;
        let extent = vk::Extent2D {
            width: tex.width,
            height: tex.height,
        };
        let begin = vk::RenderPassBeginInfo::default()
            .render_pass(self.render_pass)
            .framebuffer(self.framebuffer)
            .render_area(vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent,
            });
        let push: [f32; 2] = [1.0 / tex.width as f32, 1.0 / tex.height as f32];
        let push_bytes: [u8; 8] = unsafe { std::mem::transmute(push) };
        unsafe {
            d.cmd_begin_render_pass(cmd, &begin, vk::SubpassContents::INLINE);
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            d.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: tex.width as f32,
                    height: tex.height as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            d.cmd_set_scissor(
                cmd,
                0,
                &[vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent,
                }],
            );
            d.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                self.pipeline_layout,
                0,
                &[self.desc_set],
                &[],
            );
            d.cmd_push_constants(
                cmd,
                self.pipeline_layout,
                vk::ShaderStageFlags::VERTEX,
                0,
                &push_bytes,
            );
            d.cmd_bind_vertex_buffers(cmd, 0, &[self.instance_buf.as_ref().unwrap().buf], &[0]);
            d.cmd_draw(cmd, 4, n, 0, 0);
            d.cmd_end_render_pass(cmd);
        }
        self.instance_count = 0;
        n
    }

    /// Regenerates mip levels 1.. from level 0 with linear blits (sRGB-correct: blits
    /// filter in linear light) if level 0 changed since the last generation. Returns true
    /// if anything was recorded. Must be outside a render pass.
    pub fn record_mips(&mut self, d: &ash::Device, cmd: vk::CommandBuffer) -> bool {
        let Some(tex) = &self.texture else {
            return false;
        };
        if tex.levels <= 1 || self.mips_valid {
            return false;
        }
        self.mips_valid = true;
        // Level 0: drawn (color attachment) / cleared -> blit source.
        image_barrier_range(
            d,
            cmd,
            tex.image,
            color_levels(0, 1),
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | vk::PipelineStageFlags::TRANSFER,
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE | vk::AccessFlags::TRANSFER_WRITE,
            vk::PipelineStageFlags::TRANSFER,
            vk::AccessFlags::TRANSFER_READ,
        );
        // Levels 1..: contents are replaced.
        image_barrier_range(
            d,
            cmd,
            tex.image,
            color_levels(1, tex.levels - 1),
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::AccessFlags::empty(),
            vk::PipelineStageFlags::TRANSFER,
            vk::AccessFlags::TRANSFER_WRITE,
        );
        let (mut w, mut h) = (tex.width as i32, tex.height as i32);
        for level in 1..tex.levels {
            let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
            let blit = vk::ImageBlit {
                src_subresource: vk::ImageSubresourceLayers {
                    mip_level: level - 1,
                    ..COLOR_LAYERS
                },
                src_offsets: [vk::Offset3D::default(), vk::Offset3D { x: w, y: h, z: 1 }],
                dst_subresource: vk::ImageSubresourceLayers {
                    mip_level: level,
                    ..COLOR_LAYERS
                },
                dst_offsets: [
                    vk::Offset3D::default(),
                    vk::Offset3D {
                        x: nw,
                        y: nh,
                        z: 1,
                    },
                ],
            };
            unsafe {
                d.cmd_blit_image(
                    cmd,
                    tex.image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    tex.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[blit],
                    vk::Filter::LINEAR,
                )
            };
            // This level becomes the source of the next one.
            image_barrier_range(
                d,
                cmd,
                tex.image,
                color_levels(level, 1),
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::TRANSFER_WRITE,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::TRANSFER_READ,
            );
            (w, h) = (nw, nh);
        }
        image_barrier_range(
            d,
            cmd,
            tex.image,
            color_levels(0, tex.levels),
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::PipelineStageFlags::TRANSFER,
            vk::AccessFlags::TRANSFER_WRITE,
            vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags::SHADER_READ | vk::AccessFlags::COLOR_ATTACHMENT_READ,
        );
        true
    }

    pub fn destroy(&mut self, d: &ash::Device) {
        self.destroy_texture(d);
        unsafe {
            if let Some(mut a) = self.atlas.take() {
                a.destroy(d);
            }
            if let Some(mut b) = self.atlas_staging.take() {
                b.destroy(d);
            }
            if let Some(mut b) = self.instance_buf.take() {
                b.destroy(d);
            }
            d.destroy_sampler(self.sampler, None);
            d.destroy_descriptor_pool(self.desc_pool, None);
            d.destroy_pipeline(self.pipeline, None);
            d.destroy_pipeline_layout(self.pipeline_layout, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
            d.destroy_render_pass(self.render_pass, None);
        }
    }
}

fn union(a: AtlasRect, b: AtlasRect) -> AtlasRect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width).max(b.x + b.width);
    let y1 = (a.y + a.height).max(b.y + b.height);
    AtlasRect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    }
}

pub(crate) fn srgb_to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn create_terminal_pipeline(
    d: &ash::Device,
    render_pass: vk::RenderPass,
    layout: vk::PipelineLayout,
    vs: vk::ShaderModule,
    fs: vk::ShaderModule,
) -> Result<vk::Pipeline> {
    let stages = [
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(vs)
            .name(c"main"),
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(fs)
            .name(c"main"),
    ];
    let bindings = [vk::VertexInputBindingDescription {
        binding: 0,
        stride: INSTANCE_SIZE as u32,
        input_rate: vk::VertexInputRate::INSTANCE,
    }];
    let attrs = [
        vk::VertexInputAttributeDescription {
            location: 0,
            binding: 0,
            format: vk::Format::R32G32B32A32_SFLOAT,
            offset: std::mem::offset_of!(Instance, rect) as u32,
        },
        vk::VertexInputAttributeDescription {
            location: 1,
            binding: 0,
            format: vk::Format::R32G32B32A32_SFLOAT,
            offset: std::mem::offset_of!(Instance, uv_clip) as u32,
        },
        vk::VertexInputAttributeDescription {
            location: 2,
            binding: 0,
            format: vk::Format::R8G8B8A8_UNORM,
            offset: std::mem::offset_of!(Instance, color) as u32,
        },
    ];
    let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
        .vertex_binding_descriptions(&bindings)
        .vertex_attribute_descriptions(&attrs);
    let blend = [vk::PipelineColorBlendAttachmentState::default()
        .blend_enable(true)
        .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
        .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .color_blend_op(vk::BlendOp::ADD)
        .src_alpha_blend_factor(vk::BlendFactor::ONE)
        .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .alpha_blend_op(vk::BlendOp::ADD)
        .color_write_mask(vk::ColorComponentFlags::RGBA)];
    graphics_pipeline(
        d,
        render_pass,
        layout,
        &stages,
        &vertex_input,
        vk::PrimitiveTopology::TRIANGLE_STRIP,
        &blend,
    )
}

pub(crate) fn graphics_pipeline(
    d: &ash::Device,
    render_pass: vk::RenderPass,
    layout: vk::PipelineLayout,
    stages: &[vk::PipelineShaderStageCreateInfo<'_>],
    vertex_input: &vk::PipelineVertexInputStateCreateInfo<'_>,
    topology: vk::PrimitiveTopology,
    blend: &[vk::PipelineColorBlendAttachmentState],
) -> Result<vk::Pipeline> {
    let ia = vk::PipelineInputAssemblyStateCreateInfo::default().topology(topology);
    let vp = vk::PipelineViewportStateCreateInfo::default()
        .viewport_count(1)
        .scissor_count(1);
    let rs = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::NONE)
        .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
        .line_width(1.0);
    let ms = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let cb = vk::PipelineColorBlendStateCreateInfo::default().attachments(blend);
    let dyn_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let ds = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dyn_states);
    let info = vk::GraphicsPipelineCreateInfo::default()
        .stages(stages)
        .vertex_input_state(vertex_input)
        .input_assembly_state(&ia)
        .viewport_state(&vp)
        .rasterization_state(&rs)
        .multisample_state(&ms)
        .color_blend_state(&cb)
        .dynamic_state(&ds)
        .layout(layout)
        .render_pass(render_pass)
        .subpass(0);
    let r = unsafe { d.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None) };
    match r {
        Ok(p) => Ok(p[0]),
        Err((_, e)) => Err(crate::error::Error::Vk(e, "vkCreateGraphicsPipelines")),
    }
}
