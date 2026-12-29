//! Build helper: place `DirectML.dll` next to built artifacts.
//!
//! `ort` (with `download-binaries`) statically links ONNX Runtime but always
//! needs `DirectML.dll` at runtime on Windows. Its own `copy-dylibs` feature
//! assumes an older Cargo output layout, so we copy the DLL ourselves.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn find_profile_dir(out_dir: &Path) -> Option<PathBuf> {
    // OUT_DIR = <target>/<profile>/build/<pkg>/<hash>/out
    for anc in out_dir.ancestors() {
        if anc.file_name().and_then(|n| n.to_str()) == Some("build") {
            return anc.parent().map(|p| p.to_path_buf());
        }
    }
    None
}

fn copy_if_changed(src: &Path, dst: &Path) {
    let Ok(src_meta) = fs::metadata(src) else {
        return;
    };
    if let Ok(dst_meta) = fs::metadata(dst) {
        if dst_meta.len() == src_meta.len() {
            return;
        }
    }
    if let Some(parent) = dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::copy(src, dst);
}

fn main() {
    println!("cargo:rerun-if-changed=../../assets/DirectML.dll");
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| manifest_dir.clone());
    let Some(profile_dir) = env::var("OUT_DIR")
        .ok()
        .map(PathBuf::from)
        .and_then(|o| find_profile_dir(&o))
    else {
        return;
    };

    let dll = workspace_root.join("assets").join("DirectML.dll");
    if !dll.is_file() {
        return;
    }
    for dir in [
        profile_dir.clone(),
        profile_dir.join("deps"),
        profile_dir.join("examples"),
    ] {
        copy_if_changed(&dll, &dir.join("DirectML.dll"));
    }
}
