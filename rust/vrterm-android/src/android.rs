//! JNI entry points (`Java_dev_vrterm_NativeBridge_*`).

use std::path::PathBuf;

use jni::objects::{JByteArray, JClass, JObject, JString};
use jni::sys::{jboolean, jfloat, jint};
use jni::{Env, EnvUnowned};
use vrterm_ssh::ClientKey;

use crate::app::{self, ConnectParams};
use crate::input::{self, RawKey, RawMouse};
use crate::native_window::NativeWindow;
use crate::render::{self, Cmd};

type JniResult<T> = Result<T, jni::errors::Error>;

fn jstring(env: &Env, s: &JString) -> JniResult<String> {
    if s.is_null() {
        return Ok(String::new());
    }
    s.try_to_string(env)
}

/// `NativeBridge.nativeInit()`: set up logging, cache the bridge class for callbacks and
/// start the render thread. Idempotent (activities may be recreated).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeInit<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Debug)
            .with_tag("vrterm"),
    );
    env.with_env(|env| -> JniResult<()> {
        crate::jvm::init(env);
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
    render::start();
}

/// `NativeBridge.nativeSurfaceCreated(surface)`
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeSurfaceCreated<'caller>(
    env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    surface: JObject<'caller>,
) {
    // SAFETY: env and surface come straight from the JVM for this call.
    match unsafe { NativeWindow::from_surface(env.as_raw().cast(), surface.as_raw().cast()) } {
        Some(w) => render::send(Cmd::SurfaceChanged(w)),
        None => log::error!("ANativeWindow_fromSurface returned null"),
    }
}

/// `NativeBridge.nativeSurfaceChanged(surface, format, width, height)`
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeSurfaceChanged<'caller>(
    env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    surface: JObject<'caller>,
    format: jint,
    width: jint,
    height: jint,
) {
    log::info!("surfaceChanged format={format} {width}x{height}");
    // SAFETY: as above.
    match unsafe { NativeWindow::from_surface(env.as_raw().cast(), surface.as_raw().cast()) } {
        Some(w) => render::send(Cmd::SurfaceChanged(w)),
        None => log::error!("ANativeWindow_fromSurface returned null"),
    }
}

/// `NativeBridge.nativeSurfaceDestroyed()`: blocks until the render thread has
/// dropped its swapchain and released the window (Android requires that the
/// surface is no longer used once `surfaceDestroyed` returns).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeSurfaceDestroyed<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    render::surface_destroyed_blocking();
}

/// `NativeBridge.nativeResume()`
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeResume<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    render::send(Cmd::Resume);
}

/// `NativeBridge.nativePause()`
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativePause<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    render::send(Cmd::Pause);
}

/// `NativeBridge.nativeSetDisplayRefreshRate(requestedHz, currentHz)`:
/// the mode Kotlin asked for and the rate the display currently runs at.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeSetDisplayRefreshRate<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    requested_hz: jfloat,
    current_hz: jfloat,
) {
    log::info!("display refresh: requested {requested_hz:.2} Hz, current {current_hz:.2} Hz");
    render::send(Cmd::RefreshRate {
        requested_hz,
        current_hz,
    });
}

/// `NativeBridge.nativeKeyEvent(action, keyCode, scanCode, metaState, unicodeChar, repeatCount)`
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeKeyEvent<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    action: jint,
    key_code: jint,
    scan_code: jint,
    meta_state: jint,
    unicode_char: jint,
    repeat_count: jint,
) {
    input::on_key(RawKey {
        action,
        key_code,
        scan_code,
        meta_state,
        unicode_char,
        repeat_count,
    });
}

/// `NativeBridge.nativeMouseEvent(kind, action, buttonState, x, y, vscroll, hscroll)`
///
/// `kind` 0 = captured pointer (x/y are relative deltas), 1 = uncaptured
/// generic motion (x/y are absolute view coordinates).
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeMouseEvent<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    kind: jint,
    action: jint,
    button_state: jint,
    x: jfloat,
    y: jfloat,
    vscroll: jfloat,
    hscroll: jfloat,
) {
    input::on_mouse(RawMouse {
        kind,
        action,
        button_state,
        x,
        y,
        vscroll,
        hscroll,
    });
}

/// `NativeBridge.nativeGenerateKey(comment): ByteArray?` — a new ed25519 key as
/// unencrypted OpenSSH private-key bytes (Kotlin encrypts them before storing).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeGenerateKey<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    comment: JString<'caller>,
) -> JByteArray<'caller> {
    env.with_env(|env| -> JniResult<JByteArray> {
        let comment = jstring(env, &comment)?;
        let key = match ClientKey::generate_ed25519(&comment) {
            Ok(k) => k,
            Err(e) => {
                log::error!("key generation failed: {e}");
                return Ok(JByteArray::default());
            }
        };
        log::info!("generated {} key {}", key.algorithm(), key.fingerprint());
        match key.to_openssh_bytes() {
            Ok(bytes) => env.byte_array_from_slice(&bytes),
            Err(e) => {
                log::error!("key serialization failed: {e}");
                Ok(JByteArray::default())
            }
        }
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

/// `NativeBridge.nativeKeyInfo(privateKey): String` — `"<authorized_keys line>\n<SHA256
/// fingerprint>"`, or `""` if the key cannot be parsed.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeKeyInfo<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    private_key: JByteArray<'caller>,
) -> JString<'caller> {
    env.with_env(|env| -> JniResult<JString> {
        let bytes = zeroize_vec(env.convert_byte_array(&private_key)?);
        let info = match ClientKey::from_openssh_bytes(&bytes) {
            Ok(k) => format!("{}\n{}", k.authorized_keys_line(), k.fingerprint()),
            Err(e) => {
                log::error!("nativeKeyInfo: {e}");
                String::new()
            }
        };
        env.new_string(info)
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

/// Wraps key bytes so they are wiped when dropped.
fn zeroize_vec(v: Vec<u8>) -> ZeroOnDrop {
    ZeroOnDrop(v)
}

struct ZeroOnDrop(Vec<u8>);

impl std::ops::Deref for ZeroOnDrop {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for ZeroOnDrop {
    fn drop(&mut self) {
        for b in self.0.iter_mut() {
            // SAFETY: valid, aligned, exclusive pointer into our own buffer.
            unsafe { std::ptr::write_volatile(b, 0) };
        }
    }
}

/// `NativeBridge.nativeConnect(host, port, user, startupCommand, privateKey,
/// knownHostsPath, osc52, cellHeight): String` — starts the session (asynchronously).
/// Returns `""` on success or an error message (e.g. unreadable key).
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeConnect<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    host: JString<'caller>,
    port: jint,
    user: JString<'caller>,
    startup_command: JString<'caller>,
    private_key: JByteArray<'caller>,
    known_hosts_path: JString<'caller>,
    osc52: jboolean,
    cell_height: jint,
) -> JString<'caller> {
    env.with_env(|env| -> JniResult<JString> {
        let host = jstring(env, &host)?;
        let user = jstring(env, &user)?;
        let cmd = jstring(env, &startup_command)?;
        let known_hosts_path = PathBuf::from(jstring(env, &known_hosts_path)?);
        let bytes = zeroize_vec(env.convert_byte_array(&private_key)?);
        let error = match ClientKey::from_openssh_bytes(&bytes) {
            Err(e) => format!("Cannot load the private key: {e}"),
            Ok(_) if host.trim().is_empty() || user.trim().is_empty() => {
                "Host and user are required".to_string()
            }
            Ok(_) if !(1..=65535).contains(&port) => format!("Invalid port {port}"),
            Ok(key) => {
                if cell_height > 0 {
                    render::send(Cmd::SetCellHeight(cell_height as u32));
                }
                let cmd = cmd.trim();
                app::lock().connect(ConnectParams {
                    host: host.trim().to_string(),
                    port: port as u16,
                    user: user.trim().to_string(),
                    startup_command: (!cmd.is_empty()).then(|| cmd.to_string()),
                    key,
                    known_hosts_path,
                    osc52,
                });
                render::wake();
                String::new()
            }
        };
        env.new_string(error)
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

/// `NativeBridge.nativeDisconnect()` — `VrActivity` is finishing.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeDisconnect<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    log::info!("disconnect (activity finishing)");
    app::lock().disconnect();
}

/// `NativeBridge.nativePaste(text)` — clipboard contents for hotkey V.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativePaste<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    text: JString<'caller>,
) {
    env.with_env(|env| -> JniResult<()> {
        let text = jstring(env, &text)?;
        input::paste(&text);
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

/// `NativeBridge.nativeSetDisplayInfo(xdpi, ydpi)`: physical pixel density of the display
/// (DisplayMetrics), for the lens model's screen size.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeSetDisplayInfo<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    xdpi: jfloat,
    ydpi: jfloat,
) {
    log::info!("display dpi {xdpi:.1} x {ydpi:.1}");
    let mut app = app::lock();
    app.vr.dpi = (xdpi, ydpi);
    app.vr.generation += 1;
    drop(app);
    render::wake();
}

/// `NativeBridge.nativeSetLensConfig(kv)`: saved VR calibration (`key=value` lines; empty
/// = defaults).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeSetLensConfig<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    kv: JString<'caller>,
) {
    env.with_env(|env| -> JniResult<()> {
        let kv = jstring(env, &kv)?;
        let cfg = vrterm_lens::LensConfig::from_kv(&kv);
        log::info!("lens config: preset {}", cfg.preset);
        let mut app = app::lock();
        if app.vr.calib.is_none() {
            app.vr.lens = cfg;
            app.vr.generation += 1;
        }
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
    render::wake();
}

/// `NativeBridge.nativeSetVrMode(vr)`: VR (lens composite) or flat.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeSetVrMode<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    vr: jboolean,
) {
    let mut app = app::lock();
    if app.vr.enabled != vr {
        app.vr.enabled = vr;
        app.vr.generation += 1;
    }
    drop(app);
    render::wake();
}

/// `NativeBridge.nativeStartCalibration()`: calibration screen opened from the connection
/// screen (no SSH session; leaving it closes the activity).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeStartCalibration<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    {
        let mut app = app::lock();
        app.disconnect();
        app.start_calibration(true);
    }
    render::wake();
}

/// `NativeBridge.nativeSetStats(on)`: stats mode (continuous rendering + GPU timing log),
/// like hotkey G (debug intent extra).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_vrterm_NativeBridge_nativeSetStats<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    on: jboolean,
) {
    render::send(Cmd::SetStats(on));
}
