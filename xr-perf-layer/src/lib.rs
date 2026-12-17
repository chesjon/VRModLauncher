//! VR Launcher OpenXR Performance Monitor API Layer
//!
//! Exports `xrNegotiateLoaderApiLayerInterface` as an OpenXR 1.0 implicit API layer.
//! Intercepts session lifecycle and frame timing (`xrWaitFrame`, `xrBeginFrame`, `xrEndFrame`),
//! renders a crisp in-headset performance HUD as a native `XrCompositionLayerQuad` in VIEW space,
//! and communicates live settings & telemetry with VR Launcher over shared memory.

mod d3d_upload;
mod desktop_mirror;
mod gpu_busy;
mod gpu_timer;
mod hud_render;
mod hw_sensors;
mod ipc;
mod metrics;

use d3d_upload::{D3D11Uploader, D3D12Uploader, GraphicsUploader};
use gpu_busy::GpuBusyCounter;
use gpu_timer::{D3D11GpuTimer, D3D12GpuTimer, GpuTimer};
use hud_render::{hud_dimensions_for_mode, HudCanvas, HUD_HEIGHT, HUD_WIDTH};
use hw_sensors::{adapter_luid_d3d11, adapter_luid_d3d12, HardwareSensors};
use ipc::{
    GraphicsApiKind, HudAnchor, HudConfigSnapshot, HudDisplayMode, SharedMemHandle,
    CTRL_FLAG_LEFT_DETECTED, CTRL_FLAG_LEFT_TRACKED, CTRL_FLAG_RIGHT_DETECTED,
    CTRL_FLAG_RIGHT_TRACKED, EDIT_FLAG_GRABBING, EDIT_FLAG_GRAB_READY,
};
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
const HUD_REDRAW_INTERVAL_MS: u128 = 33; // ~30 Hz smooth graph redraws in full mode
const HUD_NUMBERS_INTERVAL_MS: u128 = 125; // 8 Hz numeric readout refresh (avoids digit flicker) & compact bar redraw
const TELEMETRY_SHM_INTERVAL_MS: u128 = 100; // 10 Hz telemetry publish to desktop launcher UI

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
    // Controller action & space tracking
    path_to_string: Option<pfn::PathToString>,
    create_action_set: Option<pfn::CreateActionSet>,
    destroy_action_set: Option<pfn::DestroyActionSet>,
    create_action: Option<pfn::CreateAction>,
    destroy_action: Option<pfn::DestroyAction>,
    suggest_interaction_profile_bindings: Option<pfn::SuggestInteractionProfileBindings>,
    create_action_space: Option<pfn::CreateActionSpace>,
    locate_space: Option<pfn::LocateSpace>,
    get_action_state_float: Option<pfn::GetActionStateFloat>,
    get_action_state_boolean: Option<pfn::GetActionStateBoolean>,
}

unsafe impl Send for InstanceDispatch {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hand {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PosePriority {
    None = 0,
    FallbackName = 1,
    OtherPose = 2,
    AimPose = 3,
    GripPose = 4,
}

#[derive(Debug, Clone)]
struct ActionMeta {
    instance_raw: u64,
    action_set_raw: u64,
    action_type: xr::ActionType,
    is_pose: bool,
    subaction_path_count: u32,
    left_priority: PosePriority,
    right_priority: PosePriority,
    left_grab: bool,
    right_grab: bool,
    has_touch_binding: bool,
    left_subaction_path: Option<xr::Path>,
    right_subaction_path: Option<xr::Path>,
}

#[derive(Debug, Clone, Copy)]
struct EditPoseOverride {
    ox_m: f32,
    oy_m: f32,
    oz_m: f32,
    pitch_deg: f32,
    yaw_deg: f32,
    roll_deg: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ObservedActionSpace {
    action_raw: u64,
    subaction_path: xr::Path,
    explicit_hand: Option<Hand>,
}

#[derive(Debug, Clone, Copy)]
struct LayerControllerSpace {
    space: xr::Space,
    action_raw: u64,
    action_set_raw: u64,
    priority: PosePriority,
}

struct SessionState {
    instance_raw: u64,
    api_kind: GraphicsApiKind,
    view_space: xr::Space,
    local_space: xr::Space,
    swapchain: xr::Swapchain,
    uploader: Option<GraphicsUploader>,
    gpu_timer: Option<GpuTimer>,
    gpu_busy: Option<GpuBusyCounter>,
    sensors: HardwareSensors,
    canvas: HudCanvas,
    metrics: FrameMetrics,
    last_hud_update: Option<Instant>,
    last_numbers_update: Option<Instant>,
    last_shm_update: Option<Instant>,
    has_uploaded_once: bool,
    last_fps_only_key: Option<(u32, u8)>,
    last_config: HudConfigSnapshot,
    hotkey_was_down: bool,
    // Motion controller attachment state
    observed_action_spaces: Vec<ObservedActionSpace>,
    left_ctrl_space: Option<LayerControllerSpace>,
    right_ctrl_space: Option<LayerControllerSpace>,
    ctrl_spaces_dirty: bool,
    left_ever_tracked: bool,
    right_ever_tracked: bool,
    left_tracked_now: bool,
    right_tracked_now: bool,
    // In-headset VR placement edit mode state
    edit_override: Option<EditPoseOverride>,
    edit_grab_rel_pose: Option<xr::Posef>,
    edit_grab_armed: bool,
    last_grabbing: bool,
    last_edit_mode: bool,
    last_config_seq: u32,
}

unsafe impl Send for SessionState {}

struct GlobalState {
    instances: HashMap<u64, InstanceDispatch>,
    sessions: HashMap<u64, SessionState>,
    action_sets: HashMap<u64, u64>, // action_set_raw -> instance_raw
    actions: HashMap<u64, ActionMeta>,
    shm: Option<SharedMemHandle>,
}

static STATE: Lazy<Mutex<GlobalState>> = Lazy::new(|| {
    Mutex::new(GlobalState {
        instances: HashMap::new(),
        sessions: HashMap::new(),
        action_sets: HashMap::new(),
        actions: HashMap::new(),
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

    let path_to_string = load_fn::<pfn::PathToString>(next_get_proc, inst, b"xrPathToString\0");
    let create_action_set =
        load_fn::<pfn::CreateActionSet>(next_get_proc, inst, b"xrCreateActionSet\0");
    let destroy_action_set =
        load_fn::<pfn::DestroyActionSet>(next_get_proc, inst, b"xrDestroyActionSet\0");
    let create_action = load_fn::<pfn::CreateAction>(next_get_proc, inst, b"xrCreateAction\0");
    let destroy_action = load_fn::<pfn::DestroyAction>(next_get_proc, inst, b"xrDestroyAction\0");
    let suggest_interaction_profile_bindings = load_fn::<pfn::SuggestInteractionProfileBindings>(
        next_get_proc,
        inst,
        b"xrSuggestInteractionProfileBindings\0",
    );
    let create_action_space =
        load_fn::<pfn::CreateActionSpace>(next_get_proc, inst, b"xrCreateActionSpace\0");
    let locate_space = load_fn::<pfn::LocateSpace>(next_get_proc, inst, b"xrLocateSpace\0");
    let get_action_state_float =
        load_fn::<pfn::GetActionStateFloat>(next_get_proc, inst, b"xrGetActionStateFloat\0");
    let get_action_state_boolean =
        load_fn::<pfn::GetActionStateBoolean>(next_get_proc, inst, b"xrGetActionStateBoolean\0");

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
        path_to_string,
        create_action_set,
        destroy_action_set,
        create_action,
        destroy_action,
        suggest_interaction_profile_bindings,
        create_action_space,
        locate_space,
        get_action_state_float,
        get_action_state_boolean,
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
        "xrCreateActionSet" => {
            *function = Some(transmute(hook_create_action_set as pfn::CreateActionSet));
            return xr::Result::SUCCESS;
        }
        "xrDestroyActionSet" => {
            *function = Some(transmute(hook_destroy_action_set as pfn::DestroyActionSet));
            return xr::Result::SUCCESS;
        }
        "xrCreateAction" => {
            *function = Some(transmute(hook_create_action as pfn::CreateAction));
            return xr::Result::SUCCESS;
        }
        "xrDestroyAction" => {
            *function = Some(transmute(hook_destroy_action as pfn::DestroyAction));
            return xr::Result::SUCCESS;
        }
        "xrSuggestInteractionProfileBindings" => {
            *function = Some(transmute(
                hook_suggest_interaction_profile_bindings
                    as pfn::SuggestInteractionProfileBindings,
            ));
            return xr::Result::SUCCESS;
        }
        "xrCreateActionSpace" => {
            *function = Some(transmute(
                hook_create_action_space as pfn::CreateActionSpace,
            ));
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
    let (destroy_fn, instances_empty) = {
        let mut st = STATE.lock();
        let inst_raw = instance.into_raw();
        st.sessions.retain(|_, s| s.instance_raw != inst_raw);
        st.action_sets.retain(|_, &mut inst| inst != inst_raw);
        st.actions.retain(|_, a| a.instance_raw != inst_raw);
        if st.sessions.is_empty() {
            if let Some(ref shm) = st.shm {
                shm.mark_inactive();
            }
        }
        let f = st.instances.remove(&inst_raw).map(|d| d.destroy_instance);
        (f, st.instances.is_empty())
    };

    if instances_empty {
        desktop_mirror::unregister_session();
        desktop_mirror::uninstall_dxgi_vtable_hook();
    }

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

    // Create LOCAL reference space (fallback to STAGE) for world-reprojected controller-attached HUD
    let mut local_space = xr::Space::NULL;
    let local_space_info = xr::ReferenceSpaceCreateInfo {
        ty: xr::ReferenceSpaceCreateInfo::TYPE,
        next: ptr::null(),
        reference_space_type: xr::ReferenceSpaceType::LOCAL,
        pose_in_reference_space: xr::Posef::IDENTITY,
    };
    if create_ref_space(sess, &local_space_info, &mut local_space) != xr::Result::SUCCESS {
        local_space = xr::Space::NULL;
        let stage_space_info = xr::ReferenceSpaceCreateInfo {
            ty: xr::ReferenceSpaceCreateInfo::TYPE,
            next: ptr::null(),
            reference_space_type: xr::ReferenceSpaceType::STAGE,
            pose_in_reference_space: xr::Posef::IDENTITY,
        };
        let _ = create_ref_space(sess, &stage_space_info, &mut local_space);
    }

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

    let gpu_timer = match api_kind {
        GraphicsApiKind::D3D11 => D3D11GpuTimer::new(device_ptr).map(GpuTimer::D3D11),
        GraphicsApiKind::D3D12 => D3D12GpuTimer::new(device_ptr, queue_ptr).map(GpuTimer::D3D12),
        GraphicsApiKind::Unknown => None,
    };

    let gpu_busy = match api_kind {
        GraphicsApiKind::D3D11 => adapter_luid_d3d11(device_ptr),
        GraphicsApiKind::D3D12 => adapter_luid_d3d12(device_ptr),
        GraphicsApiKind::Unknown => None,
    }
    .and_then(GpuBusyCounter::new);

    let sensors = match api_kind {
        GraphicsApiKind::D3D11 => HardwareSensors::new_d3d11(device_ptr),
        GraphicsApiKind::D3D12 => HardwareSensors::new_d3d12(device_ptr),
        GraphicsApiKind::Unknown => HardwareSensors::new_generic(),
    };

    desktop_mirror::register_session(api_kind, device_ptr, queue_ptr);

    let mut st = STATE.lock();
    let initial_cfg = st
        .shm
        .as_ref()
        .map(|s| s.read_config())
        .unwrap_or_default();
    sensors.set_active(initial_cfg.enabled);

    st.sessions.insert(
        sess.into_raw(),
        SessionState {
            instance_raw: instance.into_raw(),
            api_kind,
            view_space,
            local_space,
            swapchain,
            uploader,
            gpu_timer,
            gpu_busy,
            sensors,
            canvas: HudCanvas::new(),
            metrics: FrameMetrics::new(),
            last_hud_update: None,
            last_numbers_update: None,
            last_shm_update: None,
            has_uploaded_once: false,
            last_fps_only_key: None,
            last_config: initial_cfg,
            hotkey_was_down: false,
            observed_action_spaces: Vec::new(),
            left_ctrl_space: None,
            right_ctrl_space: None,
            ctrl_spaces_dirty: true,
            left_ever_tracked: false,
            right_ever_tracked: false,
            left_tracked_now: false,
            right_tracked_now: false,
            edit_override: None,
            edit_grab_rel_pose: None,
            edit_grab_armed: false,
            last_grabbing: false,
            last_edit_mode: false,
            last_config_seq: initial_cfg.config_seq,
        },
    );

    xr::Result::SUCCESS
}

unsafe extern "system" fn hook_destroy_session(session: xr::Session) -> xr::Result {
    desktop_mirror::unregister_session();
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
                s.local_space,
                s.left_ctrl_space.map(|c| c.space),
                s.right_ctrl_space.map(|c| c.space),
                s.uploader,
                s.gpu_timer,
            ))
        })
    };

    if let Some((
        destroy_sess,
        destroy_sc,
        destroy_sp,
        sc,
        view_sp,
        local_sp,
        left_sp,
        right_sp,
        uploader,
        gpu_timer,
    )) = cleanup
    {
        // Drop COM references before destroying swapchain & session
        drop(gpu_timer);
        drop(uploader);
        if sc != xr::Swapchain::NULL {
            let _ = destroy_sc(sc);
        }
        if let Some(sp) = left_sp {
            if sp != xr::Space::NULL {
                let _ = destroy_sp(sp);
            }
        }
        if let Some(sp) = right_sp {
            if sp != xr::Space::NULL {
                let _ = destroy_sp(sp);
            }
        }
        if local_sp != xr::Space::NULL {
            let _ = destroy_sp(local_sp);
        }
        if view_sp != xr::Space::NULL {
            let _ = destroy_sp(view_sp);
        }
        return destroy_sess(session);
    }

    xr::Result::ERROR_HANDLE_INVALID
}

// ============================================================================
// OpenXR Action / Binding / Space Interception for Motion Controller Tracking
// ============================================================================

unsafe fn xr_path_to_string(
    path_to_string: pfn::PathToString,
    instance: xr::Instance,
    path: xr::Path,
) -> Option<String> {
    if path == xr::Path::NULL {
        return None;
    }
    let mut len: u32 = 0;
    if path_to_string(instance, path, 0, &mut len, ptr::null_mut()) != xr::Result::SUCCESS || len == 0
    {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    if path_to_string(
        instance,
        path,
        len,
        &mut len,
        buf.as_mut_ptr() as *mut c_char,
    ) != xr::Result::SUCCESS
    {
        return None;
    }
    if let Some(nul) = buf.iter().position(|&b| b == 0) {
        buf.truncate(nul);
    }
    String::from_utf8(buf).ok()
}

fn hand_from_path_str(s: &str) -> Option<Hand> {
    if s.starts_with("/user/hand/left") {
        Some(Hand::Left)
    } else if s.starts_with("/user/hand/right") {
        Some(Hand::Right)
    } else {
        None
    }
}

fn priority_from_binding_str(s: &str) -> PosePriority {
    if s.contains("/input/grip/pose") {
        PosePriority::GripPose
    } else if s.contains("/input/aim/pose") {
        PosePriority::AimPose
    } else if s.contains("/pose") {
        PosePriority::OtherPose
    } else {
        PosePriority::None
    }
}

fn c_char_buf_to_string(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).to_lowercase()
}

unsafe extern "system" fn hook_create_action_set(
    instance: xr::Instance,
    create_info: *const xr::ActionSetCreateInfo,
    action_set: *mut xr::ActionSet,
) -> xr::Result {
    let create_fn = {
        let st = STATE.lock();
        st.instances
            .get(&instance.into_raw())
            .and_then(|d| d.create_action_set)
    };
    let Some(f) = create_fn else {
        return xr::Result::ERROR_FUNCTION_UNSUPPORTED;
    };
    let res = f(instance, create_info, action_set);
    if res == xr::Result::SUCCESS && !action_set.is_null() {
        let mut st = STATE.lock();
        st.action_sets
            .insert((*action_set).into_raw(), instance.into_raw());
    }
    res
}

unsafe extern "system" fn hook_destroy_action_set(action_set: xr::ActionSet) -> xr::Result {
    let set_raw = action_set.into_raw();
    let (destroy_fn, destroy_space_fn, spaces_to_destroy) = {
        let mut st = STATE.lock();
        let inst_raw = st
            .action_sets
            .remove(&set_raw)
            .or_else(|| st.instances.keys().next().copied());
        let mut spaces = Vec::new();
        for sess in st.sessions.values_mut() {
            if let Some(c) = sess.left_ctrl_space {
                if c.action_set_raw == set_raw {
                    spaces.push(c.space);
                    sess.left_ctrl_space = None;
                    sess.ctrl_spaces_dirty = true;
                }
            }
            if let Some(c) = sess.right_ctrl_space {
                if c.action_set_raw == set_raw {
                    spaces.push(c.space);
                    sess.right_ctrl_space = None;
                    sess.ctrl_spaces_dirty = true;
                }
            }
        }
        let removed_actions: Vec<u64> = st
            .actions
            .iter()
            .filter(|(_, m)| m.action_set_raw == set_raw)
            .map(|(&k, _)| k)
            .collect();
        for a in &removed_actions {
            st.actions.remove(a);
        }
        for sess in st.sessions.values_mut() {
            sess.observed_action_spaces
                .retain(|o| !removed_actions.contains(&o.action_raw));
        }
        let dispatch = inst_raw.and_then(|id| st.instances.get(&id));
        (
            dispatch.and_then(|d| d.destroy_action_set),
            dispatch.map(|d| d.destroy_space),
            spaces,
        )
    };

    if let Some(destroy_sp) = destroy_space_fn {
        for sp in spaces_to_destroy {
            if sp != xr::Space::NULL {
                let _ = destroy_sp(sp);
            }
        }
    }

    match destroy_fn {
        Some(f) => f(action_set),
        None => xr::Result::ERROR_FUNCTION_UNSUPPORTED,
    }
}

unsafe extern "system" fn hook_create_action(
    action_set: xr::ActionSet,
    create_info: *const xr::ActionCreateInfo,
    action: *mut xr::Action,
) -> xr::Result {
    let set_raw = action_set.into_raw();
    let (inst_raw, create_fn, path_to_str_fn) = {
        let st = STATE.lock();
        let inst = st
            .action_sets
            .get(&set_raw)
            .copied()
            .or_else(|| st.instances.keys().next().copied());
        let d = inst.and_then(|id| st.instances.get(&id));
        (
            inst,
            d.and_then(|d| d.create_action),
            d.and_then(|d| d.path_to_string),
        )
    };
    let Some(f) = create_fn else {
        return xr::Result::ERROR_FUNCTION_UNSUPPORTED;
    };

    let res = f(action_set, create_info, action);
    if res == xr::Result::SUCCESS && !create_info.is_null() && !action.is_null() {
        let info = &*create_info;
        let is_pose = info.action_type == xr::ActionType::POSE_INPUT;
        let is_grab_candidate = info.action_type == xr::ActionType::FLOAT_INPUT
            || info.action_type == xr::ActionType::BOOLEAN_INPUT;
        let mut left_sub: Option<xr::Path> = None;
        let mut right_sub: Option<xr::Path> = None;
        let mut left_prio = PosePriority::None;
        let mut right_prio = PosePriority::None;

        if is_pose || is_grab_candidate {
            if let (Some(inst_id), Some(p2s)) = (inst_raw, path_to_str_fn) {
                let inst_handle = xr::Instance::from_raw(inst_id);
                if info.count_subaction_paths > 0 && !info.subaction_paths.is_null() {
                    let paths = std::slice::from_raw_parts(
                        info.subaction_paths,
                        info.count_subaction_paths as usize,
                    );
                    for &p in paths {
                        if let Some(s) = xr_path_to_string(p2s, inst_handle, p) {
                            match hand_from_path_str(&s) {
                                Some(Hand::Left) => {
                                    left_sub = Some(p);
                                    if is_pose {
                                        left_prio = left_prio.max(PosePriority::FallbackName);
                                    }
                                }
                                Some(Hand::Right) => {
                                    right_sub = Some(p);
                                    if is_pose {
                                        right_prio = right_prio.max(PosePriority::FallbackName);
                                    }
                                }
                                None => {}
                            }
                        }
                    }
                }
            }

            if is_pose {
                // Fallback name heuristics for single-hand pose actions without subaction paths
                let name = c_char_buf_to_string(&info.action_name);
                if left_prio == PosePriority::None && name.contains("left") {
                    left_prio = PosePriority::FallbackName;
                }
                if right_prio == PosePriority::None && name.contains("right") {
                    right_prio = PosePriority::FallbackName;
                }
            }
        }

        if let Some(inst_id) = inst_raw {
            let mut st = STATE.lock();
            st.actions.insert(
                (*action).into_raw(),
                ActionMeta {
                    instance_raw: inst_id,
                    action_set_raw: set_raw,
                    action_type: info.action_type,
                    is_pose,
                    subaction_path_count: info.count_subaction_paths,
                    left_priority: left_prio,
                    right_priority: right_prio,
                    left_grab: false,
                    right_grab: false,
                    has_touch_binding: false,
                    left_subaction_path: left_sub,
                    right_subaction_path: right_sub,
                },
            );
            if is_pose {
                for sess in st.sessions.values_mut() {
                    if sess.instance_raw == inst_id {
                        sess.ctrl_spaces_dirty = true;
                    }
                }
            }
        }
    }

    res
}

unsafe extern "system" fn hook_destroy_action(action: xr::Action) -> xr::Result {
    let act_raw = action.into_raw();
    let (destroy_fn, destroy_space_fn, spaces_to_destroy) = {
        let mut st = STATE.lock();
        let meta = st.actions.remove(&act_raw);
        let inst_raw = meta
            .as_ref()
            .map(|m| m.instance_raw)
            .or_else(|| st.instances.keys().next().copied());
        let mut spaces = Vec::new();
        for sess in st.sessions.values_mut() {
            sess.observed_action_spaces
                .retain(|o| o.action_raw != act_raw);
            if let Some(c) = sess.left_ctrl_space {
                if c.action_raw == act_raw {
                    spaces.push(c.space);
                    sess.left_ctrl_space = None;
                    sess.ctrl_spaces_dirty = true;
                }
            }
            if let Some(c) = sess.right_ctrl_space {
                if c.action_raw == act_raw {
                    spaces.push(c.space);
                    sess.right_ctrl_space = None;
                    sess.ctrl_spaces_dirty = true;
                }
            }
        }
        let d = inst_raw.and_then(|id| st.instances.get(&id));
        (
            d.and_then(|d| d.destroy_action),
            d.map(|d| d.destroy_space),
            spaces,
        )
    };

    if let Some(destroy_sp) = destroy_space_fn {
        for sp in spaces_to_destroy {
            if sp != xr::Space::NULL {
                let _ = destroy_sp(sp);
            }
        }
    }

    match destroy_fn {
        Some(f) => f(action),
        None => xr::Result::ERROR_FUNCTION_UNSUPPORTED,
    }
}

unsafe extern "system" fn hook_suggest_interaction_profile_bindings(
    instance: xr::Instance,
    suggested_bindings: *const xr::InteractionProfileSuggestedBinding,
) -> xr::Result {
    let (suggest_fn, path_to_str_fn) = {
        let st = STATE.lock();
        let d = st.instances.get(&instance.into_raw());
        (
            d.and_then(|d| d.suggest_interaction_profile_bindings),
            d.and_then(|d| d.path_to_string),
        )
    };
    let Some(f) = suggest_fn else {
        return xr::Result::ERROR_FUNCTION_UNSUPPORTED;
    };

    let res = f(instance, suggested_bindings);
    if res == xr::Result::SUCCESS && !suggested_bindings.is_null() {
        let sb = &*suggested_bindings;
        if sb.count_suggested_bindings > 0 && !sb.suggested_bindings.is_null() {
            if let Some(p2s) = path_to_str_fn {
                let bindings = std::slice::from_raw_parts(
                    sb.suggested_bindings,
                    sb.count_suggested_bindings as usize,
                );
                let mut pose_updates: Vec<(u64, Hand, PosePriority)> = Vec::new();
                let mut grab_updates: Vec<(u64, Hand)> = Vec::new();
                let mut touch_updates: Vec<u64> = Vec::new();
                for b in bindings {
                    if let Some(path_str) = xr_path_to_string(p2s, instance, b.binding) {
                        if path_str.ends_with("/touch") || path_str.ends_with("/proximity") {
                            touch_updates.push(b.action.into_raw());
                        }
                        if let Some(hand) = hand_from_path_str(&path_str) {
                            let prio = priority_from_binding_str(&path_str);
                            if prio > PosePriority::None {
                                pose_updates.push((b.action.into_raw(), hand, prio));
                            } else if path_str.ends_with("/input/squeeze/value")
                                || path_str.ends_with("/input/squeeze/click")
                                || path_str.ends_with("/input/trigger/value")
                                || path_str.ends_with("/input/trigger/click")
                            {
                                grab_updates.push((b.action.into_raw(), hand));
                            }
                        }
                    }
                }
                if !pose_updates.is_empty()
                    || !grab_updates.is_empty()
                    || !touch_updates.is_empty()
                {
                    let inst_raw = instance.into_raw();
                    let mut st = STATE.lock();
                    for act_raw in &touch_updates {
                        if let Some(meta) = st.actions.get_mut(act_raw) {
                            meta.has_touch_binding = true;
                        }
                    }
                    for (act_raw, hand, prio) in &pose_updates {
                        if let Some(meta) = st.actions.get_mut(act_raw) {
                            match hand {
                                Hand::Left => meta.left_priority = meta.left_priority.max(*prio),
                                Hand::Right => meta.right_priority = meta.right_priority.max(*prio),
                            }
                        }
                    }
                    for (act_raw, hand) in &grab_updates {
                        if let Some(meta) = st.actions.get_mut(act_raw) {
                            if meta.action_type == xr::ActionType::FLOAT_INPUT
                                || meta.action_type == xr::ActionType::BOOLEAN_INPUT
                            {
                                match hand {
                                    Hand::Left => meta.left_grab = true,
                                    Hand::Right => meta.right_grab = true,
                                }
                            }
                        }
                    }
                    if !pose_updates.is_empty() {
                        for sess in st.sessions.values_mut() {
                            if sess.instance_raw == inst_raw {
                                sess.ctrl_spaces_dirty = true;
                            }
                        }
                    }
                }
            }
        }
    }

    res
}

unsafe extern "system" fn hook_create_action_space(
    session: xr::Session,
    create_info: *const xr::ActionSpaceCreateInfo,
    space: *mut xr::Space,
) -> xr::Result {
    let sess_raw = session.into_raw();
    let (inst_raw, create_fn, path_to_str_fn) = {
        let st = STATE.lock();
        let inst = st.sessions.get(&sess_raw).map(|s| s.instance_raw);
        let d = inst.and_then(|id| st.instances.get(&id));
        (
            inst,
            d.and_then(|d| d.create_action_space),
            d.and_then(|d| d.path_to_string),
        )
    };
    let Some(f) = create_fn else {
        return xr::Result::ERROR_FUNCTION_UNSUPPORTED;
    };

    let res = f(session, create_info, space);
    if res == xr::Result::SUCCESS && !create_info.is_null() {
        let info = &*create_info;
        let explicit_hand = if let (Some(inst_id), Some(p2s)) = (inst_raw, path_to_str_fn) {
            xr_path_to_string(p2s, xr::Instance::from_raw(inst_id), info.subaction_path)
                .and_then(|s| hand_from_path_str(&s))
        } else {
            None
        };

        let obs = ObservedActionSpace {
            action_raw: info.action.into_raw(),
            subaction_path: info.subaction_path,
            explicit_hand,
        };
        let mut st = STATE.lock();
        if let Some(sess) = st.sessions.get_mut(&sess_raw) {
            if !sess.observed_action_spaces.contains(&obs) {
                sess.observed_action_spaces.push(obs);
                sess.ctrl_spaces_dirty = true;
            }
        }
    }

    res
}

/// Resolves the highest-priority Left and Right controller pose actions for `session`
/// and creates clean layer-owned identity-pose `XrSpace` handles for them.
unsafe fn refresh_controller_spaces(
    session: xr::Session,
    sess: &mut SessionState,
    dispatch: &InstanceDispatch,
    actions: &HashMap<u64, ActionMeta>,
) {
    let Some(create_act_space) = dispatch.create_action_space else {
        sess.ctrl_spaces_dirty = false;
        return;
    };

    // Candidate: (priority, is_observed, action_raw, action_set_raw, subaction_path)
    let mut best_left: Option<(PosePriority, bool, u64, u64, xr::Path)> = None;
    let mut best_right: Option<(PosePriority, bool, u64, u64, xr::Path)> = None;

    let consider = |best: &mut Option<(PosePriority, bool, u64, u64, xr::Path)>,
                    prio: PosePriority,
                    observed: bool,
                    act_raw: u64,
                    set_raw: u64,
                    sub: xr::Path| {
        if prio == PosePriority::None {
            return;
        }
        let better = match *best {
            None => true,
            Some((cur_prio, cur_obs, _, _, _)) => (prio, observed) > (cur_prio, cur_obs),
        };
        if better {
            *best = Some((prio, observed, act_raw, set_raw, sub));
        }
    };

    // 1. Prefer action spaces the application actually created
    for obs in &sess.observed_action_spaces {
        let Some(meta) = actions.get(&obs.action_raw) else {
            continue;
        };
        if !meta.is_pose {
            continue;
        }
        match obs.explicit_hand {
            Some(Hand::Left) => {
                let prio = meta.left_priority.max(PosePriority::FallbackName);
                consider(
                    &mut best_left,
                    prio,
                    true,
                    obs.action_raw,
                    meta.action_set_raw,
                    obs.subaction_path,
                );
            }
            Some(Hand::Right) => {
                let prio = meta.right_priority.max(PosePriority::FallbackName);
                consider(
                    &mut best_right,
                    prio,
                    true,
                    obs.action_raw,
                    meta.action_set_raw,
                    obs.subaction_path,
                );
            }
            None => {
                if meta.left_priority > PosePriority::None
                    && meta.right_priority == PosePriority::None
                {
                    consider(
                        &mut best_left,
                        meta.left_priority,
                        true,
                        obs.action_raw,
                        meta.action_set_raw,
                        obs.subaction_path,
                    );
                } else if meta.right_priority > PosePriority::None
                    && meta.left_priority == PosePriority::None
                {
                    consider(
                        &mut best_right,
                        meta.right_priority,
                        true,
                        obs.action_raw,
                        meta.action_set_raw,
                        obs.subaction_path,
                    );
                }
            }
        }
    }

    // 2. Fallback: scan pose actions with known hand bindings even if app hasn't created a space yet
    for (&act_raw, meta) in actions {
        if meta.instance_raw != sess.instance_raw || !meta.is_pose {
            continue;
        }
        if meta.left_priority > PosePriority::None {
            if let Some(sub) = meta.left_subaction_path {
                consider(
                    &mut best_left,
                    meta.left_priority,
                    false,
                    act_raw,
                    meta.action_set_raw,
                    sub,
                );
            } else if meta.subaction_path_count == 0 && meta.right_priority == PosePriority::None {
                consider(
                    &mut best_left,
                    meta.left_priority,
                    false,
                    act_raw,
                    meta.action_set_raw,
                    xr::Path::NULL,
                );
            }
        }
        if meta.right_priority > PosePriority::None {
            if let Some(sub) = meta.right_subaction_path {
                consider(
                    &mut best_right,
                    meta.right_priority,
                    false,
                    act_raw,
                    meta.action_set_raw,
                    sub,
                );
            } else if meta.subaction_path_count == 0 && meta.left_priority == PosePriority::None {
                consider(
                    &mut best_right,
                    meta.right_priority,
                    false,
                    act_raw,
                    meta.action_set_raw,
                    xr::Path::NULL,
                );
            }
        }
    }

    // Create or upgrade left controller space
    if let Some((prio, _, act_raw, set_raw, sub)) = best_left {
        let should_create = match sess.left_ctrl_space {
            None => true,
            Some(cur) => prio > cur.priority,
        };
        if should_create {
            let mut new_sp = xr::Space::NULL;
            let info = xr::ActionSpaceCreateInfo {
                ty: xr::ActionSpaceCreateInfo::TYPE,
                next: ptr::null(),
                action: xr::Action::from_raw(act_raw),
                subaction_path: sub,
                pose_in_action_space: xr::Posef::IDENTITY,
            };
            if create_act_space(session, &info, &mut new_sp) == xr::Result::SUCCESS
                && new_sp != xr::Space::NULL
            {
                if let Some(old) = sess.left_ctrl_space.replace(LayerControllerSpace {
                    space: new_sp,
                    action_raw: act_raw,
                    action_set_raw: set_raw,
                    priority: prio,
                }) {
                    if old.space != xr::Space::NULL {
                        let _ = (dispatch.destroy_space)(old.space);
                    }
                }
            }
        }
    }

    // Create or upgrade right controller space
    if let Some((prio, _, act_raw, set_raw, sub)) = best_right {
        let should_create = match sess.right_ctrl_space {
            None => true,
            Some(cur) => prio > cur.priority,
        };
        if should_create {
            let mut new_sp = xr::Space::NULL;
            let info = xr::ActionSpaceCreateInfo {
                ty: xr::ActionSpaceCreateInfo::TYPE,
                next: ptr::null(),
                action: xr::Action::from_raw(act_raw),
                subaction_path: sub,
                pose_in_action_space: xr::Posef::IDENTITY,
            };
            if create_act_space(session, &info, &mut new_sp) == xr::Result::SUCCESS
                && new_sp != xr::Space::NULL
            {
                if let Some(old) = sess.right_ctrl_space.replace(LayerControllerSpace {
                    space: new_sp,
                    action_raw: act_raw,
                    action_set_raw: set_raw,
                    priority: prio,
                }) {
                    if old.space != xr::Space::NULL {
                        let _ = (dispatch.destroy_space)(old.space);
                    }
                }
            }
        }
    }

    sess.ctrl_spaces_dirty = false;
}

// ============================================================================
// 3D Quaternion & Pose Math Helpers (OpenXR right-handed coordinate system)
// ============================================================================

fn quat_mul(a: xr::Quaternionf, b: xr::Quaternionf) -> xr::Quaternionf {
    xr::Quaternionf {
        x: a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
        y: a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
        z: a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
        w: a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
    }
}

fn quat_normalize(q: xr::Quaternionf) -> xr::Quaternionf {
    let len_sq = q.x * q.x + q.y * q.y + q.z * q.z + q.w * q.w;
    if len_sq <= 1e-12 {
        return xr::Quaternionf::IDENTITY;
    }
    let inv = 1.0 / len_sq.sqrt();
    xr::Quaternionf {
        x: q.x * inv,
        y: q.y * inv,
        z: q.z * inv,
        w: q.w * inv,
    }
}

fn quat_rotate_vec(q: xr::Quaternionf, v: xr::Vector3f) -> xr::Vector3f {
    let tx = 2.0 * (q.y * v.z - q.z * v.y);
    let ty = 2.0 * (q.z * v.x - q.x * v.z);
    let tz = 2.0 * (q.x * v.y - q.y * v.x);
    xr::Vector3f {
        x: v.x + q.w * tx + (q.y * tz - q.z * ty),
        y: v.y + q.w * ty + (q.z * tx - q.x * tz),
        z: v.z + q.w * tz + (q.x * ty - q.y * tx),
    }
}

/// Intrinsic Yaw (Y) * Pitch (X) * Roll (Z) Euler angles in degrees -> unit quaternion.
fn euler_deg_to_quat(pitch_deg: f32, yaw_deg: f32, roll_deg: f32) -> xr::Quaternionf {
    let (sp, cp) = (pitch_deg.to_radians() * 0.5).sin_cos();
    let (sy, cy) = (yaw_deg.to_radians() * 0.5).sin_cos();
    let (sr, cr) = (roll_deg.to_radians() * 0.5).sin_cos();

    let qx = xr::Quaternionf {
        x: sp,
        y: 0.0,
        z: 0.0,
        w: cp,
    };
    let qy = xr::Quaternionf {
        x: 0.0,
        y: sy,
        z: 0.0,
        w: cy,
    };
    let qz = xr::Quaternionf {
        x: 0.0,
        y: 0.0,
        z: sr,
        w: cr,
    };

    quat_normalize(quat_mul(quat_mul(qy, qx), qz))
}

fn vec_cross(a: xr::Vector3f, b: xr::Vector3f) -> xr::Vector3f {
    xr::Vector3f {
        x: a.y * b.z - a.z * b.y,
        y: a.z * b.x - a.x * b.z,
        z: a.x * b.y - a.y * b.x,
    }
}

fn vec_normalize(v: xr::Vector3f) -> Option<xr::Vector3f> {
    let len_sq = v.x * v.x + v.y * v.y + v.z * v.z;
    if len_sq <= 1e-10 {
        return None;
    }
    let inv = 1.0 / len_sq.sqrt();
    Some(xr::Vector3f {
        x: v.x * inv,
        y: v.y * inv,
        z: v.z * inv,
    })
}

/// Builds a quaternion whose local +Z axis points from `quad_pos` toward `head_pos`,
/// keeping the quad upright with respect to world +Y.
fn billboard_quat(quad_pos: xr::Vector3f, head_pos: xr::Vector3f) -> xr::Quaternionf {
    let to_head = xr::Vector3f {
        x: head_pos.x - quad_pos.x,
        y: head_pos.y - quad_pos.y,
        z: head_pos.z - quad_pos.z,
    };
    let Some(z_axis) = vec_normalize(to_head) else {
        return xr::Quaternionf::IDENTITY;
    };
    let up_ref = if z_axis.y.abs() > 0.98 {
        xr::Vector3f {
            x: 0.0,
            y: 0.0,
            z: 1.0,
        }
    } else {
        xr::Vector3f {
            x: 0.0,
            y: 1.0,
            z: 0.0,
        }
    };
    let Some(x_axis) = vec_normalize(vec_cross(up_ref, z_axis)) else {
        return xr::Quaternionf::IDENTITY;
    };
    let y_axis = vec_cross(z_axis, x_axis);

    // Convert 3x3 rotation matrix [x_axis, y_axis, z_axis] (columns) to quaternion
    let m00 = x_axis.x;
    let m01 = y_axis.x;
    let m02 = z_axis.x;
    let m10 = x_axis.y;
    let m11 = y_axis.y;
    let m12 = z_axis.y;
    let m20 = x_axis.z;
    let m21 = y_axis.z;
    let m22 = z_axis.z;

    let trace = m00 + m11 + m22;
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        xr::Quaternionf {
            w: 0.25 * s,
            x: (m21 - m12) / s,
            y: (m02 - m20) / s,
            z: (m10 - m01) / s,
        }
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        xr::Quaternionf {
            w: (m21 - m12) / s,
            x: 0.25 * s,
            y: (m01 + m10) / s,
            z: (m02 + m20) / s,
        }
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        xr::Quaternionf {
            w: (m02 - m20) / s,
            x: (m01 + m10) / s,
            y: 0.25 * s,
            z: (m12 + m21) / s,
        }
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        xr::Quaternionf {
            w: (m10 - m01) / s,
            x: (m02 + m20) / s,
            y: (m12 + m21) / s,
            z: 0.25 * s,
        }
    };
    quat_normalize(q)
}

unsafe fn locate_space_pose(
    locate_fn: pfn::LocateSpace,
    space: xr::Space,
    base_space: xr::Space,
    time: xr::Time,
) -> Option<xr::Posef> {
    if space == xr::Space::NULL || base_space == xr::Space::NULL {
        return None;
    }
    let mut loc = xr::SpaceLocation {
        ty: xr::SpaceLocation::TYPE,
        next: ptr::null_mut(),
        location_flags: xr::SpaceLocationFlags::EMPTY,
        pose: xr::Posef::IDENTITY,
    };
    if locate_fn(space, base_space, time, &mut loc) != xr::Result::SUCCESS {
        return None;
    }
    let valid = xr::SpaceLocationFlags::POSITION_VALID | xr::SpaceLocationFlags::ORIENTATION_VALID;
    if loc.location_flags.contains(valid) {
        Some(loc.pose)
    } else {
        None
    }
}

fn quat_conjugate(q: xr::Quaternionf) -> xr::Quaternionf {
    xr::Quaternionf {
        x: -q.x,
        y: -q.y,
        z: -q.z,
        w: q.w,
    }
}

fn pose_mul(a: xr::Posef, b: xr::Posef) -> xr::Posef {
    let rotated = quat_rotate_vec(a.orientation, b.position);
    xr::Posef {
        orientation: quat_normalize(quat_mul(a.orientation, b.orientation)),
        position: xr::Vector3f {
            x: a.position.x + rotated.x,
            y: a.position.y + rotated.y,
            z: a.position.z + rotated.z,
        },
    }
}

fn pose_inverse(p: xr::Posef) -> xr::Posef {
    let inv_q = quat_conjugate(quat_normalize(p.orientation));
    let neg_pos = xr::Vector3f {
        x: -p.position.x,
        y: -p.position.y,
        z: -p.position.z,
    };
    xr::Posef {
        orientation: inv_q,
        position: quat_rotate_vec(inv_q, neg_pos),
    }
}

/// Exact inverse of `euler_deg_to_quat` (intrinsic Y * X * Z order): returns `(pitch_deg, yaw_deg, roll_deg)`.
fn quat_to_euler_yxz_deg(q: xr::Quaternionf) -> (f32, f32, f32) {
    let q = quat_normalize(q);
    let m00 = 1.0 - 2.0 * (q.y * q.y + q.z * q.z);
    let m02 = 2.0 * (q.x * q.z + q.y * q.w);
    let m10 = 2.0 * (q.x * q.y + q.z * q.w);
    let m11 = 1.0 - 2.0 * (q.x * q.x + q.z * q.z);
    let m12 = 2.0 * (q.y * q.z - q.x * q.w);
    let m20 = 2.0 * (q.x * q.z - q.y * q.w);
    let m22 = 1.0 - 2.0 * (q.x * q.x + q.y * q.y);

    let pitch = (-m12).clamp(-1.0, 1.0).asin();
    let (yaw, roll) = if pitch.cos().abs() > 1e-4 {
        (m02.atan2(m22), m10.atan2(m11))
    } else {
        ((-m20).atan2(m00), 0.0)
    };

    (pitch.to_degrees(), yaw.to_degrees(), roll.to_degrees())
}

/// Checks if any physical grip/squeeze or trigger press action on `hand` is currently pressed.
/// Excludes capacitive `/touch` & `/proximity` bindings and ambiguous two-hand actions without
/// subaction paths, and uses Schmitt-trigger hysteresis (0.75 press / 0.35 release) on floats.
/// Returns `(has_grab_action, is_currently_pressed)`.
unsafe fn poll_hand_grab(
    session: xr::Session,
    dispatch: &InstanceDispatch,
    actions: &HashMap<u64, ActionMeta>,
    instance_raw: u64,
    hand: Hand,
    was_grabbing: bool,
) -> (bool, bool) {
    let float_threshold = if was_grabbing { 0.35 } else { 0.75 };
    let mut found_float = false;
    let mut float_pressed = false;
    let mut found_bool = false;
    let mut bool_pressed = false;

    for (&act_raw, meta) in actions {
        if meta.instance_raw != instance_raw || meta.has_touch_binding {
            continue;
        }
        // Skip ambiguous actions bound to both hands without subaction paths
        if meta.subaction_path_count == 0 && meta.left_grab && meta.right_grab {
            continue;
        }
        let matches_hand = match hand {
            Hand::Left => meta.left_grab,
            Hand::Right => meta.right_grab,
        };
        if !matches_hand {
            continue;
        }
        let subaction_path = match hand {
            Hand::Left => meta.left_subaction_path.unwrap_or(xr::Path::NULL),
            Hand::Right => meta.right_subaction_path.unwrap_or(xr::Path::NULL),
        };
        let get_info = xr::ActionStateGetInfo {
            ty: xr::ActionStateGetInfo::TYPE,
            next: ptr::null(),
            action: xr::Action::from_raw(act_raw),
            subaction_path,
        };

        if meta.action_type == xr::ActionType::FLOAT_INPUT {
            if let Some(get_float) = dispatch.get_action_state_float {
                let mut state = xr::ActionStateFloat {
                    ty: xr::ActionStateFloat::TYPE,
                    next: ptr::null_mut(),
                    current_state: 0.0,
                    changed_since_last_sync: xr::FALSE,
                    last_change_time: xr::Time::from_nanos(0),
                    is_active: xr::FALSE,
                };
                if get_float(session, &get_info, &mut state) == xr::Result::SUCCESS
                    && state.is_active == xr::TRUE
                {
                    found_float = true;
                    if state.current_state > float_threshold {
                        float_pressed = true;
                    }
                }
            }
        } else if meta.action_type == xr::ActionType::BOOLEAN_INPUT {
            if let Some(get_bool) = dispatch.get_action_state_boolean {
                let mut state = xr::ActionStateBoolean {
                    ty: xr::ActionStateBoolean::TYPE,
                    next: ptr::null_mut(),
                    current_state: xr::FALSE,
                    changed_since_last_sync: xr::FALSE,
                    last_change_time: xr::Time::from_nanos(0),
                    is_active: xr::FALSE,
                };
                if get_bool(session, &get_info, &mut state) == xr::Result::SUCCESS
                    && state.is_active == xr::TRUE
                {
                    found_bool = true;
                    if state.current_state == xr::TRUE {
                        bool_pressed = true;
                    }
                }
            }
        }
    }

    // Prefer analog float actions (squeeze/value, trigger/value) when present so we never rely on
    // runtime-synthesized boolean clicks unless no float action is active.
    if found_float {
        (true, float_pressed)
    } else if found_bool {
        (true, bool_pressed)
    } else {
        (false, false)
    }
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
        if sess.last_config.enabled {
            sess.metrics.on_wait_frame_start();
        }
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
            if sess.last_config.enabled {
                sess.metrics.on_wait_frame_end(period);
            }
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
        if sess.last_config.enabled {
            sess.metrics.on_begin_frame();
            if let Some(ref mut timer) = sess.gpu_timer {
                timer.begin_frame();
            }
        }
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
    let (end_fn, quad_layer_opt) = 'locked: {
        let mut st = STATE.lock();
        let GlobalState {
            ref instances,
            ref mut sessions,
            ref actions,
            ref mut shm,
            ..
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

        let was_enabled = sess.last_config.enabled;
        sess.sensors.set_active(cfg.enabled);

        // Fast standby path when HUD is hidden: zero GPU queries, zero pose queries,
        // zero HUD rendering, and zero composition layer submission.
        if !cfg.enabled {
            // If toggled off mid-frame after hook_begin_frame started a GPU timer slot, close it cleanly.
            if was_enabled {
                if let Some(ref mut timer) = sess.gpu_timer {
                    let _ = timer.end_frame();
                }
            }
            sess.edit_override = None;
            sess.edit_grab_rel_pose = None;
            sess.edit_grab_armed = false;
            sess.last_edit_mode = false;
            sess.last_grabbing = false;
            sess.last_config = cfg;
            sess.last_config_seq = cfg.config_seq;

            if sess.has_uploaded_once {
                desktop_mirror::on_end_frame(&cfg, &sess.canvas.pixels, false);
            }

            let now = Instant::now();
            let should_publish_shm = sess
                .last_shm_update
                .map(|t| now.saturating_duration_since(t).as_millis() >= TELEMETRY_SHM_INTERVAL_MS)
                .unwrap_or(true);
            if should_publish_shm {
                sess.last_shm_update = Some(now);
                if let Some(ref shm_handle) = shm {
                    shm_handle.write_standby_heartbeat(std::process::id(), sess.api_kind);
                }
            }
            break 'locked (dispatch.end_frame, None);
        }

        // Lazily resolve / upgrade layer-owned left & right controller action spaces
        if sess.ctrl_spaces_dirty {
            refresh_controller_spaces(session, sess, dispatch, actions);
        }

        // Locate controller poses if we have a base reference space (LOCAL/STAGE, fallback VIEW)
        let display_time = (*frame_end_info).display_time;
        let base_space = if sess.local_space != xr::Space::NULL {
            sess.local_space
        } else {
            sess.view_space
        };

        let left_pose = dispatch.locate_space.and_then(|loc_fn| {
            sess.left_ctrl_space
                .and_then(|c| locate_space_pose(loc_fn, c.space, base_space, display_time))
        });
        let right_pose = dispatch.locate_space.and_then(|loc_fn| {
            sess.right_ctrl_space
                .and_then(|c| locate_space_pose(loc_fn, c.space, base_space, display_time))
        });

        sess.left_tracked_now = left_pose.is_some();
        sess.right_tracked_now = right_pose.is_some();
        if sess.left_tracked_now {
            sess.left_ever_tracked = true;
        }
        if sess.right_tracked_now {
            sess.right_ever_tracked = true;
        }

        let mut ctrl_flags = 0u32;
        if sess.left_ctrl_space.is_some() {
            ctrl_flags |= CTRL_FLAG_LEFT_DETECTED;
        }
        if sess.left_tracked_now {
            ctrl_flags |= CTRL_FLAG_LEFT_TRACKED;
        }
        if sess.right_ctrl_space.is_some() {
            ctrl_flags |= CTRL_FLAG_RIGHT_DETECTED;
        }
        if sess.right_tracked_now {
            ctrl_flags |= CTRL_FLAG_RIGHT_TRACKED;
        }

        let hw_gpu_ms = sess.gpu_timer.as_mut().and_then(|t| t.end_frame());
        let gpu_busy_ms = sess.gpu_busy.as_mut().and_then(|c| c.sample());
        let hw = sess.sensors.latest();
        sess.metrics.on_end_frame(hw, hw_gpu_ms, gpu_busy_ms);

        // --- In-Headset 6DOF VR Placement Edit Mode ---
        let mut is_grabbing = false;
        let mut edit_flags = 0u32;
        let mut edit_hand_label = "OTHER";

        if cfg.edit_mode
            && (cfg.anchor == HudAnchor::LeftController || cfg.anchor == HudAnchor::RightController)
        {
            let (anchor_pose_opt, edit_hand, edit_pose_opt) = match cfg.anchor {
                HudAnchor::LeftController => {
                    edit_hand_label = "RIGHT";
                    (left_pose, Hand::Right, right_pose)
                }
                HudAnchor::RightController => {
                    edit_hand_label = "LEFT";
                    (right_pose, Hand::Left, left_pose)
                }
                HudAnchor::Head => (None, Hand::Right, None),
            };

            if !sess.last_edit_mode {
                sess.edit_grab_armed = false;
            }

            let (grab_ready, raw_grab_down) = poll_hand_grab(
                session,
                dispatch,
                actions,
                sess.instance_raw,
                edit_hand,
                sess.last_grabbing,
            );
            if !raw_grab_down {
                sess.edit_grab_armed = true;
            }
            let grab_down = raw_grab_down && sess.edit_grab_armed;
            if grab_ready {
                edit_flags |= EDIT_FLAG_GRAB_READY;
            }

            // Initialize or refresh edit_override when entering edit mode or when the user
            // explicitly clicks a preset / moves a slider in the desktop app (config_seq changed).
            if (!sess.last_edit_mode || cfg.config_seq != sess.last_config_seq) && !grab_down {
                sess.edit_override = Some(EditPoseOverride {
                    ox_m: cfg.ctrl_offset_x_m,
                    oy_m: cfg.ctrl_offset_y_m,
                    oz_m: cfg.ctrl_offset_z_m,
                    pitch_deg: cfg.ctrl_rot_pitch_deg,
                    yaw_deg: cfg.ctrl_rot_yaw_deg,
                    roll_deg: cfg.ctrl_rot_roll_deg,
                });
            }
            let cur_ov = sess.edit_override.get_or_insert(EditPoseOverride {
                ox_m: cfg.ctrl_offset_x_m,
                oy_m: cfg.ctrl_offset_y_m,
                oz_m: cfg.ctrl_offset_z_m,
                pitch_deg: cfg.ctrl_rot_pitch_deg,
                yaw_deg: cfg.ctrl_rot_yaw_deg,
                roll_deg: cfg.ctrl_rot_roll_deg,
            });

            if grab_down {
                if let (Some(anchor_pose), Some(edit_pose)) = (anchor_pose_opt, edit_pose_opt) {
                    is_grabbing = true;
                    edit_flags |= EDIT_FLAG_GRABBING;

                    // Capture HUD's pose relative to the edit hand on the first frame of the grab
                    let rel_pose = *sess.edit_grab_rel_pose.get_or_insert_with(|| {
                        let local_offset = xr::Vector3f {
                            x: cur_ov.ox_m,
                            y: cur_ov.oy_m,
                            z: cur_ov.oz_m,
                        };
                        let rot_offset = quat_rotate_vec(anchor_pose.orientation, local_offset);
                        let hud_world_pos = xr::Vector3f {
                            x: anchor_pose.position.x + rot_offset.x,
                            y: anchor_pose.position.y + rot_offset.y,
                            z: anchor_pose.position.z + rot_offset.z,
                        };
                        let hud_world_rot = if cfg.ctrl_face_head {
                            let head_pos = if base_space == sess.view_space {
                                xr::Vector3f {
                                    x: 0.0,
                                    y: 0.0,
                                    z: 0.0,
                                }
                            } else {
                                dispatch
                                    .locate_space
                                    .and_then(|loc_fn| {
                                        locate_space_pose(
                                            loc_fn,
                                            sess.view_space,
                                            base_space,
                                            display_time,
                                        )
                                    })
                                    .map(|p| p.position)
                                    .unwrap_or(xr::Vector3f {
                                        x: 0.0,
                                        y: 0.0,
                                        z: 0.0,
                                    })
                            };
                            billboard_quat(hud_world_pos, head_pos)
                        } else {
                            let q_off = euler_deg_to_quat(
                                cur_ov.pitch_deg,
                                cur_ov.yaw_deg,
                                cur_ov.roll_deg,
                            );
                            quat_normalize(quat_mul(anchor_pose.orientation, q_off))
                        };
                        let hud_world = xr::Posef {
                            orientation: hud_world_rot,
                            position: hud_world_pos,
                        };
                        pose_mul(pose_inverse(edit_pose), hud_world)
                    });

                    // Move & rotate HUD 1:1 with the edit hand, then express back in anchor-hand space
                    let new_hud_world = pose_mul(edit_pose, rel_pose);
                    let new_in_anchor = pose_mul(pose_inverse(anchor_pose), new_hud_world);

                    cur_ov.ox_m = new_in_anchor.position.x.clamp(-0.30, 0.30);
                    cur_ov.oy_m = new_in_anchor.position.y.clamp(-0.30, 0.30);
                    cur_ov.oz_m = new_in_anchor.position.z.clamp(-0.30, 0.30);
                    if !cfg.ctrl_face_head {
                        let (p, y, r) = quat_to_euler_yxz_deg(new_in_anchor.orientation);
                        cur_ov.pitch_deg = p.clamp(-180.0, 180.0);
                        cur_ov.yaw_deg = y.clamp(-180.0, 180.0);
                        cur_ov.roll_deg = r.clamp(-180.0, 180.0);
                    }

                    if let Some(ref shm_handle) = shm {
                        shm_handle.publish_edited_pose(
                            (cur_ov.ox_m * 1000.0).round() as i32,
                            (cur_ov.oy_m * 1000.0).round() as i32,
                            (cur_ov.oz_m * 1000.0).round() as i32,
                            cur_ov.pitch_deg.round() as i32,
                            cur_ov.yaw_deg.round() as i32,
                            cur_ov.roll_deg.round() as i32,
                        );
                    }
                }
            } else {
                sess.edit_grab_rel_pose = None;
            }
        } else {
            sess.edit_override = None;
            sess.edit_grab_rel_pose = None;
            sess.edit_grab_armed = false;
        }

        if let Some(ref shm_handle) = shm {
            shm_handle.write_edit_state_flags(edit_flags);
        }

        let edit_visual_changed =
            cfg.edit_mode != sess.last_edit_mode || is_grabbing != sess.last_grabbing;
        let config_changed = cfg.display_mode != sess.last_config.display_mode
            || (cfg.opacity - sess.last_config.opacity).abs() > 0.01
            || edit_visual_changed;
        sess.last_config = cfg;
        sess.last_edit_mode = cfg.edit_mode;
        sess.last_grabbing = is_grabbing;
        sess.last_config_seq = cfg.config_seq;

        let now = Instant::now();
        let redraw_interval_ms = match cfg.display_mode {
            HudDisplayMode::Full => HUD_REDRAW_INTERVAL_MS,
            HudDisplayMode::Compact | HudDisplayMode::FpsOnly => HUD_NUMBERS_INTERVAL_MS,
        };
        let should_redraw_hud = cfg.enabled
            && sess.swapchain != xr::Swapchain::NULL
            && (config_changed
                || !sess.has_uploaded_once
                || sess
                    .last_hud_update
                    .map(|t| now.saturating_duration_since(t).as_millis() >= redraw_interval_ms)
                    .unwrap_or(true));
        let should_publish_shm = sess
            .last_shm_update
            .map(|t| now.saturating_duration_since(t).as_millis() >= TELEMETRY_SHM_INTERVAL_MS)
            .unwrap_or(true);

        let mut hud_redrew_this_frame = false;

        if should_redraw_hud || should_publish_shm {
            let live_snap = sess.metrics.snapshot(sess.sensors.latest());

            // Publish live telemetry to VR Launcher desktop UI at 10 Hz
            if should_publish_shm {
                sess.last_shm_update = Some(now);
                if let Some(ref shm_handle) = shm {
                    shm_handle.write_telemetry(
                        true,
                        std::process::id(),
                        sess.api_kind,
                        ctrl_flags,
                        &live_snap,
                    );
                }
            }

            // Rasterize & upload HUD texture only when enabled
            if should_redraw_hud {
                sess.last_hud_update = Some(now);
                let in_ctrl_edit = cfg.edit_mode
                    && (cfg.anchor == HudAnchor::LeftController
                        || cfg.anchor == HudAnchor::RightController);

                // Ultra-lightweight FPS-only skip: if FPS integer & color bucket haven't changed,
                // skip both CPU rasterization and GPU upload completely!
                let fps_only_unchanged = if cfg.display_mode == HudDisplayMode::FpsOnly
                    && !config_changed
                    && sess.has_uploaded_once
                    && !in_ctrl_edit
                {
                    let fps_int = live_snap.fps.round().max(0.0) as u32;
                    let ratio = if live_snap.display_hz > 1.0 {
                        live_snap.fps / live_snap.display_hz
                    } else {
                        1.0
                    };
                    let bucket = if ratio >= 0.94 { 0u8 } else { 1u8 };
                    let key = (fps_int, bucket);
                    if sess.last_fps_only_key == Some(key) {
                        true
                    } else {
                        sess.last_fps_only_key = Some(key);
                        false
                    }
                } else {
                    if cfg.display_mode != HudDisplayMode::FpsOnly || config_changed || in_ctrl_edit {
                        sess.last_fps_only_key = None;
                    }
                    false
                };

                if !fps_only_unchanged {
                    let should_full_redraw = config_changed
                        || !sess.has_uploaded_once
                        || cfg.display_mode != HudDisplayMode::Full
                        || in_ctrl_edit
                        || sess
                            .last_numbers_update
                            .map(|t| {
                                now.saturating_duration_since(t).as_millis()
                                    >= HUD_NUMBERS_INTERVAL_MS
                            })
                            .unwrap_or(true);

                    if let Some(ref mut uploader) = sess.uploader {
                        let did_graphs_only = if !should_full_redraw {
                            sess.canvas
                                .render_graphs_only(&live_snap, sess.api_kind, cfg.opacity)
                        } else {
                            false
                        };

                        if !did_graphs_only {
                            sess.last_numbers_update = Some(now);
                            sess.canvas.render(
                                &live_snap,
                                sess.api_kind,
                                cfg.display_mode,
                                cfg.opacity,
                            );
                            if in_ctrl_edit {
                                sess.canvas.draw_edit_mode_overlay(
                                    cfg.display_mode,
                                    is_grabbing,
                                    edit_hand_label,
                                );
                            }
                        }

                        let (vis_w, vis_h) = hud_dimensions_for_mode(cfg.display_mode);
                        let acq_info = xr::SwapchainImageAcquireInfo {
                            ty: xr::SwapchainImageAcquireInfo::TYPE,
                            next: ptr::null(),
                        };
                        let mut img_idx: u32 = 0;
                        if (dispatch.acquire_swapchain_image)(
                            sess.swapchain,
                            &acq_info,
                            &mut img_idx,
                        ) == xr::Result::SUCCESS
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
                                    GraphicsUploader::D3D11(u) => u.upload(
                                        img_idx as usize,
                                        &sess.canvas.pixels,
                                        vis_w,
                                        vis_h,
                                    ),
                                    GraphicsUploader::D3D12(u) => u.upload(
                                        img_idx as usize,
                                        &sess.canvas.pixels,
                                        vis_w,
                                        vis_h,
                                    ),
                                };
                                if ok {
                                    sess.has_uploaded_once = true;
                                    hud_redrew_this_frame = true;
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
        }

        // Composite onto desktop mirror / recording swapchain if enabled
        if sess.has_uploaded_once {
            desktop_mirror::on_end_frame(&cfg, &sess.canvas.pixels, hud_redrew_this_frame);
        }

        // Build quad composition layer if enabled and we have a valid uploaded image
        let quad = if cfg.enabled
            && sess.has_uploaded_once
            && sess.view_space != xr::Space::NULL
            && sess.swapchain != xr::Swapchain::NULL
            && (*frame_end_info).layer_count > 0
            && !(*frame_end_info).layers.is_null()
        {
            let (vis_w, vis_h) = hud_dimensions_for_mode(cfg.display_mode);
            let quad_aspect = vis_h as f32 / vis_w as f32;

            let build_head_quad = || {
                let ox = cfg.head_offset_x_m;
                let oy = cfg.head_offset_y_m;
                let base_width_m = match cfg.display_mode {
                    HudDisplayMode::FpsOnly => 0.072 * cfg.scale,
                    HudDisplayMode::Full | HudDisplayMode::Compact => 0.28 * cfg.scale,
                };
                let base_height_m = base_width_m * quad_aspect;
                xr::CompositionLayerQuad {
                    ty: xr::CompositionLayerQuad::TYPE,
                    next: ptr::null(),
                    layer_flags: xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA,
                    space: sess.view_space,
                    eye_visibility: xr::EyeVisibility::BOTH,
                    sub_image: xr::SwapchainSubImage {
                        swapchain: sess.swapchain,
                        image_rect: xr::Rect2Di {
                            offset: xr::Offset2Di { x: 0, y: 0 },
                            extent: xr::Extent2Di {
                                width: vis_w as i32,
                                height: vis_h as i32,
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
                }
            };

            let build_ctrl_quad = |ctrl_pose: xr::Posef| {
                // Controller-attached HUD uses smartwatch/forearm scale (~12 cm wide at 100%, ~6.5 cm for FPS-only)
                let base_width_m = match cfg.display_mode {
                    HudDisplayMode::FpsOnly => 0.048 * cfg.scale,
                    HudDisplayMode::Full | HudDisplayMode::Compact => 0.12 * cfg.scale,
                };
                let base_height_m = base_width_m * quad_aspect;

                let (ox_m, oy_m, oz_m, pitch_deg, yaw_deg, roll_deg) =
                    if let Some(ov) = sess.edit_override {
                        (
                            ov.ox_m,
                            ov.oy_m,
                            ov.oz_m,
                            ov.pitch_deg,
                            ov.yaw_deg,
                            ov.roll_deg,
                        )
                    } else {
                        (
                            cfg.ctrl_offset_x_m,
                            cfg.ctrl_offset_y_m,
                            cfg.ctrl_offset_z_m,
                            cfg.ctrl_rot_pitch_deg,
                            cfg.ctrl_rot_yaw_deg,
                            cfg.ctrl_rot_roll_deg,
                        )
                    };

                let local_offset = xr::Vector3f {
                    x: ox_m,
                    y: oy_m,
                    z: oz_m,
                };
                let rotated_offset = quat_rotate_vec(ctrl_pose.orientation, local_offset);
                let world_pos = xr::Vector3f {
                    x: ctrl_pose.position.x + rotated_offset.x,
                    y: ctrl_pose.position.y + rotated_offset.y,
                    z: ctrl_pose.position.z + rotated_offset.z,
                };

                let world_rot = if cfg.ctrl_face_head {
                    let head_pos = if base_space == sess.view_space {
                        xr::Vector3f {
                            x: 0.0,
                            y: 0.0,
                            z: 0.0,
                        }
                    } else {
                        dispatch
                            .locate_space
                            .and_then(|loc_fn| {
                                locate_space_pose(loc_fn, sess.view_space, base_space, display_time)
                            })
                            .map(|p| p.position)
                            .unwrap_or(xr::Vector3f {
                                x: 0.0,
                                y: 0.0,
                                z: 0.0,
                            })
                    };
                    billboard_quat(world_pos, head_pos)
                } else {
                    let offset_rot = euler_deg_to_quat(pitch_deg, yaw_deg, roll_deg);
                    quat_normalize(quat_mul(ctrl_pose.orientation, offset_rot))
                };

                xr::CompositionLayerQuad {
                    ty: xr::CompositionLayerQuad::TYPE,
                    next: ptr::null(),
                    layer_flags: xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA,
                    space: base_space,
                    eye_visibility: xr::EyeVisibility::BOTH,
                    sub_image: xr::SwapchainSubImage {
                        swapchain: sess.swapchain,
                        image_rect: xr::Rect2Di {
                            offset: xr::Offset2Di { x: 0, y: 0 },
                            extent: xr::Extent2Di {
                                width: vis_w as i32,
                                height: vis_h as i32,
                            },
                        },
                        image_array_index: 0,
                    },
                    pose: xr::Posef {
                        orientation: world_rot,
                        position: world_pos,
                    },
                    size: xr::Extent2Df {
                        width: base_width_m,
                        height: base_height_m,
                    },
                }
            };

            match cfg.anchor {
                HudAnchor::Head => Some(build_head_quad()),
                HudAnchor::LeftController => match left_pose {
                    Some(pose) => Some(build_ctrl_quad(pose)),
                    // If the controller was tracked earlier and temporarily lost tracking,
                    // hide the quad rather than snapping it to the user's face.
                    None if sess.left_ever_tracked => None,
                    // If no controller action exists at all (e.g. gamepad-only sim), fall back to head.
                    None => Some(build_head_quad()),
                },
                HudAnchor::RightController => match right_pose {
                    Some(pose) => Some(build_ctrl_quad(pose)),
                    None if sess.right_ever_tracked => None,
                    None => Some(build_head_quad()),
                },
            }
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
