//! Minimal owned `ANativeWindow` wrapper (raw NDK FFI, libandroid).

use std::ffi::c_void;
use std::ptr::NonNull;

#[repr(C)]
pub struct ANativeWindow {
    _private: [u8; 0],
}

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(env: *mut c_void, surface: *mut c_void) -> *mut ANativeWindow;
    fn ANativeWindow_release(window: *mut ANativeWindow);
    fn ANativeWindow_getWidth(window: *mut ANativeWindow) -> i32;
    fn ANativeWindow_getHeight(window: *mut ANativeWindow) -> i32;
}

/// Owns one reference to an `ANativeWindow`; released on drop.
pub struct NativeWindow(NonNull<ANativeWindow>);

// SAFETY: ANativeWindow is reference counted and thread-safe.
unsafe impl Send for NativeWindow {}

impl NativeWindow {
    /// # Safety
    /// `env` must be the current thread's `JNIEnv*`, `surface` a live `android.view.Surface`.
    pub unsafe fn from_surface(env: *mut c_void, surface: *mut c_void) -> Option<Self> {
        // SAFETY: guaranteed by caller; returns an acquired reference or null.
        NonNull::new(unsafe { ANativeWindow_fromSurface(env, surface) }).map(Self)
    }

    pub fn ptr(&self) -> *mut ANativeWindow {
        self.0.as_ptr()
    }

    pub fn size(&self) -> (u32, u32) {
        // SAFETY: we hold a reference.
        let (w, h) = unsafe {
            (
                ANativeWindow_getWidth(self.ptr()),
                ANativeWindow_getHeight(self.ptr()),
            )
        };
        (w.max(0) as u32, h.max(0) as u32)
    }
}

impl Drop for NativeWindow {
    fn drop(&mut self) {
        // SAFETY: releases the reference acquired in from_surface.
        unsafe { ANativeWindow_release(self.ptr()) }
    }
}
