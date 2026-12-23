//! Embeds app.manifest (modern control styles, DPI awareness) in every linked binary.
use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("app.manifest");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
    } else {
        // MinGW (only used to cross-check the build from Linux): go through windres.
        let out = PathBuf::from(env::var("OUT_DIR").unwrap());
        let script = out.join("manifest.rc");
        std::fs::write(&script, format!("1 24 \"{}\"\n", manifest.display())).unwrap();
        let object = out.join("manifest.o");
        let status = Command::new("x86_64-w64-mingw32-windres")
            .args(["-O", "coff", "-i"])
            .arg(&script)
            .arg("-o")
            .arg(&object)
            .status()
            .expect("windres");
        assert!(status.success());
        println!("cargo:rustc-link-arg={}", object.display());
    }
}
