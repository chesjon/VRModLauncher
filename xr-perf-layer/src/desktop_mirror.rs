//! Desktop mirror / recording compositor for DX11 and DX12.
//!
//! Hooks `IDXGISwapChain::Present` and `IDXGISwapChain1::Present1` via the DXGI COM vtable
//! so the performance HUD can be composited onto the game's desktop mirror backbuffer right
//! before presentation — making it visible in NVIDIA Overlay (both Game Capture and Desktop
//! Capture) as well as OBS Game/Window Capture.
//!
//! Handles both UEVR (where `xrEndFrame` runs nested inside `IDXGISwapChain::Present` AFTER
//! UEVR copies the backbuffer to OpenXR) and native OpenXR apps (where `Present` runs
//! independently of `xrEndFrame`).

use crate::hud_render::{hud_dimensions_for_mode, HUD_HEIGHT, HUD_WIDTH};
use crate::ipc::{GraphicsApiKind, HudConfigSnapshot, HudDisplayMode, RecordingCorner};
use minhook::MinHook;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::cell::Cell;
use std::ffi::c_void;
use std::mem::{size_of, ManuallyDrop};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use windows::core::{Interface, HRESULT, PCSTR, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11BlendState, ID3D11Buffer, ID3D11DepthStencilState, ID3D11DepthStencilView, ID3D11Device,
    ID3D11DeviceContext, ID3D11GeometryShader, ID3D11PixelShader,
    ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_BOX,
    D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_ALWAYS, D3D11_CULL_NONE,
    D3D11_DEPTH_STENCIL_DESC, D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_RASTERIZER_DESC, D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC,
    D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0,
    D3D11_TEX2D_SRV, D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT,
    D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Direct3D12::{
    D3D12SerializeRootSignature, ID3D12CommandAllocator, ID3D12CommandList, ID3D12CommandQueue,
    ID3D12DescriptorHeap, ID3D12Device, ID3D12Fence, ID3D12GraphicsCommandList,
    ID3D12PipelineState, ID3D12Resource, ID3D12RootSignature, D3D12_BLEND_DESC,
    D3D12_BLEND_INV_SRC_ALPHA, D3D12_BLEND_ONE, D3D12_BLEND_OP_ADD, D3D12_COLOR_WRITE_ENABLE_ALL,
    D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMPARISON_FUNC_ALWAYS,
    D3D12_CPU_PAGE_PROPERTY_UNKNOWN, D3D12_CULL_MODE_NONE, D3D12_DEPTH_STENCIL_DESC,
    D3D12_DESCRIPTOR_HEAP_DESC, D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
    D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
    D3D12_DESCRIPTOR_HEAP_TYPE_RTV, D3D12_DESCRIPTOR_RANGE, D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
    D3D12_FENCE_FLAG_NONE, D3D12_FILL_MODE_SOLID, D3D12_FILTER_MIN_MAG_MIP_LINEAR,
    D3D12_GRAPHICS_PIPELINE_STATE_DESC, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_UPLOAD, D3D12_MEMORY_POOL_UNKNOWN,
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT, D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE, D3D12_RANGE,
    D3D12_RASTERIZER_DESC, D3D12_RENDER_TARGET_BLEND_DESC, D3D12_RESOURCE_BARRIER,
    D3D12_RESOURCE_BARRIER_0, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
    D3D12_RESOURCE_BARRIER_FLAG_NONE, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_DESC,
    D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_NONE,
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_GENERIC_READ,
    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_PRESENT,
    D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_TRANSITION_BARRIER, D3D12_ROOT_CONSTANTS,
    D3D12_ROOT_DESCRIPTOR_TABLE, D3D12_ROOT_PARAMETER, D3D12_ROOT_PARAMETER_0,
    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
    D3D12_ROOT_SIGNATURE_DESC, D3D12_ROOT_SIGNATURE_FLAG_NONE, D3D12_SHADER_BYTECODE,
    D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
    D3D12_SHADER_RESOURCE_VIEW_DESC, D3D12_SHADER_RESOURCE_VIEW_DESC_0,
    D3D12_SHADER_VISIBILITY_PIXEL, D3D12_SHADER_VISIBILITY_VERTEX, D3D12_SRV_DIMENSION_TEXTURE2D,
    D3D12_STATIC_BORDER_COLOR_TRANSPARENT_BLACK, D3D12_STATIC_SAMPLER_DESC,
    D3D12_SUBRESOURCE_FOOTPRINT, D3D12_TEX2D_SRV, D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
    D3D12_TEXTURE_COPY_LOCATION, D3D12_TEXTURE_COPY_LOCATION_0,
    D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
    D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D12_TEXTURE_LAYOUT_UNKNOWN, D3D12_VIEWPORT,
    D3D_ROOT_SIGNATURE_VERSION_1,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
    DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory2, IDXGISwapChain, IDXGISwapChain1, IDXGISwapChain3,
    DXGI_PRESENT, DXGI_PRESENT_PARAMETERS, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPED,
};

const D3D12_MAX_ROW_PITCH: u32 = ((HUD_WIDTH * 4) + 255) & !255;
const D3D12_UPLOAD_BUF_SIZE: u64 = (D3D12_MAX_ROW_PITCH as u64) * (HUD_HEIGHT as u64);

const HUD_HLSL: &str = r#"
cbuffer RectCB : register(b0) {
    float4 dstRect;
    float4 uvRect;
};

struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

VSOut vs_main(uint vid : SV_VertexID) {
    float2 corners[6] = {
        float2(0.0, 0.0), float2(1.0, 0.0), float2(0.0, 1.0),
        float2(0.0, 1.0), float2(1.0, 0.0), float2(1.0, 1.0)
    };
    float2 c = corners[vid];
    VSOut o;
    o.pos = float4(lerp(dstRect.x, dstRect.z, c.x), lerp(dstRect.y, dstRect.w, c.y), 0.0, 1.0);
    o.uv  = float2(lerp(uvRect.x, uvRect.z, c.x), lerp(uvRect.y, uvRect.w, c.y));
    return o;
}

Texture2D hudTex : register(t0);
SamplerState hudSamp : register(s0);

float4 ps_main(VSOut i) : SV_Target {
    return hudTex.Sample(hudSamp, i.uv);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct RectConstants {
    dst_rect: [f32; 4], // (x0_ndc, y0_ndc_top, x1_ndc, y1_ndc_bottom)
    uv_rect: [f32; 4],  // (u0, v0, u1, v1)
}

type FnPresent = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;
type FnPresent1 =
    unsafe extern "system" fn(*mut c_void, u32, u32, *const DXGI_PRESENT_PARAMETERS) -> HRESULT;

static HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);
static TARGET_PRESENT: AtomicUsize = AtomicUsize::new(0);
static TARGET_PRESENT1: AtomicUsize = AtomicUsize::new(0);
static ORIG_PRESENT: AtomicUsize = AtomicUsize::new(0);
static ORIG_PRESENT1: AtomicUsize = AtomicUsize::new(0);

static SEEN_NESTED_END_FRAME: AtomicBool = AtomicBool::new(false);
static PRESENT_FRAMES_SEEN: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static ACTIVE_SWAPCHAIN: Cell<*mut c_void> = const { Cell::new(ptr::null_mut()) };
    static PRESENT_DEPTH: Cell<u32> = const { Cell::new(0) };
}

fn is_srgb_format(fmt: DXGI_FORMAT) -> bool {
    fmt == DXGI_FORMAT_R8G8B8A8_UNORM_SRGB || fmt == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
}

fn compile_hlsl(entry: &[u8], target: &[u8]) -> Option<ID3DBlob> {
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        let res = D3DCompile(
            HUD_HLSL.as_ptr() as *const c_void,
            HUD_HLSL.len(),
            None,
            None,
            None,
            PCSTR(entry.as_ptr()),
            PCSTR(target.as_ptr()),
            0,
            0,
            &mut blob,
            None,
        );
        if res.is_ok() {
            blob
        } else {
            None
        }
    }
}

fn compute_rect_constants(
    bb_w: u32,
    bb_h: u32,
    mode: HudDisplayMode,
    scale: f32,
    corner: RecordingCorner,
) -> RectConstants {
    let (vis_w, vis_h) = hud_dimensions_for_mode(mode);
    let aspect = vis_h as f32 / vis_w as f32;
    let bbw = bb_w as f32;
    let bbh = bb_h as f32;

    let base_width_frac = match mode {
        HudDisplayMode::Full => 0.42,
        HudDisplayMode::Compact => 0.54,
        HudDisplayMode::FpsOnly => 0.085,
    };

    let mut target_w = bbh * base_width_frac * scale.clamp(0.5, 2.0);
    let mut target_h = target_w * aspect;

    let max_w = bbw * 0.92;
    let max_h = bbh * 0.92;
    if target_w > max_w {
        target_w = max_w;
        target_h = target_w * aspect;
    }
    if target_h > max_h {
        target_h = max_h;
        target_w = target_h / aspect;
    }

    let margin = (bbh * 0.022).max(14.0);
    let (px, py) = match corner {
        RecordingCorner::TopLeft => (margin, margin),
        RecordingCorner::TopRight => ((bbw - margin - target_w).max(0.0), margin),
        RecordingCorner::BottomLeft => (margin, (bbh - margin - target_h).max(0.0)),
        RecordingCorner::BottomRight => (
            (bbw - margin - target_w).max(0.0),
            (bbh - margin - target_h).max(0.0),
        ),
    };

    // Convert pixel coordinates (origin top-left) to NDC (x: -1..1, y: +1..-1)
    let x0 = (px / bbw) * 2.0 - 1.0;
    let x1 = ((px + target_w) / bbw) * 2.0 - 1.0;
    let y0 = 1.0 - (py / bbh) * 2.0;
    let y1 = 1.0 - ((py + target_h) / bbh) * 2.0;

    let u1 = vis_w as f32 / HUD_WIDTH as f32;
    let v1 = vis_h as f32 / HUD_HEIGHT as f32;

    RectConstants {
        dst_rect: [x0, y0, x1, y1],
        uv_rect: [0.0, 0.0, u1, v1],
    }
}

// ============================================================================
// D3D11 Desktop Mirror Compositor
// ============================================================================

struct D3D11Mirror {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    hud_tex: ID3D11Texture2D,
    srv_unorm: ID3D11ShaderResourceView,
    srv_srgb: ID3D11ShaderResourceView,
    sampler: ID3D11SamplerState,
    blend_state: ID3D11BlendState,
    raster_state: ID3D11RasterizerState,
    depth_state: ID3D11DepthStencilState,
    has_uploaded: bool,
}

impl D3D11Mirror {
    unsafe fn new(device_ptr: *mut c_void) -> Option<Self> {
        if device_ptr.is_null() {
            return None;
        }
        let device: ID3D11Device = ID3D11Device::from_raw_borrowed(&device_ptr)?.clone();
        let context = device.GetImmediateContext().ok()?;

        let vs_blob = compile_hlsl(b"vs_main\0", b"vs_5_0\0")?;
        let ps_blob = compile_hlsl(b"ps_main\0", b"ps_5_0\0")?;

        let vs_bytes = std::slice::from_raw_parts(
            vs_blob.GetBufferPointer() as *const u8,
            vs_blob.GetBufferSize(),
        );
        let ps_bytes = std::slice::from_raw_parts(
            ps_blob.GetBufferPointer() as *const u8,
            ps_blob.GetBufferSize(),
        );

        let mut vs: Option<ID3D11VertexShader> = None;
        device.CreateVertexShader(vs_bytes, None, Some(&mut vs)).ok()?;
        let vs = vs?;

        let mut ps: Option<ID3D11PixelShader> = None;
        device.CreatePixelShader(ps_bytes, None, Some(&mut ps)).ok()?;
        let ps = ps?;

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<RectConstants>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut cb: Option<ID3D11Buffer> = None;
        device.CreateBuffer(&cb_desc, None, Some(&mut cb)).ok()?;
        let cb = cb?;

        let tex_desc = D3D11_TEXTURE2D_DESC {
            Width: HUD_WIDTH,
            Height: HUD_HEIGHT,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_TYPELESS,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut hud_tex: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&tex_desc, None, Some(&mut hud_tex))
            .ok()?;
        let hud_tex = hud_tex?;

        let make_srv = |fmt: DXGI_FORMAT| -> Option<ID3D11ShaderResourceView> {
            let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: fmt,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            device
                .CreateShaderResourceView(&hud_tex, Some(&desc), Some(&mut srv))
                .ok()?;
            srv
        };
        let srv_unorm = make_srv(DXGI_FORMAT_R8G8B8A8_UNORM)?;
        let srv_srgb = make_srv(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB)?;

        let samp_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_ALWAYS,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        let mut sampler: Option<ID3D11SamplerState> = None;
        device
            .CreateSamplerState(&samp_desc, Some(&mut sampler))
            .ok()?;
        let sampler = sampler?;

        let mut rt_blend = D3D11_RENDER_TARGET_BLEND_DESC::default();
        rt_blend.BlendEnable = BOOL(1);
        rt_blend.SrcBlend = D3D11_BLEND_ONE;
        rt_blend.DestBlend = D3D11_BLEND_INV_SRC_ALPHA;
        rt_blend.BlendOp = D3D11_BLEND_OP_ADD;
        rt_blend.SrcBlendAlpha = D3D11_BLEND_ONE;
        rt_blend.DestBlendAlpha = D3D11_BLEND_INV_SRC_ALPHA;
        rt_blend.BlendOpAlpha = D3D11_BLEND_OP_ADD;
        rt_blend.RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8;

        let mut blend_desc = D3D11_BLEND_DESC::default();
        blend_desc.RenderTarget[0] = rt_blend;
        let mut blend_state: Option<ID3D11BlendState> = None;
        device
            .CreateBlendState(&blend_desc, Some(&mut blend_state))
            .ok()?;
        let blend_state = blend_state?;

        let raster_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            FrontCounterClockwise: BOOL(0),
            DepthBias: 0,
            DepthBiasClamp: 0.0,
            SlopeScaledDepthBias: 0.0,
            DepthClipEnable: BOOL(0),
            ScissorEnable: BOOL(0),
            MultisampleEnable: BOOL(0),
            AntialiasedLineEnable: BOOL(0),
        };
        let mut raster_state: Option<ID3D11RasterizerState> = None;
        device
            .CreateRasterizerState(&raster_desc, Some(&mut raster_state))
            .ok()?;
        let raster_state = raster_state?;

        let depth_desc = D3D11_DEPTH_STENCIL_DESC {
            DepthEnable: BOOL(0),
            StencilEnable: BOOL(0),
            ..Default::default()
        };
        let mut depth_state: Option<ID3D11DepthStencilState> = None;
        device
            .CreateDepthStencilState(&depth_desc, Some(&mut depth_state))
            .ok()?;
        let depth_state = depth_state?;

        Some(Self {
            device,
            context,
            vs,
            ps,
            cb,
            hud_tex,
            srv_unorm,
            srv_srgb,
            sampler,
            blend_state,
            raster_state,
            depth_state,
            has_uploaded: false,
        })
    }

    unsafe fn upload_if_needed(&mut self, pixels: &[u8], vis_w: u32, vis_h: u32, dirty: bool) {
        if !dirty && self.has_uploaded {
            return;
        }
        let w = vis_w.clamp(1, HUD_WIDTH);
        let h = vis_h.clamp(1, HUD_HEIGHT);
        let dst_box = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: w,
            bottom: h,
            back: 1,
        };
        self.context.UpdateSubresource(
            &self.hud_tex,
            0,
            Some(&dst_box),
            pixels.as_ptr() as *const c_void,
            HUD_WIDTH * 4,
            HUD_WIDTH * HUD_HEIGHT * 4,
        );
        self.has_uploaded = true;
    }

    unsafe fn draw(
        &mut self,
        sc_ptr: *mut c_void,
        pixels: &[u8],
        pixels_dirty: bool,
        mode: HudDisplayMode,
        scale: f32,
        corner: RecordingCorner,
    ) {
        let Some(sc) = IDXGISwapChain::from_raw_borrowed(&sc_ptr) else {
            return;
        };
        // Verify this is a D3D11 swapchain (do not compare raw COM pointers in case of proxy wrappers)
        if sc.GetDevice::<ID3D11Device>().is_err() {
            return;
        }

        let Ok(backbuffer) = sc.GetBuffer::<ID3D11Texture2D>(0) else {
            return;
        };
        let mut bb_desc = D3D11_TEXTURE2D_DESC::default();
        backbuffer.GetDesc(&mut bb_desc);
        if bb_desc.Width < 320 || bb_desc.Height < 240 {
            return;
        }

        let (vis_w, vis_h) = hud_dimensions_for_mode(mode);
        self.upload_if_needed(pixels, vis_w, vis_h, pixels_dirty);
        if !self.has_uploaded {
            return;
        }

        let mut rtv: Option<ID3D11RenderTargetView> = None;
        if self
            .device
            .CreateRenderTargetView(&backbuffer, None, Some(&mut rtv))
            .is_err()
        {
            return;
        }
        let Some(rtv) = rtv else {
            return;
        };

        // --- Save D3D11 pipeline state ---
        let mut prev_rtv: [Option<ID3D11RenderTargetView>; 1] = [None];
        let mut prev_dsv: Option<ID3D11DepthStencilView> = None;
        self.context
            .OMGetRenderTargets(Some(&mut prev_rtv), Some(&mut prev_dsv));

        let mut prev_blend: Option<ID3D11BlendState> = None;
        let mut prev_blend_factor = [0.0f32; 4];
        let mut prev_sample_mask = 0u32;
        self.context.OMGetBlendState(
            Some(&mut prev_blend),
            Some(&mut prev_blend_factor),
            Some(&mut prev_sample_mask),
        );

        let mut prev_depth: Option<ID3D11DepthStencilState> = None;
        let mut prev_stencil_ref = 0u32;
        self.context
            .OMGetDepthStencilState(Some(&mut prev_depth), Some(&mut prev_stencil_ref));

        let prev_raster = self.context.RSGetState().ok();
        let mut prev_vp_count = 1u32;
        let mut prev_vp = [D3D11_VIEWPORT::default(); 1];
        self.context
            .RSGetViewports(&mut prev_vp_count, Some(prev_vp.as_mut_ptr()));

        let mut prev_vs: Option<ID3D11VertexShader> = None;
        self.context.VSGetShader(&mut prev_vs, None, None);
        let mut prev_vs_cb: [Option<ID3D11Buffer>; 1] = [None];
        self.context.VSGetConstantBuffers(0, Some(&mut prev_vs_cb));

        let mut prev_ps: Option<ID3D11PixelShader> = None;
        self.context.PSGetShader(&mut prev_ps, None, None);
        let mut prev_ps_srv: [Option<ID3D11ShaderResourceView>; 1] = [None];
        self.context
            .PSGetShaderResources(0, Some(&mut prev_ps_srv));
        let mut prev_ps_samp: [Option<ID3D11SamplerState>; 1] = [None];
        self.context.PSGetSamplers(0, Some(&mut prev_ps_samp));

        let mut prev_gs: Option<ID3D11GeometryShader> = None;
        self.context.GSGetShader(&mut prev_gs, None, None);

        let prev_topo = self.context.IAGetPrimitiveTopology();
        let prev_il = self.context.IAGetInputLayout().ok();

        // --- Draw HUD quad ---
        let rect_cb = compute_rect_constants(bb_desc.Width, bb_desc.Height, mode, scale, corner);
        self.context.UpdateSubresource(
            &self.cb,
            0,
            None,
            &rect_cb as *const RectConstants as *const c_void,
            0,
            0,
        );

        let vp = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: bb_desc.Width as f32,
            Height: bb_desc.Height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let srv = if is_srgb_format(bb_desc.Format) {
            &self.srv_srgb
        } else {
            &self.srv_unorm
        };

        self.context.OMSetRenderTargets(Some(&[Some(rtv)]), None);
        self.context
            .OMSetBlendState(&self.blend_state, None, 0xFFFF_FFFF);
        self.context.OMSetDepthStencilState(&self.depth_state, 0);
        self.context.RSSetState(&self.raster_state);
        self.context.RSSetViewports(Some(&[vp]));
        self.context.IASetInputLayout(None);
        self.context
            .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        self.context.VSSetShader(&self.vs, None);
        self.context
            .VSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
        self.context.GSSetShader(None, None);
        self.context.PSSetShader(&self.ps, None);
        self.context
            .PSSetShaderResources(0, Some(&[Some(srv.clone())]));
        self.context
            .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));

        self.context.Draw(6, 0);

        // --- Restore D3D11 pipeline state ---
        self.context
            .OMSetRenderTargets(Some(&prev_rtv), prev_dsv.as_ref());
        self.context.OMSetBlendState(
            prev_blend.as_ref(),
            Some(&prev_blend_factor),
            prev_sample_mask,
        );
        self.context
            .OMSetDepthStencilState(prev_depth.as_ref(), prev_stencil_ref);
        self.context.RSSetState(prev_raster.as_ref());
        if prev_vp_count > 0 {
            self.context
                .RSSetViewports(Some(&prev_vp[..prev_vp_count as usize]));
        }
        self.context.VSSetShader(prev_vs.as_ref(), None);
        self.context.VSSetConstantBuffers(0, Some(&prev_vs_cb));
        self.context.GSSetShader(prev_gs.as_ref(), None);
        self.context.PSSetShader(prev_ps.as_ref(), None);
        self.context.PSSetShaderResources(0, Some(&prev_ps_srv));
        self.context.PSSetSamplers(0, Some(&prev_ps_samp));
        self.context.IASetInputLayout(prev_il.as_ref());
        self.context.IASetPrimitiveTopology(prev_topo);
    }
}

// ============================================================================
// D3D12 Desktop Mirror Compositor
// ============================================================================

struct D3D12Mirror {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    cmd_list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    fence_value: u64,
    fence_event: HANDLE,
    root_sig: ID3D12RootSignature,
    vs_blob: ID3DBlob,
    ps_blob: ID3DBlob,
    pso: Option<(DXGI_FORMAT, ID3D12PipelineState)>,
    hud_tex: ID3D12Resource,
    upload_buf: ID3D12Resource,
    mapped_ptr: *mut u8,
    srv_heap: ID3D12DescriptorHeap,
    srv_inc: u32,
    rtv_heap: ID3D12DescriptorHeap,
    has_uploaded: bool,
}

impl D3D12Mirror {
    unsafe fn new(device_ptr: *mut c_void, queue_ptr: *mut c_void) -> Option<Self> {
        if device_ptr.is_null() || queue_ptr.is_null() {
            return None;
        }
        let device: ID3D12Device = ID3D12Device::from_raw_borrowed(&device_ptr)?.clone();
        let queue: ID3D12CommandQueue = ID3D12CommandQueue::from_raw_borrowed(&queue_ptr)?.clone();

        let allocator: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .ok()?;
        let cmd_list: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
            .ok()?;
        let _ = cmd_list.Close();

        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
        let fence_event = CreateEventW(None, false, false, None).ok()?;

        let vs_blob = compile_hlsl(b"vs_main\0", b"vs_5_0\0")?;
        let ps_blob = compile_hlsl(b"ps_main\0", b"ps_5_0\0")?;

        // Root signature: param 0 = 8x 32-bit constants (b0, VS), param 1 = 1 SRV table (t0, PS), static sampler (s0, PS)
        let srv_range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        };
        let params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Constants: D3D12_ROOT_CONSTANTS {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                        Num32BitValues: 8,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_VERTEX,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: &srv_range,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
        ];
        let static_sampler = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D12_COMPARISON_FUNC_ALWAYS,
            BorderColor: D3D12_STATIC_BORDER_COLOR_TRANSPARENT_BLACK,
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
            ShaderRegister: 0,
            RegisterSpace: 0,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        };
        let rs_desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 1,
            pStaticSamplers: &static_sampler,
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let mut rs_blob: Option<ID3DBlob> = None;
        D3D12SerializeRootSignature(&rs_desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut rs_blob, None)
            .ok()?;
        let rs_blob = rs_blob?;
        let rs_bytes = std::slice::from_raw_parts(
            rs_blob.GetBufferPointer() as *const u8,
            rs_blob.GetBufferSize(),
        );
        let root_sig: ID3D12RootSignature = device.CreateRootSignature(0, rs_bytes).ok()?;

        // Default-heap HUD texture (starts in PIXEL_SHADER_RESOURCE)
        let def_heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
            MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
            CreationNodeMask: 1,
            VisibleNodeMask: 1,
        };
        let tex_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: HUD_WIDTH as u64,
            Height: HUD_HEIGHT,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_TYPELESS,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
        };
        let mut hud_tex: Option<ID3D12Resource> = None;
        device
            .CreateCommittedResource(
                &def_heap,
                D3D12_HEAP_FLAG_NONE,
                &tex_desc,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                None,
                &mut hud_tex,
            )
            .ok()?;
        let hud_tex = hud_tex?;

        // Upload buffer
        let up_heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_UPLOAD,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
            MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
            CreationNodeMask: 1,
            VisibleNodeMask: 1,
        };
        let buf_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Alignment: 0,
            Width: D3D12_UPLOAD_BUF_SIZE,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_UNKNOWN,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_NONE,
        };
        let mut upload_buf: Option<ID3D12Resource> = None;
        device
            .CreateCommittedResource(
                &up_heap,
                D3D12_HEAP_FLAG_NONE,
                &buf_desc,
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut upload_buf,
            )
            .ok()?;
        let upload_buf = upload_buf?;

        let mut mapped: *mut c_void = ptr::null_mut();
        let read_range = D3D12_RANGE { Begin: 0, End: 0 };
        upload_buf
            .Map(0, Some(&read_range), Some(&mut mapped))
            .ok()?;
        if mapped.is_null() {
            let _ = CloseHandle(fence_event);
            return None;
        }

        // Shader-visible SRV heap (2 slots: 0 = UNORM, 1 = SRGB)
        let srv_heap_desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: 2,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        };
        let srv_heap: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&srv_heap_desc).ok()?;
        let srv_inc =
            device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        let default_mapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;

        let cpu_start = srv_heap.GetCPUDescriptorHandleForHeapStart();
        for (slot, fmt) in [
            (0usize, DXGI_FORMAT_R8G8B8A8_UNORM),
            (1usize, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB),
        ] {
            let srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: fmt,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: default_mapping,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                        PlaneSlice: 0,
                        ResourceMinLODClamp: 0.0,
                    },
                },
            };
            let mut h = cpu_start;
            h.ptr += slot * srv_inc as usize;
            device.CreateShaderResourceView(&hud_tex, Some(&srv_desc), h);
        }

        // 1-slot RTV heap
        let rtv_heap_desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
            NumDescriptors: 1,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
            NodeMask: 0,
        };
        let rtv_heap: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&rtv_heap_desc).ok()?;

        Some(Self {
            device,
            queue,
            allocator,
            cmd_list,
            fence,
            fence_value: 0,
            fence_event,
            root_sig,
            vs_blob,
            ps_blob,
            pso: None,
            hud_tex,
            upload_buf,
            mapped_ptr: mapped as *mut u8,
            srv_heap,
            srv_inc,
            rtv_heap,
            has_uploaded: false,
        })
    }

    unsafe fn ensure_pso(&mut self, fmt: DXGI_FORMAT) -> Option<&ID3D12PipelineState> {
        if self.pso.as_ref().map(|(f, _)| *f) != Some(fmt) {
            let mut rt_blend = D3D12_RENDER_TARGET_BLEND_DESC::default();
            rt_blend.BlendEnable = BOOL(1);
            rt_blend.SrcBlend = D3D12_BLEND_ONE;
            rt_blend.DestBlend = D3D12_BLEND_INV_SRC_ALPHA;
            rt_blend.BlendOp = D3D12_BLEND_OP_ADD;
            rt_blend.SrcBlendAlpha = D3D12_BLEND_ONE;
            rt_blend.DestBlendAlpha = D3D12_BLEND_INV_SRC_ALPHA;
            rt_blend.BlendOpAlpha = D3D12_BLEND_OP_ADD;
            rt_blend.RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;

            let mut blend_desc = D3D12_BLEND_DESC::default();
            blend_desc.RenderTarget[0] = rt_blend;

            let raster_desc = D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: BOOL(0),
                ..Default::default()
            };
            let depth_desc = D3D12_DEPTH_STENCIL_DESC {
                DepthEnable: BOOL(0),
                StencilEnable: BOOL(0),
                ..Default::default()
            };

            let mut pso_desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC::default();
            pso_desc.pRootSignature = ManuallyDrop::new(Some(self.root_sig.clone()));
            pso_desc.VS = D3D12_SHADER_BYTECODE {
                pShaderBytecode: self.vs_blob.GetBufferPointer(),
                BytecodeLength: self.vs_blob.GetBufferSize(),
            };
            pso_desc.PS = D3D12_SHADER_BYTECODE {
                pShaderBytecode: self.ps_blob.GetBufferPointer(),
                BytecodeLength: self.ps_blob.GetBufferSize(),
            };
            pso_desc.BlendState = blend_desc;
            pso_desc.SampleMask = u32::MAX;
            pso_desc.RasterizerState = raster_desc;
            pso_desc.DepthStencilState = depth_desc;
            pso_desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
            pso_desc.NumRenderTargets = 1;
            pso_desc.RTVFormats[0] = fmt;
            pso_desc.SampleDesc = DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            };

            let created: Option<ID3D12PipelineState> =
                self.device.CreateGraphicsPipelineState(&pso_desc).ok();
            ManuallyDrop::drop(&mut pso_desc.pRootSignature);
            self.pso = created.map(|p| (fmt, p));
        }
        self.pso.as_ref().map(|(_, p)| p)
    }

    unsafe fn draw(
        &mut self,
        sc_ptr: *mut c_void,
        pixels: &[u8],
        pixels_dirty: bool,
        mode: HudDisplayMode,
        scale: f32,
        corner: RecordingCorner,
    ) {
        let Some(sc) = IDXGISwapChain::from_raw_borrowed(&sc_ptr) else {
            return;
        };
        // Verify this is a D3D12 swapchain (do not compare raw COM pointers in case of Streamline/DLSS wrappers)
        if sc.GetDevice::<ID3D12Device>().is_err() {
            return;
        }
        let Ok(sc3) = sc.cast::<IDXGISwapChain3>() else {
            return;
        };
        let bb_idx = sc3.GetCurrentBackBufferIndex();
        let Ok(backbuffer) = sc3.GetBuffer::<ID3D12Resource>(bb_idx) else {
            return;
        };
        let bb_desc = backbuffer.GetDesc();
        let bb_w = bb_desc.Width as u32;
        let bb_h = bb_desc.Height;
        if bb_w < 320 || bb_h < 240 {
            return;
        }

        let Some(pso) = self.ensure_pso(bb_desc.Format).cloned() else {
            return;
        };

        // Wait for our previous mirror command list before reusing allocator/upload buffer
        if self.fence_value > 0 && self.fence.GetCompletedValue() < self.fence_value {
            if self
                .fence
                .SetEventOnCompletion(self.fence_value, self.fence_event)
                .is_ok()
            {
                WaitForSingleObject(self.fence_event, INFINITE);
            }
        }

        if self.allocator.Reset().is_err() {
            return;
        }
        if self.cmd_list.Reset(&self.allocator, Some(&pso)).is_err() {
            return;
        }

        let (vis_w, vis_h) = hud_dimensions_for_mode(mode);
        let need_upload = pixels_dirty || !self.has_uploaded;
        if need_upload {
            let w = vis_w.clamp(1, HUD_WIDTH);
            let h = vis_h.clamp(1, HUD_HEIGHT);
            let row_pitch = ((w * 4) + 255) & !255;
            let src_stride = (HUD_WIDTH * 4) as usize;
            let copy_bytes = (w * 4) as usize;
            let dst_pitch = row_pitch as usize;
            for row in 0..h as usize {
                let src = pixels.as_ptr().add(row * src_stride);
                let dst = self.mapped_ptr.add(row * dst_pitch);
                ptr::copy_nonoverlapping(src, dst, copy_bytes);
            }

            let mut to_copy = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: ManuallyDrop::new(Some(self.hud_tex.clone())),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        StateAfter: D3D12_RESOURCE_STATE_COPY_DEST,
                    }),
                },
            };
            self.cmd_list.ResourceBarrier(std::slice::from_ref(&to_copy));
            ManuallyDrop::drop(&mut (*to_copy.Anonymous.Transition).pResource);

            let mut dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(self.hud_tex.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            let mut src_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(self.upload_buf.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                            Width: w,
                            Height: h,
                            Depth: 1,
                            RowPitch: row_pitch,
                        },
                    },
                },
            };
            self.cmd_list
                .CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
            ManuallyDrop::drop(&mut dst_loc.pResource);
            ManuallyDrop::drop(&mut src_loc.pResource);

            let mut to_srv = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: ManuallyDrop::new(Some(self.hud_tex.clone())),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                        StateAfter: D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    }),
                },
            };
            self.cmd_list.ResourceBarrier(std::slice::from_ref(&to_srv));
            ManuallyDrop::drop(&mut (*to_srv.Anonymous.Transition).pResource);

            self.has_uploaded = true;
        }

        // Create RTV for current backbuffer
        let rtv_handle = self.rtv_heap.GetCPUDescriptorHandleForHeapStart();
        self.device
            .CreateRenderTargetView(&backbuffer, None, rtv_handle);

        // Transition backbuffer PRESENT -> RENDER_TARGET
        let mut bb_to_rt = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: ManuallyDrop::new(Some(backbuffer.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: D3D12_RESOURCE_STATE_PRESENT,
                    StateAfter: D3D12_RESOURCE_STATE_RENDER_TARGET,
                }),
            },
        };
        self.cmd_list
            .ResourceBarrier(std::slice::from_ref(&bb_to_rt));
        ManuallyDrop::drop(&mut (*bb_to_rt.Anonymous.Transition).pResource);

        let vp = D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: bb_w as f32,
            Height: bb_h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let scissor = RECT {
            left: 0,
            top: 0,
            right: bb_w as i32,
            bottom: bb_h as i32,
        };
        let rect_cb = compute_rect_constants(bb_w, bb_h, mode, scale, corner);

        let mut gpu_srv = self.srv_heap.GetGPUDescriptorHandleForHeapStart();
        if is_srgb_format(bb_desc.Format) {
            gpu_srv.ptr += self.srv_inc as u64;
        }

        self.cmd_list.SetGraphicsRootSignature(&self.root_sig);
        self.cmd_list
            .SetDescriptorHeaps(&[Some(self.srv_heap.clone())]);
        self.cmd_list.SetGraphicsRoot32BitConstants(
            0,
            8,
            &rect_cb as *const RectConstants as *const c_void,
            0,
        );
        self.cmd_list.SetGraphicsRootDescriptorTable(1, gpu_srv);
        self.cmd_list.RSSetViewports(&[vp]);
        self.cmd_list.RSSetScissorRects(&[scissor]);
        self.cmd_list
            .OMSetRenderTargets(1, Some(&rtv_handle), false, None);
        self.cmd_list
            .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        self.cmd_list.DrawInstanced(6, 1, 0, 0);

        // Transition backbuffer RENDER_TARGET -> PRESENT
        let mut bb_to_present = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: ManuallyDrop::new(Some(backbuffer.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: D3D12_RESOURCE_STATE_RENDER_TARGET,
                    StateAfter: D3D12_RESOURCE_STATE_PRESENT,
                }),
            },
        };
        self.cmd_list
            .ResourceBarrier(std::slice::from_ref(&bb_to_present));
        ManuallyDrop::drop(&mut (*bb_to_present.Anonymous.Transition).pResource);

        if self.cmd_list.Close().is_err() {
            return;
        }
        let Ok(list) = self.cmd_list.cast::<ID3D12CommandList>() else {
            return;
        };
        self.queue.ExecuteCommandLists(&[Some(list)]);
        self.fence_value += 1;
        let _ = self.queue.Signal(&self.fence, self.fence_value);
    }
}

impl Drop for D3D12Mirror {
    fn drop(&mut self) {
        unsafe {
            if self.fence_value > 0 && self.fence.GetCompletedValue() < self.fence_value {
                if self
                    .fence
                    .SetEventOnCompletion(self.fence_value, self.fence_event)
                    .is_ok()
                {
                    WaitForSingleObject(self.fence_event, 500);
                }
            }
            self.upload_buf.Unmap(0, None);
            if !self.fence_event.is_invalid() {
                let _ = CloseHandle(self.fence_event);
            }
        }
    }
}

// ============================================================================
// Global Mirror Runtime & DXGI VTable Hook
// ============================================================================

enum MirrorRenderer {
    D3D11(D3D11Mirror),
    D3D12(D3D12Mirror),
}

unsafe impl Send for MirrorRenderer {}

struct MirrorRuntime {
    api_kind: GraphicsApiKind,
    device_ptr: usize,
    queue_ptr: usize,
    renderer: Option<MirrorRenderer>,
    renderer_init_failed: bool,
    // Buffered copy used only for non-nested (native OpenXR) apps where Present runs outside xrEndFrame
    buffered_pixels: Vec<u8>,
    buffered_dirty: bool,
    enabled: bool,
    show_in_recordings: bool,
    display_mode: HudDisplayMode,
    scale: f32,
    corner: RecordingCorner,
    has_hud_frame: bool,
}

static MIRROR: Lazy<Mutex<MirrorRuntime>> = Lazy::new(|| {
    Mutex::new(MirrorRuntime {
        api_kind: GraphicsApiKind::Unknown,
        device_ptr: 0,
        queue_ptr: 0,
        renderer: None,
        renderer_init_failed: false,
        buffered_pixels: Vec::new(),
        buffered_dirty: false,
        enabled: false,
        show_in_recordings: false,
        display_mode: HudDisplayMode::Full,
        scale: 1.0,
        corner: RecordingCorner::TopLeft,
        has_hud_frame: false,
    })
});

impl MirrorRuntime {
    unsafe fn ensure_renderer(&mut self) -> Option<&mut MirrorRenderer> {
        if self.renderer.is_none() && !self.renderer_init_failed {
            self.renderer = match self.api_kind {
                GraphicsApiKind::D3D11 => {
                    D3D11Mirror::new(self.device_ptr as *mut c_void).map(MirrorRenderer::D3D11)
                }
                GraphicsApiKind::D3D12 => {
                    D3D12Mirror::new(self.device_ptr as *mut c_void, self.queue_ptr as *mut c_void)
                        .map(MirrorRenderer::D3D12)
                }
                GraphicsApiKind::Unknown => None,
            };
            if self.renderer.is_none() {
                self.renderer_init_failed = true;
            }
        }
        self.renderer.as_mut()
    }
}

/// Called from `hook_create_session` to register the session's graphics device and install the DXGI hook.
pub unsafe fn register_session(
    api_kind: GraphicsApiKind,
    device_ptr: *mut c_void,
    queue_ptr: *mut c_void,
) {
    if api_kind == GraphicsApiKind::Unknown || device_ptr.is_null() {
        return;
    }
    {
        let mut m = MIRROR.lock();
        m.api_kind = api_kind;
        m.device_ptr = device_ptr as usize;
        m.queue_ptr = queue_ptr as usize;
        m.renderer = None;
        m.renderer_init_failed = false;
        m.has_hud_frame = false;
        m.buffered_dirty = false;
    }
    SEEN_NESTED_END_FRAME.store(false, Ordering::Relaxed);
    PRESENT_FRAMES_SEEN.store(0, Ordering::Relaxed);

    install_dxgi_vtable_hook(api_kind, device_ptr, queue_ptr);
}

/// Called from `hook_destroy_session` to release D3D resources before the session is destroyed.
pub fn unregister_session() {
    let mut m = MIRROR.lock();
    m.renderer = None;
    m.device_ptr = 0;
    m.queue_ptr = 0;
    m.api_kind = GraphicsApiKind::Unknown;
    m.has_hud_frame = false;
    m.buffered_pixels.clear();
}

/// Called from `hook_end_frame` after the HUD canvas has been updated for this frame.
/// - In UEVR (nested inside `IDXGISwapChain::Present`), composites directly onto the active swapchain right now.
/// - In native OpenXR apps, stores the latest HUD pixels for the next `IDXGISwapChain::Present`.
pub unsafe fn on_end_frame(cfg: &HudConfigSnapshot, pixels: &[u8], pixels_redrew: bool) {
    let active_sc = ACTIVE_SWAPCHAIN.with(|c| c.get());
    let in_present = PRESENT_DEPTH.with(|c| c.get()) > 0 && !active_sc.is_null();

    if in_present {
        SEEN_NESTED_END_FRAME.store(true, Ordering::Relaxed);
    }

    let mut m = MIRROR.lock();
    m.enabled = cfg.enabled;
    m.show_in_recordings = cfg.show_in_recordings;
    m.display_mode = cfg.display_mode;
    m.scale = cfg.scale;
    m.corner = cfg.recording_corner;
    m.has_hud_frame = true;

    if !cfg.enabled || !cfg.show_in_recordings {
        return;
    }

    if in_present {
        // UEVR path: we are right after UEVR copied backbuffer -> OpenXR and right before real Present!
        let mode = cfg.display_mode;
        let scale = cfg.scale;
        let corner = cfg.recording_corner;
        if let Some(renderer) = m.ensure_renderer() {
            match renderer {
                MirrorRenderer::D3D11(r) => {
                    r.draw(active_sc, pixels, pixels_redrew, mode, scale, corner);
                }
                MirrorRenderer::D3D12(r) => {
                    r.draw(active_sc, pixels, pixels_redrew, mode, scale, corner);
                }
            }
        }
    } else if pixels_redrew || m.buffered_pixels.is_empty() {
        // Native OpenXR path: copy active rows for the independent Present call
        let (_, vis_h) = hud_dimensions_for_mode(cfg.display_mode);
        let needed = (HUD_WIDTH * HUD_HEIGHT * 4) as usize;
        if m.buffered_pixels.len() != needed {
            m.buffered_pixels.resize(needed, 0);
        }
        let copy_bytes = (HUD_WIDTH * vis_h * 4) as usize;
        m.buffered_pixels[..copy_bytes].copy_from_slice(&pixels[..copy_bytes]);
        m.buffered_dirty = true;
    }
}

unsafe fn maybe_draw_native_present(sc_ptr: *mut c_void) {
    let frames = PRESENT_FRAMES_SEEN.fetch_add(1, Ordering::Relaxed);
    if SEEN_NESTED_END_FRAME.load(Ordering::Relaxed) || frames < 2 {
        return;
    }
    let Some(mut m) = MIRROR.try_lock() else {
        return;
    };
    if !m.enabled || !m.show_in_recordings || !m.has_hud_frame || m.buffered_pixels.is_empty() {
        return;
    }
    let mode = m.display_mode;
    let scale = m.scale;
    let corner = m.corner;
    let dirty = m.buffered_dirty;
    m.buffered_dirty = false;

    // Split borrow: temporarily move buffered_pixels out so ensure_renderer(&mut m) compiles cleanly
    let pixels = std::mem::take(&mut m.buffered_pixels);
    if let Some(renderer) = m.ensure_renderer() {
        match renderer {
            MirrorRenderer::D3D11(r) => r.draw(sc_ptr, &pixels, dirty, mode, scale, corner),
            MirrorRenderer::D3D12(r) => r.draw(sc_ptr, &pixels, dirty, mode, scale, corner),
        }
    }
    m.buffered_pixels = pixels;
}

unsafe extern "system" fn hook_present(
    this: *mut c_void,
    sync_interval: u32,
    flags: u32,
) -> HRESULT {
    let orig_addr = ORIG_PRESENT.load(Ordering::Acquire);
    if orig_addr == 0 {
        return HRESULT(0);
    }
    let orig: FnPresent = std::mem::transmute(orig_addr);

    // Skip DXGI_PRESENT_TEST probes
    let is_test = (flags & DXGI_PRESENT(0x0000_0001).0) != 0;
    if is_test {
        return orig(this, sync_interval, flags);
    }

    let prev_depth = PRESENT_DEPTH.with(|d| {
        let cur = d.get();
        d.set(cur + 1);
        cur
    });
    if prev_depth == 0 {
        ACTIVE_SWAPCHAIN.with(|c| c.set(this));
        maybe_draw_native_present(this);
    }

    let hr = orig(this, sync_interval, flags);

    PRESENT_DEPTH.with(|d| d.set(prev_depth));
    if prev_depth == 0 {
        ACTIVE_SWAPCHAIN.with(|c| c.set(ptr::null_mut()));
    }
    hr
}

unsafe extern "system" fn hook_present1(
    this: *mut c_void,
    sync_interval: u32,
    present_flags: u32,
    present_params: *const DXGI_PRESENT_PARAMETERS,
) -> HRESULT {
    let orig_addr = ORIG_PRESENT1.load(Ordering::Acquire);
    if orig_addr == 0 {
        return HRESULT(0);
    }
    let orig: FnPresent1 = std::mem::transmute(orig_addr);

    let is_test = (present_flags & DXGI_PRESENT(0x0000_0001).0) != 0;
    if is_test {
        return orig(this, sync_interval, present_flags, present_params);
    }

    let prev_depth = PRESENT_DEPTH.with(|d| {
        let cur = d.get();
        d.set(cur + 1);
        cur
    });
    if prev_depth == 0 {
        ACTIVE_SWAPCHAIN.with(|c| c.set(this));
        maybe_draw_native_present(this);
    }

    let hr = orig(this, sync_interval, present_flags, present_params);

    PRESENT_DEPTH.with(|d| d.set(prev_depth));
    if prev_depth == 0 {
        ACTIVE_SWAPCHAIN.with(|c| c.set(ptr::null_mut()));
    }
    hr
}

/// Inspects `IDXGISwapChain1`'s COM vtable using a temporary hidden 16x16 swapchain
/// and patches vtable[8] (`Present`) and vtable[22] (`Present1`).
unsafe fn install_dxgi_vtable_hook(
    api_kind: GraphicsApiKind,
    device_ptr: *mut c_void,
    queue_ptr: *mut c_void,
) {
    if HOOK_INSTALLED.load(Ordering::Acquire) {
        return;
    }

    let class_name: Vec<u16> = "STATIC\0".encode_utf16().collect();
    let title: Vec<u16> = "vr_launcher_dxgi_probe\0".encode_utf16().collect();
    let Ok(hwnd) = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        PCWSTR(class_name.as_ptr()),
        PCWSTR(title.as_ptr()),
        WS_OVERLAPPED,
        0,
        0,
        16,
        16,
        HWND(ptr::null_mut()),
        None,
        None,
        None,
    ) else {
        return;
    };

    let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory2>() else {
        let _ = DestroyWindow(hwnd);
        return;
    };

    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: 16,
        Height: 16,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        Stereo: BOOL(0),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: 0,
    };

    let sc_res: windows::core::Result<IDXGISwapChain1> = match api_kind {
        GraphicsApiKind::D3D11 => {
            if let Some(dev) = ID3D11Device::from_raw_borrowed(&device_ptr) {
                factory.CreateSwapChainForHwnd(dev, hwnd, &desc, None, None)
            } else {
                let _ = DestroyWindow(hwnd);
                return;
            }
        }
        GraphicsApiKind::D3D12 => {
            if let Some(q) = ID3D12CommandQueue::from_raw_borrowed(&queue_ptr) {
                factory.CreateSwapChainForHwnd(q, hwnd, &desc, None, None)
            } else {
                let _ = DestroyWindow(hwnd);
                return;
            }
        }
        GraphicsApiKind::Unknown => {
            let _ = DestroyWindow(hwnd);
            return;
        }
    };

    if let Ok(sc) = sc_res {
        let vtable = *(sc.as_raw() as *const *mut usize);
        if !vtable.is_null() {
            let slot_present = vtable.add(8);
            let slot_present1 = vtable.add(22);

            let orig_p = *slot_present;
            let orig_p1 = *slot_present1;

            if orig_p != 0
                && orig_p != (hook_present as *const () as usize)
                && HOOK_INSTALLED
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                if let Ok(trampoline) = MinHook::create_hook(
                    orig_p as *mut c_void,
                    hook_present as *const () as *mut c_void,
                ) {
                    ORIG_PRESENT.store(trampoline as usize, Ordering::Release);
                    TARGET_PRESENT.store(orig_p, Ordering::Release);
                    let _ = MinHook::enable_hook(orig_p as *mut c_void);
                }

                if orig_p1 != 0 && orig_p1 != (hook_present1 as *const () as usize) {
                    if let Ok(trampoline1) = MinHook::create_hook(
                        orig_p1 as *mut c_void,
                        hook_present1 as *const () as *mut c_void,
                    ) {
                        ORIG_PRESENT1.store(trampoline1 as usize, Ordering::Release);
                        TARGET_PRESENT1.store(orig_p1, Ordering::Release);
                        let _ = MinHook::enable_hook(orig_p1 as *mut c_void);
                    }
                }
            }
        }
        drop(sc);
    }

    let _ = DestroyWindow(hwnd);
}

/// Disables and removes the MinHook DXGI detours when all OpenXR instances are destroyed.
pub unsafe fn uninstall_dxgi_vtable_hook() {
    if !HOOK_INSTALLED.swap(false, Ordering::AcqRel) {
        return;
    }
    let tp = TARGET_PRESENT.swap(0, Ordering::AcqRel);
    if tp != 0 {
        let _ = MinHook::disable_hook(tp as *mut c_void);
        let _ = MinHook::remove_hook(tp as *mut c_void);
    }
    let tp1 = TARGET_PRESENT1.swap(0, Ordering::AcqRel);
    if tp1 != 0 {
        let _ = MinHook::disable_hook(tp1 as *mut c_void);
        let _ = MinHook::remove_hook(tp1 as *mut c_void);
    }
}
