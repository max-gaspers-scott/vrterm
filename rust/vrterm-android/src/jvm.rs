//! Calls from Rust into Kotlin (`dev.vrterm.NativeBridge` static callbacks).
//!
//! Native threads cannot `FindClass` application classes (system class loader), so the
//! class is looked up once on a Java thread in `nativeInit` and kept as a global ref.
//! Never call these while holding the app lock: Kotlin may call back into native code.

use std::sync::OnceLock;

use jni::objects::{JClass, JValue};
use jni::refs::Global;
use jni::{Env, JavaVM, jni_sig, jni_str};
use vrterm_ssh::HostKeyInfo;

static BRIDGE: OnceLock<Global<JClass<'static>>> = OnceLock::new();

/// Caches the `NativeBridge` class. Must run on a Java thread (inside a native method).
pub fn init(env: &mut Env) {
    if BRIDGE.get().is_some() {
        return;
    }
    let r = env
        .find_class(jni_str!("dev/vrterm/NativeBridge"))
        .and_then(|c| env.new_global_ref(c));
    match r {
        Ok(g) => {
            let _ = BRIDGE.set(g);
        }
        Err(e) => log::error!("caching NativeBridge class: {e}"),
    }
}

fn call<T>(
    what: &str,
    f: impl FnOnce(&mut Env, &Global<JClass<'static>>) -> jni::errors::Result<T>,
) -> Option<T> {
    let vm = match JavaVM::singleton() {
        Ok(vm) => vm,
        Err(e) => {
            log::error!("{what}: no JavaVM: {e}");
            return None;
        }
    };
    let Some(class) = BRIDGE.get() else {
        log::error!("{what}: NativeBridge class not cached");
        return None;
    };
    match vm.attach_current_thread(|env| f(env, class)) {
        Ok(v) => Some(v),
        Err(e) => {
            log::error!("{what}: JNI call failed: {e}");
            None
        }
    }
}

/// Shows the trust-on-first-use dialog and blocks until the user answers (Kotlin applies
/// a timeout). Returns `false` on any error.
pub fn host_key_prompt(info: &HostKeyInfo) -> bool {
    call("hostKeyPrompt", |env, class| {
        let host = env.new_string(&info.host)?;
        let alg = env.new_string(&info.algorithm)?;
        let fp = env.new_string(&info.fingerprint)?;
        env.call_static_method(
            class,
            jni_str!("hostKeyPrompt"),
            jni_sig!("(Ljava/lang/String;ILjava/lang/String;Ljava/lang/String;)Z"),
            &[
                JValue::from(&host),
                JValue::Int(info.port as i32),
                JValue::from(&alg),
                JValue::from(&fp),
            ],
        )?
        .z()
    })
    .unwrap_or(false)
}

fn call_void_string(name: &'static str, method: &'static jni::strings::JNIStr, arg: &str) {
    call(name, |env, class| {
        let s = env.new_string(arg)?;
        env.call_static_method(
            class,
            method,
            jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::from(&s)],
        )?
        .v()
    });
}

/// OSC 52: put `text` on the Android clipboard.
pub fn set_clipboard(text: &str) {
    call_void_string("setClipboard", jni_str!("setClipboard"), text);
}

/// The session is over: finish `VrActivity` and show `message` (if not empty) on the
/// connection screen.
pub fn session_ended(message: &str) {
    call_void_string("sessionEnded", jni_str!("sessionEnded"), message);
}

/// Ask Kotlin to read the clipboard and hand it back via `nativePaste`.
pub fn request_paste() {
    call("requestPaste", |env, class| {
        env.call_static_method(class, jni_str!("requestPaste"), jni_sig!("()V"), &[])?
            .v()
    });
}

/// Persist the cell height chosen with the hotkeys.
pub fn cell_height_changed(h: u32) {
    call("cellHeightChanged", |env, class| {
        env.call_static_method(
            class,
            jni_str!("cellHeightChanged"),
            jni_sig!("(I)V"),
            &[JValue::Int(h as i32)],
        )?
        .v()
    });
}

/// Persist the VR lens configuration (`key=value` text) in SharedPreferences.
pub fn lens_config_changed(kv: &str) {
    call_void_string("lensConfigChanged", jni_str!("lensConfigChanged"), kv);
}
