//! Swapchain creation (FIFO by default, minimum image count, currentTransform as
//! preTransform so rotation is done in our composite shader, not by the compositor).

use ash::vk;

use crate::error::{Result, VkExt};
use crate::gpu::Gpu;
use crate::uvmap::Rotation;

pub(crate) struct Swapchain {
    pub handle: vk::SwapchainKHR,
    pub format: vk::Format,
    /// Native (image) extent.
    pub extent: (u32, u32),
    pub rotation: Rotation,
    #[allow(dead_code)]
    pub images: Vec<vk::Image>,
    views: Vec<vk::ImageView>,
    pub framebuffers: Vec<vk::Framebuffer>,
    /// One "rendering finished" semaphore per image (a present may still hold the
    /// previous use of a per-frame semaphore).
    pub render_done: Vec<vk::Semaphore>,
}

pub(crate) struct SwapchainRequest {
    pub surface: vk::SurfaceKHR,
    /// Size the caller wants in logical (presentation) orientation; used when the surface
    /// does not dictate an extent (Wayland).
    pub logical_size: (u32, u32),
    pub present_mode: vk::PresentModeKHR,
    /// Force a rotation instead of following `currentTransform` (testing).
    pub rotation_override: Option<Rotation>,
}

impl Swapchain {
    /// Returns `Ok(None)` if the surface currently has a zero extent (minimized).
    pub fn create(
        gpu: &Gpu,
        req: &SwapchainRequest,
        old: vk::SwapchainKHR,
        render_pass_for: &mut dyn FnMut(vk::Format) -> Result<vk::RenderPass>,
    ) -> Result<Option<Swapchain>> {
        let surface_fn = gpu.surface_fn.as_ref().ok_or(crate::Error::NoSurface)?;
        let swapchain_fn = gpu
            .swapchain_fn
            .as_ref()
            .ok_or_else(|| crate::Error::Unsupported("VK_KHR_swapchain".into()))?;
        let caps =
            unsafe { surface_fn.get_physical_device_surface_capabilities(gpu.pdev, req.surface) }
                .vk("vkGetPhysicalDeviceSurfaceCapabilitiesKHR")?;
        let formats =
            unsafe { surface_fn.get_physical_device_surface_formats(gpu.pdev, req.surface) }
                .vk("vkGetPhysicalDeviceSurfaceFormatsKHR")?;
        let modes =
            unsafe { surface_fn.get_physical_device_surface_present_modes(gpu.pdev, req.surface) }
                .vk("vkGetPhysicalDeviceSurfacePresentModesKHR")?;

        let format = pick_format(&formats);
        let rotation = req
            .rotation_override
            .unwrap_or_else(|| Rotation::from_vk(caps.current_transform));
        let pre_transform = if caps.supported_transforms.contains(rotation.to_vk()) {
            rotation.to_vk()
        } else {
            caps.current_transform
        };
        let rotation = Rotation::from_vk(pre_transform);
        let extent = if caps.current_extent.width != u32::MAX {
            let cur = (caps.current_extent.width, caps.current_extent.height);
            // Android reports currentExtent in the window's (rotated, i.e. logical)
            // orientation even when currentTransform is 90/270; the swapchain images must be
            // in the display's native orientation (Android "pre-rotation" guide: swap width
            // and height). Detect that case by comparing the aspect with the logical size
            // the caller asked for, so a driver that reports the native extent also works.
            let (lw, lh) = req.logical_size;
            let cur_is_logical = lw == 0 || lh == 0 || (cur.0 >= cur.1) == (lw >= lh);
            if rotation.swaps_axes() && cur_is_logical && cur.0 != cur.1 {
                log::info!(
                    "currentExtent {}x{} is in logical orientation (transform {:?}); using {}x{} images",
                    cur.0,
                    cur.1,
                    rotation,
                    cur.1,
                    cur.0
                );
                (cur.1, cur.0)
            } else {
                cur
            }
        } else {
            let (w, h) = rotation.native_extent(req.logical_size);
            (
                w.clamp(
                    caps.min_image_extent.width,
                    caps.max_image_extent.width.max(1),
                ),
                h.clamp(
                    caps.min_image_extent.height,
                    caps.max_image_extent.height.max(1),
                ),
            )
        };
        if extent.0 == 0 || extent.1 == 0 {
            return Ok(None);
        }
        let mut count = caps.min_image_count.max(2);
        if caps.max_image_count > 0 {
            count = count.min(caps.max_image_count);
        }
        let present_mode = if modes.contains(&req.present_mode) {
            req.present_mode
        } else {
            vk::PresentModeKHR::FIFO
        };
        let alpha = [
            vk::CompositeAlphaFlagsKHR::OPAQUE,
            vk::CompositeAlphaFlagsKHR::INHERIT,
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
        ]
        .into_iter()
        .find(|a| caps.supported_composite_alpha.contains(*a))
        .unwrap_or(vk::CompositeAlphaFlagsKHR::OPAQUE);
        let info = vk::SwapchainCreateInfoKHR::default()
            .surface(req.surface)
            .min_image_count(count)
            .image_format(format.format)
            .image_color_space(format.color_space)
            .image_extent(vk::Extent2D {
                width: extent.0,
                height: extent.1,
            })
            .image_array_layers(1)
            .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(pre_transform)
            .composite_alpha(alpha)
            .present_mode(present_mode)
            .clipped(true)
            .old_swapchain(old);
        let handle =
            unsafe { swapchain_fn.create_swapchain(&info, None) }.vk("vkCreateSwapchainKHR")?;
        let mut sc = Swapchain {
            handle,
            format: format.format,
            extent,
            rotation,
            images: Vec::new(),
            views: Vec::new(),
            framebuffers: Vec::new(),
            render_done: Vec::new(),
        };
        if let Err(e) = sc.init(gpu, render_pass_for) {
            sc.destroy(gpu);
            return Err(e);
        }
        log::info!(
            "swapchain {}x{} {:?} {:?} {} images, {:?}",
            extent.0,
            extent.1,
            format.format,
            present_mode,
            sc.images.len(),
            rotation
        );
        Ok(Some(sc))
    }

    fn init(
        &mut self,
        gpu: &Gpu,
        render_pass_for: &mut dyn FnMut(vk::Format) -> Result<vk::RenderPass>,
    ) -> Result<()> {
        let d = &gpu.device;
        let swapchain_fn = gpu.swapchain_fn.as_ref().unwrap();
        self.images = unsafe { swapchain_fn.get_swapchain_images(self.handle) }
            .vk("vkGetSwapchainImagesKHR")?;
        let rp = render_pass_for(self.format)?;
        for &img in &self.images {
            let view = unsafe {
                d.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(img)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(self.format)
                        .subresource_range(crate::gpu::COLOR_RANGE),
                    None,
                )
            }
            .vk("vkCreateImageView")?;
            self.views.push(view);
            let views = [view];
            let fb = unsafe {
                d.create_framebuffer(
                    &vk::FramebufferCreateInfo::default()
                        .render_pass(rp)
                        .attachments(&views)
                        .width(self.extent.0)
                        .height(self.extent.1)
                        .layers(1),
                    None,
                )
            }
            .vk("vkCreateFramebuffer")?;
            self.framebuffers.push(fb);
            let sem = unsafe { d.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }
                .vk("vkCreateSemaphore")?;
            self.render_done.push(sem);
        }
        Ok(())
    }

    pub fn destroy(&mut self, gpu: &Gpu) {
        let d = &gpu.device;
        unsafe {
            for fb in self.framebuffers.drain(..) {
                d.destroy_framebuffer(fb, None);
            }
            for v in self.views.drain(..) {
                d.destroy_image_view(v, None);
            }
            for s in self.render_done.drain(..) {
                d.destroy_semaphore(s, None);
            }
            if let Some(f) = &gpu.swapchain_fn {
                f.destroy_swapchain(self.handle, None);
            }
        }
        self.handle = vk::SwapchainKHR::null();
    }
}

fn pick_format(formats: &[vk::SurfaceFormatKHR]) -> vk::SurfaceFormatKHR {
    let srgb = vk::ColorSpaceKHR::SRGB_NONLINEAR;
    if formats.len() == 1 && formats[0].format == vk::Format::UNDEFINED {
        return vk::SurfaceFormatKHR {
            format: vk::Format::B8G8R8A8_SRGB,
            color_space: srgb,
        };
    }
    for want in [vk::Format::B8G8R8A8_SRGB, vk::Format::R8G8B8A8_SRGB] {
        if let Some(f) = formats
            .iter()
            .find(|f| f.format == want && f.color_space == srgb)
        {
            return *f;
        }
    }
    for want in [vk::Format::B8G8R8A8_UNORM, vk::Format::R8G8B8A8_UNORM] {
        if let Some(f) = formats
            .iter()
            .find(|f| f.format == want && f.color_space == srgb)
        {
            return *f;
        }
    }
    formats[0]
}
