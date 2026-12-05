use std::fmt;

use ash::vk;

/// Renderer errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The Vulkan loader (`libvulkan.so`) could not be loaded.
    Loader(String),
    /// A Vulkan call failed. The string names the call.
    Vk(vk::Result, &'static str),
    /// No physical device with Vulkan >= 1.1 and a graphics queue was found.
    NoDevice,
    /// The selected queue family cannot present to the given surface.
    PresentUnsupported,
    /// A required format / feature is missing.
    Unsupported(String),
    /// `present()` was called without an attached surface.
    NoSurface,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Loader(e) => write!(f, "failed to load the Vulkan loader: {e}"),
            Error::Vk(r, what) => write!(f, "{what} failed: {r}"),
            Error::NoDevice => f.write_str("no Vulkan 1.1 device with a graphics queue found"),
            Error::PresentUnsupported => {
                f.write_str("the graphics queue cannot present to this surface")
            }
            Error::Unsupported(s) => write!(f, "unsupported: {s}"),
            Error::NoSurface => f.write_str("no surface attached"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// `vk_call(...).vk("vkCallName")?`
pub(crate) trait VkExt<T> {
    fn vk(self, what: &'static str) -> Result<T>;
}

impl<T> VkExt<T> for std::result::Result<T, vk::Result> {
    fn vk(self, what: &'static str) -> Result<T> {
        self.map_err(|e| Error::Vk(e, what))
    }
}
