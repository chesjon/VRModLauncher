//! Per-process GPU busy time from the Windows graphics kernel (the same counter Task Manager uses).
//!
//! D3D timestamps bracketed around `xrBeginFrame` -> `xrEndFrame` miss the scene when the engine
//! renders it before `xrBeginFrame` (UEVR DX12). This counter instead accumulates the time each GPU
//! engine spent executing *this process's* work, so it excludes idle gaps and other processes
//! (Virtual Desktop, compositor, desktop apps) and does not depend on where the XR calls land.

use std::mem::{offset_of, size_of, zeroed};
use std::time::{Duration, Instant};
use windows::Wdk::Graphics::Direct3D::{
    D3DKMTQueryStatistics, D3DKMT_QUERYSTATISTICS, D3DKMT_QUERYSTATISTICS_0,
    D3DKMT_QUERYSTATISTICS_ADAPTER, D3DKMT_QUERYSTATISTICS_PROCESS_NODE,
    D3DKMT_QUERYSTATISTICS_QUERY_NODE, D3DKMT_QUERYSTATISTICS_TYPE,
};
use windows::Win32::Foundation::LUID;
use windows::Win32::System::Threading::GetCurrentProcess;

/// `RunningTime` is in 100 ns units. (d3dkmthk.h says microseconds; checked against D3D12
/// timestamps in `tracks_gpu_timestamps`, that comment is wrong.)
const TICKS_PER_MS: f32 = 10_000.0;
const MAX_NODES: u32 = 64;
/// A longer gap between samples (HUD hidden, loading hitch) is not one frame: start over.
const MAX_SAMPLE_GAP: Duration = Duration::from_millis(250);
/// With no progress for this long, treat the counter as unsupported and let callers fall back.
const STALL_TIMEOUT: Duration = Duration::from_millis(500);

// The kernel writes into this struct, so the bindings must match the x64 d3dkmthk.h layout.
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<D3DKMT_QUERYSTATISTICS>() == 0x328);
    assert!(offset_of!(D3DKMT_QUERYSTATISTICS, QueryResult) == 0x18);
    assert!(offset_of!(D3DKMT_QUERYSTATISTICS, Anonymous) == 0x320);
};

fn query(
    luid: LUID,
    kind: D3DKMT_QUERYSTATISTICS_TYPE,
    node: u32,
) -> Option<D3DKMT_QUERYSTATISTICS> {
    unsafe {
        let mut q: D3DKMT_QUERYSTATISTICS = zeroed();
        q.Type = kind;
        q.AdapterLuid = luid;
        q.hProcess = GetCurrentProcess();
        q.Anonymous = D3DKMT_QUERYSTATISTICS_0 {
            QueryProcessNode: D3DKMT_QUERYSTATISTICS_QUERY_NODE { NodeId: node },
        };
        // The binding declares the in/out argument as const; pass a mutable pointer.
        D3DKMTQueryStatistics(&raw mut q).is_ok().then_some(q)
    }
}

fn running_ticks(luid: LUID, node: u32) -> Option<i64> {
    query(luid, D3DKMT_QUERYSTATISTICS_PROCESS_NODE, node)
        .map(|q| unsafe { q.QueryResult.ProcessNodeInformation.RunningTime })
}

pub struct GpuBusyCounter {
    luid: LUID,
    /// Last cumulative running time of each GPU engine (3D, compute, copy, ...).
    nodes: Vec<i64>,
    last_sample: Option<Instant>,
    last_progress: Instant,
}

impl GpuBusyCounter {
    pub fn new(luid: LUID) -> Option<Self> {
        let count = query(luid, D3DKMT_QUERYSTATISTICS_ADAPTER, 0)
            .map(|q| unsafe { q.QueryResult.AdapterInformation.NodeCount })?
            .min(MAX_NODES);
        // Confirm per-process queries are permitted before relying on them.
        running_ticks(luid, 0)?;
        Some(Self {
            luid,
            nodes: vec![0; count as usize],
            last_sample: None,
            last_progress: Instant::now(),
        })
    }

    /// GPU milliseconds this process used since the previous call (call once per frame).
    ///
    /// Reports the busiest engine: engines run in parallel, so summing them would double count
    /// async compute that overlaps graphics.
    pub fn sample(&mut self) -> Option<f32> {
        let now = Instant::now();
        let mut busiest = 0i64;
        for (node, last) in self.nodes.iter_mut().enumerate() {
            let ticks = running_ticks(self.luid, node as u32)?;
            busiest = busiest.max(ticks - *last);
            *last = ticks;
        }

        let continuous = self
            .last_sample
            .replace(now)
            .is_some_and(|prev| now.saturating_duration_since(prev) <= MAX_SAMPLE_GAP);
        if !continuous || busiest > 0 {
            self.last_progress = now;
        }
        if !continuous || now.saturating_duration_since(self.last_progress) > STALL_TIMEOUT {
            return None;
        }
        Some(busiest as f32 / TICKS_PER_MS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_timer::D3D11GpuTimer;
    use crate::hw_sensors::adapter_luid_d3d11;
    use windows::core::{s, Interface};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{Fxc::D3DCompile, D3D_DRIVER_TYPE_HARDWARE};
    use windows::Win32::Graphics::Direct3D11::*;

    /// Runs known GPU work at ~70 fps and compares the busy counter with D3D11 timestamps.
    /// Needs a hardware GPU: `cargo test -- --ignored --nocapture`. Close games first, since
    /// timestamps (unlike the counter) also include time spent preempted by other processes.
    #[test]
    #[ignore = "needs a hardware GPU that is otherwise idle"]
    fn tracks_gpu_timestamps() {
        unsafe {
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .unwrap();
            let (device, context) = (device.unwrap(), context.unwrap());

            let src = b"RWBuffer<float> o:register(u0);cbuffer c:register(b0){uint n;};\
                [numthreads(64,1,1)]void m(uint3 i:SV_DispatchThreadID){float x=i.x;\
                for(uint k=0;k<n;k++)x=sin(x)+1.1;o[i.x%1024]=x;}";
            let mut blob = None;
            D3DCompile(
                src.as_ptr().cast(),
                src.len(),
                None,
                None,
                None,
                s!("m"),
                s!("cs_5_0"),
                0,
                0,
                &mut blob,
                None,
            )
            .unwrap();
            let blob = blob.unwrap();
            let bytecode = std::slice::from_raw_parts(
                blob.GetBufferPointer() as *const u8,
                blob.GetBufferSize(),
            );
            let mut shader = None;
            device
                .CreateComputeShader(bytecode, None, Some(&mut shader))
                .unwrap();

            let make_buffer = |bytes: u32, bind: D3D11_BIND_FLAG| {
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: bytes,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: bind.0 as u32,
                    ..Default::default()
                };
                let mut buffer = None;
                device.CreateBuffer(&desc, None, Some(&mut buffer)).unwrap();
                buffer.unwrap()
            };
            let output = make_buffer(4096, D3D11_BIND_UNORDERED_ACCESS);
            let constants = make_buffer(16, D3D11_BIND_CONSTANT_BUFFER);
            let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_FLOAT,
                ViewDimension: D3D11_UAV_DIMENSION_BUFFER,
                Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D11_BUFFER_UAV {
                        FirstElement: 0,
                        NumElements: 1024,
                        Flags: 0,
                    },
                },
            };
            let mut uav = None;
            device
                .CreateUnorderedAccessView(&output, Some(&uav_desc), Some(&mut uav))
                .unwrap();
            context.CSSetShader(shader.as_ref().unwrap(), None);
            context.CSSetConstantBuffers(0, Some(&[Some(constants.clone())]));
            context.CSSetUnorderedAccessViews(0, 1, Some(&uav), None);

            let mut timer = D3D11GpuTimer::new(device.as_raw()).unwrap();
            let mut busy = GpuBusyCounter::new(adapter_luid_d3d11(device.as_raw()).unwrap()).unwrap();
            assert!(busy.sample().is_none(), "first sample has no baseline");

            for iterations in [4_000u32, 14_000] {
                let data = [iterations, 0, 0, 0];
                context.UpdateSubresource(&constants, 0, None, data.as_ptr().cast(), 0, 0);
                let (mut truth, mut counted) = (Vec::new(), Vec::new());
                for frame in 0..90 {
                    let start = Instant::now();
                    timer.begin_frame();
                    context.Dispatch(16_384, 1, 1);
                    let span_ms = timer.end_frame();
                    context.Flush();
                    let busy_ms = busy.sample();
                    if frame >= 20 {
                        truth.extend(span_ms);
                        counted.extend(busy_ms);
                    }
                    std::thread::sleep(Duration::from_millis(14).saturating_sub(start.elapsed()));
                }
                let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
                let (truth, counted) = (mean(&truth), mean(&counted));
                println!("timestamps {truth:.3} ms/frame, busy counter {counted:.3} ms/frame");
                // Allow a small fixed per-submission overhead plus 10%.
                assert!((counted - truth).abs() < 0.3 + truth * 0.1);
            }

            std::thread::sleep(MAX_SAMPLE_GAP + Duration::from_millis(50));
            assert!(busy.sample().is_none(), "a gap must not be reported as one frame");
        }
    }
}
