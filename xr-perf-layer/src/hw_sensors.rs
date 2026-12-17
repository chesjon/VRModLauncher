//! Lightweight hardware telemetry collector for the OpenXR Performance HUD:
//! - GPU Temperature (°C), GPU Load (%), and VRAM (%) via dynamically-loaded `nvml.dll` (NVIDIA)
//! - Universal VRAM usage/budget fallback via DXGI (`IDXGIAdapter3::QueryVideoMemoryInfo`)
//! - Total CPU Load (%) and Peak Single-Core CPU Load (`CPUs LOAD %`) via `ntdll!NtQuerySystemInformation`
//!
//! Polled at ~2 Hz (every 500 ms) so overhead is practically zero.

use parking_lot::Mutex;
use std::ffi::{c_char, c_void};
use std::mem::{size_of, transmute};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::core::{Interface, PCSTR, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE, LUID};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter3, IDXGIDevice, IDXGIFactory4, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
    DXGI_QUERY_VIDEO_MEMORY_INFO,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};

const POLL_INTERVAL_MS: u128 = 500;

#[derive(Debug, Clone, Copy, Default)]
pub struct HardwareTelemetry {
    pub gpu_temp_c: Option<u32>,
    pub gpu_load_pct: Option<u32>,
    pub vram_pct: Option<u32>,
    pub vram_used_mb: u32,
    pub vram_total_mb: u32,
    pub cpu_load_pct: u32,
    pub max_core_load_pct: u32,
}

// --- NVML dynamic bindings (NVIDIA GPUs, zero link-time dependency) ---

#[repr(C)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

type FnNvmlInit = unsafe extern "C" fn() -> i32;
type FnNvmlShutdown = unsafe extern "C" fn() -> i32;
type FnNvmlGetHandleByIndex = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type FnNvmlGetTemp = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type FnNvmlGetUtil = unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> i32;
type FnNvmlGetMem = unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> i32;

struct NvmlHandle {
    module: HMODULE,
    device: *mut c_void,
    fn_shutdown: Option<FnNvmlShutdown>,
    fn_get_temp: Option<FnNvmlGetTemp>,
    fn_get_util: Option<FnNvmlGetUtil>,
    fn_get_mem: Option<FnNvmlGetMem>,
}

unsafe impl Send for NvmlHandle {}

impl NvmlHandle {
    unsafe fn load() -> Option<Self> {
        let candidates = [
            "nvml.dll",
            r"C:\Program Files\NVIDIA Corporation\NVSMI\nvml.dll",
        ];
        let mut module = HMODULE::default();
        for path in candidates {
            let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
            if let Ok(m) = LoadLibraryW(PCWSTR(wide.as_ptr())) {
                module = m;
                break;
            }
        }
        if module.is_invalid() || module.0.is_null() {
            return None;
        }

        let get_sym = |name: &[u8]| -> Option<*const c_void> {
            GetProcAddress(module, PCSTR(name.as_ptr())).map(|f| f as *const c_void)
        };

        let init_ptr = get_sym(b"nvmlInit_v2\0").or_else(|| get_sym(b"nvmlInit\0"))?;
        let init: FnNvmlInit = transmute(init_ptr);
        if init() != 0 {
            let _ = FreeLibrary(module);
            return None;
        }

        let get_dev_ptr = get_sym(b"nvmlDeviceGetHandleByIndex_v2\0")
            .or_else(|| get_sym(b"nvmlDeviceGetHandleByIndex\0"))?;
        let get_dev: FnNvmlGetHandleByIndex = transmute(get_dev_ptr);
        let mut device: *mut c_void = std::ptr::null_mut();
        if get_dev(0, &mut device) != 0 || device.is_null() {
            if let Some(sh) = get_sym(b"nvmlShutdown\0") {
                let shutdown: FnNvmlShutdown = transmute(sh);
                shutdown();
            }
            let _ = FreeLibrary(module);
            return None;
        }

        let fn_shutdown = get_sym(b"nvmlShutdown\0").map(|p| transmute(p));
        let fn_get_temp = get_sym(b"nvmlDeviceGetTemperature\0").map(|p| transmute(p));
        let fn_get_util = get_sym(b"nvmlDeviceGetUtilizationRates\0").map(|p| transmute(p));
        let fn_get_mem = get_sym(b"nvmlDeviceGetMemoryInfo\0").map(|p| transmute(p));

        Some(Self {
            module,
            device,
            fn_shutdown,
            fn_get_temp,
            fn_get_util,
            fn_get_mem,
        })
    }

    fn poll(&self) -> (Option<u32>, Option<u32>, Option<(u32, u32, u32)>) {
        unsafe {
            let temp = self.fn_get_temp.and_then(|f| {
                let mut t = 0u32;
                if f(self.device, 0 /* NVML_TEMPERATURE_GPU */, &mut t) == 0 {
                    Some(t)
                } else {
                    None
                }
            });

            let gpu_load = self.fn_get_util.and_then(|f| {
                let mut u = NvmlUtilization { gpu: 0, memory: 0 };
                if f(self.device, &mut u) == 0 {
                    Some(u.gpu.min(100))
                } else {
                    None
                }
            });

            let mem = self.fn_get_mem.and_then(|f| {
                let mut m = NvmlMemory {
                    total: 0,
                    free: 0,
                    used: 0,
                };
                if f(self.device, &mut m) == 0 && m.total > 0 {
                    let pct = ((m.used as f64 / m.total as f64) * 100.0).round() as u32;
                    let used_mb = (m.used / (1024 * 1024)) as u32;
                    let total_mb = (m.total / (1024 * 1024)) as u32;
                    Some((pct.min(100), used_mb, total_mb))
                } else {
                    None
                }
            });

            (temp, gpu_load, mem)
        }
    }
}

impl Drop for NvmlHandle {
    fn drop(&mut self) {
        unsafe {
            if let Some(sh) = self.fn_shutdown {
                sh();
            }
            if !self.module.is_invalid() {
                let _ = FreeLibrary(self.module);
            }
        }
    }
}

// --- Per-core CPU usage via ntdll!NtQuerySystemInformation ---

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SystemProcessorPerformanceInfo {
    idle_time: i64,
    kernel_time: i64, // includes idle_time on Windows
    user_time: i64,
    dpc_time: i64,
    interrupt_time: i64,
    interrupt_count: u32,
    _pad: u32,
}

type FnNtQuerySystemInformation = unsafe extern "system" fn(
    system_info_class: u32,
    system_info: *mut c_void,
    system_info_len: u32,
    return_len: *mut u32,
) -> i32;

struct CpuCoreTracker {
    query_fn: Option<FnNtQuerySystemInformation>,
    num_cores: usize,
    prev: Vec<SystemProcessorPerformanceInfo>,
}

impl CpuCoreTracker {
    fn new() -> Self {
        unsafe {
            let mut si = SYSTEM_INFO::default();
            GetSystemInfo(&mut si);
            let num_cores = (si.dwNumberOfProcessors as usize).clamp(1, 256);

            let ntdll_w: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
            let query_fn = GetModuleHandleW(PCWSTR(ntdll_w.as_ptr()))
                .ok()
                .and_then(|m| GetProcAddress(m, PCSTR(b"NtQuerySystemInformation\0".as_ptr())))
                .map(|p| transmute::<_, FnNtQuerySystemInformation>(p as *const c_void));

            let mut tracker = Self {
                query_fn,
                num_cores,
                prev: Vec::new(),
            };
            // Prime baseline sample
            let _ = tracker.poll();
            tracker
        }
    }

    /// Returns `(overall_cpu_pct, max_single_core_pct)`.
    fn poll(&mut self) -> (u32, u32) {
        let Some(query) = self.query_fn else {
            return (0, 0);
        };
        let mut buf = vec![SystemProcessorPerformanceInfo::default(); self.num_cores];
        let mut ret_len = 0u32;
        let status = unsafe {
            query(
                8, // SystemProcessorPerformanceInformation
                buf.as_mut_ptr() as *mut c_void,
                (buf.len() * size_of::<SystemProcessorPerformanceInfo>()) as u32,
                &mut ret_len,
            )
        };
        if status < 0 {
            return (0, 0);
        }
        let count = (ret_len as usize / size_of::<SystemProcessorPerformanceInfo>()).min(buf.len());
        buf.truncate(count);

        if self.prev.len() != buf.len() || buf.is_empty() {
            self.prev = buf;
            return (0, 0);
        }

        let mut total_busy = 0i64;
        let mut total_all = 0i64;
        let mut max_core = 0.0f64;

        for (cur, old) in buf.iter().zip(self.prev.iter()) {
            let d_idle = (cur.idle_time - old.idle_time).max(0);
            let d_kernel = (cur.kernel_time - old.kernel_time).max(0);
            let d_user = (cur.user_time - old.user_time).max(0);
            let d_total = d_kernel + d_user;
            let d_busy = (d_total - d_idle).max(0);

            total_busy += d_busy;
            total_all += d_total;

            if d_total > 0 {
                let pct = (d_busy as f64 / d_total as f64) * 100.0;
                if pct > max_core {
                    max_core = pct;
                }
            }
        }

        self.prev = buf;

        let avg = if total_all > 0 {
            ((total_busy as f64 / total_all as f64) * 100.0).round() as u32
        } else {
            0
        };
        (avg.min(100), (max_core.round() as u32).min(100))
    }
}

// --- Background Hardware Sensor Poller (zero render-thread IOCTL stalls) ---

struct SendAdapter(Option<IDXGIAdapter3>);
unsafe impl Send for SendAdapter {}

pub struct HardwareSensors {
    latest: Arc<Mutex<HardwareTelemetry>>,
    active_flag: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

unsafe impl Send for HardwareSensors {}

impl HardwareSensors {
    pub fn new_d3d11(device_ptr: *mut c_void) -> Self {
        let dxgi_adapter = unsafe { adapter_from_d3d11(device_ptr) };
        Self::new_with_adapter(dxgi_adapter)
    }

    pub fn new_d3d12(device_ptr: *mut c_void) -> Self {
        let dxgi_adapter = unsafe { adapter_from_d3d12(device_ptr) };
        Self::new_with_adapter(dxgi_adapter)
    }

    pub fn new_generic() -> Self {
        Self::new_with_adapter(None)
    }

    fn new_with_adapter(dxgi_adapter: Option<IDXGIAdapter3>) -> Self {
        let latest = Arc::new(Mutex::new(HardwareTelemetry::default()));
        let active_flag = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let latest_bg = Arc::clone(&latest);
        let active_bg = Arc::clone(&active_flag);
        let stop_bg = Arc::clone(&stop_flag);
        let adapter_wrap = SendAdapter(dxgi_adapter);

        let worker = thread::Builder::new()
            .name("xr-perf-sensors".to_string())
            .spawn(move || {
                let mut nvml: Option<NvmlHandle> = None;
                let mut nvml_initialized = false;
                let mut cpu = CpuCoreTracker::new();
                let adapter_holder = adapter_wrap;

                while !stop_bg.load(Ordering::Relaxed) {
                    if !active_bg.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(100));
                        continue;
                    }

                    if !nvml_initialized {
                        nvml = unsafe { NvmlHandle::load() };
                        nvml_initialized = true;
                    }

                    let (cpu_load, max_core) = cpu.poll();
                    let mut next = HardwareTelemetry {
                        cpu_load_pct: cpu_load,
                        max_core_load_pct: max_core,
                        ..Default::default()
                    };

                    if let Some(ref nv) = nvml {
                        let (temp, load, mem) = nv.poll();
                        next.gpu_temp_c = temp;
                        next.gpu_load_pct = load;
                        if let Some((pct, used_mb, total_mb)) = mem {
                            next.vram_pct = Some(pct);
                            next.vram_used_mb = used_mb;
                            next.vram_total_mb = total_mb;
                        }
                    }

                    if next.vram_pct.is_none() {
                        if let Some(ref adapter) = adapter_holder.0 {
                            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                            let ok = unsafe {
                                adapter
                                    .QueryVideoMemoryInfo(
                                        0,
                                        DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
                                        &mut info,
                                    )
                                    .is_ok()
                            };
                            if ok && info.Budget > 0 {
                                let pct = ((info.CurrentUsage as f64 / info.Budget as f64) * 100.0)
                                    .round() as u32;
                                next.vram_pct = Some(pct.min(100));
                                next.vram_used_mb = (info.CurrentUsage / (1024 * 1024)) as u32;
                                next.vram_total_mb = (info.Budget / (1024 * 1024)) as u32;
                            }
                        }
                    }

                    *latest_bg.lock() = next;

                    // Sleep in short slices so Drop shuts down promptly when the game exits
                    for _ in 0..10 {
                        if stop_bg.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis((POLL_INTERVAL_MS / 10) as u64));
                    }
                }
            })
            .ok();

        Self {
            latest,
            active_flag,
            stop_flag,
            worker,
        }
    }

    /// Enable or pause background hardware sensor polling (paused when HUD is hidden in standby).
    pub fn set_active(&self, active: bool) {
        self.active_flag.store(active, Ordering::Relaxed);
    }

    /// Lock-free-fast read of the latest background-polled hardware telemetry (~50 ns).
    pub fn latest(&self) -> HardwareTelemetry {
        *self.latest.lock()
    }
}

impl Drop for HardwareSensors {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

unsafe fn adapter_from_d3d11(device_ptr: *mut c_void) -> Option<IDXGIAdapter3> {
    if device_ptr.is_null() {
        return None;
    }
    let dev: ID3D11Device = ID3D11Device::from_raw_borrowed(&device_ptr)?.clone();
    let dxgi_dev: IDXGIDevice = dev.cast().ok()?;
    let adapter = dxgi_dev.GetAdapter().ok()?;
    adapter.cast().ok()
}

unsafe fn adapter_from_d3d12(device_ptr: *mut c_void) -> Option<IDXGIAdapter3> {
    if device_ptr.is_null() {
        return None;
    }
    let dev: ID3D12Device = ID3D12Device::from_raw_borrowed(&device_ptr)?.clone();
    let luid = dev.GetAdapterLuid();
    let factory: IDXGIFactory4 = CreateDXGIFactory1().ok()?;
    factory.EnumAdapterByLuid(luid).ok()
}

/// LUID of the adapter the game renders on.
///
/// # Safety
/// `device_ptr` must be null or a valid `ID3D11Device*`.
pub unsafe fn adapter_luid_d3d11(device_ptr: *mut c_void) -> Option<LUID> {
    Some(adapter_from_d3d11(device_ptr)?.GetDesc().ok()?.AdapterLuid)
}

/// # Safety
/// `device_ptr` must be null or a valid `ID3D12Device*`.
pub unsafe fn adapter_luid_d3d12(device_ptr: *mut c_void) -> Option<LUID> {
    Some(ID3D12Device::from_raw_borrowed(&device_ptr)?.GetAdapterLuid())
}

// Keep unused import lint quiet if needed
const _: Option<*const c_char> = None;
