use crate::catalog::app_data_dir;
use crate::releases::{sanitize_tag, DownloadProgress};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter};

pub const LAUNCHER_REPO: &str = "chesjon/VRModLauncher";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherInfo {
    pub version: String,
    pub install_mode: String, // "installed" | "portable" | "dev"
    pub exe_path: String,
    pub repo: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherReleaseInfo {
    pub tag: String,
    pub version: String,
    pub name: String,
    pub body: String,
    pub published_at: String,
    pub prerelease: bool,
    pub setup_url: Option<String>,
    pub setup_asset_name: Option<String>,
    pub setup_size_bytes: u64,
    pub portable_url: Option<String>,
    pub portable_asset_name: Option<String>,
    pub portable_size_bytes: u64,
    pub sha256sums_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    published_at: Option<String>,
    draft: bool,
    prerelease: bool,
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(format!("VRLauncher/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))
}

fn updates_dir() -> Result<PathBuf, String> {
    let dir = app_data_dir()?.join("updates");
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create updates directory: {e}"))?;
    Ok(dir)
}

/// Remove any leftover `.old` executable from a previous portable self-update
/// and clear old downloaded installers from the updates staging folder.
pub fn cleanup_after_update() {
    if let Ok(exe) = std::env::current_exe() {
        let mut old_name = exe.as_os_str().to_os_string();
        old_name.push(".old");
        let old_path = PathBuf::from(old_name);
        if old_path.exists() {
            let _ = fs::remove_file(&old_path);
        }
    }
    if let Ok(dir) = app_data_dir().map(|d| d.join("updates")) {
        if dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_file() {
                        let _ = fs::remove_file(&path);
                    }
                }
            }
        }
    }
}

pub fn detect_install_mode() -> String {
    if cfg!(debug_assertions) {
        return "dev".to_string();
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            // NSIS installer places uninstall.exe right beside the app executable
            if parent.join("uninstall.exe").is_file() {
                return "installed".to_string();
            }
        }
        let lower = exe.to_string_lossy().to_ascii_lowercase();
        if lower.contains("\\program files\\")
            || lower.contains("\\program files (x86)\\")
            || lower.contains("\\appdata\\local\\vr launcher\\")
        {
            return "installed".to_string();
        }
    }
    "portable".to_string()
}

pub fn get_launcher_info() -> LauncherInfo {
    let exe_path = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    LauncherInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        install_mode: detect_install_mode(),
        exe_path,
        repo: LAUNCHER_REPO.to_string(),
    }
}

pub async fn fetch_launcher_releases() -> Result<Vec<LauncherReleaseInfo>, String> {
    let client = http_client()?;
    let url = format!("https://api.github.com/repos/{LAUNCHER_REPO}/releases?per_page=25");
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Failed to reach GitHub Releases: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "GitHub returned HTTP {} while checking launcher releases",
            resp.status()
        ));
    }

    let releases: Vec<GhRelease> = resp
        .json()
        .await
        .map_err(|e| format!("Failed to parse GitHub releases JSON: {e}"))?;

    let mut out = Vec::new();
    for r in releases {
        if r.draft {
            continue;
        }
        let setup_asset = r.assets.iter().find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.ends_with("-setup.exe") || (lower.ends_with(".exe") && lower.contains("setup"))
        });
        let portable_asset = r.assets.iter().find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.ends_with(".zip") && lower.contains("portable")
        });
        let sums_asset = r
            .assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"));

        if setup_asset.is_none() && portable_asset.is_none() {
            continue;
        }

        let version = r
            .tag_name
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_string();

        out.push(LauncherReleaseInfo {
            tag: r.tag_name.clone(),
            version,
            name: r.name.unwrap_or_else(|| r.tag_name.clone()),
            body: r.body.unwrap_or_default(),
            published_at: r.published_at.unwrap_or_default(),
            prerelease: r.prerelease,
            setup_url: setup_asset.map(|a| a.browser_download_url.clone()),
            setup_asset_name: setup_asset.map(|a| a.name.clone()),
            setup_size_bytes: setup_asset.map(|a| a.size).unwrap_or(0),
            portable_url: portable_asset.map(|a| a.browser_download_url.clone()),
            portable_asset_name: portable_asset.map(|a| a.name.clone()),
            portable_size_bytes: portable_asset.map(|a| a.size).unwrap_or(0),
            sha256sums_url: sums_asset.map(|a| a.browser_download_url.clone()),
        });
    }

    Ok(out)
}

fn normalize_asset_name(name: &str) -> String {
    name.trim()
        .to_ascii_lowercase()
        .replace(' ', ".")
}

async fn verify_sha256_against_sums(
    client: &reqwest::Client,
    sums_url: &str,
    asset_name: &str,
    actual_sha: &str,
) -> Result<(), String> {
    let resp = client
        .get(sums_url)
        .send()
        .await
        .map_err(|e| format!("Failed to fetch SHA256SUMS.txt: {e}"))?;

    if !resp.status().is_success() {
        return Ok(());
    }

    let text = resp
        .text()
        .await
        .map_err(|e| format!("Failed to read SHA256SUMS.txt: {e}"))?;

    let wanted = normalize_asset_name(asset_name);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(fname) = parts.next() else {
            continue;
        };
        let fname_clean = fname.trim().trim_start_matches('*');
        if normalize_asset_name(fname_clean) == wanted {
            let expected = hash.trim().to_ascii_lowercase();
            let actual = actual_sha.trim().to_ascii_lowercase();
            if expected != actual {
                return Err(format!(
                    "SHA-256 checksum mismatch for {asset_name}! Expected {expected}, got {actual}."
                ));
            }
            return Ok(());
        }
    }

    Ok(())
}

async fn download_with_progress(
    app: &AppHandle,
    label: &str,
    url: &str,
    dest_path: &Path,
) -> Result<String, String> {
    let client = http_client()?;
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Download request failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Download failed with HTTP {}", resp.status()));
    }

    let total = resp.content_length();
    let mut file = File::create(dest_path)
        .map_err(|e| format!("Failed to create temporary update file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut stream = resp.bytes_stream();
    let mut last_emit = std::time::Instant::now();

    let _ = app.emit(
        "download-progress",
        DownloadProgress {
            id: "launcher:update".to_string(),
            label: label.to_string(),
            downloaded: 0,
            total,
            stage: "downloading".to_string(),
        },
    );

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Error while reading download stream: {e}"))?;
        file.write_all(&chunk)
            .map_err(|e| format!("Error writing update file to disk: {e}"))?;
        hasher.update(&chunk);
        downloaded += chunk.len() as u64;

        if last_emit.elapsed().as_millis() >= 80 {
            let _ = app.emit(
                "download-progress",
                DownloadProgress {
                    id: "launcher:update".to_string(),
                    label: label.to_string(),
                    downloaded,
                    total,
                    stage: "downloading".to_string(),
                },
            );
            last_emit = std::time::Instant::now();
        }
    }

    file.flush()
        .map_err(|e| format!("Failed to flush downloaded update file: {e}"))?;
    Ok(hex::encode(hasher.finalize()))
}

fn extract_exe_from_portable_zip(zip_path: &Path, out_exe: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("Failed to open portable zip: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Invalid portable zip archive: {e}"))?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Failed to read zip entry: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_ascii_lowercase();
        if name.ends_with(".exe") {
            let mut out = File::create(out_exe)
                .map_err(|e| format!("Failed to write new executable: {e}"))?;
            io::copy(&mut entry, &mut out)
                .map_err(|e| format!("Failed to extract executable: {e}"))?;
            out.flush()
                .map_err(|e| format!("Failed to flush extracted executable: {e}"))?;
            return Ok(());
        }
    }

    Err("Portable ZIP did not contain an .exe file.".to_string())
}

/// Download and install a specific launcher release from GitHub Releases.
/// Supports both forward updates (for portable builds) and rollbacks to any
/// previous GitHub Release (for both installed NSIS and portable builds).
pub async fn install_launcher_release(
    app: &AppHandle,
    tag: &str,
    download_url: &str,
    asset_name: &str,
    sha256sums_url: Option<&str>,
    use_portable_swap: bool,
) -> Result<(), String> {
    let staging_dir = updates_dir()?;
    let safe_name = sanitize_tag(asset_name);
    let temp_file = staging_dir.join(format!("{}_{}", sanitize_tag(tag), safe_name));
    let label = format!("VR Mod Launcher {tag}");

    let actual_sha = download_with_progress(app, &label, download_url, &temp_file).await?;

    if let Some(sums_url) = sha256sums_url {
        let _ = app.emit(
            "download-progress",
            DownloadProgress {
                id: "launcher:update".to_string(),
                label: label.clone(),
                downloaded: 0,
                total: None,
                stage: "verifying".to_string(),
            },
        );
        let client = http_client()?;
        if let Err(err) = verify_sha256_against_sums(&client, sums_url, asset_name, &actual_sha).await {
            let _ = fs::remove_file(&temp_file);
            return Err(err);
        }
    }

    let _ = app.emit(
        "download-progress",
        DownloadProgress {
            id: "launcher:update".to_string(),
            label: label.clone(),
            downloaded: 0,
            total: None,
            stage: "extracting".to_string(),
        },
    );

    if use_portable_swap {
        let current_exe = std::env::current_exe()
            .map_err(|e| format!("Could not locate current executable: {e}"))?;
        let parent = current_exe
            .parent()
            .ok_or_else(|| "Current executable has no parent directory".to_string())?;

        let new_exe = parent.join("vr-launcher.exe.new");
        let mut old_name = current_exe.as_os_str().to_os_string();
        old_name.push(".old");
        let old_exe = PathBuf::from(old_name);

        if new_exe.exists() {
            let _ = fs::remove_file(&new_exe);
        }
        if old_exe.exists() {
            let _ = fs::remove_file(&old_exe);
        }

        extract_exe_from_portable_zip(&temp_file, &new_exe)?;
        let _ = fs::remove_file(&temp_file);

        // Windows allows renaming a running executable on the same volume
        fs::rename(&current_exe, &old_exe).map_err(|e| {
            let _ = fs::remove_file(&new_exe);
            format!(
                "Could not replace portable executable (folder may be read-only): {e}"
            )
        })?;

        if let Err(e) = fs::rename(&new_exe, &current_exe) {
            // Attempt to restore original executable
            let _ = fs::rename(&old_exe, &current_exe);
            return Err(format!("Failed to finalize portable update: {e}"));
        }

        let _ = app.emit(
            "download-progress",
            DownloadProgress {
                id: "launcher:update".to_string(),
                label,
                downloaded: 0,
                total: None,
                stage: "done".to_string(),
            },
        );

        std::process::Command::new(&current_exe)
            .spawn()
            .map_err(|e| format!("Updated executable, but failed to relaunch: {e}"))?;

        app.exit(0);
        return Ok(());
    }

    // Installed mode: launch the NSIS setup executable in passive mode (/P)
    // and exit immediately so the installer can replace files cleanly and relaunch.
    std::process::Command::new(&temp_file)
        .arg("/P")
        .spawn()
        .map_err(|e| format!("Failed to launch installer {}: {e}", temp_file.display()))?;

    let _ = app.emit(
        "download-progress",
        DownloadProgress {
            id: "launcher:update".to_string(),
            label,
            downloaded: 0,
            total: None,
            stage: "done".to_string(),
        },
    );

    app.exit(0);
    Ok(())
}
