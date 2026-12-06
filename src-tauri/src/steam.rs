use std::fs;
use std::path::{Path, PathBuf};

#[cfg(windows)]
fn get_steam_path() -> Option<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
        HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, REG_VALUE_TYPE,
    };

    fn read_reg_sz(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
        let subkey_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let value_w: Vec<u16> = value_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(root, PCWSTR(subkey_w.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
                return None;
            }

            let mut data_type = REG_VALUE_TYPE::default();
            let mut buf_size: u32 = 0;
            let res = RegQueryValueExW(
                hkey,
                PCWSTR(value_w.as_ptr()),
                None,
                Some(&mut data_type),
                None,
                Some(&mut buf_size),
            );
            if res.is_err() || data_type != REG_SZ || buf_size == 0 {
                let _ = RegCloseKey(hkey);
                return None;
            }

            let mut buf: Vec<u8> = vec![0u8; buf_size as usize];
            let res = RegQueryValueExW(
                hkey,
                PCWSTR(value_w.as_ptr()),
                None,
                Some(&mut data_type),
                Some(buf.as_mut_ptr()),
                Some(&mut buf_size),
            );
            let _ = RegCloseKey(hkey);
            if res.is_err() {
                return None;
            }

            let u16_slice: Vec<u16> = buf
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let end = u16_slice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(u16_slice.len());
            Some(String::from_utf16_lossy(&u16_slice[..end]))
        }
    }

    fn normalize_path(raw: &str) -> PathBuf {
        PathBuf::from(raw.trim().replace('/', "\\"))
    }

    if let Some(p) = read_reg_sz(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\WOW6432Node\Valve\Steam",
        "InstallPath",
    ) {
        let pb = normalize_path(&p);
        if pb.exists() {
            return Some(pb);
        }
    }
    if let Some(p) = read_reg_sz(HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam", "InstallPath") {
        let pb = normalize_path(&p);
        if pb.exists() {
            return Some(pb);
        }
    }
    if let Some(p) = read_reg_sz(HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath") {
        let pb = normalize_path(&p);
        if pb.exists() {
            return Some(pb);
        }
    }
    let fallback = PathBuf::from(r"C:\Program Files (x86)\Steam");
    if fallback.exists() {
        return Some(fallback);
    }
    None
}

#[cfg(not(windows))]
fn get_steam_path() -> Option<PathBuf> {
    None
}

fn parse_library_folders(steam_path: &Path) -> Vec<PathBuf> {
    let mut libs = vec![steam_path.to_path_buf()];
    let vdf_path = steam_path.join("steamapps").join("libraryfolders.vdf");
    let Ok(content) = fs::read_to_string(&vdf_path) else {
        return libs;
    };

    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("\"path\"") {
            let parts: Vec<&str> = rest.split('"').collect();
            if parts.len() >= 2 {
                let raw_path = parts[1].replace("\\\\", "\\").replace('/', "\\");
                let pb = PathBuf::from(raw_path);
                let already_present = libs
                    .iter()
                    .any(|existing| existing.to_string_lossy().eq_ignore_ascii_case(&pb.to_string_lossy()));
                if pb.exists() && !already_present {
                    libs.push(pb);
                }
            }
        }
    }
    libs
}

pub fn default_steam_common_dir() -> Option<PathBuf> {
    let steam_path = get_steam_path()?;
    let common = steam_path.join("steamapps").join("common");
    if common.exists() {
        Some(common)
    } else {
        Some(steam_path)
    }
}

fn parse_acf_installdir(acf_path: &Path) -> Option<String> {
    let content = fs::read_to_string(acf_path).ok()?;
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("\"installdir\"") {
            let parts: Vec<&str> = rest.split('"').collect();
            if parts.len() >= 2 && !parts[1].is_empty() {
                return Some(parts[1].to_string());
            }
        }
    }
    None
}

pub fn detect_steam_game(
    app_id: Option<u32>,
    folder_name: Option<&str>,
    launch_exe_relative: &str,
) -> Option<PathBuf> {
    let steam_path = get_steam_path()?;
    let libs = parse_library_folders(&steam_path);

    for lib in &libs {
        if let Some(id) = app_id {
            let acf = lib
                .join("steamapps")
                .join(format!("appmanifest_{id}.acf"));
            if let Some(install_dir) = parse_acf_installdir(&acf) {
                let candidate = lib.join("steamapps").join("common").join(install_dir);
                if candidate.join(launch_exe_relative).exists() {
                    return Some(candidate);
                }
            }
        }
        if let Some(folder) = folder_name {
            let candidate = lib.join("steamapps").join("common").join(folder);
            if candidate.join(launch_exe_relative).exists() {
                return Some(candidate);
            }
        }
    }

    None
}
