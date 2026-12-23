// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The part of Vulkan guest memory uses, named as in `vulkan_core.h` without the prefix (64-bit layout). The functions are the
//! replay's own ([`PnVkbTexFns`]).

use crate::texture::PnVkbTexFns;
use std::ffi::c_void;
use std::mem::transmute;
use std::ptr::null;

/// `VkDevice`, `VkCommandBuffer`; the other handles are 64-bit numbers.
pub type Handle = *mut c_void;

pub const MEMORY_DEVICE_LOCAL: u32 = 1;
/// Transfers both ways, texel, uniform, storage, index, vertex and indirect buffers.
pub const BUFFER_ANY_USE: u32 = 0x1FF;
/// `VK_BUFFER_CREATE_SPARSE_BINDING_BIT`, `_SPARSE_RESIDENCY_BIT`.
pub const BUFFER_SPARSE: u32 = 1 | 2;
pub const STAGE_TRANSFER: u32 = 0x1000;
/// `VK_PIPELINE_STAGE_ALL_GRAPHICS_BIT`, `_COMPUTE_SHADER_BIT`.
pub const STAGE_SHADERS: u32 = 0x8000 | 0x800;
pub const STAGE_ALL: u32 = 0x1_0000;
pub const ACCESS_SHADER_WRITE: u32 = 0x40;
pub const ACCESS_TRANSFER_READ: u32 = 0x800;
pub const ACCESS_TRANSFER_WRITE: u32 = 0x1000;
/// Every read and every write.
pub const ACCESS_MEMORY: u32 = 0x1_8000;

/// `VkBufferCreateInfo`
#[repr(C)]
pub struct BufferInfo {
    pub kind: i32,
    pub next: *const c_void,
    pub flags: u32,
    pub size: u64,
    pub usage: u32,
    pub sharing: i32,
    pub families: u32,
    pub family: *const u32,
}

/// `VkMemoryAllocateInfo`
#[repr(C)]
pub struct AllocateInfo {
    pub kind: i32,
    pub next: *const c_void,
    pub size: u64,
    pub memory_type: u32,
}

/// `VkMemoryBarrier`
#[repr(C)]
pub struct MemoryBarrier {
    pub kind: i32,
    pub next: *const c_void,
    pub from: u32,
    pub to: u32,
}

/// `VkMemoryRequirements`
#[repr(C)]
#[derive(Default)]
pub struct Requirements {
    pub size: u64,
    pub alignment: u64,
    pub types: u32,
}

/// `VkBufferCopy`
#[repr(C)]
pub struct BufferCopy {
    pub from: u64,
    pub to: u64,
    pub size: u64,
}

const _: () = {
    assert!(size_of::<BufferInfo>() == 56);
    assert!(size_of::<AllocateInfo>() == 32);
    assert!(size_of::<MemoryBarrier>() == 24);
    assert!(size_of::<Requirements>() == 24);
    assert!(size_of::<BufferCopy>() == 24);
};

type Create<T> = unsafe extern "C" fn(Handle, *const T, *const c_void, *mut u64) -> i32;
type Destroy = unsafe extern "C" fn(Handle, u64, *const c_void);
type CmdBarrier = unsafe extern "C" fn(
    Handle,
    u32,
    u32,
    u32,
    u32,
    *const MemoryBarrier,
    u32,
    *const c_void,
    u32,
    *const c_void,
);

/// The functions, called as they are in C: nothing here checks a handle.
pub struct Vk {
    pub create_buffer: Create<BufferInfo>,
    pub destroy_buffer: Destroy,
    pub requirements: unsafe extern "C" fn(Handle, u64, *mut Requirements),
    pub allocate: Create<AllocateInfo>,
    pub free: Destroy,
    pub bind_buffer: unsafe extern "C" fn(Handle, u64, u64, u64) -> i32,
    pub cmd_copy: unsafe extern "C" fn(Handle, u64, u64, u32, *const BufferCopy),
    pub cmd_fill: unsafe extern "C" fn(Handle, u64, u64, u64, u32),
    pub cmd_barrier: CmdBarrier,
}

impl Vk {
    /// None when one is missing.
    ///
    /// # Safety
    /// Each function is the Vulkan one it is named after.
    pub unsafe fn load(f: &PnVkbTexFns) -> Option<Self> {
        type Any = unsafe extern "C" fn();
        // SAFETY: the caller's contract; pointers to functions of the C ABI.
        unsafe {
            Some(Self {
                create_buffer: transmute::<Any, Create<BufferInfo>>(f.create_buffer?),
                destroy_buffer: transmute::<Any, Destroy>(f.destroy_buffer?),
                requirements: transmute::<Any, unsafe extern "C" fn(Handle, u64, *mut Requirements)>(
                    f.buffer_requirements?,
                ),
                allocate: transmute::<Any, Create<AllocateInfo>>(f.allocate_memory?),
                free: transmute::<Any, Destroy>(f.free_memory?),
                bind_buffer: transmute::<Any, unsafe extern "C" fn(Handle, u64, u64, u64) -> i32>(
                    f.bind_buffer_memory?,
                ),
                cmd_copy: transmute::<
                    Any,
                    unsafe extern "C" fn(Handle, u64, u64, u32, *const BufferCopy),
                >(f.cmd_copy_buffer?),
                cmd_fill: transmute::<Any, unsafe extern "C" fn(Handle, u64, u64, u64, u32)>(
                    f.cmd_fill_buffer?,
                ),
                cmd_barrier: transmute::<Any, CmdBarrier>(f.cmd_pipeline_barrier?),
            })
        }
    }
}

impl BufferInfo {
    pub fn new(size: u64, flags: u32) -> Self {
        Self {
            kind: 12,
            next: null(),
            flags,
            size,
            usage: BUFFER_ANY_USE,
            sharing: 0,
            families: 0,
            family: null(),
        }
    }
}

impl AllocateInfo {
    pub fn new(size: u64, memory_type: u32) -> Self {
        Self {
            kind: 5,
            next: null(),
            size,
            memory_type,
        }
    }
}

impl MemoryBarrier {
    pub fn new(from: u32, to: u32) -> Self {
        Self {
            kind: 46,
            next: null(),
            from,
            to,
        }
    }
}
