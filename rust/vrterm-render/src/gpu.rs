//! Instance / device setup and small hand-rolled resource helpers (no allocator: the
//! renderer owns only a handful of buffers and images).

use std::ffi::{CStr, CString, c_void};
use std::sync::atomic::{AtomicUsize, Ordering};

use ash::vk;

use crate::error::{Error, Result, VkExt};

static VALIDATION_ERRORS: AtomicUsize = AtomicUsize::new(0);

/// Number of validation-layer errors reported so far in this process (always 0 when the
/// validation layer is not active).
pub fn validation_error_count() -> usize {
    VALIDATION_ERRORS.load(Ordering::Relaxed)
}

unsafe extern "system" fn debug_callback(
    severity: vk::DebugUtilsMessageSeverityFlagsEXT,
    _ty: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    _user: *mut c_void,
) -> vk::Bool32 {
    let msg = unsafe {
        if data.is_null() || (*data).p_message.is_null() {
            "<null>".into()
        } else {
            CStr::from_ptr((*data).p_message).to_string_lossy()
        }
    };
    if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR) {
        VALIDATION_ERRORS.fetch_add(1, Ordering::Relaxed);
        log::error!("[vulkan] {msg}");
    } else if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::WARNING) {
        log::warn!("[vulkan] {msg}");
    } else {
        log::debug!("[vulkan] {msg}");
    }
    vk::FALSE
}

const VALIDATION_LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";

/// Options for creating the Vulkan instance and device.
#[derive(Clone, Debug)]
pub struct GpuConfig {
    /// Instance extensions the platform surface needs, e.g. `VK_KHR_surface` +
    /// `VK_KHR_wayland_surface` (desktop, from `ash_window::enumerate_required_extensions`)
    /// or `VK_KHR_surface` + `VK_KHR_android_surface` (Android). Empty for headless use.
    /// If `VK_KHR_surface` is present the device is created with `VK_KHR_swapchain`.
    pub instance_extensions: Vec<CString>,
    /// Enable `VK_LAYER_KHRONOS_validation` (+ `VK_EXT_debug_utils` logging through the
    /// `log` crate) if it is installed. Silently skipped otherwise. Default: on in debug
    /// builds, overridable with the env var `VRTERM_VALIDATION=0/1`.
    pub validation: bool,
    pub app_name: CString,
}

impl Default for GpuConfig {
    fn default() -> Self {
        let validation = match std::env::var("VRTERM_VALIDATION").as_deref() {
            Ok("0") => false,
            Ok(_) => true,
            Err(_) => cfg!(debug_assertions),
        };
        GpuConfig {
            instance_extensions: Vec::new(),
            validation,
            app_name: c"vrterm".to_owned(),
        }
    }
}

pub(crate) struct Gpu {
    pub entry: ash::Entry,
    pub instance: ash::Instance,
    debug: Option<(ash::ext::debug_utils::Instance, vk::DebugUtilsMessengerEXT)>,
    pub surface_fn: Option<ash::khr::surface::Instance>,
    pub pdev: vk::PhysicalDevice,
    pub props: vk::PhysicalDeviceProperties,
    pub mem_props: vk::PhysicalDeviceMemoryProperties,
    pub device: ash::Device,
    pub queue: vk::Queue,
    pub family: u32,
    pub swapchain_fn: Option<ash::khr::swapchain::Device>,
    /// Nanoseconds per timestamp tick, if timestamps are supported on our queue.
    pub timestamp_period: Option<f64>,
    pub command_pool: vk::CommandPool,
}

impl Gpu {
    pub fn new(config: &GpuConfig) -> Result<Gpu> {
        let entry = unsafe { ash::Entry::load() }.map_err(|e| Error::Loader(e.to_string()))?;

        let available_layers =
            unsafe { entry.enumerate_instance_layer_properties() }.unwrap_or_default();
        let has_layer = |name: &CStr| {
            available_layers
                .iter()
                .any(|l| l.layer_name_as_c_str().is_ok_and(|n| n == name))
        };
        let available_exts = unsafe { entry.enumerate_instance_extension_properties(None) }
            .vk("vkEnumerateInstanceExtensionProperties")?;
        let has_ext = |name: &CStr| {
            available_exts
                .iter()
                .any(|e| e.extension_name_as_c_str().is_ok_and(|n| n == name))
        };

        let mut layers: Vec<*const std::ffi::c_char> = Vec::new();
        let mut exts: Vec<*const std::ffi::c_char> = config
            .instance_extensions
            .iter()
            .map(|e| e.as_ptr())
            .collect();
        for e in &config.instance_extensions {
            if !has_ext(e) {
                return Err(Error::Unsupported(format!("instance extension {e:?}")));
            }
        }
        let validation = config.validation && has_layer(VALIDATION_LAYER);
        if config.validation && !validation {
            log::info!("validation layer requested but not installed; continuing without it");
        }
        let debug_utils = validation && has_ext(ash::ext::debug_utils::NAME);
        if validation {
            layers.push(VALIDATION_LAYER.as_ptr());
        }
        if debug_utils {
            exts.push(ash::ext::debug_utils::NAME.as_ptr());
        }
        let surface_requested = config
            .instance_extensions
            .iter()
            .any(|e| e.as_c_str() == ash::khr::surface::NAME);

        let app = vk::ApplicationInfo::default()
            .application_name(&config.app_name)
            .engine_name(c"vrterm-render")
            .api_version(vk::API_VERSION_1_1);
        let info = vk::InstanceCreateInfo::default()
            .application_info(&app)
            .enabled_layer_names(&layers)
            .enabled_extension_names(&exts);
        let instance = unsafe { entry.create_instance(&info, None) }.vk("vkCreateInstance")?;

        let debug = if debug_utils {
            let du = ash::ext::debug_utils::Instance::new(&entry, &instance);
            let info = vk::DebugUtilsMessengerCreateInfoEXT::default()
                .message_severity(
                    vk::DebugUtilsMessageSeverityFlagsEXT::ERROR
                        | vk::DebugUtilsMessageSeverityFlagsEXT::WARNING,
                )
                .message_type(
                    vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
                        | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                        | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
                )
                .pfn_user_callback(Some(debug_callback));
            match unsafe { du.create_debug_utils_messenger(&info, None) } {
                Ok(m) => Some((du, m)),
                Err(_) => None,
            }
        } else {
            None
        };

        // Build the rest; on failure destroy what we have.
        let destroy_instance =
            |debug: Option<(ash::ext::debug_utils::Instance, vk::DebugUtilsMessengerEXT)>| unsafe {
                if let Some((du, m)) = debug {
                    du.destroy_debug_utils_messenger(m, None);
                }
                instance.destroy_instance(None);
            };

        let picked = match Self::pick_device(&instance) {
            Ok(p) => p,
            Err(e) => {
                destroy_instance(debug);
                return Err(e);
            }
        };
        let (pdev, family) = picked;
        let props = unsafe { instance.get_physical_device_properties(pdev) };
        let mem_props = unsafe { instance.get_physical_device_memory_properties(pdev) };
        let families = unsafe { instance.get_physical_device_queue_family_properties(pdev) };

        let dev_exts_available =
            unsafe { instance.enumerate_device_extension_properties(pdev) }.unwrap_or_default();
        let has_swapchain = dev_exts_available.iter().any(|e| {
            e.extension_name_as_c_str()
                .is_ok_and(|n| n == ash::khr::swapchain::NAME)
        });
        let want_swapchain = surface_requested && has_swapchain;
        let mut dev_exts: Vec<*const std::ffi::c_char> = Vec::new();
        if want_swapchain {
            dev_exts.push(ash::khr::swapchain::NAME.as_ptr());
        }
        let prio = [1.0f32];
        let qinfo = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family)
            .queue_priorities(&prio)];
        let features = vk::PhysicalDeviceFeatures::default();
        let dinfo = vk::DeviceCreateInfo::default()
            .queue_create_infos(&qinfo)
            .enabled_extension_names(&dev_exts)
            .enabled_features(&features);
        let device = match unsafe { instance.create_device(pdev, &dinfo, None) } {
            Ok(d) => d,
            Err(e) => {
                destroy_instance(debug);
                return Err(Error::Vk(e, "vkCreateDevice"));
            }
        };
        let queue = unsafe { device.get_device_queue(family, 0) };
        let timestamp_period = (families[family as usize].timestamp_valid_bits > 0
            && props.limits.timestamp_period > 0.0)
            .then_some(props.limits.timestamp_period as f64);
        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let command_pool = match unsafe { device.create_command_pool(&pool_info, None) } {
            Ok(p) => p,
            Err(e) => {
                unsafe { device.destroy_device(None) };
                destroy_instance(debug);
                return Err(Error::Vk(e, "vkCreateCommandPool"));
            }
        };
        let surface_fn =
            surface_requested.then(|| ash::khr::surface::Instance::new(&entry, &instance));
        let swapchain_fn =
            want_swapchain.then(|| ash::khr::swapchain::Device::new(&instance, &device));
        log::info!(
            "Vulkan device: {} (API {}.{}.{}), validation: {}, timestamps: {}",
            props
                .device_name_as_c_str()
                .unwrap_or(c"?")
                .to_string_lossy(),
            vk::api_version_major(props.api_version),
            vk::api_version_minor(props.api_version),
            vk::api_version_patch(props.api_version),
            validation,
            timestamp_period.is_some()
        );
        Ok(Gpu {
            entry,
            instance,
            debug,
            surface_fn,
            pdev,
            props,
            mem_props,
            device,
            queue,
            family,
            swapchain_fn,
            timestamp_period,
            command_pool,
        })
    }

    /// Prefer discrete > integrated > virtual > CPU; require Vulkan 1.1 and a graphics queue.
    fn pick_device(instance: &ash::Instance) -> Result<(vk::PhysicalDevice, u32)> {
        let devices =
            unsafe { instance.enumerate_physical_devices() }.vk("vkEnumeratePhysicalDevices")?;
        let rank = |t: vk::PhysicalDeviceType| match t {
            vk::PhysicalDeviceType::DISCRETE_GPU => 0,
            vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
            vk::PhysicalDeviceType::VIRTUAL_GPU => 2,
            vk::PhysicalDeviceType::CPU => 3,
            _ => 4,
        };
        devices
            .into_iter()
            .filter_map(|d| {
                let props = unsafe { instance.get_physical_device_properties(d) };
                if props.api_version < vk::API_VERSION_1_1 {
                    return None;
                }
                let fams = unsafe { instance.get_physical_device_queue_family_properties(d) };
                let fam = fams
                    .iter()
                    .position(|f| f.queue_flags.contains(vk::QueueFlags::GRAPHICS))?;
                Some((rank(props.device_type), d, fam as u32))
            })
            .min_by_key(|(r, _, _)| *r)
            .map(|(_, d, f)| (d, f))
            .ok_or(Error::NoDevice)
    }

    pub fn memory_type(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> Option<u32> {
        (0..self.mem_props.memory_type_count).find(|&i| {
            bits & (1 << i) != 0
                && self.mem_props.memory_types[i as usize]
                    .property_flags
                    .contains(flags)
        })
    }

    pub fn format_supports(&self, format: vk::Format, features: vk::FormatFeatureFlags) -> bool {
        let p = unsafe {
            self.instance
                .get_physical_device_format_properties(self.pdev, format)
        };
        p.optimal_tiling_features.contains(features)
    }

    /// Host-visible, coherent, persistently mapped buffer.
    pub fn create_host_buffer(&self, size: u64, usage: vk::BufferUsageFlags) -> Result<Buffer> {
        let d = &self.device;
        let size = size.max(16);
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buf = unsafe { d.create_buffer(&info, None) }.vk("vkCreateBuffer")?;
        let req = unsafe { d.get_buffer_memory_requirements(buf) };
        let ty = self
            .memory_type(
                req.memory_type_bits,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )
            .ok_or_else(|| Error::Unsupported("host-visible coherent memory".into()));
        let ty = match ty {
            Ok(t) => t,
            Err(e) => {
                unsafe { d.destroy_buffer(buf, None) };
                return Err(e);
            }
        };
        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(req.size)
            .memory_type_index(ty);
        let mem = match unsafe { d.allocate_memory(&alloc, None) } {
            Ok(m) => m,
            Err(e) => {
                unsafe { d.destroy_buffer(buf, None) };
                return Err(Error::Vk(e, "vkAllocateMemory"));
            }
        };
        let r = unsafe { d.bind_buffer_memory(buf, mem, 0) }.and_then(|_| unsafe {
            d.map_memory(mem, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
        });
        match r {
            Ok(ptr) => Ok(Buffer {
                buf,
                mem,
                size,
                ptr: ptr as *mut u8,
            }),
            Err(e) => {
                unsafe {
                    d.destroy_buffer(buf, None);
                    d.free_memory(mem, None);
                }
                Err(Error::Vk(e, "vkMapMemory"))
            }
        }
    }

    /// Device-local 2D image (single mip, single layer) plus a color view.
    pub fn create_image(
        &self,
        width: u32,
        height: u32,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
    ) -> Result<Image> {
        self.create_image_levels(width, height, format, usage, 1)
    }

    /// Device-local 2D image with `levels` mip levels plus a color view of all levels.
    pub fn create_image_levels(
        &self,
        width: u32,
        height: u32,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        levels: u32,
    ) -> Result<Image> {
        let d = &self.device;
        let levels = levels.max(1);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(levels)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let image = unsafe { d.create_image(&info, None) }.vk("vkCreateImage")?;
        let req = unsafe { d.get_image_memory_requirements(image) };
        let ty = self
            .memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
            .or_else(|| self.memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::empty()));
        let Some(ty) = ty else {
            unsafe { d.destroy_image(image, None) };
            return Err(Error::Unsupported("image memory type".into()));
        };
        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(req.size)
            .memory_type_index(ty);
        let mem = match unsafe { d.allocate_memory(&alloc, None) } {
            Ok(m) => m,
            Err(e) => {
                unsafe { d.destroy_image(image, None) };
                return Err(Error::Vk(e, "vkAllocateMemory"));
            }
        };
        if let Err(e) = unsafe { d.bind_image_memory(image, mem, 0) } {
            unsafe {
                d.destroy_image(image, None);
                d.free_memory(mem, None);
            }
            return Err(Error::Vk(e, "vkBindImageMemory"));
        }
        let view_info = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(format)
            .subresource_range(color_levels(0, levels));
        let view = match unsafe { d.create_image_view(&view_info, None) } {
            Ok(v) => v,
            Err(e) => {
                unsafe {
                    d.destroy_image(image, None);
                    d.free_memory(mem, None);
                }
                return Err(Error::Vk(e, "vkCreateImageView"));
            }
        };
        Ok(Image {
            image,
            mem,
            view,
            width,
            height,
            levels,
            format,
        })
    }

    pub fn create_shader(&self, spv: &[u8]) -> Result<vk::ShaderModule> {
        let words = ash::util::read_spv(&mut std::io::Cursor::new(spv))
            .map_err(|e| Error::Unsupported(format!("bad SPIR-V: {e}")))?;
        let info = vk::ShaderModuleCreateInfo::default().code(&words);
        unsafe { self.device.create_shader_module(&info, None) }.vk("vkCreateShaderModule")
    }

    pub fn allocate_command_buffer(&self) -> Result<vk::CommandBuffer> {
        let info = vk::CommandBufferAllocateInfo::default()
            .command_pool(self.command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        Ok(
            unsafe { self.device.allocate_command_buffers(&info) }
                .vk("vkAllocateCommandBuffers")?[0],
        )
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_command_pool(self.command_pool, None);
            self.device.destroy_device(None);
            if let Some((du, m)) = self.debug.take() {
                du.destroy_debug_utils_messenger(m, None);
            }
            self.instance.destroy_instance(None);
        }
    }
}

pub(crate) const COLOR_RANGE: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

/// Color subresource range of `count` mip levels starting at `base`.
pub(crate) const fn color_levels(base: u32, count: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: base,
        level_count: count,
        base_array_layer: 0,
        layer_count: 1,
    }
}

pub(crate) const COLOR_LAYERS: vk::ImageSubresourceLayers = vk::ImageSubresourceLayers {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    mip_level: 0,
    base_array_layer: 0,
    layer_count: 1,
};

pub(crate) struct Buffer {
    pub buf: vk::Buffer,
    pub mem: vk::DeviceMemory,
    pub size: u64,
    pub ptr: *mut u8,
}

// The mapping is owned exclusively by this buffer; access is synchronized by the owner.
unsafe impl Send for Buffer {}

impl Buffer {
    /// Copies `data` to the start of the mapping.
    pub fn write(&self, offset: usize, data: &[u8]) {
        assert!(offset + data.len() <= self.size as usize);
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), self.ptr.add(offset), data.len()) };
    }

    pub fn read(&self, len: usize) -> &[u8] {
        assert!(len <= self.size as usize);
        unsafe { std::slice::from_raw_parts(self.ptr, len) }
    }

    pub fn destroy(&mut self, d: &ash::Device) {
        unsafe {
            d.destroy_buffer(self.buf, None);
            d.free_memory(self.mem, None);
        }
        self.buf = vk::Buffer::null();
        self.mem = vk::DeviceMemory::null();
    }
}

pub(crate) struct Image {
    pub image: vk::Image,
    pub mem: vk::DeviceMemory,
    pub view: vk::ImageView,
    pub width: u32,
    pub height: u32,
    /// Mip levels.
    pub levels: u32,
    #[allow(dead_code)]
    pub format: vk::Format,
}

impl Image {
    pub fn destroy(&mut self, d: &ash::Device) {
        unsafe {
            d.destroy_image_view(self.view, None);
            d.destroy_image(self.image, None);
            d.free_memory(self.mem, None);
        }
        self.view = vk::ImageView::null();
        self.image = vk::Image::null();
        self.mem = vk::DeviceMemory::null();
    }
}

/// Layout transition of mip level 0 with explicit stages/access masks.
#[allow(clippy::too_many_arguments)]
pub(crate) fn image_barrier(
    d: &ash::Device,
    cmd: vk::CommandBuffer,
    image: vk::Image,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
    src_stage: vk::PipelineStageFlags,
    src_access: vk::AccessFlags,
    dst_stage: vk::PipelineStageFlags,
    dst_access: vk::AccessFlags,
) {
    image_barrier_range(
        d, cmd, image, COLOR_RANGE, old, new, src_stage, src_access, dst_stage, dst_access,
    );
}

/// Layout transition of a subresource range.
#[allow(clippy::too_many_arguments)]
pub(crate) fn image_barrier_range(
    d: &ash::Device,
    cmd: vk::CommandBuffer,
    image: vk::Image,
    range: vk::ImageSubresourceRange,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
    src_stage: vk::PipelineStageFlags,
    src_access: vk::AccessFlags,
    dst_stage: vk::PipelineStageFlags,
    dst_access: vk::AccessFlags,
) {
    let b = vk::ImageMemoryBarrier::default()
        .image(image)
        .old_layout(old)
        .new_layout(new)
        .src_access_mask(src_access)
        .dst_access_mask(dst_access)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .subresource_range(range);
    unsafe {
        d.cmd_pipeline_barrier(
            cmd,
            src_stage,
            dst_stage,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[b],
        );
    }
}
