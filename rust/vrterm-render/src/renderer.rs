//! The public [`Renderer`]: owns the device, the terminal layer, the composite pass and an
//! optional swapchain; renders on demand.

use std::ffi::CString;

use ash::vk;
use vrterm_core::{Frame, Rgb};
use vrterm_text::GlyphCache;

use crate::composite::{CompositeMode, CompositePass, CompositeSettings};
use crate::error::{Error, Result, VkExt};
use crate::gpu::{COLOR_LAYERS, Gpu, GpuConfig, image_barrier};
use crate::layout::{CursorDisplay, Layout, UpdateStats};
use crate::swapchain::{Swapchain, SwapchainRequest};
use crate::terminal::{TERMINAL_FORMAT, TerminalGpu, srgb_to_linear};
use crate::uvmap::{Rotation, UvMap};
use vrterm_lens::Mesh;

/// Timestamp queries per frame: terminal start/end, composite start/end.
const QUERIES: u32 = 4;

/// Renderer construction options.
#[derive(Clone, Debug)]
pub struct RendererConfig {
    /// Instance extensions required by the platform surface (see [`GpuConfig`]). Leave
    /// empty for offscreen-only use.
    pub instance_extensions: Vec<CString>,
    /// Enable the Khronos validation layer if installed (default: debug builds, or
    /// `VRTERM_VALIDATION=1`).
    pub validation: bool,
    /// Preferred present mode; falls back to FIFO when unsupported. Default FIFO (vsync,
    /// minimum image count; keeps latency low because we render on demand).
    pub present_mode: vk::PresentModeKHR,
    pub app_name: CString,
}

impl Default for RendererConfig {
    fn default() -> Self {
        let g = GpuConfig::default();
        RendererConfig {
            instance_extensions: g.instance_extensions,
            validation: g.validation,
            present_mode: vk::PresentModeKHR::FIFO,
            app_name: g.app_name,
        }
    }
}

/// GPU time of the last completed frame (from timestamp queries).
///
/// A frame is two command buffers in one queue submission: (1) uploads + terminal pass +
/// mip generation, (2) the composite pass, which waits for the swapchain image. The
/// composite time therefore excludes any wait for the presentation engine to release the
/// image; that wait (plus scheduling) shows up as `gap_ms`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuTimings {
    /// Atlas/UV-map uploads + terminal pass + mips (≈0 if nothing was dirty).
    pub terminal_ms: f64,
    /// From the end of the terminal work to the start of the composite (image acquire
    /// wait).
    pub gap_ms: f64,
    /// Composite pass.
    pub composite_ms: f64,
    /// First to last timestamp.
    pub total_ms: f64,
}

/// What a [`Renderer::present`] / [`Renderer::render_offscreen`] call did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameStats {
    /// Quads drawn into the terminal texture (0 = no terminal pass was recorded).
    pub terminal_quads: u32,
    /// The UV map was (re)uploaded with this frame.
    pub uv_map_uploaded: bool,
    /// Nothing was presented (zero-sized surface, e.g. minimized window).
    pub skipped: bool,
    /// The swapchain was recreated (size or rotation changed): re-query
    /// [`Renderer::logical_extent`].
    pub swapchain_recreated: bool,
}

/// An RGBA8 (sRGB-encoded) image read back from the GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    /// Row-major, 4 bytes per pixel, no padding.
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        [
            self.pixels[i],
            self.pixels[i + 1],
            self.pixels[i + 2],
            self.pixels[i + 3],
        ]
    }
}

struct SurfaceState {
    surface: vk::SurfaceKHR,
    logical_size: (u32, u32),
    swapchain: Option<Swapchain>,
    needs_recreate: bool,
}

/// Key of the auto-generated flat UV map.
#[derive(Clone, Copy, PartialEq)]
struct FlatMapKey {
    logical: (u32, u32),
    term: (u32, u32),
    scale: f32,
    offset: [f32; 2],
}

/// Vulkan terminal renderer (see the crate docs for the frame model).
pub struct Renderer {
    pub(crate) layout: Layout,
    terminal: TerminalGpu,
    composite: CompositePass,
    settings: CompositeSettings,
    custom_map: Option<UvMap>,
    custom_map_dirty: bool,
    mesh: Option<Mesh>,
    mesh_dirty: bool,
    flat_map_key: Option<FlatMapKey>,
    surface: Option<SurfaceState>,
    present_mode: vk::PresentModeKHR,
    rotation_override: Option<Rotation>,
    /// Uploads + terminal pass.
    cmd: vk::CommandBuffer,
    /// Composite pass.
    cmd_composite: vk::CommandBuffer,
    fence: vk::Fence,
    in_flight: bool,
    acquire_sem: vk::Semaphore,
    query_pool: Option<vk::QueryPool>,
    timestamps_written: bool,
    timings: Option<GpuTimings>,
    gpu: Gpu,
}

impl Renderer {
    /// Creates the instance, picks a device (Vulkan >= 1.1, graphics queue) and builds the
    /// pipelines. No surface yet: call [`attach_surface`](Self::attach_surface) or use
    /// [`render_offscreen`](Self::render_offscreen).
    pub fn new(config: RendererConfig) -> Result<Renderer> {
        let gpu = Gpu::new(&GpuConfig {
            instance_extensions: config.instance_extensions,
            validation: config.validation,
            app_name: config.app_name,
        })?;
        let d = &gpu.device;
        let terminal = TerminalGpu::new(&gpu)?;
        let composite = CompositePass::new(&gpu)?;
        let cmd = gpu.allocate_command_buffer()?;
        let cmd_composite = gpu.allocate_command_buffer()?;
        let fence = unsafe {
            d.create_fence(
                &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
                None,
            )
        }
        .vk("vkCreateFence")?;
        let acquire_sem = unsafe { d.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }
            .vk("vkCreateSemaphore")?;
        let query_pool = if gpu.timestamp_period.is_some() {
            unsafe {
                d.create_query_pool(
                    &vk::QueryPoolCreateInfo::default()
                        .query_type(vk::QueryType::TIMESTAMP)
                        .query_count(QUERIES),
                    None,
                )
            }
            .ok()
        } else {
            None
        };
        Ok(Renderer {
            layout: Layout::new(),
            terminal,
            composite,
            settings: CompositeSettings::default(),
            custom_map: None,
            custom_map_dirty: false,
            mesh: None,
            mesh_dirty: false,
            flat_map_key: None,
            surface: None,
            present_mode: config.present_mode,
            rotation_override: None,
            cmd,
            cmd_composite,
            fence,
            in_flight: false,
            acquire_sem,
            query_pool,
            timestamps_written: false,
            timings: None,
            gpu,
        })
    }

    pub fn entry(&self) -> &ash::Entry {
        &self.gpu.entry
    }

    pub fn instance(&self) -> &ash::Instance {
        &self.gpu.instance
    }

    pub fn physical_device(&self) -> vk::PhysicalDevice {
        self.gpu.pdev
    }

    pub fn device_name(&self) -> String {
        self.gpu
            .props
            .device_name_as_c_str()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Format of the UV-map textures (`R16G16B16A16_UNORM`, or `R32G32B32A32_SFLOAT` if the
    /// former cannot be sampled).
    pub fn uv_map_format(&self) -> vk::Format {
        self.composite.map_format()
    }

    // ---------------------------------------------------------------- surface

    /// Creates the surface with `create` (e.g. `ash_window::create_surface`, or
    /// `vkCreateAndroidSurfaceKHR`) and a swapchain for it. `logical_size` is the window
    /// size in pixels in the user's orientation; it is only used when the surface does not
    /// dictate its extent. Returns the logical extent (the size to lay the terminal out
    /// in). Replaces any previously attached surface.
    pub fn attach_surface(
        &mut self,
        create: impl FnOnce(
            &ash::Entry,
            &ash::Instance,
        ) -> std::result::Result<vk::SurfaceKHR, vk::Result>,
        logical_size: (u32, u32),
    ) -> Result<(u32, u32)> {
        self.detach_surface();
        let surface_fn = self.gpu.surface_fn.as_ref().ok_or_else(|| {
            Error::Unsupported(
                "renderer was created without VK_KHR_surface in instance_extensions".into(),
            )
        })?;
        let surface = create(&self.gpu.entry, &self.gpu.instance).vk("surface creation")?;
        let supported = unsafe {
            surface_fn.get_physical_device_surface_support(self.gpu.pdev, self.gpu.family, surface)
        }
        .unwrap_or(false);
        if !supported {
            unsafe { surface_fn.destroy_surface(surface, None) };
            return Err(Error::PresentUnsupported);
        }
        self.surface = Some(SurfaceState {
            surface,
            logical_size,
            swapchain: None,
            needs_recreate: true,
        });
        self.recreate_swapchain()?;
        Ok(self.logical_extent().unwrap_or(logical_size))
    }

    /// Destroys the swapchain and surface (Android: `surfaceDestroyed`). Terminal state and
    /// textures are kept; attach a new surface to continue.
    pub fn detach_surface(&mut self) {
        let Some(mut s) = self.surface.take() else {
            return;
        };
        self.wait_idle();
        if let Some(mut sc) = s.swapchain.take() {
            sc.destroy(&self.gpu);
        }
        if let Some(f) = &self.gpu.surface_fn {
            unsafe { f.destroy_surface(s.surface, None) };
        }
    }

    /// The window was resized (logical pixels). Recreates the swapchain now and returns
    /// the new logical extent.
    pub fn resize_surface(&mut self, logical_size: (u32, u32)) -> Result<(u32, u32)> {
        let Some(s) = &mut self.surface else {
            return Err(Error::NoSurface);
        };
        s.logical_size = logical_size;
        s.needs_recreate = true;
        self.recreate_swapchain()?;
        Ok(self.logical_extent().unwrap_or(logical_size))
    }

    /// Size of the output in the user's orientation (swapchain extent with prerotation
    /// undone). `None` without a swapchain (no surface or zero-sized).
    pub fn logical_extent(&self) -> Option<(u32, u32)> {
        let sc = self.surface.as_ref()?.swapchain.as_ref()?;
        Some(sc.rotation.logical_extent(sc.extent))
    }

    /// Prerotation in use by the swapchain.
    pub fn rotation(&self) -> Rotation {
        self.surface
            .as_ref()
            .and_then(|s| s.swapchain.as_ref())
            .map_or(Rotation::Identity, |s| s.rotation)
    }

    /// Force a swapchain preTransform instead of the surface's `currentTransform` (testing
    /// prerotation on desktop; must be in `supportedTransforms`). Takes effect on the next
    /// swapchain recreation.
    pub fn set_rotation_override(&mut self, rotation: Option<Rotation>) {
        self.rotation_override = rotation;
        if let Some(s) = &mut self.surface {
            s.needs_recreate = true;
        }
    }

    fn recreate_swapchain(&mut self) -> Result<bool> {
        let Some(s) = &mut self.surface else {
            return Ok(false);
        };
        if !s.needs_recreate && s.swapchain.is_some() {
            return Ok(false);
        }
        // Wait for the last frame (its framebuffers / semaphores may be in use).
        if self.in_flight {
            unsafe {
                self.gpu
                    .device
                    .wait_for_fences(&[self.fence], true, u64::MAX)
            }
            .vk("vkWaitForFences")?;
            self.in_flight = false;
            self.read_timestamps();
        }
        let _ = unsafe { self.gpu.device.queue_wait_idle(self.gpu.queue) };
        let s = self.surface.as_mut().unwrap();
        let old = s.swapchain.take();
        let req = SwapchainRequest {
            surface: s.surface,
            logical_size: s.logical_size,
            present_mode: self.present_mode,
            rotation_override: self.rotation_override,
        };
        let comp = &mut self.composite;
        let gpu = &self.gpu;
        let result = Swapchain::create(
            gpu,
            &req,
            old.as_ref().map_or(vk::SwapchainKHR::null(), |o| o.handle),
            &mut |format| comp.render_pass(gpu, format, vk::ImageLayout::PRESENT_SRC_KHR),
        );
        if let Some(mut o) = old {
            o.destroy(&self.gpu);
        }
        let s = self.surface.as_mut().unwrap();
        s.swapchain = result?;
        s.needs_recreate = false;
        Ok(true)
    }

    // ---------------------------------------------------------------- terminal

    /// Re-renders (on the next present) exactly the rows that changed: rows dirty in
    /// `frame`, plus the old and new cursor rows if the cursor changed, or everything after
    /// a resize / cell-size change / atlas clear. Rasterizes new glyphs into `cache` and
    /// stages the atlas region they occupy.
    ///
    /// Cheap no-op (no GPU wait, nothing staged) when nothing changed. Call it after every
    /// `Terminal::frame()` and pass the same `cache` every time.
    pub fn update_terminal(
        &mut self,
        frame: &Frame,
        cache: &mut GlyphCache,
    ) -> Result<UpdateStats> {
        let (rows, full) = self.layout.update(frame, cache);
        let atlas = cache.atlas();
        if rows == 0 && atlas.dirty().is_none() {
            return Ok(UpdateStats {
                instances: self.layout.instances.len() as u32,
                ..Default::default()
            });
        }
        self.wait_frame()?;
        let (staged, recreated) = self.terminal.prepare(&self.gpu, &self.layout, cache)?;
        if recreated {
            let view = self.terminal.texture.as_ref().unwrap().view;
            self.composite.bind_texture(&self.gpu.device, view);
        }
        Ok(UpdateStats {
            rows,
            instances: self.layout.instances.len() as u32,
            atlas_upload_bytes: staged,
            full_redraw: full,
        })
    }

    /// Changes how the cursor is shown (blink phase, focus). Applied by the next
    /// [`update_terminal`](Self::update_terminal) call, which redraws the cursor row.
    pub fn set_cursor_display(&mut self, display: CursorDisplay) {
        self.layout.cursor_display = display;
    }

    /// Outlines the cell `(row, col)` as the mouse pointer (`None` hides it). Applied by
    /// the next [`update_terminal`](Self::update_terminal) call (redraws the affected rows).
    pub fn set_pointer_cell(&mut self, cell: Option<(usize, usize)>) {
        self.layout.pointer = cell;
    }

    pub fn cursor_display(&self) -> CursorDisplay {
        self.layout.cursor_display
    }

    /// True if an update is waiting to be drawn by the next present / offscreen render.
    pub fn has_pending_terminal_work(&self) -> bool {
        self.layout.has_pending() || self.terminal.has_work(&self.layout)
    }

    /// Terminal texture size in pixels (`cols * cell_width`, `rows * cell_height`).
    pub fn terminal_size_px(&self) -> (u32, u32) {
        self.layout.size_px()
    }

    // ---------------------------------------------------------------- composite

    pub fn composite_settings(&self) -> CompositeSettings {
        self.settings
    }

    /// Changes scale / offset / filter / mode; takes effect on the next frame. (The caller
    /// must present for the change to become visible.)
    pub fn set_composite_settings(&mut self, settings: CompositeSettings) {
        self.settings = settings;
    }

    /// Installs the VR distortion mesh used in [`CompositeMode::Mesh`] (logical pixels of
    /// the current output; see `vrterm_lens::VrGeometry::mesh`). Uploaded with the next
    /// frame.
    pub fn set_distortion_mesh(&mut self, mesh: Option<Mesh>) {
        self.mesh = mesh;
        self.mesh_dirty = true;
    }

    /// Forces a full redraw of the terminal texture with the next
    /// [`update_terminal`](Self::update_terminal) (e.g. when switching between two
    /// `Terminal`s of the same size, whose dirty tracking is independent).
    pub fn invalidate_terminal(&mut self) {
        self.layout.force_full = true;
    }

    /// Installs a custom UV map (logical output size) used in [`CompositeMode::UvMap`], or
    /// `None` to go back to the automatically generated flat map.
    pub fn set_uv_map(&mut self, map: Option<UvMap>) {
        self.custom_map = map;
        self.custom_map_dirty = true;
        self.flat_map_key = None;
    }

    // ---------------------------------------------------------------- frames

    /// Waits for the previous submission (one frame in flight: render-on-demand never
    /// queues frames, and this keeps all CPU-written buffers single-buffered).
    fn wait_frame(&mut self) -> Result<()> {
        if self.in_flight {
            unsafe {
                self.gpu
                    .device
                    .wait_for_fences(&[self.fence], true, u64::MAX)
            }
            .vk("vkWaitForFences")?;
            self.in_flight = false;
            self.read_timestamps();
        }
        Ok(())
    }

    fn read_timestamps(&mut self) {
        if !self.timestamps_written {
            return;
        }
        self.timestamps_written = false;
        let (Some(pool), Some(period)) = (self.query_pool, self.gpu.timestamp_period) else {
            return;
        };
        let mut ts = [0u64; QUERIES as usize];
        let r = unsafe {
            self.gpu
                .device
                .get_query_pool_results(pool, 0, &mut ts, vk::QueryResultFlags::TYPE_64)
        };
        if r.is_ok() {
            let ms = |a: u64, b: u64| b.wrapping_sub(a) as f64 * period / 1e6;
            self.timings = Some(GpuTimings {
                terminal_ms: ms(ts[0], ts[1]),
                gap_ms: ms(ts[1], ts[2]),
                composite_ms: ms(ts[2], ts[3]),
                total_ms: ms(ts[0], ts[3]),
            });
        }
    }

    /// GPU timings of the most recently *completed* frame, if timestamp queries are
    /// supported. Updated whenever the renderer waits for a frame (i.e. by the next
    /// update/present), so it lags one frame behind.
    pub fn gpu_timings(&self) -> Option<GpuTimings> {
        self.timings
    }

    /// Make sure the UV map / mesh on the GPU matches the current settings (caller
    /// waited).
    fn sync_uv_map(&mut self, logical: (u32, u32)) -> Result<bool> {
        if self.mesh_dirty {
            self.mesh_dirty = false;
            let empty = Mesh {
                vertices: Vec::new(),
                indices: Vec::new(),
                n: 0,
                width: 0,
                height: 0,
            };
            self.composite
                .prepare_mesh(&self.gpu, self.mesh.as_ref().unwrap_or(&empty))?;
        }
        if self.settings.mode != CompositeMode::UvMap {
            return Ok(false);
        }
        if let Some(map) = &self.custom_map {
            if self.custom_map_dirty {
                self.composite.prepare_map(&self.gpu, map)?;
                self.custom_map_dirty = false;
                return Ok(true);
            }
            return Ok(false);
        }
        let key = FlatMapKey {
            logical,
            term: self.layout.size_px(),
            scale: self.settings.scale,
            offset: self.settings.offset,
        };
        if self.flat_map_key == Some(key) {
            return Ok(false);
        }
        let map = UvMap::flat(
            logical.0,
            logical.1,
            key.term.0.max(1),
            key.term.1.max(1),
            self.settings.scale,
            self.settings.offset,
        );
        self.composite.prepare_map(&self.gpu, &map)?;
        self.flat_map_key = Some(key);
        Ok(true)
    }

    /// Records uploads, the terminal pass (if anything is pending) and mips into `cmd`, and
    /// the composite pass (+ `after`) into `cmd_composite`.
    #[allow(clippy::too_many_arguments)]
    fn record_frame(
        &mut self,
        format: vk::Format,
        final_layout: vk::ImageLayout,
        framebuffer: vk::Framebuffer,
        extent: (u32, u32),
        rotation: Rotation,
        uv_map_uploaded: bool,
        after: impl FnOnce(&ash::Device, vk::CommandBuffer),
    ) -> Result<FrameStats> {
        let d = &self.gpu.device;
        let cmd = self.cmd;
        let begin = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        unsafe {
            d.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())
                .vk("vkResetCommandBuffer")?;
            d.begin_command_buffer(cmd, &begin)
                .vk("vkBeginCommandBuffer")?;
            if let Some(pool) = self.query_pool {
                d.cmd_reset_query_pool(cmd, pool, 0, QUERIES);
                d.cmd_write_timestamp(cmd, vk::PipelineStageFlags::TOP_OF_PIPE, pool, 0);
            }
        }
        self.composite.record_uploads(d, cmd);
        let quads = self.terminal.record(d, cmd, &self.layout);
        self.layout.mark_rendered();
        if self.settings.filter.uses_mips() {
            self.terminal.record_mips(d, cmd);
        }
        unsafe {
            if let Some(pool) = self.query_pool {
                d.cmd_write_timestamp(cmd, vk::PipelineStageFlags::BOTTOM_OF_PIPE, pool, 1);
            }
            d.end_command_buffer(cmd).vk("vkEndCommandBuffer")?;
        }

        let cmd = self.cmd_composite;
        unsafe {
            d.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())
                .vk("vkResetCommandBuffer")?;
            d.begin_command_buffer(cmd, &begin)
                .vk("vkBeginCommandBuffer")?;
            if let Some(pool) = self.query_pool {
                d.cmd_write_timestamp(cmd, vk::PipelineStageFlags::TOP_OF_PIPE, pool, 2);
            }
        }
        let bg = self.layout.background;
        let background = [
            srgb_to_linear(bg.r),
            srgb_to_linear(bg.g),
            srgb_to_linear(bg.b),
        ];
        let term_size = self.layout.size_px();
        let settings = self.settings;
        self.composite.record(
            &self.gpu,
            cmd,
            format,
            final_layout,
            framebuffer,
            extent,
            rotation,
            &settings,
            term_size,
            background,
        )?;
        let d = &self.gpu.device;
        if let Some(pool) = self.query_pool {
            unsafe { d.cmd_write_timestamp(cmd, vk::PipelineStageFlags::BOTTOM_OF_PIPE, pool, 3) };
            self.timestamps_written = true;
        }
        after(d, cmd);
        unsafe { d.end_command_buffer(cmd) }.vk("vkEndCommandBuffer")?;
        Ok(FrameStats {
            terminal_quads: quads,
            uv_map_uploaded,
            skipped: false,
            swapchain_recreated: false,
        })
    }

    /// Renders pending terminal rows (if any) and composites a frame to the swapchain.
    /// Cost when nothing changed: one fullscreen pass. Blocks only while waiting for the
    /// previous frame's GPU work and in `vkAcquireNextImageKHR` (FIFO).
    pub fn present(&mut self) -> Result<FrameStats> {
        let recreated = self.recreate_swapchain()?;
        let Some(s) = &self.surface else {
            return Err(Error::NoSurface);
        };
        let Some(sc) = &s.swapchain else {
            return Ok(FrameStats {
                skipped: true,
                swapchain_recreated: recreated,
                ..Default::default()
            });
        };
        let (handle, format, extent, rotation) = (sc.handle, sc.format, sc.extent, sc.rotation);
        self.wait_frame()?;
        let swapchain_fn = self.gpu.swapchain_fn.clone().unwrap();
        let index = match unsafe {
            swapchain_fn.acquire_next_image(handle, u64::MAX, self.acquire_sem, vk::Fence::null())
        } {
            Ok((i, _suboptimal)) => i,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                self.surface.as_mut().unwrap().needs_recreate = true;
                return Ok(FrameStats {
                    skipped: true,
                    swapchain_recreated: recreated,
                    ..Default::default()
                });
            }
            Err(e) => return Err(Error::Vk(e, "vkAcquireNextImageKHR")),
        };
        let submitted = self.record_and_submit_present(index, format, extent, rotation);
        let (mut stats, render_done) = match submitted {
            Ok(v) => v,
            Err(e) => {
                // The acquire semaphore is signalled but nothing will wait on it: replace it
                // so the next acquire does not use a signalled semaphore.
                self.replace_acquire_semaphore();
                return Err(e);
            }
        };
        stats.swapchain_recreated = recreated;
        let signal = [render_done];
        self.in_flight = true;
        let swapchains = [handle];
        let indices = [index];
        let present = vk::PresentInfoKHR::default()
            .wait_semaphores(&signal)
            .swapchains(&swapchains)
            .image_indices(&indices);
        match unsafe { swapchain_fn.queue_present(self.gpu.queue, &present) } {
            Ok(false) => {}
            Ok(true) | Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                self.surface.as_mut().unwrap().needs_recreate = true;
            }
            Err(e) => return Err(Error::Vk(e, "vkQueuePresentKHR")),
        }
        Ok(stats)
    }

    fn replace_acquire_semaphore(&mut self) {
        let d = &self.gpu.device;
        unsafe {
            let _ = d.device_wait_idle();
            d.destroy_semaphore(self.acquire_sem, None);
            if let Ok(sem) = d.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) {
                self.acquire_sem = sem;
            }
        }
    }

    /// Records the frame for swapchain image `index` and submits it (signals the image's
    /// render-done semaphore, which is returned).
    fn record_and_submit_present(
        &mut self,
        index: u32,
        format: vk::Format,
        extent: (u32, u32),
        rotation: Rotation,
    ) -> Result<(FrameStats, vk::Semaphore)> {
        let uploaded = self.sync_uv_map(rotation.logical_extent(extent))?;
        let sc = self.surface.as_ref().unwrap().swapchain.as_ref().unwrap();
        let framebuffer = sc.framebuffers[index as usize];
        let render_done = sc.render_done[index as usize];
        let stats = self.record_frame(
            format,
            vk::ImageLayout::PRESENT_SRC_KHR,
            framebuffer,
            extent,
            rotation,
            uploaded,
            |_, _| {},
        )?;
        let d = &self.gpu.device;
        // The terminal work does not touch the swapchain image: it runs without waiting
        // for the acquire. The composite waits for it with ALL_COMMANDS so its timestamps
        // measure only the pass itself.
        let wait = [self.acquire_sem];
        let stages = [vk::PipelineStageFlags::ALL_COMMANDS];
        let cmds_a = [self.cmd];
        let cmds_b = [self.cmd_composite];
        let signal = [render_done];
        let submits = [
            vk::SubmitInfo::default().command_buffers(&cmds_a),
            vk::SubmitInfo::default()
                .wait_semaphores(&wait)
                .wait_dst_stage_mask(&stages)
                .command_buffers(&cmds_b)
                .signal_semaphores(&signal),
        ];
        unsafe {
            d.reset_fences(&[self.fence]).vk("vkResetFences")?;
            d.queue_submit(self.gpu.queue, &submits, self.fence)
                .vk("vkQueueSubmit")?;
        }
        Ok((stats, render_done))
    }

    /// Renders pending terminal rows and composites into an offscreen RGBA8 sRGB image of
    /// `logical_size` (user orientation) with the given prerotation, and reads it back. The
    /// returned image has the *native* extent (axes swapped for 90°/270°), i.e. exactly what
    /// a swapchain with that preTransform would contain.
    pub fn render_offscreen(
        &mut self,
        logical_size: (u32, u32),
        rotation: Rotation,
    ) -> Result<(RgbaImage, FrameStats)> {
        self.wait_frame()?;
        let native = rotation.native_extent(logical_size);
        let format = vk::Format::R8G8B8A8_SRGB;
        let final_layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        let rp = self
            .composite
            .render_pass(&self.gpu, format, final_layout)?;
        let mut target = self.gpu.create_image(
            native.0,
            native.1,
            format,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
        )?;
        let d = &self.gpu.device;
        let views = [target.view];
        let fb = unsafe {
            d.create_framebuffer(
                &vk::FramebufferCreateInfo::default()
                    .render_pass(rp)
                    .attachments(&views)
                    .width(native.0)
                    .height(native.1)
                    .layers(1),
                None,
            )
        }
        .vk("vkCreateFramebuffer");
        let fb = match fb {
            Ok(f) => f,
            Err(e) => {
                target.destroy(d);
                return Err(e);
            }
        };
        let bytes = (native.0 * native.1 * 4) as u64;
        let mut readback = match self
            .gpu
            .create_host_buffer(bytes, vk::BufferUsageFlags::TRANSFER_DST)
        {
            Ok(b) => b,
            Err(e) => {
                unsafe { self.gpu.device.destroy_framebuffer(fb, None) };
                target.destroy(&self.gpu.device);
                return Err(e);
            }
        };
        let result = (|| {
            let uploaded = self.sync_uv_map(logical_size)?;
            let (img, buf) = (target.image, readback.buf);
            let stats = self.record_frame(
                format,
                final_layout,
                fb,
                native,
                rotation,
                uploaded,
                |d, cmd| {
                    copy_image_to_buffer(d, cmd, img, buf, native);
                },
            )?;
            self.submit_and_wait(true)?;
            Ok(stats)
        })();
        let image = result.map(|stats| {
            (
                RgbaImage {
                    width: native.0,
                    height: native.1,
                    pixels: readback.read(bytes as usize).to_vec(),
                },
                stats,
            )
        });
        let d = &self.gpu.device;
        unsafe { d.destroy_framebuffer(fb, None) };
        target.destroy(d);
        readback.destroy(d);
        image
    }

    /// Reads back the terminal texture (after drawing any pending rows). For tests and
    /// debugging; `None` if no frame was ever given.
    pub fn read_terminal_texture(&mut self) -> Result<Option<RgbaImage>> {
        self.wait_frame()?;
        if self.terminal.texture.is_none() {
            return Ok(None);
        }
        let (w, h) = {
            let t = self.terminal.texture.as_ref().unwrap();
            (t.width, t.height)
        };
        let bytes = (w * h * 4) as u64;
        let mut readback = self
            .gpu
            .create_host_buffer(bytes, vk::BufferUsageFlags::TRANSFER_DST)?;
        let r = (|| {
            let d = &self.gpu.device;
            let cmd = self.cmd;
            unsafe {
                d.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())
                    .vk("vkResetCommandBuffer")?;
                d.begin_command_buffer(
                    cmd,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .vk("vkBeginCommandBuffer")?;
            }
            self.terminal.record(d, cmd, &self.layout);
            self.layout.mark_rendered();
            let img = self.terminal.texture.as_ref().unwrap().image;
            image_barrier(
                d,
                cmd,
                img,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::TRANSFER_READ,
            );
            copy_image_to_buffer(d, cmd, img, readback.buf, (w, h));
            image_barrier(
                d,
                cmd,
                img,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::empty(),
                vk::PipelineStageFlags::FRAGMENT_SHADER
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags::empty(),
            );
            unsafe { d.end_command_buffer(cmd) }.vk("vkEndCommandBuffer")?;
            self.submit_and_wait(false)
        })();
        let out = r.map(|_| {
            Some(RgbaImage {
                width: w,
                height: h,
                pixels: readback.read(bytes as usize).to_vec(),
            })
        });
        readback.destroy(&self.gpu.device);
        out
    }

    /// Submits `cmd` (and `cmd_composite` if `composite`) and waits.
    fn submit_and_wait(&mut self, composite: bool) -> Result<()> {
        let d = &self.gpu.device;
        let all = [self.cmd, self.cmd_composite];
        let cmds = if composite { &all[..] } else { &all[..1] };
        let submit = vk::SubmitInfo::default().command_buffers(cmds);
        unsafe {
            d.reset_fences(&[self.fence]).vk("vkResetFences")?;
            d.queue_submit(self.gpu.queue, &[submit], self.fence)
                .vk("vkQueueSubmit")?;
        }
        self.in_flight = true;
        self.wait_frame()
    }

    /// Blocks until the GPU is idle.
    pub fn wait_idle(&mut self) {
        let _ = self.wait_frame();
        unsafe {
            let _ = self.gpu.device.device_wait_idle();
        }
    }

    /// Default background of the last frame (used for margins).
    pub fn background(&self) -> Rgb {
        self.layout.background
    }

    /// Format of the terminal texture.
    pub fn terminal_format(&self) -> vk::Format {
        TERMINAL_FORMAT
    }
}

fn copy_image_to_buffer(
    d: &ash::Device,
    cmd: vk::CommandBuffer,
    img: vk::Image,
    buf: vk::Buffer,
    size: (u32, u32),
) {
    let region = vk::BufferImageCopy {
        buffer_offset: 0,
        buffer_row_length: 0,
        buffer_image_height: 0,
        image_subresource: COLOR_LAYERS,
        image_offset: vk::Offset3D::default(),
        image_extent: vk::Extent3D {
            width: size.0,
            height: size.1,
            depth: 1,
        },
    };
    unsafe {
        d.cmd_copy_image_to_buffer(
            cmd,
            img,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            buf,
            &[region],
        );
        let b = vk::BufferMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::HOST_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(buf)
            .offset(0)
            .size(vk::WHOLE_SIZE);
        d.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::HOST,
            vk::DependencyFlags::empty(),
            &[],
            &[b],
            &[],
        );
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.wait_idle();
        self.detach_surface();
        let d = &self.gpu.device;
        self.terminal.destroy(d);
        self.composite.destroy(d);
        unsafe {
            if let Some(p) = self.query_pool.take() {
                d.destroy_query_pool(p, None);
            }
            d.destroy_semaphore(self.acquire_sem, None);
            d.destroy_fence(self.fence, None);
            d.free_command_buffers(self.gpu.command_pool, &[self.cmd, self.cmd_composite]);
        }
    }
}
