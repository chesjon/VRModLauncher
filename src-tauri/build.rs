use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=icons/icon.png");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=../xr-perf-layer/Cargo.toml");
    println!("cargo:rerun-if-changed=../xr-perf-layer/src/lib.rs");
    println!("cargo:rerun-if-changed=../xr-perf-layer/src/ipc.rs");
    println!("cargo:rerun-if-changed=../xr-perf-layer/src/metrics.rs");
    println!("cargo:rerun-if-changed=../xr-perf-layer/src/hud_render.rs");
    println!("cargo:rerun-if-changed=../xr-perf-layer/src/hw_sensors.rs");
    println!("cargo:rerun-if-changed=../xr-perf-layer/src/d3d_upload.rs");
    println!("cargo:rerun-if-changed=../xr-perf-layer/src/desktop_mirror.rs");
    println!("cargo:rerun-if-changed=../xr-perf-layer/src/gpu_timer.rs");
    println!("cargo:rerun-if-changed=../xr-perf-layer/src/gpu_busy.rs");

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let layer_manifest = manifest_dir.join("..").join("xr-perf-layer").join("Cargo.toml");
    let layer_dll = manifest_dir
        .join("..")
        .join("xr-perf-layer")
        .join("target")
        .join("release")
        .join("vr_launcher_perf_layer.dll");

    // Ensure the OpenXR performance monitor layer DLL is built before embedding.
    // Because xr-perf-layer has its own separate target/ directory, invoking cargo here
    // cannot deadlock with src-tauri's cargo lock.
    let status = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string()))
        .args(["build", "--release", "--manifest-path"])
        .arg(&layer_manifest)
        .status()
        .expect("Failed to invoke cargo to build xr-perf-layer");
    assert!(
        status.success(),
        "Building xr-perf-layer failed with status: {status}"
    );
    assert!(
        layer_dll.exists(),
        "Expected xr-perf-layer DLL at {}",
        layer_dll.display()
    );

    println!(
        "cargo:rustc-env=XR_PERF_LAYER_DLL_PATH={}",
        layer_dll.canonicalize().unwrap_or(layer_dll).display()
    );

    tauri_build::build()
}
