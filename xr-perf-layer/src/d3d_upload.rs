//! Isolated D3D11 and D3D12 texture uploaders for OpenXR swapchain images.
//!
//! Neither uploader mutates the game's render pipeline state, shaders, or render targets.
//! - D3D11: single `UpdateSubresource` call on the immediate context.
//! - D3D12: private `ID3D12CommandAllocator` + `ID3D12GraphicsCommandList` + persistently-mapped
//!   upload heap + fence, submitted on the OpenXR session's `ID3D12CommandQueue`.

use crate::hud_render::{HUD_HEIGHT, HUD_WIDTH};
use std::ffi::c_void;
use windows::core::Interface;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BOX,
};
use windows::Win32::Graphics::Direct3D12::{
    ID3D12CommandAllocator, ID3D12CommandList, ID3D12CommandQueue, ID3D12Device, ID3D12Fence,
    ID3D12GraphicsCommandList, ID3D12Resource, D3D12_COMMAND_LIST_TYPE_DIRECT,
    D3D12_CPU_PAGE_PROPERTY_UNKNOWN, D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_UPLOAD, D3D12_MEMORY_POOL_UNKNOWN,
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT, D3D12_RANGE, D3D12_RESOURCE_BARRIER,
    D3D12_RESOURCE_BARRIER_0, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
    D3D12_RESOURCE_BARRIER_FLAG_NONE, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_DESC,
    D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COMMON,
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_GENERIC_READ,
    D3D12_RESOURCE_TRANSITION_BARRIER, D3D12_SUBRESOURCE_FOOTPRINT,
    D3D12_TEXTURE_COPY_LOCATION, D3D12_TEXTURE_COPY_LOCATION_0,
    D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
    D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};

/// D3D12 requires texture copy row pitch to be a multiple of 256 bytes.
const D3D12_ROW_PITCH: u32 = ((HUD_WIDTH * 4) + 255) & !255;
const D3D12_UPLOAD_SIZE: u64 = (D3D12_ROW_PITCH as u64) * (HUD_HEIGHT as u64);

pub enum GraphicsUploader {
    D3D11(D3D11Uploader),
    D3D12(D3D12Uploader),
}

// Raw COM pointers are protected by the session mutex in lib.rs.
unsafe impl Send for GraphicsUploader {}

pub struct D3D11Uploader {
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    images: Vec<ID3D11Texture2D>,
}

impl D3D11Uploader {
    /// # Safety
    /// `device_ptr` must be a valid `ID3D11Device*` from `XrGraphicsBindingD3D11KHR`.
    /// `image_ptrs` must be valid `ID3D11Texture2D*` pointers from `xrEnumerateSwapchainImages`.
    pub unsafe fn new(device_ptr: *mut c_void, image_ptrs: &[*mut c_void]) -> Option<Self> {
        if device_ptr.is_null() || image_ptrs.is_empty() {
            return None;
        }
        // Borrow and AddRef the COM device pointer
        let device: ID3D11Device = ID3D11Device::from_raw_borrowed(&device_ptr)?.clone();
        let context = device.GetImmediateContext().ok()?;

        let mut images = Vec::with_capacity(image_ptrs.len());
        for &ptr in image_ptrs {
            if ptr.is_null() {
                return None;
            }
            let tex: ID3D11Texture2D = ID3D11Texture2D::from_raw_borrowed(&ptr)?.clone();
            images.push(tex);
        }

        Some(Self {
            _device: device,
            context,
            images,
        })
    }

    pub fn upload(
        &mut self,
        image_index: usize,
        rgba_pixels: &[u8],
        upload_w: u32,
        upload_h: u32,
    ) -> bool {
        let Some(tex) = self.images.get(image_index) else {
            return false;
        };
        let w = upload_w.clamp(1, HUD_WIDTH);
        let h = upload_h.clamp(1, HUD_HEIGHT);
        let dst_box = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: w,
            bottom: h,
            back: 1,
        };
        unsafe {
            self.context.UpdateSubresource(
                tex,
                0,
                Some(&dst_box),
                rgba_pixels.as_ptr() as *const c_void,
                HUD_WIDTH * 4,
                HUD_WIDTH * HUD_HEIGHT * 4,
            );
        }
        true
    }
}

pub struct D3D12Uploader {
    _device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    cmd_list: ID3D12GraphicsCommandList,
    upload_buffer: ID3D12Resource,
    mapped_ptr: *mut u8,
    fence: ID3D12Fence,
    fence_value: u64,
    fence_event: HANDLE,
    format: DXGI_FORMAT,
    images: Vec<ID3D12Resource>,
}

impl D3D12Uploader {
    /// # Safety
    /// `device_ptr` and `queue_ptr` must be valid `ID3D12Device*` and `ID3D12CommandQueue*`.
    /// `image_ptrs` must be valid `ID3D12Resource*` pointers from `xrEnumerateSwapchainImages`.
    pub unsafe fn new(
        device_ptr: *mut c_void,
        queue_ptr: *mut c_void,
        swapchain_format: i64,
        image_ptrs: &[*mut c_void],
    ) -> Option<Self> {
        if device_ptr.is_null() || queue_ptr.is_null() || image_ptrs.is_empty() {
            return None;
        }
        let device: ID3D12Device = ID3D12Device::from_raw_borrowed(&device_ptr)?.clone();
        let queue: ID3D12CommandQueue = ID3D12CommandQueue::from_raw_borrowed(&queue_ptr)?.clone();

        let allocator: ID3D12CommandAllocator =
            device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).ok()?;
        let cmd_list: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
            .ok()?;
        // Start closed so upload() can reset cleanly
        let _ = cmd_list.Close();

        let heap_props = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_UPLOAD,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
            MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
            CreationNodeMask: 1,
            VisibleNodeMask: 1,
        };
        let buf_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Alignment: 0,
            Width: D3D12_UPLOAD_SIZE,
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

        let mut upload_buffer: Option<ID3D12Resource> = None;
        device
            .CreateCommittedResource(
                &heap_props,
                D3D12_HEAP_FLAG_NONE,
                &buf_desc,
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut upload_buffer,
            )
            .ok()?;
        let upload_buffer = upload_buffer?;

        let mut mapped: *mut c_void = std::ptr::null_mut();
        let read_range = D3D12_RANGE { Begin: 0, End: 0 };
        upload_buffer.Map(0, Some(&read_range), Some(&mut mapped)).ok()?;
        if mapped.is_null() {
            return None;
        }

        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
        let fence_event = CreateEventW(None, false, false, None).ok()?;

        let mut images = Vec::with_capacity(image_ptrs.len());
        for &ptr in image_ptrs {
            if ptr.is_null() {
                let _ = CloseHandle(fence_event);
                return None;
            }
            let res: ID3D12Resource = ID3D12Resource::from_raw_borrowed(&ptr)?.clone();
            images.push(res);
        }

        let format = if swapchain_format == DXGI_FORMAT_R8G8B8A8_UNORM_SRGB.0 as i64 {
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
        } else {
            DXGI_FORMAT_R8G8B8A8_UNORM
        };

        Some(Self {
            _device: device,
            queue,
            allocator,
            cmd_list,
            upload_buffer,
            mapped_ptr: mapped as *mut u8,
            fence,
            fence_value: 0,
            fence_event,
            format,
            images,
        })
    }

    pub fn upload(
        &mut self,
        image_index: usize,
        rgba_pixels: &[u8],
        upload_w: u32,
        upload_h: u32,
    ) -> bool {
        let Some(dst_tex) = self.images.get(image_index) else {
            return false;
        };
        let w = upload_w.clamp(1, HUD_WIDTH);
        let h = upload_h.clamp(1, HUD_HEIGHT);
        let row_pitch = ((w * 4) + 255) & !255;

        unsafe {
            // Wait ONLY for the *previous* upload before reusing the
            // upload buffer and command allocator.
            if self.fence_value > 0 && self.fence.GetCompletedValue() < self.fence_value {
                if self
                    .fence
                    .SetEventOnCompletion(self.fence_value, self.fence_event)
                    .is_ok()
                {
                    WaitForSingleObject(self.fence_event, INFINITE);
                }
            }

            // Copy only the active RGBA sub-rectangle into 256-byte-aligned upload buffer
            let src_stride = (HUD_WIDTH * 4) as usize;
            let copy_bytes = (w * 4) as usize;
            let dst_pitch = row_pitch as usize;
            for row in 0..h as usize {
                let src = rgba_pixels.as_ptr().add(row * src_stride);
                let dst = self.mapped_ptr.add(row * dst_pitch);
                std::ptr::copy_nonoverlapping(src, dst, copy_bytes);
            }

            if self.allocator.Reset().is_err() {
                return false;
            }
            if self.cmd_list.Reset(&self.allocator, None).is_err() {
                return false;
            }

            // Transition COMMON -> COPY_DEST
            let mut to_copy = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: std::mem::ManuallyDrop::new(Some(dst_tex.clone())),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_COMMON,
                        StateAfter: D3D12_RESOURCE_STATE_COPY_DEST,
                    }),
                },
            };
            self.cmd_list.ResourceBarrier(std::slice::from_ref(&to_copy));
            std::mem::ManuallyDrop::drop(&mut (*to_copy.Anonymous.Transition).pResource);

            let mut dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(dst_tex.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            let mut src_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(self.upload_buffer.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: self.format,
                            Width: w,
                            Height: h,
                            Depth: 1,
                            RowPitch: row_pitch,
                        },
                    },
                },
            };

            self.cmd_list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
            std::mem::ManuallyDrop::drop(&mut dst_loc.pResource);
            std::mem::ManuallyDrop::drop(&mut src_loc.pResource);

            // Transition COPY_DEST -> COMMON
            let mut to_common = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: std::mem::ManuallyDrop::new(Some(dst_tex.clone())),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                        StateAfter: D3D12_RESOURCE_STATE_COMMON,
                    }),
                },
            };
            self.cmd_list.ResourceBarrier(std::slice::from_ref(&to_common));
            std::mem::ManuallyDrop::drop(&mut (*to_common.Anonymous.Transition).pResource);

            if self.cmd_list.Close().is_err() {
                return false;
            }

            let list: ID3D12CommandList = self.cmd_list.cast().ok().unwrap();
            self.queue.ExecuteCommandLists(&[Some(list)]);

            // Signal fence asynchronously without stalling the VR render thread.
            // OpenXR synchronizes on the same ID3D12CommandQueue in FIFO order.
            self.fence_value += 1;
            let _ = self.queue.Signal(&self.fence, self.fence_value);
        }
        true
    }
}

impl Drop for D3D12Uploader {
    fn drop(&mut self) {
        unsafe {
            // Ensure any in-flight copy finishes before releasing GPU resources
            if self.fence_value > 0 && self.fence.GetCompletedValue() < self.fence_value {
                if self
                    .fence
                    .SetEventOnCompletion(self.fence_value, self.fence_event)
                    .is_ok()
                {
                    WaitForSingleObject(self.fence_event, 500);
                }
            }
            self.upload_buffer.Unmap(0, None);
            if !self.fence_event.is_invalid() {
                let _ = CloseHandle(self.fence_event);
            }
        }
    }
}
