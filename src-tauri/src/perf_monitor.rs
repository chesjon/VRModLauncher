//! Manages the embedded OpenXR Performance Monitor API Layer:
//! - Extracts `vr_launcher_perf_layer.dll` + JSON manifest to `%LOCALAPPDATA%\VRLauncher\openxr-layer\`
//! - Registers / enables / disables the implicit OpenXR API layer in `HKCU\SOFTWARE\Khronos\OpenXR\1\ApiLayers\Implicit`
//! - Keeps a live shared-memory handle (`Local\VRLauncherPerfHud`) for instant in-game toggle/config updates
//!   and reads live FPS/frametime telemetry back for the launcher UI.

use crate::catalog::{app_data_dir, PerfMonitorSettings};
use serde::Serialize;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

const EMBEDDED_LAYER_DLL: &[u8] = include_bytes!(env!("XR_PERF_LAYER_DLL_PATH"));

const LAYER_NAME: &str = "XR_APILAYER_VR_LAUNCHER_perf_monitor";
const LAYER_DLL_FILENAME: &str = "vr_launcher_perf_layer.dll";
const LAYER_MANIFEST_FILENAME: &str = "XR_APILAYER_VR_LAUNCHER_perf_monitor.json";
const OPENXR_IMPLICIT_REG_SUBKEY: &str = r"SOFTWARE\Khronos\OpenXR\1\ApiLayers\Implicit";

const SHM_NAME: &str = "Local\\VRLauncherPerfHud";
const SHM_MAGIC: u32 = 0x5652_504D; // "VRPM"
const SHM_VERSION: u32 = 6;
const SENSOR_UNAVAILABLE: u32 = u32::MAX;

const CTRL_FLAG_LEFT_DETECTED: u32 = 1 << 0;
const CTRL_FLAG_LEFT_TRACKED: u32 = 1 << 1;
const CTRL_FLAG_RIGHT_DETECTED: u32 = 1 << 2;
const CTRL_FLAG_RIGHT_TRACKED: u32 = 1 << 3;

const EDIT_FLAG_GRAB_READY: u32 = 1 << 0;
const EDIT_FLAG_GRABBING: u32 = 1 << 1;

#[repr(C)]
struct PerfHudSharedMem {
    magic: u32,
    version: u32,

    // Launcher -> Layer configuration
    enabled: AtomicU32,
    anchor: AtomicU32,
    position: AtomicU32,
    head_offset_x_mm: AtomicI32,
    head_offset_y_mm: AtomicI32,
    display_mode: AtomicU32,
    scale_pct: AtomicU32,
    opacity_pct: AtomicU32,
    show_in_recordings: AtomicU32,
    recording_corner: AtomicU32,
    ctrl_offset_x_mm: AtomicI32,
    ctrl_offset_y_mm: AtomicI32,
    ctrl_offset_z_mm: AtomicI32,
    ctrl_rot_pitch_deg: AtomicI32,
    ctrl_rot_yaw_deg: AtomicI32,
    ctrl_rot_roll_deg: AtomicI32,
    ctrl_face_head: AtomicU32,
    edit_mode: AtomicU32,
    config_seq: AtomicU32,

    // Layer -> Launcher live telemetry
    active: AtomicU32,
    pid: AtomicU32,
    graphics_api: AtomicU32,
    controller_flags: AtomicU32,
    edit_state_flags: AtomicU32,
    edit_pose_seq: AtomicU32,
    edit_offset_x_mm: AtomicI32,
    edit_offset_y_mm: AtomicI32,
    edit_offset_z_mm: AtomicI32,
    edit_rot_pitch_deg: AtomicI32,
    edit_rot_yaw_deg: AtomicI32,
    edit_rot_roll_deg: AtomicI32,
    fps_x10: AtomicU32,
    fps_avg_x10: AtomicU32,
    fps_p95_x10: AtomicU32,
    fps_p99_x10: AtomicU32,
    fps_p999_x10: AtomicU32,
    frame_ms_x100: AtomicU32,
    gpu_ms_x100: AtomicU32,
    cpu_ms_x100: AtomicU32,
    cpu_render_ms_x100: AtomicU32,
    wait_ms_x100: AtomicU32,
    display_hz_x10: AtomicU32,
    headroom_pct: AtomicU32,
    dropped_frames: AtomicU32,
    total_frames: AtomicU32,
    gpu_temp_c: AtomicU32,
    gpu_load_pct: AtomicU32,
    vram_pct: AtomicU32,
    vram_used_mb: AtomicU32,
    vram_total_mb: AtomicU32,
    cpu_load_pct: AtomicU32,
    max_core_load_pct: AtomicU32,
    heartbeat: AtomicU32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PerfTelemetry {
    pub active: bool,
    pub pid: u32,
    pub graphics_api: String,
    pub fps: f32,
    pub fps_avg: f32,
    pub fps_p95: f32,
    pub fps_p99: f32,
    pub fps_p999: f32,
    pub frame_ms: f32,
    pub gpu_ms: f32,
    pub cpu_ms: f32,
    pub cpu_render_ms: f32,
    pub wait_ms: f32,
    pub display_hz: f32,
    pub headroom_pct: u32,
    pub dropped_frames: u32,
    pub total_frames: u32,
    pub gpu_temp_c: Option<u32>,
    pub gpu_load_pct: Option<u32>,
    pub vram_pct: Option<u32>,
    pub vram_used_mb: u32,
    pub vram_total_mb: u32,
    pub cpu_load_pct: u32,
    pub max_core_load_pct: u32,
    pub left_controller_detected: bool,
    pub left_controller_tracked: bool,
    pub right_controller_detected: bool,
    pub right_controller_tracked: bool,
    pub edit_mode_active: bool,
    pub edit_grab_ready: bool,
    pub edit_grabbing: bool,
}

impl Default for PerfTelemetry {
    fn default() -> Self {
        Self {
            active: false,
            pid: 0,
            graphics_api: "OpenXR".to_string(),
            fps: 0.0,
            fps_avg: 0.0,
            fps_p95: 0.0,
            fps_p99: 0.0,
            fps_p999: 0.0,
            frame_ms: 0.0,
            gpu_ms: 0.0,
            cpu_ms: 0.0,
            cpu_render_ms: 0.0,
            wait_ms: 0.0,
            display_hz: 0.0,
            headroom_pct: 0,
            dropped_frames: 0,
            total_frames: 0,
            gpu_temp_c: None,
            gpu_load_pct: None,
            vram_pct: None,
            vram_used_mb: 0,
            vram_total_mb: 0,
            cpu_load_pct: 0,
            max_core_load_pct: 0,
            left_controller_detected: false,
            left_controller_tracked: false,
            right_controller_detected: false,
            right_controller_tracked: false,
            edit_mode_active: false,
            edit_grab_ready: false,
            edit_grabbing: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PerfMonitorStatus {
    pub installed: bool,
    pub registered: bool,
    pub layer_enabled_in_registry: bool,
    pub manifest_path: String,
    pub settings: PerfMonitorSettings,
    pub telemetry: PerfTelemetry,
}

fn anchor_str_to_u32(anchor: &str) -> u32 {
    match anchor {
        "left-controller" => 1,
        "right-controller" => 2,
        _ => 0,
    }
}

fn position_str_to_u32(pos: &str) -> u32 {
    match pos {
        "top-left" => 0,
        "top-center" => 1,
        "top-right" => 2,
        "bottom-left" => 3,
        "bottom-center" => 4,
        "bottom-right" => 5,
        _ => 0,
    }
}

fn display_mode_str_to_u32(mode: &str, legacy_compact: bool) -> u32 {
    match mode {
        "compact" => 1,
        "fps-only" => 2,
        "full" => 0,
        _ => if legacy_compact { 1 } else { 0 },
    }
}

fn recording_corner_str_to_u32(corner: &str) -> u32 {
    match corner {
        "top-right" => 1,
        "bottom-left" => 2,
        "bottom-right" => 3,
        _ => 0,
    }
}

fn layer_dir() -> Result<PathBuf, String> {
    let dir = app_data_dir()?.join("openxr-layer");
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create openxr-layer dir: {e}"))?;
    Ok(dir)
}

pub fn manifest_file_path() -> Result<PathBuf, String> {
    Ok(layer_dir()?.join(LAYER_MANIFEST_FILENAME))
}

/// Ensures the embedded DLL and OpenXR JSON manifest exist on disk in `%LOCALAPPDATA%\VRLauncher\openxr-layer\`.
/// Skips overwriting the DLL if identical (or if locked by a currently running VR game).
pub fn ensure_layer_files_deployed() -> Result<PathBuf, String> {
    let dir = layer_dir()?;
    let dll_path = dir.join(LAYER_DLL_FILENAME);
    let manifest_path = dir.join(LAYER_MANIFEST_FILENAME);

    let needs_dll_write = match fs::read(&dll_path) {
        Ok(existing) => existing != EMBEDDED_LAYER_DLL,
        Err(_) => true,
    };
    if needs_dll_write {
        if let Err(e) = fs::write(&dll_path, EMBEDDED_LAYER_DLL) {
            // If the DLL is already present and locked by an active VR game, keep using it
            if !dll_path.exists() {
                return Err(format!("Failed to extract OpenXR performance layer DLL: {e}"));
            }
        }
    }

    let manifest_json = format!(
        r#"{{
  "file_format_version": "1.0.0",
  "api_layer": {{
    "name": "{LAYER_NAME}",
    "library_path": ".\\{LAYER_DLL_FILENAME}",
    "api_version": "1.0",
    "implementation_version": "1",
    "description": "VR Launcher OpenXR Performance Monitor HUD",
    "disable_environment": "DISABLE_VR_LAUNCHER_PERF_HUD"
  }}
}}
"#
    );

    let needs_manifest_write = match fs::read_to_string(&manifest_path) {
        Ok(existing) => existing != manifest_json,
        Err(_) => true,
    };
    if needs_manifest_write {
        fs::write(&manifest_path, manifest_json)
            .map_err(|e| format!("Failed to write OpenXR layer manifest: {e}"))?;
    }

    Ok(manifest_path)
}

#[cfg(windows)]
mod win {
    use super::*;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
        MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE,
    };

    struct ShmGuard {
        handle: HANDLE,
        view: MEMORY_MAPPED_VIEW_ADDRESS,
    }

    unsafe impl Send for ShmGuard {}
    unsafe impl Sync for ShmGuard {}

    impl ShmGuard {
        fn open_or_create() -> Option<Self> {
            let wide: Vec<u16> = SHM_NAME.encode_utf16().chain(std::iter::once(0)).collect();
            let size = std::mem::size_of::<PerfHudSharedMem>() as u32;
            unsafe {
                let handle = CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    None,
                    PAGE_READWRITE,
                    0,
                    size,
                    PCWSTR(wide.as_ptr()),
                )
                .ok()?;

                let view = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, size as usize);
                if view.Value.is_null() {
                    let _ = CloseHandle(handle);
                    return None;
                }

                let ptr = view.Value as *mut PerfHudSharedMem;
                if (*ptr).magic != SHM_MAGIC || (*ptr).version != SHM_VERSION {
                    (*ptr).magic = SHM_MAGIC;
                    (*ptr).version = SHM_VERSION;
                    (*ptr).enabled.store(0, Ordering::Relaxed);
                    (*ptr).anchor.store(0, Ordering::Relaxed);
                    (*ptr).position.store(0, Ordering::Relaxed);
                    (*ptr).head_offset_x_mm.store(-280, Ordering::Relaxed);
                    (*ptr).head_offset_y_mm.store(220, Ordering::Relaxed);
                    (*ptr).display_mode.store(0, Ordering::Relaxed);
                    (*ptr).scale_pct.store(100, Ordering::Relaxed);
                    (*ptr).opacity_pct.store(85, Ordering::Relaxed);
                    (*ptr).show_in_recordings.store(0, Ordering::Relaxed);
                    (*ptr).recording_corner.store(0, Ordering::Relaxed);
                    (*ptr).ctrl_offset_x_mm.store(0, Ordering::Relaxed);
                    (*ptr).ctrl_offset_y_mm.store(70, Ordering::Relaxed);
                    (*ptr).ctrl_offset_z_mm.store(40, Ordering::Relaxed);
                    (*ptr).ctrl_rot_pitch_deg.store(-30, Ordering::Relaxed);
                    (*ptr).ctrl_rot_yaw_deg.store(0, Ordering::Relaxed);
                    (*ptr).ctrl_rot_roll_deg.store(0, Ordering::Relaxed);
                    (*ptr).ctrl_face_head.store(0, Ordering::Relaxed);
                    (*ptr).edit_mode.store(0, Ordering::Relaxed);
                    (*ptr).config_seq.store(1, Ordering::Relaxed);
                    (*ptr).controller_flags.store(0, Ordering::Relaxed);
                    (*ptr).edit_state_flags.store(0, Ordering::Relaxed);
                    (*ptr).edit_pose_seq.store(0, Ordering::Relaxed);
                    (*ptr).edit_offset_x_mm.store(0, Ordering::Relaxed);
                    (*ptr).edit_offset_y_mm.store(70, Ordering::Relaxed);
                    (*ptr).edit_offset_z_mm.store(40, Ordering::Relaxed);
                    (*ptr).edit_rot_pitch_deg.store(-30, Ordering::Relaxed);
                    (*ptr).edit_rot_yaw_deg.store(0, Ordering::Relaxed);
                    (*ptr).edit_rot_roll_deg.store(0, Ordering::Relaxed);
                    (*ptr).gpu_temp_c.store(SENSOR_UNAVAILABLE, Ordering::Relaxed);
                    (*ptr)
                        .gpu_load_pct
                        .store(SENSOR_UNAVAILABLE, Ordering::Relaxed);
                    (*ptr).vram_pct.store(SENSOR_UNAVAILABLE, Ordering::Relaxed);
                }

                Some(Self { handle, view })
            }
        }

        fn inner(&self) -> &PerfHudSharedMem {
            unsafe { &*(self.view.Value as *const PerfHudSharedMem) }
        }
    }

    impl Drop for ShmGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.view.Value.is_null() {
                    let _ = UnmapViewOfFile(self.view);
                }
                if !self.handle.is_invalid() {
                    let _ = CloseHandle(self.handle);
                }
            }
        }
    }

    static SHM: OnceLock<Mutex<Option<ShmGuard>>> = OnceLock::new();
    static LAST_SYNCED_EDIT_SEQ: AtomicU32 = AtomicU32::new(0);

    fn with_shm<R>(f: impl FnOnce(&PerfHudSharedMem) -> R) -> Option<R> {
        let mutex = SHM.get_or_init(|| Mutex::new(ShmGuard::open_or_create()));
        let mut guard = mutex.lock().ok()?;
        if guard.is_none() {
            *guard = ShmGuard::open_or_create();
        }
        guard.as_ref().map(|s| f(s.inner()))
    }

    pub fn set_edit_mode_in_shm(enabled: bool) {
        let _ = with_shm(|s| {
            s.edit_mode
                .store(if enabled { 1 } else { 0 }, Ordering::Release);
        });
    }

    /// Reads any new 6DOF pose produced by in-headset VR Edit Mode and updates `cfg`
    /// (plus mirrors into SHM config fields without bumping `config_seq`).
    /// Returns `true` if `cfg` was updated and should be persisted to `settings.json`.
    pub fn sync_edited_pose_from_shm(cfg: &mut PerfMonitorSettings) -> bool {
        with_shm(|s| {
            let seq = s.edit_pose_seq.load(Ordering::Acquire);
            if seq == 0 {
                return false;
            }
            let prev = LAST_SYNCED_EDIT_SEQ.load(Ordering::Relaxed);
            if seq == prev {
                return false;
            }
            let ox = s.edit_offset_x_mm.load(Ordering::Relaxed).clamp(-300, 300);
            let oy = s.edit_offset_y_mm.load(Ordering::Relaxed).clamp(-300, 300);
            let oz = s.edit_offset_z_mm.load(Ordering::Relaxed).clamp(-300, 300);
            let pitch = s.edit_rot_pitch_deg.load(Ordering::Relaxed).clamp(-180, 180);
            let yaw = s.edit_rot_yaw_deg.load(Ordering::Relaxed).clamp(-180, 180);
            let roll = s.edit_rot_roll_deg.load(Ordering::Relaxed).clamp(-180, 180);

            cfg.ctrl_offset_x_mm = ox;
            cfg.ctrl_offset_y_mm = oy;
            cfg.ctrl_offset_z_mm = oz;
            cfg.ctrl_rot_pitch_deg = pitch;
            cfg.ctrl_rot_yaw_deg = yaw;
            cfg.ctrl_rot_roll_deg = roll;

            // Mirror back into config fields WITHOUT bumping config_seq to avoid feedback jitter
            s.ctrl_offset_x_mm.store(ox, Ordering::Relaxed);
            s.ctrl_offset_y_mm.store(oy, Ordering::Relaxed);
            s.ctrl_offset_z_mm.store(oz, Ordering::Relaxed);
            s.ctrl_rot_pitch_deg.store(pitch, Ordering::Relaxed);
            s.ctrl_rot_yaw_deg.store(yaw, Ordering::Relaxed);
            s.ctrl_rot_roll_deg.store(roll, Ordering::Relaxed);

            LAST_SYNCED_EDIT_SEQ.store(seq, Ordering::Relaxed);
            true
        })
        .unwrap_or(false)
    }

    pub fn push_config_to_shm(cfg: &PerfMonitorSettings) {
        let _ = with_shm(|s| {
            s.enabled
                .store(if cfg.enabled { 1 } else { 0 }, Ordering::Relaxed);
            let anchor_u32 = anchor_str_to_u32(&cfg.anchor);
            s.anchor.store(anchor_u32, Ordering::Relaxed);
            if !cfg.enabled || anchor_u32 == 0 {
                s.edit_mode.store(0, Ordering::Relaxed);
            }
            s.position
                .store(position_str_to_u32(&cfg.position), Ordering::Relaxed);
            s.head_offset_x_mm
                .store(cfg.head_offset_x_mm.clamp(-800, 800), Ordering::Relaxed);
            s.head_offset_y_mm
                .store(cfg.head_offset_y_mm.clamp(-550, 550), Ordering::Relaxed);
            s.display_mode.store(
                display_mode_str_to_u32(&cfg.display_mode, cfg.compact_mode),
                Ordering::Relaxed,
            );
            s.scale_pct
                .store(cfg.scale_pct.clamp(50, 200), Ordering::Relaxed);
            s.opacity_pct
                .store(cfg.opacity_pct.clamp(20, 100), Ordering::Relaxed);
            s.show_in_recordings.store(
                if cfg.show_in_recordings { 1 } else { 0 },
                Ordering::Relaxed,
            );
            s.recording_corner.store(
                recording_corner_str_to_u32(&cfg.recording_corner),
                Ordering::Relaxed,
            );
            s.ctrl_offset_x_mm
                .store(cfg.ctrl_offset_x_mm.clamp(-300, 300), Ordering::Relaxed);
            s.ctrl_offset_y_mm
                .store(cfg.ctrl_offset_y_mm.clamp(-300, 300), Ordering::Relaxed);
            s.ctrl_offset_z_mm
                .store(cfg.ctrl_offset_z_mm.clamp(-300, 300), Ordering::Relaxed);
            s.ctrl_rot_pitch_deg
                .store(cfg.ctrl_rot_pitch_deg.clamp(-180, 180), Ordering::Relaxed);
            s.ctrl_rot_yaw_deg
                .store(cfg.ctrl_rot_yaw_deg.clamp(-180, 180), Ordering::Relaxed);
            s.ctrl_rot_roll_deg
                .store(cfg.ctrl_rot_roll_deg.clamp(-180, 180), Ordering::Relaxed);
            s.ctrl_face_head
                .store(if cfg.ctrl_face_head { 1 } else { 0 }, Ordering::Relaxed);
            s.config_seq.fetch_add(1, Ordering::Release);
        });
    }

    pub fn read_telemetry_from_shm() -> PerfTelemetry {
        with_shm(|s| {
            let active = s.active.load(Ordering::Acquire) != 0;
            let pid = s.pid.load(Ordering::Relaxed);
            let api = match s.graphics_api.load(Ordering::Relaxed) {
                1 => "DX11",
                2 => "DX12",
                _ => "OpenXR",
            }
            .to_string();

            let opt_sensor = |raw: u32| -> Option<u32> {
                if raw == SENSOR_UNAVAILABLE {
                    None
                } else {
                    Some(raw)
                }
            };

            let ctrl_flags = s.controller_flags.load(Ordering::Relaxed);
            let edit_flags = s.edit_state_flags.load(Ordering::Relaxed);
            let edit_mode_active = s.edit_mode.load(Ordering::Relaxed) != 0;

            PerfTelemetry {
                active,
                pid,
                graphics_api: api,
                fps: s.fps_x10.load(Ordering::Relaxed) as f32 / 10.0,
                fps_avg: s.fps_avg_x10.load(Ordering::Relaxed) as f32 / 10.0,
                fps_p95: s.fps_p95_x10.load(Ordering::Relaxed) as f32 / 10.0,
                fps_p99: s.fps_p99_x10.load(Ordering::Relaxed) as f32 / 10.0,
                fps_p999: s.fps_p999_x10.load(Ordering::Relaxed) as f32 / 10.0,
                frame_ms: s.frame_ms_x100.load(Ordering::Relaxed) as f32 / 100.0,
                gpu_ms: s.gpu_ms_x100.load(Ordering::Relaxed) as f32 / 100.0,
                cpu_ms: s.cpu_ms_x100.load(Ordering::Relaxed) as f32 / 100.0,
                cpu_render_ms: s.cpu_render_ms_x100.load(Ordering::Relaxed) as f32 / 100.0,
                wait_ms: s.wait_ms_x100.load(Ordering::Relaxed) as f32 / 100.0,
                display_hz: s.display_hz_x10.load(Ordering::Relaxed) as f32 / 10.0,
                headroom_pct: s.headroom_pct.load(Ordering::Relaxed),
                dropped_frames: s.dropped_frames.load(Ordering::Relaxed),
                total_frames: s.total_frames.load(Ordering::Relaxed),
                gpu_temp_c: opt_sensor(s.gpu_temp_c.load(Ordering::Relaxed)),
                gpu_load_pct: opt_sensor(s.gpu_load_pct.load(Ordering::Relaxed)),
                vram_pct: opt_sensor(s.vram_pct.load(Ordering::Relaxed)),
                vram_used_mb: s.vram_used_mb.load(Ordering::Relaxed),
                vram_total_mb: s.vram_total_mb.load(Ordering::Relaxed),
                cpu_load_pct: s.cpu_load_pct.load(Ordering::Relaxed),
                max_core_load_pct: s.max_core_load_pct.load(Ordering::Relaxed),
                left_controller_detected: (ctrl_flags & CTRL_FLAG_LEFT_DETECTED) != 0,
                left_controller_tracked: (ctrl_flags & CTRL_FLAG_LEFT_TRACKED) != 0,
                right_controller_detected: (ctrl_flags & CTRL_FLAG_RIGHT_DETECTED) != 0,
                right_controller_tracked: (ctrl_flags & CTRL_FLAG_RIGHT_TRACKED) != 0,
                edit_mode_active,
                edit_grab_ready: (edit_flags & EDIT_FLAG_GRAB_READY) != 0,
                edit_grabbing: (edit_flags & EDIT_FLAG_GRABBING) != 0,
            }
        })
        .unwrap_or_default()
    }

    /// Writes `manifest_path` = `DWORD(0)` (enabled) or `DWORD(1)` (disabled) under
    /// `HKCU\SOFTWARE\Khronos\OpenXR\1\ApiLayers\Implicit`.
    pub fn set_registry_layer_enabled(manifest_path: &PathBuf, enabled: bool) -> Result<(), String> {
        let subkey_w: Vec<u16> = OPENXR_IMPLICIT_REG_SUBKEY
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let val_name_w: Vec<u16> = manifest_path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let dword_val: u32 = if enabled { 0 } else { 1 };
        let bytes = dword_val.to_le_bytes();

        unsafe {
            let mut hkey = HKEY::default();
            let err = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                0,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hkey,
                None,
            );
            if err.is_err() {
                return Err(format!("Failed to open/create OpenXR registry key: {err:?}"));
            }

            let set_err = RegSetValueExW(
                hkey,
                PCWSTR(val_name_w.as_ptr()),
                0,
                REG_DWORD,
                Some(&bytes),
            );
            let _ = RegCloseKey(hkey);

            if set_err.is_err() {
                return Err(format!("Failed to register OpenXR layer in HKCU: {set_err:?}"));
            }
        }
        Ok(())
    }

    /// Returns `(registered, enabled_in_registry)` for `manifest_path`.
    pub fn query_registry_layer_status(manifest_path: &PathBuf) -> (bool, bool) {
        let subkey_w: Vec<u16> = OPENXR_IMPLICIT_REG_SUBKEY
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let val_name_w: Vec<u16> = manifest_path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                0,
                KEY_READ,
                &mut hkey,
            )
            .is_err()
            {
                return (false, false);
            }

            let mut data: u32 = 1;
            let mut data_size = std::mem::size_of::<u32>() as u32;
            let res = RegQueryValueExW(
                hkey,
                PCWSTR(val_name_w.as_ptr()),
                None,
                None,
                Some(&mut data as *mut u32 as *mut u8),
                Some(&mut data_size),
            );
            let _ = RegCloseKey(hkey);

            if res.is_ok() {
                (true, data == 0)
            } else {
                (false, false)
            }
        }
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;
    pub fn set_edit_mode_in_shm(_enabled: bool) {}
    pub fn sync_edited_pose_from_shm(_cfg: &mut PerfMonitorSettings) -> bool {
        false
    }
    pub fn push_config_to_shm(_cfg: &PerfMonitorSettings) {}
    pub fn read_telemetry_from_shm() -> PerfTelemetry {
        PerfTelemetry::default()
    }
    pub fn set_registry_layer_enabled(_manifest_path: &PathBuf, _enabled: bool) -> Result<(), String> {
        Ok(())
    }
    pub fn query_registry_layer_status(_manifest_path: &PathBuf) -> (bool, bool) {
        (false, false)
    }
}

/// Applies `PerfMonitorSettings`: deploys files and keeps the HKCU OpenXR implicit layer
/// registered whenever `layer_enabled` (or `enabled`) is true, and pushes live HUD visibility
/// and config to shared memory.
pub fn apply_perf_monitor_settings(cfg: &PerfMonitorSettings) -> Result<PerfMonitorStatus, String> {
    if cfg.layer_enabled || cfg.enabled {
        let p = ensure_layer_files_deployed()?;
        win::set_registry_layer_enabled(&p, true)?;
    } else {
        let p = manifest_file_path()?;
        let (registered, _) = win::query_registry_layer_status(&p);
        if registered {
            let _ = win::set_registry_layer_enabled(&p, false);
        }
    }

    win::push_config_to_shm(cfg);
    get_perf_monitor_status(cfg)
}

/// Syncs saved settings into shared memory and registry on launcher startup.
pub fn init_on_startup(cfg: &PerfMonitorSettings) {
    let _ = apply_perf_monitor_settings(cfg);
}

pub fn sync_vr_edited_pose(cfg: &mut PerfMonitorSettings) -> bool {
    win::sync_edited_pose_from_shm(cfg)
}

pub fn set_edit_mode(enabled: bool, cfg: &mut PerfMonitorSettings) -> Result<PerfMonitorStatus, String> {
    win::sync_edited_pose_from_shm(cfg);
    win::set_edit_mode_in_shm(enabled);
    if !enabled {
        win::push_config_to_shm(cfg);
    }
    get_perf_monitor_status(cfg)
}

pub fn get_perf_monitor_status(cfg: &PerfMonitorSettings) -> Result<PerfMonitorStatus, String> {
    let manifest_path = manifest_file_path()?;
    let dll_path = layer_dir()?.join(LAYER_DLL_FILENAME);
    let installed = manifest_path.exists() && dll_path.exists();
    let (registered, layer_enabled_in_registry) = win::query_registry_layer_status(&manifest_path);
    let telemetry = win::read_telemetry_from_shm();

    Ok(PerfMonitorStatus {
        installed,
        registered,
        layer_enabled_in_registry,
        manifest_path: manifest_path.to_string_lossy().to_string(),
        settings: cfg.clone(),
        telemetry,
    })
}
