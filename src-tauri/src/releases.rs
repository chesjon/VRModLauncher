use crate::catalog::{uevr_root_dir, unreal_vr_mod_dir, GameDefinition};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    pub id: String,
    pub label: String,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub stage: String, // "downloading" | "verifying" | "extracting" | "done" | "error"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UevrReleaseInfo {
    pub tag: String,
    pub display_name: String,
    pub source: String,  // "praydog" | "joeyhodge"
    pub channel: String, // "nightly" | "stable" | "fork"
    pub published_at: String,
    pub download_url: String,
    pub sha256_url: Option<String>,
    pub size_bytes: u64,
    pub installed: bool,
    pub dlls_healthy: bool,
    pub install_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModReleaseInfo {
    pub tag: String,
    pub name: String,
    pub body: String,
    pub published_at: String,
    pub download_url: String,
    pub asset_name: String,
    pub size_bytes: u64,
    pub prerelease: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledModStatus {
    pub profile_dir: String,
    pub profile_exists: bool,
    pub installed_version: Option<String>,
    pub source: Option<String>, // "github" | "local" | "existing"
    pub installed_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    published_at: Option<String>,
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
        .user_agent("VRLauncher/0.1.0")
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))
}

pub fn sanitize_tag(tag: &str) -> String {
    tag.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn uevr_version_dir(tag: &str) -> Result<PathBuf, String> {
    Ok(uevr_root_dir()?.join(sanitize_tag(tag)))
}

pub fn find_uevr_backend_dir(base_dir: &Path) -> Option<PathBuf> {
    if base_dir.join("UEVRBackend.dll").exists() {
        return Some(base_dir.to_path_buf());
    }
    // Some zips nest inside a single subfolder
    if let Ok(entries) = fs::read_dir(base_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && path.join("UEVRBackend.dll").exists() {
                return Some(path);
            }
        }
    }
    None
}

pub fn check_uevr_dlls_healthy(dir: &Path) -> bool {
    if let Some(actual) = find_uevr_backend_dir(dir) {
        actual.join("UEVRBackend.dll").exists()
            && (actual.join("openxr_loader.dll").exists()
                || actual.join("openvr_api.dll").exists())
    } else {
        false
    }
}

pub fn check_uevr_dlls_healthy_for_runtime(dir: &Path, runtime: &str) -> bool {
    let runtime_dll = if runtime.eq_ignore_ascii_case("openvr") {
        "openvr_api.dll"
    } else {
        "openxr_loader.dll"
    };
    if let Some(actual) = find_uevr_backend_dir(dir) {
        actual.join("UEVRBackend.dll").exists() && actual.join(runtime_dll).exists()
    } else {
        false
    }
}

fn format_uevr_display_name(tag: &str, channel: &str, published_at: &str) -> String {
    let date = published_at.split('T').next().unwrap_or("");
    let suffix = if date.is_empty() {
        String::new()
    } else {
        format!(" • {date}")
    };
    if channel == "nightly" {
        // e.g. nightly-01143-4ee5c6b6162... -> Nightly #01143 (4ee5c6b) • 2026-08-30
        let parts: Vec<&str> = tag.split('-').collect();
        if parts.len() >= 3 {
            let num = parts[1];
            let hash = &parts[2][..parts[2].len().min(7)];
            return format!("Nightly #{num} ({hash}){suffix}");
        }
        format!("{tag}{suffix}")
    } else if channel == "fork" {
        let raw = tag.strip_prefix("joeyhodge-").unwrap_or(tag);
        format!("{raw}{suffix}")
    } else {
        format!("Stable v{tag}{suffix}")
    }
}

fn format_joeyhodge_display_name(tag: &str, name: Option<&str>, published_at: &str) -> String {
    let date = published_at.split('T').next().unwrap_or("");
    let title = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(tag);
    if date.is_empty() {
        title.to_string()
    } else {
        format!("{title} • {date}")
    }
}

fn pick_joeyhodge_zip_asset(assets: &[GhAsset]) -> Option<&GhAsset> {
    // Prefer standard uevr.zip over DIBRMONOuevr.zip / MONODIBRuevr.zip
    assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("uevr.zip"))
        .or_else(|| {
            assets.iter().find(|a| {
                let lower = a.name.to_ascii_lowercase();
                lower.ends_with(".zip") && !lower.contains("dibr")
            })
        })
}

async fn fetch_gh_releases(client: &reqwest::Client, url: &str) -> Vec<GhRelease> {
    if let Ok(resp) = client.get(url).send().await {
        if resp.status().is_success() {
            if let Ok(releases) = resp.json::<Vec<GhRelease>>().await {
                return releases;
            }
        }
    }
    Vec::new()
}

pub async fn fetch_uevr_releases() -> Result<Vec<UevrReleaseInfo>, String> {
    let client = http_client()?;
    let mut results = Vec::new();

    let nightly_url = "https://api.github.com/repos/praydog/UEVR-nightly/releases?per_page=15";
    let stable_url = "https://api.github.com/repos/praydog/UEVR/releases?per_page=5";
    let joeyhodge_url = "https://api.github.com/repos/joeyhodge/UEVR/releases?per_page=15";

    let (nightly_releases, stable_releases, joeyhodge_releases) = tokio::join!(
        fetch_gh_releases(&client, nightly_url),
        fetch_gh_releases(&client, stable_url),
        fetch_gh_releases(&client, joeyhodge_url),
    );

    // Praydog nightlies
    for r in nightly_releases {
        let zip_asset = r
            .assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(".zip"));
        let sha_asset = r
            .assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(".sha256"));
        if let Some(zip) = zip_asset {
            let published = r.published_at.unwrap_or_default();
            let dir = uevr_version_dir(&r.tag_name).ok();
            let installed = dir.as_ref().map(|d| d.exists()).unwrap_or(false);
            let healthy = dir
                .as_ref()
                .map(|d| check_uevr_dlls_healthy(d))
                .unwrap_or(false);
            results.push(UevrReleaseInfo {
                display_name: format_uevr_display_name(&r.tag_name, "nightly", &published),
                tag: r.tag_name,
                source: "praydog".to_string(),
                channel: "nightly".to_string(),
                published_at: published,
                download_url: zip.browser_download_url.clone(),
                sha256_url: sha_asset.map(|s| s.browser_download_url.clone()),
                size_bytes: zip.size,
                installed,
                dlls_healthy: healthy,
                install_dir: if installed {
                    dir.map(|d| d.to_string_lossy().to_string())
                } else {
                    None
                },
            });
        }
    }

    // Praydog stable releases
    for r in stable_releases {
        let zip_asset = r
            .assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(".zip"));
        let sha_asset = r
            .assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(".sha256"));
        if let Some(zip) = zip_asset {
            let published = r.published_at.unwrap_or_default();
            let dir = uevr_version_dir(&r.tag_name).ok();
            let installed = dir.as_ref().map(|d| d.exists()).unwrap_or(false);
            let healthy = dir
                .as_ref()
                .map(|d| check_uevr_dlls_healthy(d))
                .unwrap_or(false);
            results.push(UevrReleaseInfo {
                display_name: format_uevr_display_name(&r.tag_name, "stable", &published),
                tag: r.tag_name,
                source: "praydog".to_string(),
                channel: "stable".to_string(),
                published_at: published,
                download_url: zip.browser_download_url.clone(),
                sha256_url: sha_asset.map(|s| s.browser_download_url.clone()),
                size_bytes: zip.size,
                installed,
                dlls_healthy: healthy,
                install_dir: if installed {
                    dir.map(|d| d.to_string_lossy().to_string())
                } else {
                    None
                },
            });
        }
    }

    // Joey Hodge fork releases (joeyhodge/UEVR)
    for r in joeyhodge_releases {
        let zip_asset = pick_joeyhodge_zip_asset(&r.assets);
        let sha_asset = r
            .assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(".sha256"));
        if let Some(zip) = zip_asset {
            let published = r.published_at.unwrap_or_default();
            let prefixed_tag = format!("joeyhodge-{}", r.tag_name);
            let dir = uevr_version_dir(&prefixed_tag).ok();
            let installed = dir.as_ref().map(|d| d.exists()).unwrap_or(false);
            let healthy = dir
                .as_ref()
                .map(|d| check_uevr_dlls_healthy(d))
                .unwrap_or(false);
            results.push(UevrReleaseInfo {
                display_name: format_joeyhodge_display_name(
                    &r.tag_name,
                    r.name.as_deref(),
                    &published,
                ),
                tag: prefixed_tag,
                source: "joeyhodge".to_string(),
                channel: "fork".to_string(),
                published_at: published,
                download_url: zip.browser_download_url.clone(),
                sha256_url: sha_asset.map(|s| s.browser_download_url.clone()),
                size_bytes: zip.size,
                installed,
                dlls_healthy: healthy,
                install_dir: if installed {
                    dir.map(|d| d.to_string_lossy().to_string())
                } else {
                    None
                },
            });
        }
    }

    // Merge any locally installed versions not present in the latest fetched pages
    if let Ok(local_versions) = list_installed_uevr_versions() {
        for local in local_versions {
            if !results.iter().any(|r| r.tag == local.tag) {
                results.push(local);
            }
        }
    }

    if results.is_empty() {
        return Err(
            "Could not fetch UEVR releases from GitHub (rate limited or offline).".to_string(),
        );
    }

    Ok(results)
}

pub fn list_installed_uevr_versions() -> Result<Vec<UevrReleaseInfo>, String> {
    let root = uevr_root_dir()?;
    let mut installed = Vec::new();

    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let tag = entry.file_name().to_string_lossy().to_string();
                let (source, channel) = if tag.starts_with("joeyhodge-") {
                    ("joeyhodge", "fork")
                } else if tag.starts_with("nightly") {
                    ("praydog", "nightly")
                } else {
                    ("praydog", "stable")
                };
                let healthy = check_uevr_dlls_healthy(&path);
                installed.push(UevrReleaseInfo {
                    display_name: format_uevr_display_name(&tag, channel, ""),
                    tag,
                    source: source.to_string(),
                    channel: channel.to_string(),
                    published_at: String::new(),
                    download_url: String::new(),
                    sha256_url: None,
                    size_bytes: 0,
                    installed: true,
                    dlls_healthy: healthy,
                    install_dir: Some(path.to_string_lossy().to_string()),
                });
            }
        }
    }

    Ok(installed)
}

async fn download_to_file(
    app: &AppHandle,
    id: &str,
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
        .map_err(|e| format!("Failed to create temporary file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut stream = resp.bytes_stream();
    let mut last_emit = std::time::Instant::now();

    let _ = app.emit(
        "download-progress",
        DownloadProgress {
            id: id.to_string(),
            label: label.to_string(),
            downloaded: 0,
            total,
            stage: "downloading".to_string(),
        },
    );

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Error while reading download stream: {e}"))?;
        file.write_all(&chunk)
            .map_err(|e| format!("Error writing to disk: {e}"))?;
        hasher.update(&chunk);
        downloaded += chunk.len() as u64;

        if last_emit.elapsed().as_millis() >= 80 {
            let _ = app.emit(
                "download-progress",
                DownloadProgress {
                    id: id.to_string(),
                    label: label.to_string(),
                    downloaded,
                    total,
                    stage: "downloading".to_string(),
                },
            );
            last_emit = std::time::Instant::now();
        }
    }

    file.flush().map_err(|e| format!("Failed to flush file: {e}"))?;
    Ok(hex::encode(hasher.finalize()))
}

pub async fn download_and_install_uevr(
    app: &AppHandle,
    tag: &str,
    download_url: &str,
    sha256_url: Option<&str>,
) -> Result<String, String> {
    let target_dir = uevr_version_dir(tag)?;
    let temp_zip = uevr_root_dir()?.join(format!("{}.zip.tmp", sanitize_tag(tag)));

    let actual_sha = download_to_file(
        app,
        &format!("uevr:{tag}"),
        &format!("UEVR {tag}"),
        download_url,
        &temp_zip,
    )
    .await?;

    // Verify SHA-256 if provided
    if let Some(sha_url) = sha256_url {
        let _ = app.emit(
            "download-progress",
            DownloadProgress {
                id: format!("uevr:{tag}"),
                label: format!("UEVR {tag}"),
                downloaded: 0,
                total: None,
                stage: "verifying".to_string(),
            },
        );
        let client = http_client()?;
        if let Ok(resp) = client.get(sha_url).send().await {
            if resp.status().is_success() {
                if let Ok(text) = resp.text().await {
                    let expected = text
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if !expected.is_empty() && expected != actual_sha.to_ascii_lowercase() {
                        let _ = fs::remove_file(&temp_zip);
                        return Err(format!(
                            "SHA-256 verification failed! Expected {expected}, got {actual_sha}"
                        ));
                    }
                }
            }
        }
    }

    // Extract
    let _ = app.emit(
        "download-progress",
        DownloadProgress {
            id: format!("uevr:{tag}"),
            label: format!("UEVR {tag}"),
            downloaded: 0,
            total: None,
            stage: "extracting".to_string(),
        },
    );

    if target_dir.exists() {
        let _ = fs::remove_dir_all(&target_dir);
    }
    fs::create_dir_all(&target_dir)
        .map_err(|e| format!("Failed to create UEVR target dir: {e}"))?;

    extract_zip_plain(&temp_zip, &target_dir)?;
    let _ = fs::remove_file(&temp_zip);

    if !check_uevr_dlls_healthy(&target_dir) {
        return Err(
            "UEVR extracted, but UEVRBackend.dll is missing! Windows Defender may have quarantined it — add an exclusion for the VRLauncher folder."
                .to_string(),
        );
    }

    let _ = app.emit(
        "download-progress",
        DownloadProgress {
            id: format!("uevr:{tag}"),
            label: format!("UEVR {tag}"),
            downloaded: 0,
            total: None,
            stage: "done".to_string(),
        },
    );

    Ok(target_dir.to_string_lossy().to_string())
}

fn extract_zip_plain(zip_path: &Path, target_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("Failed to open zip: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Invalid zip archive: {e}"))?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Failed to read zip entry: {e}"))?;
        let Some(rel_path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        let out_path = target_dir.join(rel_path);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)
                .map_err(|e| format!("Failed to create directory: {e}"))?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create parent dir: {e}"))?;
            }
            let mut out_file = File::create(&out_path)
                .map_err(|e| format!("Failed to create extracted file: {e}"))?;
            io::copy(&mut entry, &mut out_file)
                .map_err(|e| format!("Failed to write extracted file: {e}"))?;
        }
    }
    Ok(())
}

pub async fn fetch_mod_releases(repo: &str) -> Result<Vec<ModReleaseInfo>, String> {
    let client = http_client()?;
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=25");
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Failed to reach GitHub: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "GitHub returned HTTP {} for repo {repo}",
            resp.status()
        ));
    }

    let releases: Vec<GhRelease> = resp
        .json()
        .await
        .map_err(|e| format!("Failed to parse GitHub releases JSON: {e}"))?;

    let mut out = Vec::new();
    for r in releases {
        if let Some(zip_asset) = r
            .assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(".zip"))
        {
            out.push(ModReleaseInfo {
                tag: r.tag_name.clone(),
                name: r.name.unwrap_or_else(|| r.tag_name.clone()),
                body: r.body.unwrap_or_default(),
                published_at: r.published_at.unwrap_or_default(),
                download_url: zip_asset.browser_download_url.clone(),
                asset_name: zip_asset.name.clone(),
                size_bytes: zip_asset.size,
                prerelease: r.prerelease,
            });
        }
    }

    Ok(out)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionMarker {
    version: String,
    source: String,
    installed_at: String,
}

fn dir_has_entries(dir: &Path) -> bool {
    dir.is_dir()
        && fs::read_dir(dir)
            .map(|mut it| it.next().is_some())
            .unwrap_or(false)
}

pub fn is_valid_mod_profile(profile_dir: &Path) -> bool {
    if !profile_dir.is_dir() {
        return false;
    }
    profile_dir.join(".vrlauncher-version.json").is_file()
        || profile_dir.join("ProfileMeta.json").is_file()
        || dir_has_entries(&profile_dir.join("scripts"))
        || dir_has_entries(&profile_dir.join("plugins"))
}

pub fn get_installed_mod_status(game: &GameDefinition) -> Result<InstalledModStatus, String> {
    let profile_dir = unreal_vr_mod_dir()?.join(&game.profile_folder_name);
    let profile_exists = is_valid_mod_profile(&profile_dir);

    if !profile_exists {
        return Ok(InstalledModStatus {
            profile_dir: profile_dir.to_string_lossy().to_string(),
            profile_exists: false,
            installed_version: None,
            source: None,
            installed_at: None,
        });
    }

    let marker_path = profile_dir.join(".vrlauncher-version.json");
    if let Ok(raw) = fs::read_to_string(&marker_path) {
        if let Ok(marker) = serde_json::from_str::<VersionMarker>(&raw) {
            return Ok(InstalledModStatus {
                profile_dir: profile_dir.to_string_lossy().to_string(),
                profile_exists: true,
                installed_version: Some(marker.version),
                source: Some(marker.source),
                installed_at: Some(marker.installed_at),
            });
        }
    }

    // Fallback: read UEVR ProfileMeta.json remarks if present
    let meta_path = profile_dir.join("ProfileMeta.json");
    let mut detected_ver = None;
    if let Ok(raw) = fs::read_to_string(&meta_path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(remarks) = val.get("remarks").and_then(|v| v.as_str()) {
                if !remarks.trim().is_empty() {
                    detected_ver = Some(remarks.trim().to_string());
                }
            }
        }
    }

    Ok(InstalledModStatus {
        profile_dir: profile_dir.to_string_lossy().to_string(),
        profile_exists: true,
        installed_version: detected_ver.or_else(|| Some("Existing profile".to_string())),
        source: Some("existing".to_string()),
        installed_at: None,
    })
}

pub async fn download_and_install_mod(
    app: &AppHandle,
    game: &GameDefinition,
    version_label: &str,
    download_url: &str,
) -> Result<InstalledModStatus, String> {
    let temp_zip = crate::catalog::app_data_dir()?.join(format!(
        "mod-{}-{}.zip.tmp",
        sanitize_tag(&game.id),
        sanitize_tag(version_label)
    ));

    download_to_file(
        app,
        &format!("mod:{}", game.id),
        &format!("{} {}", game.name, version_label),
        download_url,
        &temp_zip,
    )
    .await?;

    let _ = app.emit(
        "download-progress",
        DownloadProgress {
            id: format!("mod:{}", game.id),
            label: format!("{} {}", game.name, version_label),
            downloaded: 0,
            total: None,
            stage: "extracting".to_string(),
        },
    );

    let res = install_mod_from_zip_path(game, &temp_zip, version_label, "github");
    let _ = fs::remove_file(&temp_zip);

    let status = res?;
    let _ = app.emit(
        "download-progress",
        DownloadProgress {
            id: format!("mod:{}", game.id),
            label: format!("{} {}", game.name, version_label),
            downloaded: 0,
            total: None,
            stage: "done".to_string(),
        },
    );
    Ok(status)
}

fn collect_preserved_files(
    profile_dir: &Path,
    preserved_paths: &[String],
) -> HashMap<PathBuf, Vec<u8>> {
    fn collect_dir_recursive(base: &Path, dir: &Path, out: &mut HashMap<PathBuf, Vec<u8>>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    collect_dir_recursive(base, &path, out);
                } else if path.is_file() {
                    if let (Ok(rel), Ok(bytes)) = (path.strip_prefix(base), fs::read(&path)) {
                        out.insert(rel.to_path_buf(), bytes);
                    }
                }
            }
        }
    }

    let mut preserved = HashMap::new();
    if !profile_dir.is_dir() {
        return preserved;
    }
    for rel in preserved_paths {
        let rel_path = PathBuf::from(rel);
        let full = profile_dir.join(&rel_path);
        if full.is_file() {
            if let Ok(bytes) = fs::read(&full) {
                preserved.insert(rel_path, bytes);
            }
        } else if full.is_dir() {
            collect_dir_recursive(profile_dir, &full, &mut preserved);
        }
    }
    preserved
}

fn clear_dir_contents(dir: &Path) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("Failed to read directory {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Failed to read directory entry: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            fs::remove_dir_all(&path).map_err(|e| {
                format!(
                    "Failed to remove old folder {} (is the game or another app using it?): {e}",
                    path.display()
                )
            })?;
        } else {
            fs::remove_file(&path).map_err(|e| {
                format!(
                    "Failed to remove old file {} (is the game or another app using it?): {e}",
                    path.display()
                )
            })?;
        }
    }
    Ok(())
}

fn move_dir_contents(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst)
        .map_err(|e| format!("Failed to create destination dir {}: {e}", dst.display()))?;
    let entries = fs::read_dir(src)
        .map_err(|e| format!("Failed to read staging dir {}: {e}", src.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Failed to read staging entry: {e}"))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        fs::rename(&from, &to).map_err(|e| {
            format!(
                "Failed to move {} into {}: {e}",
                from.display(),
                dst.display()
            )
        })?;
    }
    Ok(())
}

fn replace_profile_dir_from_staging(profile_dir: &Path, staging_dir: &Path) -> Result<(), String> {
    let parent = profile_dir
        .parent()
        .ok_or_else(|| "Invalid profile directory path".to_string())?;
    let folder_name = profile_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("profile");

    if !profile_dir.exists() {
        return fs::rename(staging_dir, profile_dir)
            .map_err(|e| format!("Failed to move staged mod into profile directory: {e}"));
    }

    // Prefer an atomic directory swap so the profile is never left half-written.
    let backup_dir = parent.join(format!(".vrlauncher-backup-{folder_name}"));
    if backup_dir.exists() {
        let _ = fs::remove_dir_all(&backup_dir);
    }

    match fs::rename(profile_dir, &backup_dir) {
        Ok(()) => match fs::rename(staging_dir, profile_dir) {
            Ok(()) => {
                let _ = fs::remove_dir_all(&backup_dir);
                Ok(())
            }
            Err(e) => {
                // Roll back so the user does not lose their existing profile
                let _ = fs::rename(&backup_dir, profile_dir);
                Err(format!(
                    "Failed to finalize mod profile swap (previous profile restored): {e}"
                ))
            }
        },
        Err(_) => {
            // Fallback when the profile folder itself is held open (e.g. Windows Explorer):
            // wipe all children inside profile_dir and move the staged contents in.
            clear_dir_contents(profile_dir)?;
            move_dir_contents(staging_dir, profile_dir)?;
            let _ = fs::remove_dir_all(staging_dir);
            Ok(())
        }
    }
}

fn install_mod_from_zip_to_dir(
    profile_dir: &Path,
    profile_folder_name: &str,
    preserved_profile_files: &[String],
    zip_path: &Path,
    version_label: &str,
    source: &str,
) -> Result<(), String> {
    let parent = profile_dir
        .parent()
        .ok_or_else(|| "Invalid profile directory path".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create UnrealVRMod parent directory: {e}"))?;

    // Open and validate the zip archive before touching the existing profile
    let file = File::open(zip_path).map_err(|e| format!("Failed to open mod zip: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Invalid mod zip archive: {e}"))?;

    // Detect if all entries share a single top-level folder matching the profile folder name
    // (or any single wrapper folder containing config.txt / plugins / scripts)
    let strip_prefix: Option<String> = {
        let mut top_dirs = std::collections::HashSet::new();
        let mut has_root_file = false;
        for i in 0..archive.len() {
            if let Ok(entry) = archive.by_index(i) {
                if let Some(p) = entry.enclosed_name() {
                    let mut comps = p.components();
                    if let Some(first) = comps.next() {
                        if comps.next().is_some() || entry.is_dir() {
                            top_dirs.insert(first.as_os_str().to_string_lossy().to_string());
                        } else {
                            has_root_file = true;
                        }
                    }
                }
            }
        }
        if !has_root_file && top_dirs.len() == 1 {
            let only = top_dirs.into_iter().next().unwrap();
            let lower = only.to_ascii_lowercase();
            let expected = profile_folder_name.to_ascii_lowercase();
            // Strip if it matches profile folder or is clearly a wrapper (not plugins/scripts/data/uobjecthook)
            if lower == expected
                || (!matches!(
                    lower.as_str(),
                    "plugins" | "scripts" | "data" | "uobjecthook" | "upscale" | "shader_overrides"
                ))
            {
                Some(only)
            } else {
                None
            }
        } else {
            None
        }
    };

    // Back up user settings files before replacing the profile
    let preserved = collect_preserved_files(profile_dir, preserved_profile_files);

    // Extract into a clean sibling staging directory so we perform a full replace
    // without leaving stale files behind, and without risking data loss if extraction fails.
    let staging_dir = parent.join(format!(
        ".vrlauncher-staging-{}",
        sanitize_tag(profile_folder_name)
    ));
    if staging_dir.exists() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    fs::create_dir_all(&staging_dir)
        .map_err(|e| format!("Failed to create staging directory: {e}"))?;

    let extract_result: Result<(), String> = (|| {
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| format!("Failed to read mod zip entry: {e}"))?;
            let Some(raw_rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                continue;
            };

            let rel_path = if let Some(ref prefix) = strip_prefix {
                match raw_rel.strip_prefix(prefix) {
                    Ok(stripped) if !stripped.as_os_str().is_empty() => stripped.to_path_buf(),
                    _ => continue,
                }
            } else {
                raw_rel
            };

            let out_path = staging_dir.join(&rel_path);
            if entry.is_dir() {
                fs::create_dir_all(&out_path)
                    .map_err(|e| format!("Failed to create dir: {e}"))?;
            } else {
                if let Some(out_parent) = out_path.parent() {
                    fs::create_dir_all(out_parent)
                        .map_err(|e| format!("Failed to create parent dir: {e}"))?;
                }
                let mut out_file = File::create(&out_path)
                    .map_err(|e| format!("Failed to write {}: {e}", out_path.display()))?;
                io::copy(&mut entry, &mut out_file)
                    .map_err(|e| format!("Failed to extract {}: {e}", out_path.display()))?;
            }
        }

        // Restore preserved user settings into the staged profile (never overwrite user settings)
        for (rel, bytes) in &preserved {
            let full = staging_dir.join(rel);
            if let Some(out_parent) = full.parent() {
                fs::create_dir_all(out_parent)
                    .map_err(|e| format!("Failed to create preserved config dir: {e}"))?;
            }
            fs::write(&full, bytes)
                .map_err(|e| format!("Failed to restore user settings {}: {e}", rel.display()))?;
        }

        // Write version marker
        let marker = VersionMarker {
            version: version_label.to_string(),
            source: source.to_string(),
            installed_at: format!("{:?}", std::time::SystemTime::now()),
        };
        let json = serde_json::to_string_pretty(&marker)
            .map_err(|e| format!("Failed to serialize version marker: {e}"))?;
        fs::write(staging_dir.join(".vrlauncher-version.json"), json)
            .map_err(|e| format!("Failed to write version marker: {e}"))?;

        Ok(())
    })();

    if let Err(err) = extract_result {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    if let Err(err) = replace_profile_dir_from_staging(profile_dir, &staging_dir) {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    Ok(())
}

pub fn install_mod_from_zip_path(
    game: &GameDefinition,
    zip_path: &Path,
    version_label: &str,
    source: &str,
) -> Result<InstalledModStatus, String> {
    if crate::injector::probe_target_process(&game.target_process_name).is_some() {
        return Err(format!(
            "Cannot update mod while {} is running. Please close the game first.",
            game.name
        ));
    }

    let profile_dir = unreal_vr_mod_dir()?.join(&game.profile_folder_name);
    install_mod_from_zip_to_dir(
        &profile_dir,
        &game.profile_folder_name,
        &game.preserved_profile_files,
        zip_path,
        version_label,
        source,
    )?;

    get_installed_mod_status(game)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    use zip::write::SimpleFileOptions;

    fn make_temp_test_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("vrlauncher-test-{name}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn create_zip(zip_path: &Path, files: &[(&str, &str)]) {
        let file = File::create(zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let opts = SimpleFileOptions::default();
        for (path, content) in files {
            writer.start_file(*path, opts).unwrap();
            writer.write_all(content.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn full_replace_removes_stale_files_and_preserves_user_settings() {
        let root = make_temp_test_dir("replace");
        let profile_dir = root.join("InsurgencyClient-Win64-Shipping");
        fs::create_dir_all(profile_dir.join("scripts/old_dir")).unwrap();
        fs::create_dir_all(profile_dir.join("data/bodyrig")).unwrap();

        // Pre-existing stale files and user settings
        fs::write(profile_dir.join("scripts/old_script.lua"), "old").unwrap();
        fs::write(profile_dir.join("scripts/old_dir/obsolete.lua"), "obsolete").unwrap();
        fs::write(
            profile_dir.join("data/insurgency-config.json"),
            r#"{"PlayerHeight": 190.0}"#,
        )
        .unwrap();
        fs::write(
            profile_dir.join("data/bodyrig/custom.json"),
            r#"{"custom": true}"#,
        )
        .unwrap();

        // New mod zip ships a default insurgency-config.json and new scripts,
        // but does NOT include old_script.lua, old_dir, or data/bodyrig/custom.json
        let zip_path = root.join("mod-v0.2.7.zip");
        create_zip(
            &zip_path,
            &[
                ("scripts/new_script.lua", "new"),
                ("data/insurgency-config.json", r#"{"PlayerHeight": 175.0}"#),
                ("config.txt", "VR_RenderingMethod=0"),
            ],
        );

        let preserved = vec![
            "data/insurgency-config.json".to_string(),
            "data/bodyrig/custom.json".to_string(),
        ];

        install_mod_from_zip_to_dir(
            &profile_dir,
            "InsurgencyClient-Win64-Shipping",
            &preserved,
            &zip_path,
            "v0.2.7",
            "github",
        )
        .unwrap();

        // Stale files and folders must be gone
        assert!(!profile_dir.join("scripts/old_script.lua").exists());
        assert!(!profile_dir.join("scripts/old_dir").exists());

        // New files must be present
        assert_eq!(
            fs::read_to_string(profile_dir.join("scripts/new_script.lua")).unwrap(),
            "new"
        );
        assert_eq!(
            fs::read_to_string(profile_dir.join("config.txt")).unwrap(),
            "VR_RenderingMethod=0"
        );

        // User settings must NOT have been overwritten by zip defaults
        assert_eq!(
            fs::read_to_string(profile_dir.join("data/insurgency-config.json")).unwrap(),
            r#"{"PlayerHeight": 190.0}"#
        );
        // Preserved user settings not in zip must still survive
        assert_eq!(
            fs::read_to_string(profile_dir.join("data/bodyrig/custom.json")).unwrap(),
            r#"{"custom": true}"#
        );

        // Version marker updated
        let marker: VersionMarker = serde_json::from_str(
            &fs::read_to_string(profile_dir.join(".vrlauncher-version.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(marker.version, "v0.2.7");
        assert_eq!(marker.source, "github");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_zip_leaves_existing_profile_intact() {
        let root = make_temp_test_dir("corrupt");
        let profile_dir = root.join("SpeciesUnknown-Win64-Shipping");
        fs::create_dir_all(profile_dir.join("data")).unwrap();
        fs::write(
            profile_dir.join("data/speciesunknown-v2-config.json"),
            r#"{"keep": true}"#,
        )
        .unwrap();

        let bad_zip = root.join("corrupt.zip");
        fs::write(&bad_zip, "not a zip file").unwrap();

        let err = install_mod_from_zip_to_dir(
            &profile_dir,
            "SpeciesUnknown-Win64-Shipping",
            &["data/speciesunknown-v2-config.json".to_string()],
            &bad_zip,
            "v0.2.0",
            "github",
        );
        assert!(err.is_err());
        assert_eq!(
            fs::read_to_string(profile_dir.join("data/speciesunknown-v2-config.json")).unwrap(),
            r#"{"keep": true}"#
        );

        let _ = fs::remove_dir_all(&root);
    }
}
