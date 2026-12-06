use std::fs;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct TargetProcessInfo {
    pub pid: u32,
    pub hwnd: isize,
    pub has_d3d: bool,
    pub already_injected: bool,
}

#[cfg(windows)]
mod win {
    use super::TargetProcessInfo;
    use std::ffi::c_void;
    use std::path::Path;
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, FreeLibrary, BOOL, HANDLE, HMODULE, HWND, LPARAM, MAX_PATH,
    };
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW,
        Process32NextW, MODULEENTRY32W, PROCESSENTRY32W, TH32CS_SNAPMODULE,
        TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Memory::{
        VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
    };
    use windows::Win32::System::Threading::{
        CreateRemoteThread, GetCurrentProcess, IsWow64Process, OpenProcess, OpenProcessToken,
        WaitForSingleObject, PROCESS_ALL_ACCESS, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible,
        SwitchToThisWindow, SW_SHOWNORMAL,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn wide_buf_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    pub fn is_elevated() -> bool {
        unsafe {
            let mut token = HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
                return false;
            }
            let mut elevation = TOKEN_ELEVATION::default();
            let mut ret_len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut elevation as *mut _ as *mut c_void),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
            .is_ok();
            let _ = CloseHandle(token);
            ok && elevation.TokenIsElevated != 0
        }
    }

    pub fn relaunch_as_admin() -> Result<(), String> {
        let exe = std::env::current_exe()
            .map_err(|e| format!("Could not resolve current exe path: {e}"))?;
        let verb = to_wide("runas");
        let file = to_wide(&exe.to_string_lossy());
        unsafe {
            let res = ShellExecuteW(
                HWND::default(),
                PCWSTR(verb.as_ptr()),
                PCWSTR(file.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
            if res.0 as isize <= 32 {
                return Err("UAC elevation was cancelled or failed.".to_string());
            }
        }
        Ok(())
    }

    pub fn find_processes_by_name(target_exe: &str) -> Vec<u32> {
        let target_lower = target_exe.to_ascii_lowercase();
        let mut pids = Vec::new();
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return pids;
            };
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    let name = wide_buf_to_string(&entry.szExeFile).to_ascii_lowercase();
                    if name == target_lower {
                        pids.push(entry.th32ProcessID);
                    }
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
        pids
    }

    fn is_64bit_process(pid: u32) -> bool {
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let mut is_wow64 = BOOL(0);
            let ok = IsWow64Process(handle, &mut is_wow64).is_ok();
            let _ = CloseHandle(handle);
            ok && !is_wow64.as_bool()
        }
    }

    struct WindowSearch {
        pid: u32,
        hwnd: isize,
    }

    unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = &mut *(lparam.0 as *mut WindowSearch);
        let mut win_pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
        if win_pid == state.pid && IsWindowVisible(hwnd).as_bool() {
            let title_len = GetWindowTextLengthW(hwnd);
            if title_len > 0 {
                state.hwnd = hwnd.0 as isize;
                return BOOL(0); // stop
            }
        }
        BOOL(1)
    }

    fn find_main_window(pid: u32) -> isize {
        let mut search = WindowSearch { pid, hwnd: 0 };
        unsafe {
            let _ = EnumWindows(
                Some(enum_windows_proc),
                LPARAM(&mut search as *mut WindowSearch as isize),
            );
        }
        search.hwnd
    }

    fn inspect_modules(pid: u32) -> (bool, bool) {
        let mut has_d3d = false;
        let mut has_uevr = false;
        unsafe {
            let Ok(snap) =
                CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid)
            else {
                return (false, false);
            };
            let mut me = MODULEENTRY32W {
                dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
                ..Default::default()
            };
            if Module32FirstW(snap, &mut me).is_ok() {
                loop {
                    let m = wide_buf_to_string(&me.szModule).to_ascii_lowercase();
                    if m == "d3d11.dll" || m == "d3d12.dll" {
                        has_d3d = true;
                    }
                    if m == "uevrbackend.dll" {
                        has_uevr = true;
                    }
                    if Module32NextW(snap, &mut me).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
        (has_d3d, has_uevr)
    }

    fn find_module_base(pid: u32, full_path: &str) -> Option<usize> {
        let target_lower = full_path.to_ascii_lowercase();
        let file_name_lower = Path::new(full_path)
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();

        unsafe {
            let Ok(snap) =
                CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid)
            else {
                return None;
            };
            let mut me = MODULEENTRY32W {
                dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
                ..Default::default()
            };
            let mut found = None;
            if Module32FirstW(snap, &mut me).is_ok() {
                loop {
                    let exe_path = wide_buf_to_string(&me.szExePath).to_ascii_lowercase();
                    let mod_name = wide_buf_to_string(&me.szModule).to_ascii_lowercase();
                    if exe_path == target_lower || mod_name == file_name_lower {
                        found = Some(me.modBaseAddr as usize);
                        break;
                    }
                    if Module32NextW(snap, &mut me).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
            found
        }
    }

    pub fn probe_target_process(target_exe: &str) -> Option<TargetProcessInfo> {
        let pids = find_processes_by_name(target_exe);
        for pid in pids {
            if !is_64bit_process(pid) {
                continue;
            }
            let hwnd = find_main_window(pid);
            let (has_d3d, already_injected) = inspect_modules(pid);
            return Some(TargetProcessInfo {
                pid,
                hwnd,
                has_d3d,
                already_injected,
            });
        }
        None
    }

    pub fn focus_window(hwnd: isize) {
        if hwnd != 0 {
            unsafe {
                SwitchToThisWindow(HWND(hwnd as *mut c_void), true);
            }
        }
    }

    pub fn inject_dll(pid: u32, dll_path: &Path) -> Result<usize, String> {
        if !dll_path.exists() {
            return Err(format!(
                "DLL not found: {}. Check if Windows Defender quarantined it.",
                dll_path.display()
            ));
        }

        let canonical = dll_path
            .canonicalize()
            .unwrap_or_else(|_| dll_path.to_path_buf());
        // Strip \\?\ extended prefix if canonicalize added it, as LoadLibraryW prefers standard paths
        let path_str = canonical.to_string_lossy().to_string();
        let clean_path = path_str.strip_prefix(r"\\?\").unwrap_or(&path_str);
        if clean_path.len() >= MAX_PATH as usize {
            // Still works with LoadLibraryW, just good to note
        }

        let wide_path = to_wide(clean_path);
        let byte_len = wide_path.len() * std::mem::size_of::<u16>();

        unsafe {
            let h_process = OpenProcess(PROCESS_ALL_ACCESS, false, pid).map_err(|e| {
                format!(
                    "OpenProcess failed for PID {pid} ({e}). Try running VR Launcher as Administrator, or verify Anti-Cheat is disabled."
                )
            })?;

            let kernel32_name = to_wide("kernel32.dll");
            let h_kernel32 = GetModuleHandleW(PCWSTR(kernel32_name.as_ptr())).map_err(|e| {
                let _ = CloseHandle(h_process);
                format!("GetModuleHandleW(kernel32.dll) failed: {e}")
            })?;

            let load_lib_addr =
                GetProcAddress(h_kernel32, PCSTR(b"LoadLibraryW\0".as_ptr())).ok_or_else(|| {
                    let _ = CloseHandle(h_process);
                    "GetProcAddress(LoadLibraryW) failed".to_string()
                })?;

            let remote_mem = VirtualAllocEx(
                h_process,
                None,
                byte_len,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            if remote_mem.is_null() {
                let _ = CloseHandle(h_process);
                return Err("VirtualAllocEx failed in target process".to_string());
            }

            let write_res = WriteProcessMemory(
                h_process,
                remote_mem,
                wide_path.as_ptr() as *const c_void,
                byte_len,
                None,
            );
            if let Err(e) = write_res {
                let _ = VirtualFreeEx(h_process, remote_mem, 0, MEM_RELEASE);
                let _ = CloseHandle(h_process);
                return Err(format!("WriteProcessMemory failed: {e}"));
            }

            let start_routine: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(load_lib_addr);

            let h_thread = CreateRemoteThread(
                h_process,
                None,
                0,
                Some(start_routine),
                Some(remote_mem),
                0,
                None,
            )
            .map_err(|e| {
                let _ = VirtualFreeEx(h_process, remote_mem, 0, MEM_RELEASE);
                let _ = CloseHandle(h_process);
                format!("CreateRemoteThread failed: {e}")
            })?;

            WaitForSingleObject(h_thread, 5000);
            let _ = CloseHandle(h_thread);
            let _ = VirtualFreeEx(h_process, remote_mem, 0, MEM_RELEASE);
            let _ = CloseHandle(h_process);
        }

        let base = find_module_base(pid, clean_path).unwrap_or(0);
        Ok(base)
    }

    pub fn call_remote_export_no_args(
        pid: u32,
        dll_path: &Path,
        remote_base: usize,
        export_name: &str,
    ) -> Result<(), String> {
        if remote_base == 0 {
            return Err("Remote DLL base address is 0".to_string());
        }
        let path_str = dll_path.to_string_lossy().to_string();
        let clean_path = path_str.strip_prefix(r"\\?\").unwrap_or(&path_str);
        let wide_path = to_wide(clean_path);
        let mut export_cstr = export_name.as_bytes().to_vec();
        export_cstr.push(0);

        unsafe {
            let local_mod: HMODULE = LoadLibraryW(PCWSTR(wide_path.as_ptr()))
                .map_err(|e| format!("Failed to load local DLL for RVA lookup: {e}"))?;
            let local_fn = GetProcAddress(local_mod, PCSTR(export_cstr.as_ptr()));
            let rva = local_fn.map(|f| (f as usize).saturating_sub(local_mod.0 as usize));
            let _ = FreeLibrary(local_mod);

            let rva = rva.ok_or_else(|| format!("Export '{export_name}' not found"))?;
            let remote_fn_addr = remote_base + rva;

            let h_process = OpenProcess(PROCESS_ALL_ACCESS, false, pid)
                .map_err(|e| format!("OpenProcess failed: {e}"))?;
            let start_routine: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(remote_fn_addr);

            let h_thread = CreateRemoteThread(
                h_process,
                None,
                0,
                Some(start_routine),
                None,
                0,
                None,
            )
            .map_err(|e| {
                let _ = CloseHandle(h_process);
                format!("CreateRemoteThread({export_name}) failed: {e}")
            })?;

            WaitForSingleObject(h_thread, 2500);
            let _ = CloseHandle(h_thread);
            let _ = CloseHandle(h_process);
        }

        Ok(())
    }
}

#[cfg(windows)]
pub use win::*;

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}
#[cfg(not(windows))]
pub fn relaunch_as_admin() -> Result<(), String> {
    Err("Windows only".to_string())
}
#[cfg(not(windows))]
pub fn probe_target_process(_target_exe: &str) -> Option<TargetProcessInfo> {
    None
}
#[cfg(not(windows))]
pub fn focus_window(_hwnd: isize) {}
#[cfg(not(windows))]
pub fn inject_dll(_pid: u32, _dll_path: &Path) -> Result<usize, String> {
    Err("Windows only".to_string())
}
#[cfg(not(windows))]
pub fn call_remote_export_no_args(
    _pid: u32,
    _dll_path: &Path,
    _remote_base: usize,
    _export_name: &str,
) -> Result<(), String> {
    Err("Windows only".to_string())
}

/// Updates `Frontend_RequestedRuntime=<runtime_dll>` in %APPDATA%\UnrealVRMod\<profile>\config.txt
/// matching the official UEVRFrontend behavior before injecting UEVRBackend.dll.
pub fn set_requested_runtime_in_config(profile_dir: &Path, runtime_dll: &str) -> Result<(), String> {
    fs::create_dir_all(profile_dir)
        .map_err(|e| format!("Failed to ensure profile directory: {e}"))?;
    let config_path = profile_dir.join("config.txt");
    let target_line = format!("Frontend_RequestedRuntime={runtime_dll}");

    if config_path.exists() {
        let content = fs::read_to_string(&config_path)
            .map_err(|e| format!("Failed to read config.txt: {e}"))?;
        let mut found = false;
        let mut new_lines: Vec<String> = content
            .lines()
            .map(|line| {
                if line.starts_with("Frontend_RequestedRuntime=") {
                    found = true;
                    target_line.clone()
                } else {
                    line.to_string()
                }
            })
            .collect();
        if !found {
            new_lines.push(target_line);
        }
        let joined = new_lines.join("\n") + "\n";
        fs::write(&config_path, joined).map_err(|e| format!("Failed to write config.txt: {e}"))?;
    } else {
        fs::write(&config_path, format!("{target_line}\n"))
            .map_err(|e| format!("Failed to create config.txt: {e}"))?;
    }
    Ok(())
}
