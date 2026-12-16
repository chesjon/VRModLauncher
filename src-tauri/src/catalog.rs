use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameDefinition {
    pub id: String,
    pub name: String,
    pub subtitle: String,
    pub steam_app_id: Option<u32>,
    pub steam_folder_name: Option<String>,
    /// Executable relative to the game's install directory (e.g. "Insurgency.exe")
    pub launch_exe_relative: String,
    /// Default launch arguments (e.g. ["-eac-nop-loaded"])
    pub launch_args: Vec<String>,
    /// Actual Unreal Engine shipping process name to watch & inject into
    pub target_process_name: String,
    /// Profile folder name under %APPDATA%\UnrealVRMod\
    pub profile_folder_name: String,
    /// GitHub repo ("owner/repo") hosting mod release zips
    pub mod_github_repo: Option<String>,
    /// Recommended UEVR release tag (Praydog tag like "nightly-..." or Joey Hodge tag prefixed with "joeyhodge-")
    pub recommended_uevr_tag: Option<String>,
    pub recommended_uevr_label: Option<String>,
    /// When true, the game remains visible on the launcher tab but cannot be opened/launched
    #[serde(default)]
    pub disabled: bool,
    pub nullify_vr_plugins: bool,
    /// "openxr" or "openvr"
    pub default_runtime: String,
    pub inject_delay_ms: u64,
    /// Relative paths inside the profile folder to preserve when updating/switching mod versions
    pub preserved_profile_files: Vec<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UserGameSettings {
    pub install_dir_override: Option<String>,
    pub selected_runtime: Option<String>,
    pub selected_uevr_tag: Option<String>,
    pub custom_launch_args: Option<String>,
    pub inject_delay_ms: Option<u64>,
    pub nullify_vr_plugins: Option<bool>,
    pub focus_game_on_inject: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PerfMonitorSettings {
    /// Whether the OpenXR API layer stays registered in HKCU so the HUD can be toggled live mid-game.
    #[serde(default = "default_layer_enabled")]
    pub layer_enabled: bool,
    #[serde(default)]
    pub enabled: bool,
    /// "head" | "left-controller" | "right-controller"
    #[serde(default = "default_hud_anchor")]
    pub anchor: String,
    /// Legacy preset ("top-left" | ...), retained for backwards compatibility with older settings.json
    #[serde(default = "default_hud_position")]
    pub position: String,
    /// Headset (VIEW space) horizontal offset in millimeters at z = -1.0m (-800..800, +X = right)
    #[serde(default = "default_head_offset_x_mm")]
    pub head_offset_x_mm: i32,
    /// Headset (VIEW space) vertical offset in millimeters at z = -1.0m (-550..550, +Y = up)
    #[serde(default = "default_head_offset_y_mm")]
    pub head_offset_y_mm: i32,
    #[serde(default)]
    pub compact_mode: bool,
    /// "full" | "compact" | "fps-only"
    #[serde(default = "default_display_mode")]
    pub display_mode: String,
    #[serde(default = "default_hud_scale")]
    pub scale_pct: u32,
    #[serde(default = "default_hud_opacity")]
    pub opacity_pct: u32,
    /// Composite the performance HUD onto the game's desktop mirror swapchain so it appears in recordings (NVIDIA Overlay, OBS)
    #[serde(default)]
    pub show_in_recordings: bool,
    /// Corner of the desktop mirror / recording ("top-left" | "top-right" | "bottom-left" | "bottom-right")
    #[serde(default = "default_recording_corner")]
    pub recording_corner: String,
    /// Controller-relative offset in millimeters (X: right, Y: up, Z: back toward wrist)
    #[serde(default)]
    pub ctrl_offset_x_mm: i32,
    #[serde(default = "default_ctrl_offset_y_mm")]
    pub ctrl_offset_y_mm: i32,
    #[serde(default = "default_ctrl_offset_z_mm")]
    pub ctrl_offset_z_mm: i32,
    /// Controller-relative rotation in degrees (Pitch/Yaw/Roll)
    #[serde(default = "default_ctrl_rot_pitch_deg")]
    pub ctrl_rot_pitch_deg: i32,
    #[serde(default)]
    pub ctrl_rot_yaw_deg: i32,
    #[serde(default)]
    pub ctrl_rot_roll_deg: i32,
    /// Automatically rotate HUD at controller offset to always face the headset
    #[serde(default)]
    pub ctrl_face_head: bool,
}

fn default_layer_enabled() -> bool {
    true
}

fn default_hud_anchor() -> String {
    "head".to_string()
}

fn default_hud_position() -> String {
    "top-left".to_string()
}

fn default_head_offset_x_mm() -> i32 {
    -280
}

fn default_head_offset_y_mm() -> i32 {
    220
}

fn legacy_position_to_head_offset_mm(pos: &str) -> (i32, i32) {
    match pos {
        "top-left" => (-280, 220),
        "top-center" => (0, 240),
        "top-right" => (280, 220),
        "bottom-left" => (-280, -220),
        "bottom-center" => (0, -240),
        "bottom-right" => (280, -220),
        _ => (-280, 220),
    }
}

fn default_hud_scale() -> u32 {
    100
}

fn default_display_mode() -> String {
    "full".to_string()
}

fn default_recording_corner() -> String {
    "top-left".to_string()
}

fn default_hud_opacity() -> u32 {
    85
}

fn default_ctrl_offset_y_mm() -> i32 {
    70
}

fn default_ctrl_offset_z_mm() -> i32 {
    40
}

fn default_ctrl_rot_pitch_deg() -> i32 {
    -30
}

impl Default for PerfMonitorSettings {
    fn default() -> Self {
        Self {
            layer_enabled: default_layer_enabled(),
            enabled: false,
            anchor: default_hud_anchor(),
            position: default_hud_position(),
            head_offset_x_mm: default_head_offset_x_mm(),
            head_offset_y_mm: default_head_offset_y_mm(),
            compact_mode: false,
            display_mode: default_display_mode(),
            scale_pct: default_hud_scale(),
            opacity_pct: default_hud_opacity(),
            show_in_recordings: false,
            recording_corner: default_recording_corner(),
            ctrl_offset_x_mm: 0,
            ctrl_offset_y_mm: default_ctrl_offset_y_mm(),
            ctrl_offset_z_mm: default_ctrl_offset_z_mm(),
            ctrl_rot_pitch_deg: default_ctrl_rot_pitch_deg(),
            ctrl_rot_yaw_deg: 0,
            ctrl_rot_roll_deg: 0,
            ctrl_face_head: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub games: HashMap<String, UserGameSettings>,
    pub custom_uevr_dir: Option<String>,
    #[serde(default)]
    pub perf_monitor: PerfMonitorSettings,
}

pub fn app_data_dir() -> Result<PathBuf, String> {
    let base = dirs::data_local_dir().ok_or("Could not locate LocalAppData directory")?;
    let dir = base.join("VRLauncher");
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create app data dir: {e}"))?;
    Ok(dir)
}

pub fn uevr_root_dir() -> Result<PathBuf, String> {
    let dir = app_data_dir()?.join("uevr");
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create UEVR cache dir: {e}"))?;
    Ok(dir)
}

pub fn unreal_vr_mod_dir() -> Result<PathBuf, String> {
    let base = dirs::config_dir().ok_or("Could not locate Roaming AppData directory")?;
    let dir = base.join("UnrealVRMod");
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create UnrealVRMod dir: {e}"))?;
    Ok(dir)
}

pub fn default_games() -> Vec<GameDefinition> {
    vec![
        GameDefinition {
            id: "insurgency-sandstorm".to_string(),
            name: "Insurgency: Sandstorm".to_string(),
            subtitle: "Tactical FPS • 6DOF UEVR Mod".to_string(),
            steam_app_id: Some(581320),
            steam_folder_name: Some("sandstorm".to_string()),
            launch_exe_relative: "Insurgency/Binaries/Win64/InsurgencyClient-Win64-Shipping.exe"
                .to_string(),
            launch_args: vec!["-eac-nop-loaded".to_string()],
            target_process_name: "InsurgencyClient-Win64-Shipping.exe".to_string(),
            profile_folder_name: "InsurgencyClient-Win64-Shipping".to_string(),
            mod_github_repo: Some("chesjon/InsurgencySandstormVR".to_string()),
            recommended_uevr_tag: Some(
                "nightly-01143-4ee5c6b6162dee2291fc75f9dfc57667f6d45a2d".to_string(),
            ),
            recommended_uevr_label: Some("Nightly 4ee5c6b (2026-08-30)".to_string()),
            disabled: false,
            nullify_vr_plugins: false,
            default_runtime: "openxr".to_string(),
            inject_delay_ms: 2000,
            preserved_profile_files: vec![
                "data/insurgency-config.json".to_string(),
                "data/bodyrig/custom.json".to_string(),
            ],
            notes: Some(
                "Launches with -eac-nop-loaded (EAC bypassed) for Local Play and custom VR servers."
                    .to_string(),
            ),
        },
        GameDefinition {
            id: "ready-or-not".to_string(),
            name: "Ready or Not".to_string(),
            subtitle: "Tactical SWAT FPS • 6DOF UEVR Mod".to_string(),
            steam_app_id: Some(1144200),
            steam_folder_name: Some("Ready Or Not".to_string()),
            launch_exe_relative: "ReadyOrNot.exe".to_string(),
            launch_args: vec![],
            target_process_name: "ReadyOrNotSteam-Win64-Shipping.exe".to_string(),
            profile_folder_name: "ReadyOrNotSteam-Win64-Shipping".to_string(),
            mod_github_repo: Some("chesjon/ReadyOrNotVR".to_string()),
            recommended_uevr_tag: Some(
                "nightly-01143-4ee5c6b6162dee2291fc75f9dfc57667f6d45a2d".to_string(),
            ),
            recommended_uevr_label: Some("Nightly 4ee5c6b".to_string()),
            disabled: false,
            nullify_vr_plugins: false,
            default_runtime: "openxr".to_string(),
            inject_delay_ms: 2500,
            preserved_profile_files: vec![
                "data/readyornot-v2-config.json".to_string(),
                "data/bodyrig/custom.json".to_string(),
            ],
            notes: Some(
                "Supports DX11 & DX12. Use -dx11 in Launch Arguments if DX12 exhibits headset stutter."
                    .to_string(),
            ),
        },
        GameDefinition {
            id: "species-unknown".to_string(),
            name: "Species: Unknown".to_string(),
            subtitle: "Co-op Sci-Fi Survival Horror • UEVR Mod".to_string(),
            steam_app_id: Some(2747330),
            steam_folder_name: Some("Species Unknown".to_string()),
            launch_exe_relative: "SpeciesUnknown.exe".to_string(),
            launch_args: vec![],
            target_process_name: "SpeciesUnknown-Win64-Shipping.exe".to_string(),
            profile_folder_name: "SpeciesUnknown-Win64-Shipping".to_string(),
            mod_github_repo: Some("chesjon/SpeciesUnknownVR".to_string()),
            recommended_uevr_tag: Some(
                "joeyhodge-subnautica2compatibilityupdate".to_string(),
            ),
            recommended_uevr_label: Some(
                "Joey Hodge — Sea-quel Compatibility (2026-12-06)".to_string(),
            ),
            disabled: false,
            nullify_vr_plugins: false,
            default_runtime: "openxr".to_string(),
            inject_delay_ms: 2500,
            preserved_profile_files: vec![
                "data/speciesunknown-v2-config.json".to_string(),
                "data/bodyrig/custom.json".to_string(),
            ],
            notes: Some(
                "Unreal Engine 5 co-op survival horror. Import a local mod .zip or select a GitHub release when published."
                    .to_string(),
            ),
        },
    ]
}

pub fn load_catalog() -> Vec<GameDefinition> {
    if let Ok(dir) = app_data_dir() {
        let custom_path = dir.join("games.json");
        if custom_path.exists() {
            if let Ok(raw) = fs::read_to_string(&custom_path) {
                if let Ok(games) = serde_json::from_str::<Vec<GameDefinition>>(&raw) {
                    if !games.is_empty() {
                        return games;
                    }
                }
            }
        }
    }
    default_games()
}

pub fn load_settings() -> AppSettings {
    if let Ok(dir) = app_data_dir() {
        let path = dir.join("settings.json");
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(mut parsed) = serde_json::from_str::<AppSettings>(&raw) {
                // Migrate legacy preset position if free-form head offsets were not yet saved
                if !raw.contains("\"headOffsetXMm\"") && !raw.contains("\"headOffsetYMm\"") {
                    let (hx, hy) =
                        legacy_position_to_head_offset_mm(&parsed.perf_monitor.position);
                    parsed.perf_monitor.head_offset_x_mm = hx;
                    parsed.perf_monitor.head_offset_y_mm = hy;
                }
                // Migrate legacy compactMode boolean if displayMode was not yet saved
                if !raw.contains("\"displayMode\"") && parsed.perf_monitor.compact_mode {
                    parsed.perf_monitor.display_mode = "compact".to_string();
                }
                return parsed;
            }
        }
    }
    AppSettings::default()
}

pub fn save_settings(settings: &AppSettings) -> Result<(), String> {
    let path = app_data_dir()?.join("settings.json");
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("Failed to serialize settings: {e}"))?;
    fs::write(path, json).map_err(|e| format!("Failed to save settings: {e}"))?;
    Ok(())
}
