//! `libvrterm.so`: JNI glue between the Kotlin shell (`dev.vrterm.NativeBridge`) and the
//! Rust side: render thread (`vrterm-render`), terminal (`vrterm-core`) and SSH session
//! (`vrterm-ssh`).
//!
//! All entry points are static methods of the Kotlin `object NativeBridge`
//! (`@JvmStatic external fun ...`). They do little work on the calling (UI) thread:
//! input is encoded and queued for the SSH runtime, lifecycle changes are handed to the
//! render thread.
//!
//! [`keymap`] (Android key codes → terminal keys) is platform-independent and unit-tested
//! on the host; everything else is Android-only, so `cargo check/test --workspace` on the
//! host keeps working.

pub mod keymap;

#[cfg(target_os = "android")]
mod android;

#[cfg(target_os = "android")]
mod app;
#[cfg(target_os = "android")]
mod input;
#[cfg(target_os = "android")]
mod jvm;
#[cfg(target_os = "android")]
mod native_window;
#[cfg(target_os = "android")]
mod render;
