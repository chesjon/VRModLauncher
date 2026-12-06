use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UevrConnectionState {
    pub connected: bool,
    pub pid: i32,
    pub game_path: String,
    pub command_thread_id: i32,
}

#[cfg(windows)]
mod win {
    use super::UevrConnectionState;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, LPARAM, WPARAM};
    use windows::Win32::System::Memory::{
        MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ,
    };
    use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_USER};

    #[repr(C, packed)]
    struct SharedMemoryData {
        path: [u16; 260],
        pid: i32,
        main_thread_id: i32,
        command_thread_id: i32,
        signal_frontend_config_setup: u8,
    }

    pub fn read_uevr_connection() -> UevrConnectionState {
        let name: Vec<u16> = "UnrealVRMod"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        unsafe {
            let Ok(mapping) = OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR(name.as_ptr()))
            else {
                return UevrConnectionState {
                    connected: false,
                    pid: 0,
                    game_path: String::new(),
                    command_thread_id: 0,
                };
            };

            let view = MapViewOfFile(
                mapping,
                FILE_MAP_READ,
                0,
                0,
                std::mem::size_of::<SharedMemoryData>(),
            );

            if view.Value.is_null() {
                let _ = CloseHandle(mapping);
                return UevrConnectionState {
                    connected: false,
                    pid: 0,
                    game_path: String::new(),
                    command_thread_id: 0,
                };
            }

            let data = std::ptr::read_unaligned(view.Value as *const SharedMemoryData);
            let _ = UnmapViewOfFile(view);
            let _ = CloseHandle(mapping);

            let path_arr = data.path;
            let end = path_arr.iter().position(|&c| c == 0).unwrap_or(path_arr.len());
            let game_path = String::from_utf16_lossy(&path_arr[..end]);

            UevrConnectionState {
                connected: data.pid > 0,
                pid: data.pid,
                game_path,
                command_thread_id: data.command_thread_id,
            }
        }
    }

    pub fn send_uevr_command(command: usize) -> Result<(), String> {
        let state = read_uevr_connection();
        if !state.connected || state.command_thread_id <= 0 {
            return Err("UEVR is not currently connected.".to_string());
        }
        // "VRMOD" 4-byte identifier matching praydog's UEVRSharedMemory.cs
        let msg_id = u32::from_le_bytes(*b"VRMO") as usize;
        unsafe {
            PostThreadMessageW(
                state.command_thread_id as u32,
                WM_USER,
                WPARAM(msg_id),
                LPARAM(command as isize),
            )
            .map_err(|e| format!("Failed to send UEVR command: {e}"))?;
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use win::*;

#[cfg(not(windows))]
pub fn read_uevr_connection() -> UevrConnectionState {
    UevrConnectionState {
        connected: false,
        pid: 0,
        game_path: String::new(),
        command_thread_id: 0,
    }
}

#[cfg(not(windows))]
pub fn send_uevr_command(_command: usize) -> Result<(), String> {
    Err("Windows only".to_string())
}
