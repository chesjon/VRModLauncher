use crate::catalog::{unreal_vr_mod_dir, GameDefinition, UserGameSettings};
use crate::injector::{
    call_remote_export_no_args, focus_window, inject_dll, probe_target_process,
    set_requested_runtime_in_config,
};
use crate::releases::{
    check_uevr_dlls_healthy_for_runtime, find_uevr_backend_dir, is_valid_mod_profile,
    uevr_version_dir,
};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchEvent {
    pub stage: String, // "launching" | "waiting_process" | "waiting_dx" | "delaying" | "injecting" | "injected" | "error"
    pub message: String,
    pub pid: Option<u32>,
}

fn emit_launch(app: &AppHandle, stage: &str, message: impl Into<String>, pid: Option<u32>) {
    let _ = app.emit(
        "launch-status",
        LaunchEvent {
            stage: stage.to_string(),
            message: message.into(),
            pid,
        },
    );
}

fn resolve_uevr_dir(
    game: &GameDefinition,
    user_settings: &UserGameSettings,
    custom_uevr_dir: Option<&str>,
) -> Result<PathBuf, String> {
    let runtime_choice = user_settings
        .selected_runtime
        .as_deref()
        .unwrap_or(&game.default_runtime);

    if let Some(tag) = user_settings
        .selected_uevr_tag
        .as_deref()
        .or(game.recommended_uevr_tag.as_deref())
    {
        let dir = uevr_version_dir(tag)?;
        if check_uevr_dlls_healthy_for_runtime(&dir, runtime_choice) {
            if let Some(backend_dir) = find_uevr_backend_dir(&dir) {
                return Ok(backend_dir);
            }
        }
    }

    if let Some(custom) = custom_uevr_dir {
        let p = PathBuf::from(custom);
        if check_uevr_dlls_healthy_for_runtime(&p, runtime_choice) {
            if let Some(backend_dir) = find_uevr_backend_dir(&p) {
                return Ok(backend_dir);
            }
        }
    }

    Err(
        "No valid UEVR runtime is installed for the selected build/runtime. Download UEVR first."
            .to_string(),
    )
}

pub fn is_uevr_ready_for_game(
    game: &GameDefinition,
    user_settings: &UserGameSettings,
    custom_uevr_dir: Option<&str>,
) -> bool {
    resolve_uevr_dir(game, user_settings, custom_uevr_dir).is_ok()
}

fn ensure_mod_profile_installed(game: &GameDefinition) -> Result<(), String> {
    let profile_dir = unreal_vr_mod_dir()?.join(&game.profile_folder_name);
    if !is_valid_mod_profile(&profile_dir) {
        return Err(format!(
            "No valid VR mod profile is installed for {}. Download or import a mod profile first.",
            game.name
        ));
    }
    Ok(())
}

pub fn perform_injection(
    app: &AppHandle,
    pid: u32,
    hwnd: isize,
    uevr_dir: &Path,
    game: &GameDefinition,
    user_settings: &UserGameSettings,
) -> Result<(), String> {
    let runtime_choice = user_settings
        .selected_runtime
        .as_deref()
        .unwrap_or(&game.default_runtime);
    let runtime_dll = if runtime_choice.eq_ignore_ascii_case("openvr") {
        "openvr_api.dll"
    } else {
        "openxr_loader.dll"
    };

    let nullify = user_settings
        .nullify_vr_plugins
        .unwrap_or(game.nullify_vr_plugins);
    let focus = user_settings.focus_game_on_inject.unwrap_or(true);

    // 1. Optional VR plugin nullifier
    if nullify {
        let nullifier_path = uevr_dir.join("UEVRPluginNullifier.dll");
        if nullifier_path.exists() {
            emit_launch(
                app,
                "injecting",
                "Injecting UEVRPluginNullifier.dll...",
                Some(pid),
            );
            let base = inject_dll(pid, &nullifier_path)?;
            call_remote_export_no_args(pid, &nullifier_path, base, "nullify")?;
        }
    }

    // 2. Pre-inject chosen VR runtime DLL (openxr_loader.dll or openvr_api.dll)
    let runtime_path = uevr_dir.join(runtime_dll);
    emit_launch(
        app,
        "injecting",
        format!("Injecting {runtime_dll} into PID {pid}..."),
        Some(pid),
    );
    inject_dll(pid, &runtime_path)?;

    // 3. Update Frontend_RequestedRuntime in %APPDATA%\UnrealVRMod\<profile>\config.txt
    let profile_dir = unreal_vr_mod_dir()?.join(&game.profile_folder_name);
    let _ = set_requested_runtime_in_config(&profile_dir, runtime_dll);

    // 4. Inject UEVRBackend.dll
    let backend_path = uevr_dir.join("UEVRBackend.dll");
    emit_launch(
        app,
        "injecting",
        format!("Injecting UEVRBackend.dll into PID {pid}..."),
        Some(pid),
    );
    inject_dll(pid, &backend_path)?;

    if focus {
        focus_window(hwnd);
    }

    emit_launch(
        app,
        "injected",
        format!("UEVR injected successfully into PID {pid} ({runtime_choice})!"),
        Some(pid),
    );

    Ok(())
}

pub async fn launch_and_inject_game(
    app: AppHandle,
    game: GameDefinition,
    install_dir: PathBuf,
    user_settings: UserGameSettings,
    custom_uevr_dir: Option<String>,
) -> Result<u32, String> {
    let uevr_dir = resolve_uevr_dir(&game, &user_settings, custom_uevr_dir.as_deref())?;
    ensure_mod_profile_installed(&game)?;

    // Check if the game is already running
    if let Some(proc_info) = probe_target_process(&game.target_process_name) {
        if proc_info.already_injected {
            emit_launch(
                &app,
                "injected",
                format!(
                    "{} (PID {}) already has UEVR injected.",
                    game.target_process_name, proc_info.pid
                ),
                Some(proc_info.pid),
            );
            return Ok(proc_info.pid);
        }
        if proc_info.has_d3d && proc_info.hwnd != 0 {
            perform_injection(
                &app,
                proc_info.pid,
                proc_info.hwnd,
                &uevr_dir,
                &game,
                &user_settings,
            )?;
            return Ok(proc_info.pid);
        }
    }

    // Launch the game executable
    let exe_path = install_dir.join(&game.launch_exe_relative);
    if !exe_path.exists() {
        let msg = format!("Game executable not found: {}", exe_path.display());
        emit_launch(&app, "error", &msg, None);
        return Err(msg);
    }

    let args: Vec<String> = if let Some(ref custom) = user_settings.custom_launch_args {
        custom
            .split_whitespace()
            .map(|s| s.to_string())
            .collect()
    } else {
        game.launch_args.clone()
    };

    emit_launch(
        &app,
        "launching",
        format!(
            "Launching {} {}",
            game.launch_exe_relative,
            args.join(" ")
        ),
        None,
    );

    let mut cmd = Command::new(&exe_path);
    cmd.args(&args).current_dir(&install_dir);
    if let Some(app_id) = game.steam_app_id {
        let app_id_str = app_id.to_string();
        cmd.env("SteamAppId", &app_id_str)
            .env("SteamGameId", &app_id_str);
    }
    cmd.spawn().map_err(|e| {
        let msg = format!("Failed to launch {}: {e}", exe_path.display());
        emit_launch(&app, "error", &msg, None);
        msg
    })?;

    // Wait up to 90 seconds for target shipping process + window + D3D11/D3D12
    emit_launch(
        &app,
        "waiting_process",
        format!("Waiting for {} to start...", game.target_process_name),
        None,
    );

    let mut ready_proc = None;
    let mut saw_process = false;
    for _ in 0..180 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if let Some(info) = probe_target_process(&game.target_process_name) {
            if !saw_process {
                saw_process = true;
                emit_launch(
                    &app,
                    "waiting_dx",
                    format!(
                        "Found {} (PID {}), waiting for DirectX & game window...",
                        game.target_process_name, info.pid
                    ),
                    Some(info.pid),
                );
            }
            if info.already_injected {
                emit_launch(
                    &app,
                    "injected",
                    format!("UEVR is already injected in PID {}.", info.pid),
                    Some(info.pid),
                );
                return Ok(info.pid);
            }
            if info.has_d3d && info.hwnd != 0 {
                ready_proc = Some(info);
                break;
            }
        }
    }

    let Some(proc_info) = ready_proc else {
        let msg = format!(
            "Timed out waiting for {} to initialize DirectX.",
            game.target_process_name
        );
        emit_launch(&app, "error", &msg, None);
        return Err(msg);
    };

    let delay_ms = user_settings
        .inject_delay_ms
        .unwrap_or(game.inject_delay_ms);
    if delay_ms > 0 {
        emit_launch(
            &app,
            "delaying",
            format!(
                "DirectX ready! Waiting {:.1}s before injecting UEVR...",
                delay_ms as f64 / 1000.0
            ),
            Some(proc_info.pid),
        );
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
    }

    perform_injection(
        &app,
        proc_info.pid,
        proc_info.hwnd,
        &uevr_dir,
        &game,
        &user_settings,
    )?;

    Ok(proc_info.pid)
}

pub fn inject_into_running_game(
    app: &AppHandle,
    game: &GameDefinition,
    user_settings: &UserGameSettings,
    custom_uevr_dir: Option<&str>,
) -> Result<u32, String> {
    let uevr_dir = resolve_uevr_dir(game, user_settings, custom_uevr_dir)?;
    ensure_mod_profile_installed(game)?;
    let Some(proc_info) = probe_target_process(&game.target_process_name) else {
        return Err(format!(
            "{} is not currently running.",
            game.target_process_name
        ));
    };
    if proc_info.already_injected {
        return Err(format!(
            "UEVR is already injected into {} (PID {}).",
            game.target_process_name, proc_info.pid
        ));
    }
    if !proc_info.has_d3d {
        return Err("Game process has not loaded DirectX (d3d11/d3d12) yet.".to_string());
    }
    perform_injection(
        app,
        proc_info.pid,
        proc_info.hwnd,
        &uevr_dir,
        game,
        user_settings,
    )?;
    Ok(proc_info.pid)
}
