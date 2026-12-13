//! VR Launcher OpenXR Performance Monitor API Layer
//!
//! Exports `xrNegotiateLoaderApiLayerInterface` as an OpenXR 1.0 implicit API layer.
//! Intercepts session lifecycle and frame timing (`xrWaitFrame`, `xrBeginFrame`, `xrEndFrame`),
//! renders a crisp in-headset performance HUD as a native `XrCompositionLayerQuad` in VIEW space,
//! and communicates live settings & telemetry with VR Launcher over shared memory.

mod d3d_upload;
mod hud_render;
mod hw_sensors;
mod ipc;
mod metrics;

use d3d_upload::{D3D11Uploader, D3D12Uploader, GraphicsUploader};
use hud_render::{HudCanvas, HUD_HEIGHT, HUD_WIDTH};
use hw_sensors::HardwareSensors;
use ipc::{GraphicsApiKind, HudConfigSnapshot, SharedMemHandle};
use metrics::FrameMetrics;
use once_cell::sync::Lazy;
use openxr_sys as xr;
use openxr_sys::pfn;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::mem::{size_of, transmute};
use std::ptr;
use std::time::Instant;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_F11};

const LAYER_NAME: &str = "XR_APILAYER_VR_LAUNCHER_perf_monitor";
const HUD_UPDATE_INTERVAL_MS: u128 = 200; // 5 Hz HUD redraw & telemetry publish

struct InstanceDispatch {
    next_get_instance_proc_addr: pfn::GetInstanceProcAddr,
    destroy_instance: pfn::DestroyInstance,
    create_session: pfn::CreateSession,
    destroy_session: pfn::DestroySession,
    wait_frame: pfn::WaitFrame,
    begin_frame: pfn::BeginFrame,
    end_frame: pfn::EndFrame,
    create_reference_space: pfn::CreateReferenceSpace,
    destroy_space: pfn::DestroySpace,
    enumerate_swapchain_formats: pfn::EnumerateSwapchainFormats,
    create_swapchain: pfn::CreateSwapchain,
    destroy_swapchain: pfn::DestroySwapchain,
    enumerate_swapchain_images: pfn::EnumerateSwapchainImages,
    acquire_swapchain_image: pfn::AcquireSwapchainImage,
    wait_swapchain_image: pfn::WaitSwapchainImage,
    release_swapchain_image: pfn::ReleaseSwapchainImage,
}

unsafe impl Send for InstanceDispatch {}

struct SessionState {
    instance_raw: u64,
    api_kind: GraphicsApiKind,
    view_space: xr::Space,
    swapchain: xr::Swapchain,
    uploader: Option<GraphicsUploader>,
    sensors: HardwareSensors,
    canvas: HudCanvas,
    metrics: FrameMetrics,
    last_hud_update: Option<Instant>,
    has_uploaded_once: bool,
    last_config: HudConfigSnapshot,
    hotkey_was_down: bool,
}

unsafe impl Send for SessionState {}

struct GlobalState {
    instances: HashMap<u64, InstanceDispatch>,
    sessions: HashMap<u64, SessionState>,
    shm: Option<SharedMemHandle>,
}

static STATE: Lazy<Mutex<GlobalState>> = Lazy::new(|| {
    Mutex::new(GlobalState {
        instances: HashMap::new(),
        sessions: HashMap::new(),
        shm: SharedMemHandle::open_or_create(),
    })
});

/// Helper to load a downstream OpenXR function pointer via `next_get_instance_proc_addr`.
unsafe fn load_fn<T>(
    get_proc: pfn::GetInstanceProcAddr,
    instance: xr::Instance,
    name: &'static [u8],
) -> Option<T> {
    let mut fp: Option<pfn::VoidFunction> = None;
    let res = get_proc(instance, name.as_ptr() as *const c_char, &mut fp);
    if res == xr::Result::SUCCESS {
        fp.map(|f| std::mem::transmute_copy(&f))
    } else {
        None
    }
}

/// Official OpenXR API Layer negotiation entry point exported by the DLL.
#[no_mangle]
pub unsafe extern "system" fn xrNegotiateLoaderApiLayerInterface(
    loader_info: *const xr::NegotiateLoaderInfo,
    layer_name: *const c_char,
    api_layer_request: *mut xr::NegotiateApiLayerRequest,
) -> xr::Result {
    if loader_info.is_null() || api_layer_request.is_null() {
        return xr::Result::ERROR_INITIALIZATION_FAILED;
    }

    if !layer_name.is_null() {
        if let Ok(name_str) = CStr::from_ptr(layer_name).to_str() {
            if name_str != LAYER_NAME {
                return xr::Result::ERROR_INITIALIZATION_FAILED;
            }
        }
    }

    let li = &*loader_info;
    let req = &mut *api_layer_request;

    if li.struct_type != xr::LoaderInterfaceStructs::OADER_INFO
        || li.struct_version != xr::LOADER_INFO_STRUCT_VERSION as u32
        || li.struct_size != size_of::<xr::NegotiateLoaderInfo>()
    {
        return xr::Result::ERROR_INITIALIZATION_FAILED;
    }

    if req.struct_type != xr::LoaderInterfaceStructs::PI_LAYER_REQUEST
        || req.struct_version != xr::API_LAYER_INFO_STRUCT_VERSION as u32
        || req.struct_size != size_of::<xr::NegotiateApiLayerRequest>()
    {
        return xr::Result::ERROR_INITIALIZATION_FAILED;
    }

    let current_iface = xr::CURRENT_LOADER_API_LAYER_VERSION as u32;
    if li.min_interface_version > current_iface || li.max_interface_version < current_iface {
        return xr::Result::ERROR_INITIALIZATION_FAILED;
    }

    // Clamp negotiated OpenXR API version to the loader's supported range
    // so we work seamlessly with both OpenXR 1.0 and 1.1 loaders.
    let api_ver = if xr::CURRENT_API_VERSION > li.max_api_version {
        li.max_api_version
    } else if xr::CURRENT_API_VERSION < li.min_api_version {
        return xr::Result::ERROR_INITIALIZATION_FAILED;
    } else {
        xr::CURRENT_API_VERSION
    };

    req.layer_interface_version = current_iface;
    req.layer_api_version = api_ver;
    req.get_instance_proc_addr = Some(hook_get_instance_proc_addr);
    req.create_api_layer_instance = Some(hook_create_api_layer_instance);

    xr::Result::SUCCESS
}

unsafe extern "system" fn hook_create_api_layer_instance(
    info: *const xr::InstanceCreateInfo,
    api_layer_info: *const xr::ApiLayerCreateInfo,
    instance: *mut xr::Instance,
) -> xr::Result {
    if info.is_null() || api_layer_info.is_null() || instance.is_null() {
        return xr::Result::ERROR_INITIALIZATION_FAILED;
    }

    let layer_info = &*api_layer_info;
    if layer_info.next_info.is_null() {
        return xr::Result::ERROR_INITIALIZATION_FAILED;
    }

    let next_info = &*layer_info.next_info;
    let Some(next_create) = next_info.next_create_api_layer_instance else {
        return xr::Result::ERROR_INITIALIZATION_FAILED;
    };
    let Some(next_get_proc) = next_info.next_get_instance_proc_addr else {
        return xr::Result::ERROR_INITIALIZATION_FAILED;
    };

    // Advance the chain for the downstream layer/runtime
    let mut next_layer_create_info = *layer_info;
    next_layer_create_info.next_info = next_info.next;

    let res = next_create(info, &next_layer_create_info, instance);
    if res != xr::Result::SUCCESS {
        return res;
    }

    let inst = *instance;
    let Some(destroy_instance) = load_fn::<pfn::DestroyInstance>(next_get_proc, inst, b"xrDestroyInstance\0") else {
        return xr::Result::SUCCESS;
    };
    let Some(create_session) = load_fn::<pfn::CreateSession>(next_get_proc, inst, b"xrCreateSession\0") else {
        return xr::Result::SUCCESS;
    };
    let Some(destroy_session) = load_fn::<pfn::DestroySession>(next_get_proc, inst, b"xrDestroySession\0") else {
        return xr::Result::SUCCESS;
    };
    let Some(wait_frame) = load_fn::<pfn::WaitFrame>(next_get_proc, inst, b"xrWaitFrame\0") else {
        return xr::Result::SUCCESS;
    };
    let Some(begin_frame) = load_fn::<pfn::BeginFrame>(next_get_proc, inst, b"xrBeginFrame\0") else {
        return xr::Result::SUCCESS;
    };
    let Some(end_frame) = load_fn::<pfn::EndFrame>(next_get_proc, inst, b"xrEndFrame\0") else {
        return xr::Result::SUCCESS;
    };
    let Some(create_reference_space) =
        load_fn::<pfn::CreateReferenceSpace>(next_get_proc, inst, b"xrCreateReferenceSpace\0")
    else {
        return xr::Result::SUCCESS;
    };
    let Some(destroy_space) = load_fn::<pfn::DestroySpace>(next_get_proc, inst, b"xrDestroySpace\0") else {
        return xr::Result::SUCCESS;
    };
    let Some(enumerate_swapchain_formats) =
        load_fn::<pfn::EnumerateSwapchainFormats>(next_get_proc, inst, b"xrEnumerateSwapchainFormats\0")
    else {
        return xr::Result::SUCCESS;
    };
    let Some(create_swapchain) = load_fn::<pfn::CreateSwapchain>(next_get_proc, inst, b"xrCreateSwapchain\0") else {
        return xr::Result::SUCCESS;
    };
    let Some(destroy_swapchain) = load_fn::<pfn::DestroySwapchain>(next_get_proc, inst, b"xrDestroySwapchain\0") else {
        return xr::Result::SUCCESS;
    };
    let Some(enumerate_swapchain_images) =
        load_fn::<pfn::EnumerateSwapchainImages>(next_get_proc, inst, b"xrEnumerateSwapchainImages\0")
    else {
        return xr::Result::SUCCESS;
    };
    let Some(acquire_swapchain_image) =
        load_fn::<pfn::AcquireSwapchainImage>(next_get_proc, inst, b"xrAcquireSwapchainImage\0")
    else {
        return xr::Result::SUCCESS;
    };
    let Some(wait_swapchain_image) =
        load_fn::<pfn::WaitSwapchainImage>(next_get_proc, inst, b"xrWaitSwapchainImage\0")
    else {
        return xr::Result::SUCCESS;
    };
    let Some(release_swapchain_image) =
        load_fn::<pfn::ReleaseSwapchainImage>(next_get_proc, inst, b"xrReleaseSwapchainImage\0")
    else {
        return xr::Result::SUCCESS;
    };

    let dispatch = InstanceDispatch {
        next_get_instance_proc_addr: next_get_proc,
        destroy_instance,
        create_session,
        destroy_session,
        wait_frame,
        begin_frame,
        end_frame,
        create_reference_space,
        destroy_space,
        enumerate_swapchain_formats,
        create_swapchain,
        destroy_swapchain,
        enumerate_swapchain_images,
        acquire_swapchain_image,
        wait_swapchain_image,
        release_swapchain_image,
    };

    let mut st = STATE.lock();
    st.instances.insert(inst.into_raw(), dispatch);
    xr::Result::SUCCESS
}

unsafe extern "system" fn hook_get_instance_proc_addr(
    instance: xr::Instance,
    name: *const c_char,
    function: *mut Option<pfn::VoidFunction>,
) -> xr::Result {
    if name.is_null() || function.is_null() {
        return xr::Result::ERROR_VALIDATION_FAILURE;
    }

    let fn_name = match CStr::from_ptr(name).to_str() {
        Ok(s) => s,
        Err(_) => return xr::Result::ERROR_FUNCTION_UNSUPPORTED,
    };

    match fn_name {
        "xrGetInstanceProcAddr" => {
            *function = Some(transmute(hook_get_instance_proc_addr as pfn::GetInstanceProcAddr));
            return xr::Result::SUCCESS;
        }
        "xrDestroyInstance" => {
            *function = Some(transmute(hook_destroy_instance as pfn::DestroyInstance));
            return xr::Result::SUCCESS;
        }
        "xrCreateSession" => {
            *function = Some(transmute(hook_create_session as pfn::CreateSession));
            return xr::Result::SUCCESS;
        }
        "xrDestroySession" => {
            *function = Some(transmute(hook_destroy_session as pfn::DestroySession));
            return xr::Result::SUCCESS;
        }
        "xrWaitFrame" => {
            *function = Some(transmute(hook_wait_frame as pfn::WaitFrame));
            return xr::Result::SUCCESS;
        }
        "xrBeginFrame" => {
            *function = Some(transmute(hook_begin_frame as pfn::BeginFrame));
            return xr::Result::SUCCESS;
        }
        "xrEndFrame" => {
            *function = Some(transmute(hook_end_frame as pfn::EndFrame));
            return xr::Result::SUCCESS;
        }
        _ => {}
    }

    let next_get_proc = {
        let st = STATE.lock();
        st.instances
            .get(&instance.into_raw())
            .map(|d| d.next_get_instance_proc_addr)
    };

    match next_get_proc {
        Some(f) => f(instance, name, function),
        None => xr::Result::ERROR_HANDLE_INVALID,
    }
}

unsafe extern "system" fn hook_destroy_instance(instance: xr::Instance) -> xr::Result {
    let destroy_fn = {
        let mut st = STATE.lock();
        let inst_raw = instance.into_raw();
        st.sessions.retain(|_, s| s.instance_raw != inst_raw);
        if st.sessions.is_empty() {
            if let Some(ref shm) = st.shm {
                shm.mark_inactive();
            }
        }
        st.instances.remove(&inst_raw).map(|d| d.destroy_instance)
    };

    match destroy_fn {
        Some(f) => f(instance),
        None => xr::Result::ERROR_HANDLE_INVALID,
    }
}

/// Inspect the `XrSessionCreateInfo::next` chain for D3D11 or D3D12 graphics bindings.
unsafe fn detect_graphics_binding(
    info: *const xr::SessionCreateInfo,
) -> (GraphicsApiKind, *mut c_void, *mut c_void) {
    let mut ptr_next = (*info).next as *const xr::BaseInStructure;
    while !ptr_next.is_null() {
        let ty = (*ptr_next).ty;
        if ty == xr::StructureType::GRAPHICS_BINDING_D3D11_KHR {
            let binding = &*(ptr_next as *const xr::GraphicsBindingD3D11KHR);
            return (
                GraphicsApiKind::D3D11,
                binding.device as *mut c_void,
                ptr::null_mut(),
            );
        }
        if ty == xr::StructureType::GRAPHICS_BINDING_D3D12_KHR {
            let binding = &*(ptr_next as *const xr::GraphicsBindingD3D12KHR);
            return (
                GraphicsApiKind::D3D12,
                binding.device as *mut c_void,
                binding.queue as *mut c_void,
            );
        }
        ptr_next = (*ptr_next).next;
    }
    (GraphicsApiKind::Unknown, ptr::null_mut(), ptr::null_mut())
}

/// Choose an RGBA8 swapchain format supported by the OpenXR runtime.
unsafe fn choose_swapchain_format(
    enumerate_formats: pfn::EnumerateSwapchainFormats,
    session: xr::Session,
) -> Option<i64> {
    let mut count: u32 = 0;
    if enumerate_formats(session, 0, &mut count, ptr::null_mut()) != xr::Result::SUCCESS || count == 0 {
        return None;
    }
    let mut formats = vec![0i64; count as usize];
    if enumerate_formats(session, count, &mut count, formats.as_mut_ptr()) != xr::Result::SUCCESS {
        return None;
    }

    let rgba_srgb = DXGI_FORMAT_R8G8B8A8_UNORM_SRGB.0 as i64;
    let rgba_unorm = DXGI_FORMAT_R8G8B8A8_UNORM.0 as i64;
    if formats.contains(&rgba_srgb) {
        Some(rgba_srgb)
    } else if formats.contains(&rgba_unorm) {
        Some(rgba_unorm)
    } else {
        None
    }
}

unsafe extern "system" fn hook_create_session(
    instance: xr::Instance,
    create_info: *const xr::SessionCreateInfo,
    session: *mut xr::Session,
) -> xr::Result {
    let (create_fn, create_ref_space, enum_formats, create_sc, enum_images) = {
        let st = STATE.lock();
        let Some(d) = st.instances.get(&instance.into_raw()) else {
            return xr::Result::ERROR_HANDLE_INVALID;
        };
        (
            d.create_session,
            d.create_reference_space,
            d.enumerate_swapchain_formats,
            d.create_swapchain,
            d.enumerate_swapchain_images,
        )
    };

    let res = create_fn(instance, create_info, session);
    if res != xr::Result::SUCCESS || create_info.is_null() || session.is_null() {
        return res;
    }

    let sess = *session;
    let (api_kind, device_ptr, queue_ptr) = detect_graphics_binding(create_info);

    // Create VIEW reference space for head-locked HUD quad
    let mut view_space = xr::Space::NULL;
    let ref_space_info = xr::ReferenceSpaceCreateInfo {
        ty: xr::ReferenceSpaceCreateInfo::TYPE,
        next: ptr::null(),
        reference_space_type: xr::ReferenceSpaceType::VIEW,
        pose_in_reference_space: xr::Posef::IDENTITY,
    };
    let _ = create_ref_space(sess, &ref_space_info, &mut view_space);

    // Create HUD swapchain & graphics uploader if D3D11 or D3D12
    let mut swapchain = xr::Swapchain::NULL;
    let mut uploader: Option<GraphicsUploader> = None;

    if api_kind != GraphicsApiKind::Unknown && view_space != xr::Space::NULL {
        if let Some(format) = choose_swapchain_format(enum_formats, sess) {
            let sc_info = xr::SwapchainCreateInfo {
                ty: xr::SwapchainCreateInfo::TYPE,
                next: ptr::null(),
                create_flags: xr::SwapchainCreateFlags::EMPTY,
                usage_flags: xr::SwapchainUsageFlags::SAMPLED
                    | xr::SwapchainUsageFlags::TRANSFER_DST
                    | xr::SwapchainUsageFlags::COLOR_ATTACHMENT,
                format,
                sample_count: 1,
                width: HUD_WIDTH,
                height: HUD_HEIGHT,
                face_count: 1,
                array_size: 1,
                mip_count: 1,
            };
            if create_sc(sess, &sc_info, &mut swapchain) == xr::Result::SUCCESS
                && swapchain != xr::Swapchain::NULL
            {
                let mut img_count: u32 = 0;
                if enum_images(swapchain, 0, &mut img_count, ptr::null_mut()) == xr::Result::SUCCESS
                    && img_count > 0
                {
                    match api_kind {
                        GraphicsApiKind::D3D11 => {
                            let mut imgs = vec![
                                xr::SwapchainImageD3D11KHR {
                                    ty: xr::SwapchainImageD3D11KHR::TYPE,
                                    next: ptr::null_mut(),
                                    texture: ptr::null_mut(),
                                };
                                img_count as usize
                            ];
                            if enum_images(
                                swapchain,
                                img_count,
                                &mut img_count,
                                imgs.as_mut_ptr() as *mut xr::SwapchainImageBaseHeader,
                            ) == xr::Result::SUCCESS
                            {
                                let ptrs: Vec<*mut c_void> =
                                    imgs.iter().map(|i| i.texture as *mut c_void).collect();
                                uploader =
                                    D3D11Uploader::new(device_ptr, &ptrs).map(GraphicsUploader::D3D11);
                            }
                        }
                        GraphicsApiKind::D3D12 => {
                            let mut imgs = vec![
                                xr::SwapchainImageD3D12KHR {
                                    ty: xr::SwapchainImageD3D12KHR::TYPE,
                                    next: ptr::null_mut(),
                                    texture: ptr::null_mut(),
                                };
                                img_count as usize
                            ];
                            if enum_images(
                                swapchain,
                                img_count,
                                &mut img_count,
                                imgs.as_mut_ptr() as *mut xr::SwapchainImageBaseHeader,
                            ) == xr::Result::SUCCESS
                            {
                                let ptrs: Vec<*mut c_void> =
                                    imgs.iter().map(|i| i.texture as *mut c_void).collect();
                                uploader = D3D12Uploader::new(device_ptr, queue_ptr, format, &ptrs)
                                    .map(GraphicsUploader::D3D12);
                            }
                        }
                        GraphicsApiKind::Unknown => {}
                    }
                }
            }
        }
    }

    let sensors = match api_kind {
        GraphicsApiKind::D3D11 => HardwareSensors::new_d3d11(device_ptr),
        GraphicsApiKind::D3D12 => HardwareSensors::new_d3d12(device_ptr),
        GraphicsApiKind::Unknown => HardwareSensors::new_generic(),
    };

    let mut st = STATE.lock();
    let initial_cfg = st
        .shm
        .as_ref()
        .map(|s| s.read_config())
        .unwrap_or_default();

    st.sessions.insert(
        sess.into_raw(),
        SessionState {
            instance_raw: instance.into_raw(),
            api_kind,
            view_space,
            swapchain,
            uploader,
            sensors,
            canvas: HudCanvas::new(),
            metrics: FrameMetrics::new(),
            last_hud_update: None,
            has_uploaded_once: false,
            last_config: initial_cfg,
            hotkey_was_down: false,
        },
    );

    xr::Result::SUCCESS
}

unsafe extern "system" fn hook_destroy_session(session: xr::Session) -> xr::Result {
    let cleanup = {
        let mut st = STATE.lock();
        let sess_state = st.sessions.remove(&session.into_raw());
        if st.sessions.is_empty() {
            if let Some(ref shm) = st.shm {
                shm.mark_inactive();
            }
        }
        sess_state.and_then(|s| {
            let d = st.instances.get(&s.instance_raw)?;
            Some((
                d.destroy_session,
                d.destroy_swapchain,
                d.destroy_space,
                s.swapchain,
                s.view_space,
                s.uploader,
            ))
        })
    };

    if let Some((destroy_sess, destroy_sc, destroy_sp, sc, sp, uploader)) = cleanup {
        // Drop COM references before destroying swapchain & session
        drop(uploader);
        if sc != xr::Swapchain::NULL {
            let _ = destroy_sc(sc);
        }
        if sp != xr::Space::NULL {
            let _ = destroy_sp(sp);
        }
        return destroy_sess(session);
    }

    xr::Result::ERROR_HANDLE_INVALID
}

unsafe extern "system" fn hook_wait_frame(
    session: xr::Session,
    frame_wait_info: *const xr::FrameWaitInfo,
    frame_state: *mut xr::FrameState,
) -> xr::Result {
    let wait_fn = {
        let mut st = STATE.lock();
        let Some(sess) = st.sessions.get_mut(&session.into_raw()) else {
            return xr::Result::ERROR_HANDLE_INVALID;
        };
        sess.metrics.on_wait_frame_start();
        let inst_raw = sess.instance_raw;
        st.instances.get(&inst_raw).map(|d| d.wait_frame)
    };

    let Some(wait_fn) = wait_fn else {
        return xr::Result::ERROR_HANDLE_INVALID;
    };

    let res = wait_fn(session, frame_wait_info, frame_state);
    if res == xr::Result::SUCCESS && !frame_state.is_null() {
        let period = (*frame_state).predicted_display_period.as_nanos();
        let mut st = STATE.lock();
        if let Some(sess) = st.sessions.get_mut(&session.into_raw()) {
            sess.metrics.on_wait_frame_end(period);
        }
    }
    res
}

unsafe extern "system" fn hook_begin_frame(
    session: xr::Session,
    frame_begin_info: *const xr::FrameBeginInfo,
) -> xr::Result {
    let begin_fn = {
        let mut st = STATE.lock();
        let Some(sess) = st.sessions.get_mut(&session.into_raw()) else {
            return xr::Result::ERROR_HANDLE_INVALID;
        };
        sess.metrics.on_begin_frame();
        let inst_raw = sess.instance_raw;
        st.instances.get(&inst_raw).map(|d| d.begin_frame)
    };

    match begin_fn {
        Some(f) => f(session, frame_begin_info),
        None => xr::Result::ERROR_HANDLE_INVALID,
    }
}

unsafe extern "system" fn hook_end_frame(
    session: xr::Session,
    frame_end_info: *const xr::FrameEndInfo,
) -> xr::Result {
    if frame_end_info.is_null() {
        return xr::Result::ERROR_VALIDATION_FAILURE;
    }

    // Grab dispatch functions and update metrics + HUD texture if due
    let (end_fn, quad_layer_opt) = {
        let mut st = STATE.lock();
        let GlobalState {
            ref instances,
            ref mut sessions,
            ref mut shm,
        } = *st;

        // Re-try opening shared memory if launcher created it later
        if shm.is_none() {
            *shm = SharedMemHandle::open_or_create();
        }

        let Some(sess) = sessions.get_mut(&session.into_raw()) else {
            return xr::Result::ERROR_HANDLE_INVALID;
        };
        let Some(dispatch) = instances.get(&sess.instance_raw) else {
            return xr::Result::ERROR_HANDLE_INVALID;
        };

        let hw = sess.sensors.latest();
        sess.metrics.on_end_frame(hw);

        // Check in-game hotkey: Ctrl + F11 toggles HUD visibility on the fly
        let ctrl_down = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
        let f11_down = (GetAsyncKeyState(VK_F11.0 as i32) as u16 & 0x8000) != 0;
        let combo_down = ctrl_down && f11_down;
        if combo_down && !sess.hotkey_was_down {
            let next_enabled = !sess.last_config.enabled;
            sess.last_config.enabled = next_enabled;
            if let Some(ref shm_handle) = shm {
                shm_handle.set_enabled(next_enabled);
            }
        }
        sess.hotkey_was_down = combo_down;

        // Read live config from shared memory
        let cfg = shm
            .as_ref()
            .map(|s| s.read_config())
            .unwrap_or(sess.last_config);
        let config_changed = cfg.compact_mode != sess.last_config.compact_mode
            || (cfg.opacity - sess.last_config.opacity).abs() > 0.01;
        sess.last_config = cfg;

        let now = Instant::now();
        let should_refresh = config_changed
            || !sess.has_uploaded_once
            || sess
                .last_hud_update
                .map(|t| now.saturating_duration_since(t).as_millis() >= HUD_UPDATE_INTERVAL_MS)
                .unwrap_or(true);

        if should_refresh {
            let snap = sess.metrics.snapshot(sess.sensors.latest());
            sess.last_hud_update = Some(now);

            // Publish live telemetry to VR Launcher desktop UI
            if let Some(ref shm_handle) = shm {
                shm_handle.write_telemetry(true, std::process::id(), sess.api_kind, &snap);
            }

            // Rasterize & upload HUD texture only when enabled
            if cfg.enabled && sess.swapchain != xr::Swapchain::NULL {
                if let Some(ref mut uploader) = sess.uploader {
                    sess.canvas
                        .render(&snap, sess.api_kind, cfg.compact_mode, cfg.opacity);

                    let acq_info = xr::SwapchainImageAcquireInfo {
                        ty: xr::SwapchainImageAcquireInfo::TYPE,
                        next: ptr::null(),
                    };
                    let mut img_idx: u32 = 0;
                    if (dispatch.acquire_swapchain_image)(sess.swapchain, &acq_info, &mut img_idx)
                        == xr::Result::SUCCESS
                    {
                        let wait_info = xr::SwapchainImageWaitInfo {
                            ty: xr::SwapchainImageWaitInfo::TYPE,
                            next: ptr::null(),
                            timeout: xr::Duration::INFINITE,
                        };
                        if (dispatch.wait_swapchain_image)(sess.swapchain, &wait_info)
                            == xr::Result::SUCCESS
                        {
                            let ok = match uploader {
                                GraphicsUploader::D3D11(u) => {
                                    u.upload(img_idx as usize, &sess.canvas.pixels)
                                }
                                GraphicsUploader::D3D12(u) => {
                                    u.upload(img_idx as usize, &sess.canvas.pixels)
                                }
                            };
                            if ok {
                                sess.has_uploaded_once = true;
                            }
                        }
                        let rel_info = xr::SwapchainImageReleaseInfo {
                            ty: xr::SwapchainImageReleaseInfo::TYPE,
                            next: ptr::null(),
                        };
                        let _ = (dispatch.release_swapchain_image)(sess.swapchain, &rel_info);
                    }
                }
            }
        }

        // Build quad composition layer if enabled and we have a valid uploaded image
        let quad = if cfg.enabled
            && sess.has_uploaded_once
            && sess.view_space != xr::Space::NULL
            && sess.swapchain != xr::Swapchain::NULL
            && (*frame_end_info).layer_count > 0
            && !(*frame_end_info).layers.is_null()
        {
            let (ox, oy) = cfg.position.view_offset();
            let base_width_m = 0.28 * cfg.scale;
            let base_height_m = base_width_m * (HUD_HEIGHT as f32 / HUD_WIDTH as f32);

            Some(xr::CompositionLayerQuad {
                ty: xr::CompositionLayerQuad::TYPE,
                next: ptr::null(),
                layer_flags: xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA
                    | xr::CompositionLayerFlags::UNPREMULTIPLIED_ALPHA,
                space: sess.view_space,
                eye_visibility: xr::EyeVisibility::BOTH,
                sub_image: xr::SwapchainSubImage {
                    swapchain: sess.swapchain,
                    image_rect: xr::Rect2Di {
                        offset: xr::Offset2Di { x: 0, y: 0 },
                        extent: xr::Extent2Di {
                            width: HUD_WIDTH as i32,
                            height: HUD_HEIGHT as i32,
                        },
                    },
                    image_array_index: 0,
                },
                pose: xr::Posef {
                    orientation: xr::Quaternionf::IDENTITY,
                    position: xr::Vector3f {
                        x: ox,
                        y: oy,
                        z: -1.0,
                    },
                },
                size: xr::Extent2Df {
                    width: base_width_m,
                    height: base_height_m,
                },
            })
        } else {
            None
        };

        (dispatch.end_frame, quad)
    };

    if let Some(quad_layer) = quad_layer_opt {
        let orig = &*frame_end_info;
        let orig_slice = std::slice::from_raw_parts(orig.layers, orig.layer_count as usize);
        let mut layers: Vec<*const xr::CompositionLayerBaseHeader> =
            Vec::with_capacity(orig_slice.len() + 1);
        layers.extend_from_slice(orig_slice);
        layers.push(&quad_layer as *const xr::CompositionLayerQuad as *const xr::CompositionLayerBaseHeader);

        let modified = xr::FrameEndInfo {
            ty: orig.ty,
            next: orig.next,
            display_time: orig.display_time,
            environment_blend_mode: orig.environment_blend_mode,
            layer_count: layers.len() as u32,
            layers: layers.as_ptr(),
        };
        end_fn(session, &modified)
    } else {
        end_fn(session, frame_end_info)
    }
}
