//! questvr-sys build script (shard VR-C): links the prebuilt questvr dist (default `H:\questvr-work\dist\questvr-0.2.9`,
//! override with `QUESTVR_DIR`). Static `questvr` + `openxr_loader` and the system libs `questvr-config.cmake` /
//! INTEGRATION.md section 3 name (advapi32, opengl32, d3d11, dxgi; ole32/user32/gdi32/shell32 for the C++ parts).
//!
//! When the dist is missing (another PC, CI) or `QUESTVR_SYS_NO_LINK=1`, nothing is linked and the crate builds its
//! pure-Rust fallback only (`questvr_sys::linked()` = false; the FFI items are not compiled). Linking never starts a
//! runtime: OpenXR is only touched by `qvr_create*` / `qvr_query_*`, which this crate never calls on its own.
use std::env;
use std::path::PathBuf;

const DEFAULT_DIR: &str = r"H:\questvr-work\dist\questvr-0.2.9";

fn main() {
    println!("cargo::rustc-check-cfg=cfg(questvr_linked)");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=QUESTVR_DIR");
    println!("cargo::rerun-if-env-changed=QUESTVR_SYS_NO_LINK");

    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if os != "windows" {
        return; // questvr ships Windows libraries only
    }
    if env::var("QUESTVR_SYS_NO_LINK").is_ok_and(|v| !v.is_empty() && v != "0") {
        println!("cargo::warning=questvr-sys: QUESTVR_SYS_NO_LINK set, building the unlinked fallback");
        return;
    }
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("x86") => "x86",
        _ => return,
    };
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let root = env::var_os("QUESTVR_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(DEFAULT_DIR));
    let lib_dir = root.join("lib").join(arch);
    let (qvr, xr) = if msvc { ("questvr.lib", "openxr_loader.lib") } else { ("libquestvr.a", "libopenxr_loader.a") };
    let (qvr_path, xr_path) = (lib_dir.join(qvr), lib_dir.join(xr));
    if !qvr_path.is_file() || !xr_path.is_file() {
        println!("cargo::warning=questvr-sys: no {qvr} / {xr} under {} (set QUESTVR_DIR); building the unlinked fallback", lib_dir.display());
        return;
    }
    println!("cargo::rerun-if-changed={}", qvr_path.display());
    println!("cargo::rerun-if-changed={}", xr_path.display());
    println!("cargo::rerun-if-changed={}", root.join("include").join("questvr").join("questvr.h").display());
    println!("cargo::rustc-link-search=native={}", lib_dir.display());
    println!("cargo::rustc-link-lib=static=questvr");
    println!("cargo::rustc-link-lib=static=openxr_loader");
    for sys in ["advapi32", "opengl32", "d3d11", "dxgi", "ole32", "user32", "gdi32", "shell32"] {
        println!("cargo::rustc-link-lib=dylib={sys}");
    }
    if !msvc {
        println!("cargo::rustc-link-lib=dylib=stdc++"); // mingw: the library is C++ (INTEGRATION.md 3)
    }
    println!("cargo::rustc-cfg=questvr_linked");
    println!("cargo::rustc-env=QUESTVR_SYS_DIR={}", root.display());
}
