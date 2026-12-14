//! Zero-stall D3D11 and D3D12 GPU timestamp query timers for accurate per-frame GPU frametime.
//!
//! Uses a 4-slot ring buffer of timestamp queries bracketed around `xrBeginFrame` -> `xrEndFrame`
//! so completed frame timings are harvested asynchronously 1-3 frames later with zero GPU/CPU stalls
//! and no mutation of the game's graphics pipeline state.

use std::ffi::c_void;
use std::mem::size_of;
use windows::core::Interface;
use windows::Win32::Foundation::{CloseHandle, HANDLE, S_OK};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Query, D3D11_ASYNC_GETDATA_DONOTFLUSH,
    D3D11_QUERY_DATA_TIMESTAMP_DISJOINT, D3D11_QUERY_DESC, D3D11_QUERY_TIMESTAMP,
    D3D11_QUERY_TIMESTAMP_DISJOINT,
};
use windows::Win32::Graphics::Direct3D12::{
    ID3D12CommandAllocator, ID3D12CommandList, ID3D12CommandQueue, ID3D12Device, ID3D12Fence,
    ID3D12GraphicsCommandList, ID3D12QueryHeap, ID3D12Resource, D3D12_COMMAND_LIST_TYPE_DIRECT,
    D3D12_CPU_PAGE_PROPERTY_UNKNOWN, D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_READBACK, D3D12_MEMORY_POOL_UNKNOWN,
    D3D12_QUERY_HEAP_DESC, D3D12_QUERY_HEAP_TYPE_TIMESTAMP, D3D12_QUERY_TYPE_TIMESTAMP,
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_FLAG_NONE,
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

const NUM_SLOTS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotState {
    Idle,
    Started,
    Pending,
}

pub enum GpuTimer {
    D3D11(D3D11GpuTimer),
    D3D12(D3D12GpuTimer),
}

// Raw COM pointers are protected by the session mutex in lib.rs.
unsafe impl Send for GpuTimer {}

impl GpuTimer {
    pub fn begin_frame(&mut self) {
        match self {
            GpuTimer::D3D11(t) => t.begin_frame(),
            GpuTimer::D3D12(t) => t.begin_frame(),
        }
    }

    /// Ends the current frame's GPU timestamp query and harvests the latest completed frame's
    /// GPU execution time in milliseconds without stalling.
    pub fn end_frame(&mut self) -> Option<f32> {
        match self {
            GpuTimer::D3D11(t) => t.end_frame(),
            GpuTimer::D3D12(t) => t.end_frame(),
        }
    }
}

// --- D3D11 GPU Timestamp Timer ---

struct D3D11Slot {
    disjoint: ID3D11Query,
    ts_start: ID3D11Query,
    ts_end: ID3D11Query,
    state: SlotState,
}

pub struct D3D11GpuTimer {
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    slots: [D3D11Slot; NUM_SLOTS],
    write_idx: usize,
    read_idx: usize,
    cached_sample: Option<f32>,
}

impl D3D11GpuTimer {
    /// # Safety
    /// `device_ptr` must be a valid `ID3D11Device*` from `XrGraphicsBindingD3D11KHR`.
    pub unsafe fn new(device_ptr: *mut c_void) -> Option<Self> {
        if device_ptr.is_null() {
            return None;
        }
        let device: ID3D11Device = ID3D11Device::from_raw_borrowed(&device_ptr)?.clone();
        let context = device.GetImmediateContext().ok()?;

        let disjoint_desc = D3D11_QUERY_DESC {
            Query: D3D11_QUERY_TIMESTAMP_DISJOINT,
            MiscFlags: 0,
        };
        let ts_desc = D3D11_QUERY_DESC {
            Query: D3D11_QUERY_TIMESTAMP,
            MiscFlags: 0,
        };

        let mut slots_vec = Vec::with_capacity(NUM_SLOTS);
        for _ in 0..NUM_SLOTS {
            let mut disjoint: Option<ID3D11Query> = None;
            let mut ts_start: Option<ID3D11Query> = None;
            let mut ts_end: Option<ID3D11Query> = None;
            device.CreateQuery(&disjoint_desc, Some(&mut disjoint)).ok()?;
            device.CreateQuery(&ts_desc, Some(&mut ts_start)).ok()?;
            device.CreateQuery(&ts_desc, Some(&mut ts_end)).ok()?;
            slots_vec.push(D3D11Slot {
                disjoint: disjoint?,
                ts_start: ts_start?,
                ts_end: ts_end?,
                state: SlotState::Idle,
            });
        }

        let slots: [D3D11Slot; NUM_SLOTS] = slots_vec.try_into().ok()?;
        Some(Self {
            _device: device,
            context,
            slots,
            write_idx: 0,
            read_idx: 0,
            cached_sample: None,
        })
    }

    fn harvest_ready(&mut self) -> Option<f32> {
        let mut latest_ms: Option<f32> = None;
        let flags = D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32;

        for _ in 0..NUM_SLOTS {
            let slot = &mut self.slots[self.read_idx];
            if slot.state != SlotState::Pending {
                break;
            }
            unsafe {
                // Call raw vtable GetData directly so we can distinguish S_OK (ready) from
                // S_FALSE (still in flight) — windows-rs wraps both S_OK and S_FALSE into Ok(()).
                let get_data = Interface::vtable(&self.context).GetData;
                let ctx_raw = Interface::as_raw(&self.context);

                let mut disjoint_data = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
                let r_disj = get_data(
                    ctx_raw,
                    Interface::as_raw(&slot.disjoint),
                    &mut disjoint_data as *mut _ as *mut c_void,
                    size_of::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>() as u32,
                    flags,
                );
                if r_disj != S_OK {
                    break;
                }

                let mut start_ts = 0u64;
                let r_start = get_data(
                    ctx_raw,
                    Interface::as_raw(&slot.ts_start),
                    &mut start_ts as *mut _ as *mut c_void,
                    size_of::<u64>() as u32,
                    flags,
                );
                if r_start != S_OK {
                    break;
                }

                let mut end_ts = 0u64;
                let r_end = get_data(
                    ctx_raw,
                    Interface::as_raw(&slot.ts_end),
                    &mut end_ts as *mut _ as *mut c_void,
                    size_of::<u64>() as u32,
                    flags,
                );
                if r_end != S_OK {
                    break;
                }

                slot.state = SlotState::Idle;
                self.read_idx = (self.read_idx + 1) % NUM_SLOTS;

                if !disjoint_data.Disjoint.as_bool()
                    && disjoint_data.Frequency > 0
                    && end_ts >= start_ts
                {
                    let ms = ((end_ts - start_ts) as f64 / disjoint_data.Frequency as f64) * 1000.0;
                    if ms.is_finite() && ms > 0.0 && ms <= 250.0 {
                        latest_ms = Some((ms as f32).clamp(0.05, 250.0));
                    }
                }
            }
        }

        latest_ms
    }

    pub fn begin_frame(&mut self) {
        // Reclaim any completed slots first so write_idx is free, preserving the latest sample.
        if let Some(ms) = self.harvest_ready() {
            self.cached_sample = Some(ms);
        }

        let slot = &mut self.slots[self.write_idx];
        if slot.state != SlotState::Idle {
            // Ring is full (GPU > 4 frames behind); skip timing this frame rather than stalling.
            return;
        }
        unsafe {
            self.context.Begin(&slot.disjoint);
            self.context.End(&slot.ts_start);
        }
        slot.state = SlotState::Started;
    }

    pub fn end_frame(&mut self) -> Option<f32> {
        let slot = &mut self.slots[self.write_idx];
        if slot.state == SlotState::Started {
            unsafe {
                self.context.End(&slot.ts_end);
                self.context.End(&slot.disjoint);
            }
            slot.state = SlotState::Pending;
            self.write_idx = (self.write_idx + 1) % NUM_SLOTS;
        }
        self.harvest_ready().or_else(|| self.cached_sample.take())
    }
}

// --- D3D12 GPU Timestamp Timer ---
// Pre-records tiny Begin/End timestamp command lists once per slot at init so per-frame
// overhead is just a single ExecuteCommandLists call with zero command-list re-recording.

struct D3D12Slot {
    _begin_alloc: ID3D12CommandAllocator,
    _end_alloc: ID3D12CommandAllocator,
    begin_cmd: ID3D12CommandList,
    end_cmd: ID3D12CommandList,
    fence_target: u64,
    state: SlotState,
}

pub struct D3D12GpuTimer {
    _device: ID3D12Device,
    queue: ID3D12CommandQueue,
    _query_heap: ID3D12QueryHeap,
    readback_buf: ID3D12Resource,
    mapped_ptr: *const u64,
    fence: ID3D12Fence,
    fence_value: u64,
    fence_event: HANDLE,
    timestamp_freq: u64,
    slots: [D3D12Slot; NUM_SLOTS],
    write_idx: usize,
    read_idx: usize,
    cached_sample: Option<f32>,
}

impl D3D12GpuTimer {
    /// # Safety
    /// `device_ptr` and `queue_ptr` must be valid `ID3D12Device*` and `ID3D12CommandQueue*`.
    pub unsafe fn new(device_ptr: *mut c_void, queue_ptr: *mut c_void) -> Option<Self> {
        if device_ptr.is_null() || queue_ptr.is_null() {
            return None;
        }
        let device: ID3D12Device = ID3D12Device::from_raw_borrowed(&device_ptr)?.clone();
        let queue: ID3D12CommandQueue = ID3D12CommandQueue::from_raw_borrowed(&queue_ptr)?.clone();

        let timestamp_freq = queue.GetTimestampFrequency().ok()?;
        if timestamp_freq == 0 {
            return None;
        }

        let heap_desc = D3D12_QUERY_HEAP_DESC {
            Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
            Count: (NUM_SLOTS * 2) as u32,
            NodeMask: 0,
        };
        let mut query_heap: Option<ID3D12QueryHeap> = None;
        device.CreateQueryHeap(&heap_desc, &mut query_heap).ok()?;
        let query_heap = query_heap?;

        let rb_heap_props = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_READBACK,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
            MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
            CreationNodeMask: 1,
            VisibleNodeMask: 1,
        };
        let rb_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Alignment: 0,
            Width: (NUM_SLOTS * 2 * size_of::<u64>()) as u64,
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
        let mut readback_buf: Option<ID3D12Resource> = None;
        device
            .CreateCommittedResource(
                &rb_heap_props,
                D3D12_HEAP_FLAG_NONE,
                &rb_desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut readback_buf,
            )
            .ok()?;
        let readback_buf = readback_buf?;

        let mut mapped: *mut c_void = std::ptr::null_mut();
        readback_buf.Map(0, None, Some(&mut mapped)).ok()?;
        if mapped.is_null() {
            return None;
        }

        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
        let fence_event = CreateEventW(None, false, false, None).ok()?;

        // Pre-record Begin and End command lists for each ring slot.
        let mut slots_vec = Vec::with_capacity(NUM_SLOTS);
        for i in 0..NUM_SLOTS {
            let begin_alloc: ID3D12CommandAllocator = match device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            {
                Ok(a) => a,
                Err(_) => {
                    let _ = CloseHandle(fence_event);
                    return None;
                }
            };
            let begin_gcl: ID3D12GraphicsCommandList = match device.CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &begin_alloc,
                None,
            ) {
                Ok(c) => c,
                Err(_) => {
                    let _ = CloseHandle(fence_event);
                    return None;
                }
            };
            let start_idx = (i * 2) as u32;
            begin_gcl.EndQuery(&query_heap, D3D12_QUERY_TYPE_TIMESTAMP, start_idx);
            if begin_gcl.Close().is_err() {
                let _ = CloseHandle(fence_event);
                return None;
            }
            let begin_cmd: ID3D12CommandList = match begin_gcl.cast() {
                Ok(c) => c,
                Err(_) => {
                    let _ = CloseHandle(fence_event);
                    return None;
                }
            };

            let end_alloc: ID3D12CommandAllocator = match device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            {
                Ok(a) => a,
                Err(_) => {
                    let _ = CloseHandle(fence_event);
                    return None;
                }
            };
            let end_gcl: ID3D12GraphicsCommandList = match device.CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &end_alloc,
                None,
            ) {
                Ok(c) => c,
                Err(_) => {
                    let _ = CloseHandle(fence_event);
                    return None;
                }
            };
            let end_idx = start_idx + 1;
            let dst_offset = (start_idx as u64) * (size_of::<u64>() as u64);
            end_gcl.EndQuery(&query_heap, D3D12_QUERY_TYPE_TIMESTAMP, end_idx);
            end_gcl.ResolveQueryData(
                &query_heap,
                D3D12_QUERY_TYPE_TIMESTAMP,
                start_idx,
                2,
                &readback_buf,
                dst_offset,
            );
            if end_gcl.Close().is_err() {
                let _ = CloseHandle(fence_event);
                return None;
            }
            let end_cmd: ID3D12CommandList = match end_gcl.cast() {
                Ok(c) => c,
                Err(_) => {
                    let _ = CloseHandle(fence_event);
                    return None;
                }
            };

            slots_vec.push(D3D12Slot {
                _begin_alloc: begin_alloc,
                _end_alloc: end_alloc,
                begin_cmd,
                end_cmd,
                fence_target: 0,
                state: SlotState::Idle,
            });
        }

        let slots: [D3D12Slot; NUM_SLOTS] = match slots_vec.try_into() {
            Ok(arr) => arr,
            Err(_) => {
                let _ = CloseHandle(fence_event);
                return None;
            }
        };

        Some(Self {
            _device: device,
            queue,
            _query_heap: query_heap,
            readback_buf,
            mapped_ptr: mapped as *const u64,
            fence,
            fence_value: 0,
            fence_event,
            timestamp_freq,
            slots,
            write_idx: 0,
            read_idx: 0,
            cached_sample: None,
        })
    }

    fn harvest_ready(&mut self) -> Option<f32> {
        let completed = unsafe { self.fence.GetCompletedValue() };
        let mut latest_ms: Option<f32> = None;

        for _ in 0..NUM_SLOTS {
            let slot = &mut self.slots[self.read_idx];
            if slot.state != SlotState::Pending || completed < slot.fence_target {
                break;
            }

            let base = self.read_idx * 2;
            let (start_ts, end_ts) = unsafe {
                let s = std::ptr::read_volatile(self.mapped_ptr.add(base));
                let e = std::ptr::read_volatile(self.mapped_ptr.add(base + 1));
                (s, e)
            };

            slot.state = SlotState::Idle;
            self.read_idx = (self.read_idx + 1) % NUM_SLOTS;

            if end_ts >= start_ts {
                let ms = ((end_ts - start_ts) as f64 / self.timestamp_freq as f64) * 1000.0;
                if ms.is_finite() && ms > 0.0 && ms <= 250.0 {
                    latest_ms = Some((ms as f32).clamp(0.05, 250.0));
                }
            }
        }

        latest_ms
    }

    pub fn begin_frame(&mut self) {
        if let Some(ms) = self.harvest_ready() {
            self.cached_sample = Some(ms);
        }

        let slot = &mut self.slots[self.write_idx];
        if slot.state != SlotState::Idle {
            return;
        }
        unsafe {
            self.queue.ExecuteCommandLists(&[Some(slot.begin_cmd.clone())]);
        }
        slot.state = SlotState::Started;
    }

    pub fn end_frame(&mut self) -> Option<f32> {
        let slot = &mut self.slots[self.write_idx];
        if slot.state == SlotState::Started {
            unsafe {
                self.queue.ExecuteCommandLists(&[Some(slot.end_cmd.clone())]);
                self.fence_value += 1;
                if self.queue.Signal(&self.fence, self.fence_value).is_ok() {
                    slot.fence_target = self.fence_value;
                    slot.state = SlotState::Pending;
                    self.write_idx = (self.write_idx + 1) % NUM_SLOTS;
                } else {
                    slot.state = SlotState::Idle;
                }
            }
        }
        self.harvest_ready().or_else(|| self.cached_sample.take())
    }
}

impl Drop for D3D12GpuTimer {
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
            self.readback_buf.Unmap(0, None);
            if !self.fence_event.is_invalid() {
                let _ = CloseHandle(self.fence_event);
            }
        }
    }
}
