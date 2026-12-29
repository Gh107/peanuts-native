// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The part of Vulkan guest memory uses, named as in `vulkan_core.h` without the prefix (64-bit layout). The functions are the
//! replay's own ([`PnVkbTexFns`]).

use super::segment::PnVkbSegFns;
use crate::texture::{PnVkbFn, PnVkbTexFns};
use std::ffi::{CStr, c_char, c_void};
use std::mem::transmute;
use std::ptr::null;

/// `VkDevice`, `VkCommandBuffer`; the other handles are 64-bit numbers.
pub type Handle = *mut c_void;

pub(super) const WHOLE_SIZE: u64 = !0;
pub(super) const OUT_OF_DEVICE_MEMORY: i32 = -2;
pub(super) const MEMORY_MAP_FAILED: i32 = -5;
pub(super) const EXTENSION_NOT_PRESENT: i32 = -7;
pub(super) const FEATURE_NOT_PRESENT: i32 = -8;
pub(super) const INVALID_EXTERNAL_HANDLE: i32 = -1_000_072_003;
pub(super) const MEMORY_DEVICE_LOCAL: u32 = 1;
pub(super) const MEMORY_HOST_VISIBLE: u32 = 2;
pub(super) const MEMORY_HOST_COHERENT: u32 = 4;
pub(super) const MEMORY_HOST_CACHED: u32 = 8;
/// `VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT`, `_ANDROID_HARDWARE_BUFFER_BIT_ANDROID`,
/// `_HOST_ALLOCATION_BIT_EXT`.
pub(super) const HANDLE_OPAQUE_FD: u32 = 1;
pub(super) const HANDLE_HARDWARE_BUFFER: u32 = 0x400;
pub(super) const HANDLE_HOST_ALLOCATION: u32 = 0x80;
/// `VK_EXTERNAL_MEMORY_FEATURE_DEDICATED_ONLY_BIT`, `_IMPORTABLE_BIT`.
pub(super) const FEATURE_DEDICATED_ONLY: u32 = 1;
pub(super) const FEATURE_IMPORTABLE: u32 = 4;
/// `VK_EXTERNAL_MEMORY_FEATURE_EXPORTABLE_BIT`.
pub(super) const FEATURE_EXPORTABLE: u32 = 2;
pub(super) const MAP_PLACED: u32 = 1;
pub(super) const POOL_RESET_COMMAND_BUFFER: u32 = 2;
pub(super) const ONE_TIME_SUBMIT: u32 = 1;
pub(super) const BUFFER_TRANSFER_DST: u32 = 2;
pub(super) const BUFFER_STORAGE: u32 = 0x20;
/// `VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT`.
pub(super) const BUFFER_ADDRESS: u32 = 0x2_0000;
/// Transfers both ways, texel, uniform, storage, index, vertex and indirect buffers.
pub(super) const BUFFER_ANY_USE: u32 = super::PN_VKB_GUEST_USAGE;
/// `VK_BUFFER_CREATE_SPARSE_BINDING_BIT`, `_SPARSE_RESIDENCY_BIT`.
pub(super) const BUFFER_SPARSE: u32 = 1 | 2;
pub(super) const STAGE_TRANSFER: u32 = 0x1000;
/// `VK_PIPELINE_STAGE_ALL_GRAPHICS_BIT`, `_COMPUTE_SHADER_BIT`.
pub(super) const STAGE_SHADERS: u32 = 0x8000 | 0x800;
pub(super) const STAGE_ALL: u32 = 0x1_0000;
pub(super) const STAGE_HOST: u32 = 0x4000;
pub(super) const ACCESS_SHADER_WRITE: u32 = 0x40;
pub(super) const ACCESS_TRANSFER_READ: u32 = 0x800;
pub(super) const ACCESS_TRANSFER_WRITE: u32 = 0x1000;
pub(super) const ACCESS_HOST_READ: u32 = 0x2000;
/// Every read and every write.
pub(super) const ACCESS_MEMORY: u32 = 0x1_8000;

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

/// A structure with its number, and `new` with its fields.
macro_rules! info {
    ($($(#[$doc:meta])* $name:ident = $kind:literal { $($field:ident: $type:ty,)* })*) => {$(
        $(#[$doc])*
        #[repr(C)]
        pub struct $name {
            pub kind: i32,
            pub next: *const c_void,
            $(pub $field: $type,)*
        }

        impl $name {
            pub fn new($($field: $type),*) -> Self {
                Self {
                    kind: $kind,
                    next: null(),
                    $($field,)*
                }
            }
        }
    )*};
}

info! {
    /// `VkMemoryAllocateFlagsInfo`
    AllocateFlags = 1_000_060_000 { flags: u32, device_mask: u32, }
    /// `VkMemoryDedicatedAllocateInfo`
    Dedicated = 1_000_127_001 { image: u64, buffer: u64, }
    /// `VkExportMemoryAllocateInfo`
    ExportMemory = 1_000_072_002 { handles: u32, }
    /// `VkExternalMemoryBufferCreateInfo`
    ExternalBuffer = 1_000_072_000 { handles: u32, }
    /// `VkPhysicalDeviceExternalBufferInfo`
    ExternalBufferInfo = 1_000_071_002 { flags: u32, usage: u32, handle: u32, }
    /// `VkExternalBufferProperties`: what the memory can, what it can be exported from, what it goes with.
    ExternalBufferProperties = 1_000_071_003 { features: [u32; 3], }
    /// `VkMemoryGetFdInfoKHR`
    MemoryFdInfo = 1_000_074_002 { memory: u64, handle: u32, }
    /// `VkMappedMemoryRange`
    MappedRange = 6 { memory: u64, offset: u64, size: u64, }
    /// `VkMemoryMapInfo`
    MapInfo = 1_000_271_000 { flags: u32, memory: u64, offset: u64, size: u64, }
    /// `VkMemoryMapPlacedInfoEXT`
    MapPlaced = 1_000_272_002 { at: u64, }
    /// `VkMemoryUnmapInfo`
    UnmapInfo = 1_000_271_001 { flags: u32, memory: u64, }
    /// `VkBufferDeviceAddressInfo`
    AddressInfo = 1_000_244_001 { buffer: u64, }
    /// `VkImportAndroidHardwareBufferInfoANDROID`
    ImportHardwareBuffer = 1_000_129_003 { buffer: *mut c_void, }
    /// `VkAndroidHardwareBufferPropertiesANDROID`
    HardwareBufferProperties = 1_000_129_001 { size: u64, types: u32, }
    /// `VkImportMemoryHostPointerInfoEXT`
    ImportHostPointer = 1_000_178_000 { handle_type: u32, host_pointer: *mut c_void, }
    /// `VkMemoryHostPointerPropertiesEXT`
    HostPointerProperties = 1_000_178_001 { memory_type_bits: u32, }
    /// `VkPhysicalDeviceExternalMemoryHostPropertiesEXT`
    ExternalHostProperties = 1_000_178_002 { min_align: u64, }
    /// `VkCommandPoolCreateInfo`
    CommandPool = 39 { flags: u32, family: u32, }
    /// `VkCommandBufferAllocateInfo`
    CommandBuffers = 40 { pool: u64, level: i32, count: u32, }
    /// `VkCommandBufferBeginInfo`
    BeginInfo = 42 { flags: u32, inherited: *const c_void, }
    /// `VkFenceCreateInfo`
    FenceInfo = 8 { flags: u32, }
    /// `VkSubmitInfo`
    SubmitInfo = 4 {
        waits: u32,
        wait: *const u64,
        wait_stages: *const u32,
        commands: u32,
        command: *const Handle,
        signals: u32,
        signal: *const u64,
    }
}

impl AllocateFlags {
    /// For a buffer with a device address.
    pub fn addresses() -> Self {
        Self::new(2, 0)
    }
}

/// `VkPhysicalDeviceMemoryProperties` up to its heaps: each type's flags and heap.
#[repr(C)]
pub struct MemoryTypes {
    pub count: u32,
    pub types: [[u32; 2]; 32],
}

/// `AHardwareBuffer_Desc`
#[repr(C)]
pub struct HardwareBufferDesc {
    width: u32,
    height: u32,
    layers: u32,
    format: u32,
    usage: u64,
    reserved: [u64; 2],
}

impl HardwareBufferDesc {
    /// `AHARDWAREBUFFER_FORMAT_BLOB` for the GPU's data, seldom read and written by the CPU.
    pub fn blob(width: u32) -> Self {
        Self {
            width,
            height: 1,
            layers: 1,
            format: 0x21,
            usage: 1 << 24 | 2 | 2 << 4,
            reserved: [0; 2],
        }
    }
}

const _: () = {
    assert!(size_of::<BufferInfo>() == 56);
    assert!(size_of::<AllocateInfo>() == 32);
    assert!(size_of::<MemoryBarrier>() == 24);
    assert!(size_of::<Requirements>() == 24);
    assert!(size_of::<BufferCopy>() == 24);
    assert!(size_of::<AllocateFlags>() == 24);
    assert!(size_of::<Dedicated>() == 32);
    assert!(size_of::<ExternalBufferInfo>() == 32);
    assert!(size_of::<ExternalBufferProperties>() == 32);
    assert!(size_of::<MemoryFdInfo>() == 32);
    assert!(size_of::<MappedRange>() == 40);
    assert!(size_of::<MapInfo>() == 48);
    assert!(size_of::<UnmapInfo>() == 32);
    assert!(size_of::<HardwareBufferProperties>() == 32);
    assert!(size_of::<ImportHostPointer>() == 32);
    assert!(size_of::<HostPointerProperties>() == 24);
    assert!(size_of::<ExternalHostProperties>() == 24);
    assert!(size_of::<CommandBuffers>() == 32);
    assert!(size_of::<SubmitInfo>() == 72);
    assert!(size_of::<HardwareBufferDesc>() == 40);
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

type Map = unsafe extern "C" fn(Handle, u64, u64, u64, u32, *mut *mut c_void) -> i32;
type MapPlacedAt = unsafe extern "C" fn(Handle, *const MapInfo, *mut *mut c_void) -> i32;
type ExternalOf =
    unsafe extern "C" fn(Handle, *const ExternalBufferInfo, *mut ExternalBufferProperties);
type WaitFences = unsafe extern "C" fn(Handle, u32, *const u64, u32, u64) -> i32;
type ProcAddress = unsafe extern "C" fn(Handle, *const c_char) -> PnVkbFn;
/// `vkGetAndroidHardwareBufferPropertiesANDROID`
pub type HardwareBufferPropertiesOf =
    unsafe extern "C" fn(Handle, *const c_void, *mut HardwareBufferProperties) -> i32;
/// `vkGetMemoryHostPointerPropertiesEXT`
pub type HostPointerPropertiesOf =
    unsafe extern "C" fn(Handle, u32, *const c_void, *mut HostPointerProperties) -> i32;

/// Functions with their types, from a table without them, called as they are in C: nothing here checks a handle. `load` is None
/// when one of `needed` is missing.
macro_rules! functions {
    ($(#[$doc:meta])* $name:ident($from:ident: $of:ty) {
        needed { $($field:ident: $type:ty = $get:expr,)* }
        $(others { $($other:ident: $other_type:ty = $other_get:expr,)* })?
    }) => {
        $(#[$doc])*
        pub struct $name {
            $(pub $field: $type,)*
            $($(pub $other: Option<$other_type>,)*)?
        }

        impl $name {
            /// # Safety
            /// Each function is the Vulkan one it is named after.
            pub unsafe fn load($from: $of) -> Option<Self> {
                type Any = unsafe extern "C" fn();
                // SAFETY: the caller's contract; pointers to functions of the C ABI.
                unsafe {
                    Some(Self {
                        $($field: transmute::<Any, $type>($get?),)*
                        $($($other: transmute::<Option<Any>, Option<$other_type>>($other_get),)*)?
                    })
                }
            }
        }
    };
}

functions! {
    /// What the windows call.
    Vk(f: &PnVkbTexFns) {
        needed {
            create_buffer: Create<BufferInfo> = f.create_buffer,
            destroy_buffer: Destroy = f.destroy_buffer,
            requirements: unsafe extern "C" fn(Handle, u64, *mut Requirements) = f.buffer_requirements,
            allocate: Create<AllocateInfo> = f.allocate_memory,
            free: Destroy = f.free_memory,
            bind_buffer: unsafe extern "C" fn(Handle, u64, u64, u64) -> i32 = f.bind_buffer_memory,
            cmd_copy: unsafe extern "C" fn(Handle, u64, u64, u32, *const BufferCopy) = f.cmd_copy_buffer,
            cmd_fill: unsafe extern "C" fn(Handle, u64, u64, u64, u32) = f.cmd_fill_buffer,
            cmd_barrier: CmdBarrier = f.cmd_pipeline_barrier,
        }
    }
}

functions! {
    /// What a segment is made and mapped with.
    SegVk(f: &PnVkbSegFns) {
        needed {
            create_buffer: Create<BufferInfo> = f.create_buffer,
            destroy_buffer: Destroy = f.destroy_buffer,
            requirements: unsafe extern "C" fn(Handle, u64, *mut Requirements) = f.buffer_requirements,
            allocate: Create<AllocateInfo> = f.allocate_memory,
            free: Destroy = f.free_memory,
            bind_buffer: unsafe extern "C" fn(Handle, u64, u64, u64) -> i32 = f.bind_buffer_memory,
            map: Map = f.map_memory,
            unmap: unsafe extern "C" fn(Handle, u64) = f.unmap_memory,
        }
        others {
            proc_address: ProcAddress = f.proc_address,
            map_placed: MapPlacedAt = f.map_placed,
            unmap_placed: unsafe extern "C" fn(Handle, *const UnmapInfo) -> i32 = f.unmap_placed,
            buffer_address: unsafe extern "C" fn(Handle, *const AddressInfo) -> u64 = f.buffer_address,
            memory_fd: unsafe extern "C" fn(Handle, *const MemoryFdInfo, *mut i32) -> i32 = f.memory_fd,
            external_buffer: ExternalOf = f.external_buffer,
        }
    }
}

functions! {
    /// What the exported memory's probe asks the GPU with.
    ProbeVk(f: impl Fn(&CStr) -> PnVkbFn) {
        needed {
            create_pool: Create<CommandPool> = f(c"vkCreateCommandPool"),
            allocate_cmd: unsafe extern "C" fn(Handle, *const CommandBuffers, *mut Handle) -> i32 =
                f(c"vkAllocateCommandBuffers"),
            create_fence: Create<FenceInfo> = f(c"vkCreateFence"),
            destroy_fence: Destroy = f(c"vkDestroyFence"),
            reset_cmd: unsafe extern "C" fn(Handle, u32) -> i32 = f(c"vkResetCommandBuffer"),
            begin_cmd: unsafe extern "C" fn(Handle, *const BeginInfo) -> i32 = f(c"vkBeginCommandBuffer"),
            end_cmd: unsafe extern "C" fn(Handle) -> i32 = f(c"vkEndCommandBuffer"),
            fill: unsafe extern "C" fn(Handle, u64, u64, u64, u32) = f(c"vkCmdFillBuffer"),
            copy: unsafe extern "C" fn(Handle, u64, u64, u32, *const BufferCopy) = f(c"vkCmdCopyBuffer"),
            barrier: CmdBarrier = f(c"vkCmdPipelineBarrier"),
            reset_fences: unsafe extern "C" fn(Handle, u32, *const u64) -> i32 = f(c"vkResetFences"),
            wait_fences: WaitFences = f(c"vkWaitForFences"),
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
