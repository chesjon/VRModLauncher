//! Shared memory IPC between VR Launcher and the OpenXR Performance Monitor API layer.
//!
//! Both processes open/create `Local\VRLauncherPerfHud`.
//! - VR Launcher writes the `config` section (live toggle, position, scale, opacity, mode).
//! - The OpenXR layer reads `config` each frame and writes live `telemetry` back.

use crate::metrics::TelemetrySnapshot;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};

pub const SHM_NAME: &str = "Local\\VRLauncherPerfHud";
pub const SHM_MAGIC: u32 = 0x5652_504D; // "VRPM"
pub const SHM_VERSION: u32 = 6;
pub const SENSOR_UNAVAILABLE: u32 = u32::MAX;

pub const CTRL_FLAG_LEFT_DETECTED: u32 = 1 << 0;
pub const CTRL_FLAG_LEFT_TRACKED: u32 = 1 << 1;
pub const CTRL_FLAG_RIGHT_DETECTED: u32 = 1 << 2;
pub const CTRL_FLAG_RIGHT_TRACKED: u32 = 1 << 3;

pub const EDIT_FLAG_GRAB_READY: u32 = 1 << 0;
pub const EDIT_FLAG_GRABBING: u32 = 1 << 1;

/// Where the HUD quad is anchored in OpenXR.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudAnchor {
    Head = 0,
    LeftController = 1,
    RightController = 2,
}

impl HudAnchor {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::LeftController,
            2 => Self::RightController,
            _ => Self::Head,
        }
    }
}

/// HUD anchor position in headset VIEW space.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudPosition {
    TopLeft = 0,
    TopCenter = 1,
    TopRight = 2,
    BottomLeft = 3,
    BottomCenter = 4,
    BottomRight = 5,
}

impl HudPosition {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::TopLeft,
            1 => Self::TopCenter,
            2 => Self::TopRight,
            3 => Self::BottomLeft,
            4 => Self::BottomCenter,
            5 => Self::BottomRight,
            _ => Self::TopLeft,
        }
    }

    /// Returns (x_meters, y_meters) offset at z = -1.0m in OpenXR VIEW space.
    #[allow(dead_code)]
    pub fn view_offset(self) -> (f32, f32) {
        match self {
            Self::TopLeft => (-0.28, 0.22),
            Self::TopCenter => (0.0, 0.24),
            Self::TopRight => (0.28, 0.22),
            Self::BottomLeft => (-0.28, -0.22),
            Self::BottomCenter => (0.0, -0.24),
            Self::BottomRight => (0.28, -0.22),
        }
    }
}

/// HUD display mode: Full dashboard, Compact bar, or ultra-light FPS-only pill.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HudDisplayMode {
    Full = 0,
    Compact = 1,
    FpsOnly = 2,
}

impl HudDisplayMode {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::Compact,
            2 => Self::FpsOnly,
            _ => Self::Full,
        }
    }
}

/// Corner where the HUD is composited on the desktop mirror / recording.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecordingCorner {
    TopLeft = 0,
    TopRight = 1,
    BottomLeft = 2,
    BottomRight = 3,
}

impl RecordingCorner {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::TopRight,
            2 => Self::BottomLeft,
            3 => Self::BottomRight,
            _ => Self::TopLeft,
        }
    }
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicsApiKind {
    Unknown = 0,
    D3D11 = 1,
    D3D12 = 2,
}

#[repr(C)]
pub struct PerfHudSharedMem {
    pub magic: u32,
    pub version: u32,

    // --- Launcher -> Layer configuration ---
    pub enabled: AtomicU32,
    pub anchor: AtomicU32,
    pub position: AtomicU32,
    pub head_offset_x_mm: AtomicI32,
    pub head_offset_y_mm: AtomicI32,
    pub display_mode: AtomicU32,
    pub scale_pct: AtomicU32,
    pub opacity_pct: AtomicU32,
    pub show_in_recordings: AtomicU32,
    pub recording_corner: AtomicU32,
    pub ctrl_offset_x_mm: AtomicI32,
    pub ctrl_offset_y_mm: AtomicI32,
    pub ctrl_offset_z_mm: AtomicI32,
    pub ctrl_rot_pitch_deg: AtomicI32,
    pub ctrl_rot_yaw_deg: AtomicI32,
    pub ctrl_rot_roll_deg: AtomicI32,
    pub ctrl_face_head: AtomicU32,
    pub edit_mode: AtomicU32,
    pub config_seq: AtomicU32,

    // --- Layer -> Launcher live telemetry ---
    pub active: AtomicU32,
    pub pid: AtomicU32,
    pub graphics_api: AtomicU32,
    pub controller_flags: AtomicU32,
    pub edit_state_flags: AtomicU32,
    pub edit_pose_seq: AtomicU32,
    pub edit_offset_x_mm: AtomicI32,
    pub edit_offset_y_mm: AtomicI32,
    pub edit_offset_z_mm: AtomicI32,
    pub edit_rot_pitch_deg: AtomicI32,
    pub edit_rot_yaw_deg: AtomicI32,
    pub edit_rot_roll_deg: AtomicI32,
    pub fps_x10: AtomicU32,
    pub fps_avg_x10: AtomicU32,
    pub fps_p95_x10: AtomicU32,
    pub fps_p99_x10: AtomicU32,
    pub fps_p999_x10: AtomicU32,
    pub frame_ms_x100: AtomicU32,
    pub gpu_ms_x100: AtomicU32,
    pub cpu_ms_x100: AtomicU32,
    pub cpu_render_ms_x100: AtomicU32,
    pub wait_ms_x100: AtomicU32,
    pub display_hz_x10: AtomicU32,
    pub headroom_pct: AtomicU32,
    pub dropped_frames: AtomicU32,
    pub total_frames: AtomicU32,
    pub gpu_temp_c: AtomicU32,     // SENSOR_UNAVAILABLE if not present
    pub gpu_load_pct: AtomicU32,   // SENSOR_UNAVAILABLE if not present
    pub vram_pct: AtomicU32,       // SENSOR_UNAVAILABLE if not present
    pub vram_used_mb: AtomicU32,
    pub vram_total_mb: AtomicU32,
    pub cpu_load_pct: AtomicU32,
    pub max_core_load_pct: AtomicU32,
    pub heartbeat: AtomicU32,
}

#[derive(Debug, Clone, Copy)]
pub struct HudConfigSnapshot {
    pub enabled: bool,
    pub anchor: HudAnchor,
    pub position: HudPosition,
    pub head_offset_x_m: f32,
    pub head_offset_y_m: f32,
    pub display_mode: HudDisplayMode,
    pub scale: f32,
    pub opacity: f32,
    pub show_in_recordings: bool,
    pub recording_corner: RecordingCorner,
    pub ctrl_offset_x_m: f32,
    pub ctrl_offset_y_m: f32,
    pub ctrl_offset_z_m: f32,
    pub ctrl_rot_pitch_deg: f32,
    pub ctrl_rot_yaw_deg: f32,
    pub ctrl_rot_roll_deg: f32,
    pub ctrl_face_head: bool,
    pub edit_mode: bool,
    pub config_seq: u32,
}

impl Default for HudConfigSnapshot {
    fn default() -> Self {
        Self {
            enabled: false,
            anchor: HudAnchor::Head,
            position: HudPosition::TopLeft,
            head_offset_x_m: -0.28,
            head_offset_y_m: 0.22,
            display_mode: HudDisplayMode::Full,
            scale: 1.0,
            opacity: 0.85,
            show_in_recordings: false,
            recording_corner: RecordingCorner::TopLeft,
            ctrl_offset_x_m: 0.0,
            ctrl_offset_y_m: 0.07,
            ctrl_offset_z_m: 0.04,
            ctrl_rot_pitch_deg: -30.0,
            ctrl_rot_yaw_deg: 0.0,
            ctrl_rot_roll_deg: 0.0,
            ctrl_face_head: false,
            edit_mode: false,
            config_seq: 0,
        }
    }
}

pub struct SharedMemHandle {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

unsafe impl Send for SharedMemHandle {}
unsafe impl Sync for SharedMemHandle {}

impl SharedMemHandle {
    pub fn open_or_create() -> Option<Self> {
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
                (*ptr).anchor.store(HudAnchor::Head as u32, Ordering::Relaxed);
                (*ptr)
                    .position
                    .store(HudPosition::TopLeft as u32, Ordering::Relaxed);
                (*ptr).head_offset_x_mm.store(-280, Ordering::Relaxed);
                (*ptr).head_offset_y_mm.store(220, Ordering::Relaxed);
                (*ptr).display_mode.store(HudDisplayMode::Full as u32, Ordering::Relaxed);
                (*ptr).scale_pct.store(100, Ordering::Relaxed);
                (*ptr).opacity_pct.store(85, Ordering::Relaxed);
                (*ptr).show_in_recordings.store(0, Ordering::Relaxed);
                (*ptr).recording_corner.store(RecordingCorner::TopLeft as u32, Ordering::Relaxed);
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

    pub fn read_config(&self) -> HudConfigSnapshot {
        let s = self.inner();
        let scale_pct = s.scale_pct.load(Ordering::Relaxed).clamp(50, 200);
        let opacity_pct = s.opacity_pct.load(Ordering::Relaxed).clamp(20, 100);
        let hx_mm = s.head_offset_x_mm.load(Ordering::Relaxed).clamp(-800, 800);
        let hy_mm = s.head_offset_y_mm.load(Ordering::Relaxed).clamp(-550, 550);
        let ox_mm = s.ctrl_offset_x_mm.load(Ordering::Relaxed).clamp(-300, 300);
        let oy_mm = s.ctrl_offset_y_mm.load(Ordering::Relaxed).clamp(-300, 300);
        let oz_mm = s.ctrl_offset_z_mm.load(Ordering::Relaxed).clamp(-300, 300);
        let pitch_deg = s.ctrl_rot_pitch_deg.load(Ordering::Relaxed).clamp(-180, 180);
        let yaw_deg = s.ctrl_rot_yaw_deg.load(Ordering::Relaxed).clamp(-180, 180);
        let roll_deg = s.ctrl_rot_roll_deg.load(Ordering::Relaxed).clamp(-180, 180);
        HudConfigSnapshot {
            enabled: s.enabled.load(Ordering::Relaxed) != 0,
            anchor: HudAnchor::from_u32(s.anchor.load(Ordering::Relaxed)),
            position: HudPosition::from_u32(s.position.load(Ordering::Relaxed)),
            head_offset_x_m: hx_mm as f32 / 1000.0,
            head_offset_y_m: hy_mm as f32 / 1000.0,
            display_mode: HudDisplayMode::from_u32(s.display_mode.load(Ordering::Relaxed)),
            scale: scale_pct as f32 / 100.0,
            opacity: opacity_pct as f32 / 100.0,
            show_in_recordings: s.show_in_recordings.load(Ordering::Relaxed) != 0,
            recording_corner: RecordingCorner::from_u32(s.recording_corner.load(Ordering::Relaxed)),
            ctrl_offset_x_m: ox_mm as f32 / 1000.0,
            ctrl_offset_y_m: oy_mm as f32 / 1000.0,
            ctrl_offset_z_m: oz_mm as f32 / 1000.0,
            ctrl_rot_pitch_deg: pitch_deg as f32,
            ctrl_rot_yaw_deg: yaw_deg as f32,
            ctrl_rot_roll_deg: roll_deg as f32,
            ctrl_face_head: s.ctrl_face_head.load(Ordering::Relaxed) != 0,
            edit_mode: s.edit_mode.load(Ordering::Relaxed) != 0,
            config_seq: s.config_seq.load(Ordering::Acquire),
        }
    }

    pub fn publish_edited_pose(
        &self,
        ox_mm: i32,
        oy_mm: i32,
        oz_mm: i32,
        pitch_deg: i32,
        yaw_deg: i32,
        roll_deg: i32,
    ) {
        let s = self.inner();
        s.edit_offset_x_mm.store(ox_mm.clamp(-300, 300), Ordering::Relaxed);
        s.edit_offset_y_mm.store(oy_mm.clamp(-300, 300), Ordering::Relaxed);
        s.edit_offset_z_mm.store(oz_mm.clamp(-300, 300), Ordering::Relaxed);
        s.edit_rot_pitch_deg.store(pitch_deg.clamp(-180, 180), Ordering::Relaxed);
        s.edit_rot_yaw_deg.store(yaw_deg.clamp(-180, 180), Ordering::Relaxed);
        s.edit_rot_roll_deg.store(roll_deg.clamp(-180, 180), Ordering::Relaxed);
        s.edit_pose_seq.fetch_add(1, Ordering::Release);
    }

    pub fn write_edit_state_flags(&self, flags: u32) {
        self.inner().edit_state_flags.store(flags, Ordering::Relaxed);
    }

    pub fn set_enabled(&self, enabled: bool) {
        let s = self.inner();
        s.enabled.store(if enabled { 1 } else { 0 }, Ordering::Relaxed);
        s.config_seq.fetch_add(1, Ordering::Relaxed);
    }

    pub fn write_telemetry(
        &self,
        active: bool,
        pid: u32,
        api: GraphicsApiKind,
        controller_flags: u32,
        snap: &TelemetrySnapshot,
    ) {
        let s = self.inner();
        s.active.store(if active { 1 } else { 0 }, Ordering::Relaxed);
        s.pid.store(pid, Ordering::Relaxed);
        s.graphics_api.store(api as u32, Ordering::Relaxed);
        s.controller_flags.store(controller_flags, Ordering::Relaxed);
        s.fps_x10
            .store((snap.fps.max(0.0) * 10.0).round() as u32, Ordering::Relaxed);
        s.fps_avg_x10.store(
            (snap.fps_avg.max(0.0) * 10.0).round() as u32,
            Ordering::Relaxed,
        );
        s.fps_p95_x10.store(
            (snap.fps_p95.max(0.0) * 10.0).round() as u32,
            Ordering::Relaxed,
        );
        s.fps_p99_x10.store(
            (snap.fps_p99.max(0.0) * 10.0).round() as u32,
            Ordering::Relaxed,
        );
        s.fps_p999_x10.store(
            (snap.fps_p999.max(0.0) * 10.0).round() as u32,
            Ordering::Relaxed,
        );
        s.frame_ms_x100.store(
            (snap.frame_ms.max(0.0) * 100.0).round() as u32,
            Ordering::Relaxed,
        );
        s.gpu_ms_x100.store(
            (snap.gpu_ms.max(0.0) * 100.0).round() as u32,
            Ordering::Relaxed,
        );
        s.cpu_ms_x100.store(
            (snap.cpu_app_ms.max(0.0) * 100.0).round() as u32,
            Ordering::Relaxed,
        );
        s.cpu_render_ms_x100.store(
            (snap.cpu_render_ms.max(0.0) * 100.0).round() as u32,
            Ordering::Relaxed,
        );
        s.wait_ms_x100.store(
            (snap.wait_ms.max(0.0) * 100.0).round() as u32,
            Ordering::Relaxed,
        );
        s.display_hz_x10.store(
            (snap.display_hz.max(0.0) * 10.0).round() as u32,
            Ordering::Relaxed,
        );
        s.headroom_pct.store(
            snap.headroom_pct.clamp(0.0, 100.0).round() as u32,
            Ordering::Relaxed,
        );
        s.dropped_frames
            .store(snap.dropped_frames, Ordering::Relaxed);
        s.total_frames.store(snap.total_frames, Ordering::Relaxed);
        s.gpu_temp_c.store(
            snap.hw.gpu_temp_c.unwrap_or(SENSOR_UNAVAILABLE),
            Ordering::Relaxed,
        );
        s.gpu_load_pct.store(
            snap.hw.gpu_load_pct.unwrap_or(SENSOR_UNAVAILABLE),
            Ordering::Relaxed,
        );
        s.vram_pct.store(
            snap.hw.vram_pct.unwrap_or(SENSOR_UNAVAILABLE),
            Ordering::Relaxed,
        );
        s.vram_used_mb
            .store(snap.hw.vram_used_mb, Ordering::Relaxed);
        s.vram_total_mb
            .store(snap.hw.vram_total_mb, Ordering::Relaxed);
        s.cpu_load_pct
            .store(snap.hw.cpu_load_pct, Ordering::Relaxed);
        s.max_core_load_pct
            .store(snap.hw.max_core_load_pct, Ordering::Relaxed);
        s.heartbeat.fetch_add(1, Ordering::Release);
    }

    pub fn write_standby_heartbeat(&self, pid: u32, api: GraphicsApiKind) {
        let s = self.inner();
        s.active.store(1, Ordering::Relaxed);
        s.pid.store(pid, Ordering::Relaxed);
        s.graphics_api.store(api as u32, Ordering::Relaxed);
        s.edit_state_flags.store(0, Ordering::Relaxed);
        s.heartbeat.fetch_add(1, Ordering::Release);
    }

    pub fn mark_inactive(&self) {
        let s = self.inner();
        s.active.store(0, Ordering::Relaxed);
        s.controller_flags.store(0, Ordering::Relaxed);
        s.edit_state_flags.store(0, Ordering::Relaxed);
        s.heartbeat.fetch_add(1, Ordering::Release);
    }
}

impl Drop for SharedMemHandle {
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
