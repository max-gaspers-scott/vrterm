//! Compiles `shaders/*.{vert,frag}` (GLSL 450) to SPIR-V in `OUT_DIR` with `glslc`.
//!
//! glslc is looked up in this order: `$GLSLC`, `glslc` on `PATH`, then the Android NDK's
//! copy (`$ANDROID_NDK_HOME`/`$ANDROID_NDK_ROOT`/`$NDK_HOME` `/shader-tools/<host>/glslc`).
//! The build fails with an explanatory message if none is found.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

const SHADERS: &[&str] = &[
    "terminal.vert",
    "terminal.frag",
    "composite.vert",
    "composite.frag",
    "mesh.vert",
    "mesh.frag",
];

fn works(glslc: &Path) -> bool {
    Command::new(glslc)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn find_glslc() -> Option<PathBuf> {
    if let Some(p) = env::var_os("GLSLC") {
        let p = PathBuf::from(p);
        return works(&p).then_some(p);
    }
    let p = PathBuf::from("glslc");
    if works(&p) {
        return Some(p);
    }
    for var in ["ANDROID_NDK_HOME", "ANDROID_NDK_ROOT", "NDK_HOME"] {
        let Some(ndk) = env::var_os(var) else {
            continue;
        };
        let Ok(dirs) = std::fs::read_dir(Path::new(&ndk).join("shader-tools")) else {
            continue;
        };
        for d in dirs.flatten() {
            let p = d.path().join("glslc");
            if works(&p) {
                return Some(p);
            }
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-env-changed=GLSLC");
    let glslc = find_glslc().unwrap_or_else(|| {
        panic!(
            "\n\nvrterm-render: `glslc` (shaderc) was not found.\n\
             It is needed to compile the GLSL shaders in vrterm-render/shaders to SPIR-V.\n\
             Install it (Arch: `pacman -S shaderc`, Debian/Ubuntu: `apt install glslc`), or point\n\
             $GLSLC at a glslc binary (the Android NDK ships one in <ndk>/shader-tools/<host>/glslc).\n\n"
        )
    });
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
    for name in SHADERS {
        let src = dir.join(name);
        println!("cargo:rerun-if-changed={}", src.display());
        let dst = out.join(format!("{name}.spv"));
        let o = Command::new(&glslc)
            .arg("--target-env=vulkan1.1")
            .arg("-O")
            .arg(&src)
            .arg("-o")
            .arg(&dst)
            .output()
            .expect("failed to run glslc");
        if !o.status.success() {
            panic!(
                "glslc failed for {}:\n{}{}",
                src.display(),
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
        }
    }
}
