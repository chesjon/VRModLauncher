mod catalog;
mod injector;
mod launcher;
mod perf_monitor;
mod releases;
mod shared_mem;
mod steam;
mod updater;

use catalog::{
    load_catalog, load_settings, save_settings, unreal_vr_mod_dir, AppSettings, GameDefinition,
    PerfMonitorSettings, UserGameSettings,
};
use perf_monitor::PerfMonitorStatus;
use releases::{
    download_and_install_mod, download_and_install_uevr, fetch_mod_releases, fetch_uevr_releases,
    get_installed_mod_status, install_mod_from_zip_path, list_installed_uevr_versions,
    InstalledModStatus, ModReleaseInfo, UevrReleaseInfo,
};
use serde::Serialize;
use shared_mem::{read_uevr_connection, send_uevr_command, UevrConnectionState};
use std::path::PathBuf;
use tauri::AppHandle;
use updater::{LauncherInfo, LauncherReleaseInfo};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameStatusBundle {
    pub game: GameDefinition,
    pub detected_install_dir: Option<String>,
    pub effective_install_dir: Option<String>,
    pub settings: UserGameSettings,
    pub mod_status: InstalledModStatus,
    pub uevr_ready: bool,
    pub process_running: bool,
    pub process_pid: Option<u32>,
    pub process_injected: bool,
}

#[tauri::command]
fn get_app_state() -> Result<(Vec<GameStatusBundle>, AppSettings, bool), String> {
    let games = load_catalog();
    let settings = load_settings();
    let is_admin = injector::is_elevated();

    let mut bundles = Vec::new();
    for game in games {
        let user_cfg = settings.games.get(&game.id).cloned().unwrap_or_default();
        let detected = steam::detect_steam_game(
            game.steam_app_id,
            game.steam_folder_name.as_deref(),
            &game.launch_exe_relative,
        )
        .map(|p| p.to_string_lossy().to_string());

        let effective = user_cfg
            .install_dir_override
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| detected.clone());

        let mod_status = get_installed_mod_status(&game)?;
        let uevr_ready =
            launcher::is_uevr_ready_for_game(&game, &user_cfg, settings.custom_uevr_dir.as_deref());
        let proc_probe = injector::probe_target_process(&game.target_process_name);

        bundles.push(GameStatusBundle {
            game,
            detected_install_dir: detected,
            effective_install_dir: effective,
            settings: user_cfg,
            mod_status,
            uevr_ready,
            process_running: proc_probe.is_some(),
            process_pid: proc_probe.as_ref().map(|p| p.pid),
            process_injected: proc_probe.as_ref().map(|p| p.already_injected).unwrap_or(false),
        });
    }

    Ok((bundles, settings, is_admin))
}

#[tauri::command]
fn update_game_settings(game_id: String, game_settings: UserGameSettings) -> Result<(), String> {
    let mut settings = load_settings();
    settings.games.insert(game_id, game_settings);
    save_settings(&settings)
}

#[tauri::command]
fn update_custom_uevr_dir(custom_uevr_dir: Option<String>) -> Result<(), String> {
    let mut settings = load_settings();
    settings.custom_uevr_dir = custom_uevr_dir.filter(|s| !s.trim().is_empty());
    save_settings(&settings)
}

#[tauri::command]
fn get_steam_common_dir() -> Option<String> {
    steam::default_steam_common_dir().map(|p| p.to_string_lossy().to_string())
}

#[tauri::command]
fn open_app_data_folder() -> Result<(), String> {
    let dir = catalog::app_data_dir()?;
    std::process::Command::new("explorer")
        .arg(&dir)
        .spawn()
        .map_err(|e| format!("Failed to open Explorer: {e}"))?;
    Ok(())
}

#[tauri::command]
async fn get_uevr_releases() -> Result<Vec<UevrReleaseInfo>, String> {
    fetch_uevr_releases().await
}

#[tauri::command]
fn get_installed_uevr() -> Result<Vec<UevrReleaseInfo>, String> {
    list_installed_uevr_versions()
}

#[tauri::command]
async fn install_uevr_version(
    app: AppHandle,
    tag: String,
    download_url: String,
    sha256_url: Option<String>,
) -> Result<String, String> {
    download_and_install_uevr(&app, &tag, &download_url, sha256_url.as_deref()).await
}

#[tauri::command]
async fn get_mod_releases(repo: String) -> Result<Vec<ModReleaseInfo>, String> {
    fetch_mod_releases(&repo).await
}

#[tauri::command]
async fn install_mod_release(
    app: AppHandle,
    game_id: String,
    version_label: String,
    download_url: String,
) -> Result<InstalledModStatus, String> {
    let game = load_catalog()
        .into_iter()
        .find(|g| g.id == game_id)
        .ok_or_else(|| format!("Unknown game: {game_id}"))?;
    download_and_install_mod(&app, &game, &version_label, &download_url).await
}

#[tauri::command]
fn install_mod_local_zip(
    game_id: String,
    zip_path: String,
) -> Result<InstalledModStatus, String> {
    let game = load_catalog()
        .into_iter()
        .find(|g| g.id == game_id)
        .ok_or_else(|| format!("Unknown game: {game_id}"))?;
    let p = PathBuf::from(&zip_path);
    let label = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Local Zip".to_string());
    install_mod_from_zip_path(&game, &p, &label, "local")
}

#[tauri::command]
async fn launch_game_vr(app: AppHandle, game_id: String) -> Result<u32, String> {
    let game = load_catalog()
        .into_iter()
        .find(|g| g.id == game_id)
        .ok_or_else(|| format!("Unknown game: {game_id}"))?;
    let settings = load_settings();
    let user_cfg = settings.games.get(&game.id).cloned().unwrap_or_default();

    let install_dir = user_cfg
        .install_dir_override
        .clone()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            steam::detect_steam_game(
                game.steam_app_id,
                game.steam_folder_name.as_deref(),
                &game.launch_exe_relative,
            )
        })
        .ok_or_else(|| {
            format!(
                "Could not locate {} install folder. Please select it manually in Settings.",
                game.name
            )
        })?;

    launcher::launch_and_inject_game(app, game, install_dir, user_cfg, settings.custom_uevr_dir)
        .await
}

#[tauri::command]
fn inject_running_game(app: AppHandle, game_id: String) -> Result<u32, String> {
    let game = load_catalog()
        .into_iter()
        .find(|g| g.id == game_id)
        .ok_or_else(|| format!("Unknown game: {game_id}"))?;
    let settings = load_settings();
    let user_cfg = settings.games.get(&game.id).cloned().unwrap_or_default();
    launcher::inject_into_running_game(&app, &game, &user_cfg, settings.custom_uevr_dir.as_deref())
}

#[tauri::command]
fn get_uevr_connection() -> UevrConnectionState {
    read_uevr_connection()
}

#[tauri::command]
fn send_uevr_quit() -> Result<(), String> {
    send_uevr_command(2) // Command::Quit
}

#[tauri::command]
fn open_profile_folder(profile_folder_name: String) -> Result<(), String> {
    let dir = unreal_vr_mod_dir()?.join(profile_folder_name);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::process::Command::new("explorer")
        .arg(&dir)
        .spawn()
        .map_err(|e| format!("Failed to open Explorer: {e}"))?;
    Ok(())
}

#[tauri::command]
fn restart_as_admin(app: AppHandle) -> Result<(), String> {
    injector::relaunch_as_admin()?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
fn get_launcher_info() -> LauncherInfo {
    updater::get_launcher_info()
}

#[tauri::command]
async fn get_launcher_releases() -> Result<Vec<LauncherReleaseInfo>, String> {
    updater::fetch_launcher_releases().await
}

#[tauri::command]
async fn install_launcher_release(
    app: AppHandle,
    tag: String,
    download_url: String,
    asset_name: String,
    sha256sums_url: Option<String>,
    use_portable_swap: bool,
) -> Result<(), String> {
    updater::install_launcher_release(
        &app,
        &tag,
        &download_url,
        &asset_name,
        sha256sums_url.as_deref(),
        use_portable_swap,
    )
    .await
}

#[tauri::command]
fn get_perf_monitor_status() -> Result<PerfMonitorStatus, String> {
    let mut settings = load_settings();
    if perf_monitor::sync_vr_edited_pose(&mut settings.perf_monitor) {
        let _ = save_settings(&settings);
    }
    perf_monitor::get_perf_monitor_status(&settings.perf_monitor)
}

#[tauri::command]
fn set_perf_monitor_edit_mode(enabled: bool) -> Result<PerfMonitorStatus, String> {
    let mut settings = load_settings();
    let status = perf_monitor::set_edit_mode(enabled, &mut settings.perf_monitor)?;
    save_settings(&settings)?;
    Ok(status)
}

#[tauri::command]
fn update_perf_monitor_settings(
    mut perf_settings: PerfMonitorSettings,
) -> Result<PerfMonitorStatus, String> {
    if perf_settings.enabled {
        perf_settings.layer_enabled = true;
    }
    let mut settings = load_settings();
    settings.perf_monitor = perf_settings.clone();
    save_settings(&settings)?;
    perf_monitor::apply_perf_monitor_settings(&perf_settings)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    updater::cleanup_after_update();
    let initial_settings = load_settings();
    perf_monitor::init_on_startup(&initial_settings.perf_monitor);

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            get_app_state,
            update_game_settings,
            update_custom_uevr_dir,
            get_steam_common_dir,
            open_app_data_folder,
            get_uevr_releases,
            get_installed_uevr,
            install_uevr_version,
            get_mod_releases,
            install_mod_release,
            install_mod_local_zip,
            launch_game_vr,
            inject_running_game,
            get_uevr_connection,
            send_uevr_quit,
            open_profile_folder,
            restart_as_admin,
            get_launcher_info,
            get_launcher_releases,
            install_launcher_release,
            get_perf_monitor_status,
            update_perf_monitor_settings,
            set_perf_monitor_edit_mode,
        ])
        .run(tauri::generate_context!())
        .expect("error while running VR Launcher");
}
