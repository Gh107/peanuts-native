// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The part of Vulkan the replay uses around the draws: `vulkan_core.h`'s structures and numbers, and the device's functions
//! as the replay's table holds them, with what it put around the driver's (the encoder, the pass-end barriers).

use super::PnVkbExecDevice;
use crate::facts::PnVkbRect;
use crate::pipeline::vk::Graphics;
use crate::texture::PnVkbFn;
use crate::texture::vk::{
    BufferCopy, BufferImageCopy, ImageBlit, ImageCopy, SamplerInfo, SetLayoutInfo, WriteSet,
};
use std::ffi::{c_char, c_void};
use std::ptr::null;

/// A dispatchable handle: `VkDevice`, `VkCommandBuffer`. The others are 64-bit numbers here.
pub(crate) type Handle = *mut c_void;

pub(super) const LAYOUT_GENERAL: i32 = 1;
pub(super) const ASPECT_COLOR: u32 = 1;
pub(super) const ASPECT_DEPTH: u32 = 2;
pub(super) const ASPECT_STENCIL: u32 = 4;
pub(super) const VIEW_2D: i32 = 1;
pub(super) const VIEW_2D_ARRAY: i32 = 5;
pub(super) const USAGE_COLOR: u32 = 0x10;
pub(super) const USAGE_DEPTH: u32 = 0x20;
pub(super) const STAGE_VERTEX: u32 = 1;
pub(super) const STAGE_PIXEL: u32 = 0x10;
pub(super) const FRONT_AND_BACK: u32 = 3;
pub(super) const RESULT_AVAILABILITY: u32 = 4;
pub(crate) const RESULT_64: u32 = 1;
/// `VkPipelineStageFlagBits`.
pub(super) const STAGE_TOP: u32 = 1;
pub(super) const STAGE_DEPTH_TESTS: u32 = 0x100 | 0x200;
pub(super) const STAGE_COLOR_OUTPUT: u32 = 0x400;
pub(super) const STAGE_TRANSFER: u32 = 0x1000;
pub(crate) const STAGE_BOTTOM: u32 = 0x2000;
/// `VkAccessFlagBits`.
pub(super) const ACCESS_COLOR_WRITE: u32 = 0x100;
pub(super) const ACCESS_DEPTH_WRITE: u32 = 0x400;
pub(super) const ACCESS_TRANSFER_WRITE: u32 = 0x1000;
const FEATURE_NOT_PRESENT: i32 = -8;

macro_rules! info {
    ($(#[$doc:meta])* $name:ident = $stype:literal { $($field:ident: $type:ty,)* }) => {
        $(#[$doc])*
        #[repr(C)]
        #[derive(Clone, Copy)]
        pub struct $name {
            pub stype: i32,
            pub next: *const c_void,
            $(pub $field: $type,)*
        }

        impl Default for $name {
            fn default() -> Self {
                // SAFETY: integers, floats and pointers: all zero is what C leaves out of an initializer.
                let zero: Self = unsafe { std::mem::zeroed() };
                $name { stype: $stype, ..zero }
            }
        }
    };
}

info!(
    /// `VkQueryPoolCreateInfo`.
    QueryPoolInfo = 11 { flags: u32, kind: i32, count: u32, statistics: u32, }
);
info!(
    /// `VkRenderingAttachmentInfo`.
    Attachment = 1_000_044_001 {
        view: u64,
        layout: i32,
        resolve: i32,
        resolve_view: u64,
        resolve_layout: i32,
        load: i32,
        store: i32,
        clear: PnVkbClearValue,
    }
);
info!(
    /// `VkRenderingInfo`.
    RenderingInfo = 1_000_044_000 {
        flags: u32,
        area: PnVkbRect,
        layers: u32,
        view_mask: u32,
        color_count: u32,
        colors: *const Attachment,
        depth: *const Attachment,
        stencil: *const Attachment,
    }
);
info!(
    /// `VkPipelineLayoutCreateInfo`.
    PipelineLayoutInfo = 30 {
        flags: u32,
        sets: u32,
        set_layouts: *const u64,
        ranges: u32,
        push: *const [u32; 3],
    }
);
info!(
    /// `VkShaderModuleCreateInfo`.
    ShaderInfo = 16 { flags: u32, bytes: usize, words: *const u32, }
);
info!(
    /// `VkConditionalRenderingBeginInfoEXT`.
    ConditionInfo = 1_000_081_002 { buffer: u64, offset: u64, flags: u32, }
);

impl QueryPoolInfo {
    pub const OCCLUSION: i32 = 0;
    pub const TIMESTAMP: i32 = 2;
}

/// `VkClearValue`: a colour's four words, or a depth's bits and a stencil.
pub type PnVkbClearValue = [u32; 4];

/// `VkImageSubresourceRange`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Range {
    pub aspect: u32,
    pub level: u32,
    pub levels: u32,
    pub layer: u32,
    pub layers: u32,
}

/// `VkClearAttachment`.
#[repr(C)]
pub struct ClearAttachment {
    pub aspect: u32,
    pub color: u32,
    pub value: PnVkbClearValue,
}

/// `VkClearRect`.
#[repr(C)]
pub struct ClearRect {
    pub rect: PnVkbRect,
    pub layer: u32,
    pub layers: u32,
}

/// The Vulkan functions this part calls, from the replay's table once everything that wraps one for good is in it. What is
/// wrapped while a game runs (`DM_VK_WATCHDOG`) is a function that looks into the table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbExecFns {
    pub begin_query: PnVkbFn,
    pub end_query: PnVkbFn,
    pub begin_rendering: PnVkbFn,
    pub end_rendering: PnVkbFn,
    pub clear_attachments: PnVkbFn,
    pub clear_color_image: PnVkbFn,
    pub clear_depth_image: PnVkbFn,
    pub bind_pipeline: PnVkbFn,
    pub push_constants: PnVkbFn,
    pub set_viewport: PnVkbFn,
    pub set_scissor: PnVkbFn,
    pub set_stencil_write_mask: PnVkbFn,
    pub set_stencil_reference: PnVkbFn,
    pub draw: PnVkbFn,
    pub create_pipeline_layout: PnVkbFn,
    pub create_shader: PnVkbFn,
    pub create_pipelines: PnVkbFn,
    pub copy_buffer: PnVkbFn,
    pub fill_buffer: PnVkbFn,
    pub copy_buffer_to_image: PnVkbFn,
    pub copy_image_to_buffer: PnVkbFn,
    pub copy_image: PnVkbFn,
    pub blit_image: PnVkbFn,
    pub resolve_image: PnVkbFn,
    pub create_set_layout: PnVkbFn,
    pub drop_set_layout: PnVkbFn,
    pub drop_pipeline_layout: PnVkbFn,
    pub create_sampler: PnVkbFn,
    pub update_sets: PnVkbFn,
    pub push_sets: PnVkbFn,
    pub bind_sets: PnVkbFn,
}

macro_rules! functions {
    ($($(#[$doc:meta])* $field:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        impl PnVkbExecFns {
            #[cfg(test)]
            pub const NONE: Self = Self { $($field: None,)* };
        }

        /// [`PnVkbExecFns`] with their types.
        #[derive(Clone, Copy)]
        pub(super) struct Fns {
            $(pub $field: Option<unsafe extern "C" fn($($arg),*) $(-> $ret)?>,)*
        }

        impl Fns {
            /// # Safety
            ///
            /// Each is the Vulkan function it is named after.
            unsafe fn load(f: &PnVkbExecFns) -> Self {
                Self {
                    // SAFETY: as documented; `Option` of a function pointer keeps its layout.
                    $($field: unsafe { std::mem::transmute::<PnVkbFn, Option<unsafe extern "C" fn($($arg),*) $(-> $ret)?>>(f.$field) },)*
                }
            }
        }
    };
}

functions! {
    begin_query: fn(Handle, u64, u32, u32);
    end_query: fn(Handle, u64, u32);
    begin_rendering: fn(Handle, *const RenderingInfo);
    end_rendering: fn(Handle);
    clear_attachments: fn(Handle, u32, *const ClearAttachment, u32, *const ClearRect);
    clear_color_image: fn(Handle, u64, i32, *const PnVkbClearValue, u32, *const Range);
    clear_depth_image: fn(Handle, u64, i32, *const PnVkbClearValue, u32, *const Range);
    bind_pipeline: fn(Handle, i32, u64);
    push_constants: fn(Handle, u64, u32, u32, u32, *const c_void);
    set_viewport: fn(Handle, u32, u32, *const [f32; 6]);
    set_scissor: fn(Handle, u32, u32, *const PnVkbRect);
    set_stencil_write_mask: fn(Handle, u32, u32);
    set_stencil_reference: fn(Handle, u32, u32);
    draw: fn(Handle, u32, u32, u32, u32);
    create_pipeline_layout: fn(Handle, *const PipelineLayoutInfo, *const c_void, *mut u64) -> i32;
    create_shader: fn(Handle, *const ShaderInfo, *const c_void, *mut u64) -> i32;
    create_pipelines: fn(Handle, u64, u32, *const Graphics, *const c_void, *mut u64) -> i32;
    copy_buffer: fn(Handle, u64, u64, u32, *const BufferCopy);
    fill_buffer: fn(Handle, u64, u64, u64, u32);
    copy_buffer_to_image: fn(Handle, u64, u64, i32, u32, *const BufferImageCopy);
    copy_image_to_buffer: fn(Handle, u64, i32, u64, u32, *const BufferImageCopy);
    copy_image: fn(Handle, u64, i32, u64, i32, u32, *const ImageCopy);
    blit_image: fn(Handle, u64, i32, u64, i32, u32, *const ImageBlit, i32);
    /// `VkImageResolve` is laid out as a copy.
    resolve_image: fn(Handle, u64, i32, u64, i32, u32, *const ImageCopy);
    create_set_layout: fn(Handle, *const SetLayoutInfo, *const c_void, *mut u64) -> i32;
    drop_set_layout: fn(Handle, u64, *const c_void);
    drop_pipeline_layout: fn(Handle, u64, *const c_void);
    create_sampler: fn(Handle, *const SamplerInfo, *const c_void, *mut u64) -> i32;
    update_sets: fn(Handle, u32, *const WriteSet, u32, *const c_void);
    push_sets: fn(Handle, i32, u64, u32, u32, *const WriteSet);
    bind_sets: fn(Handle, i32, u64, u32, u32, *const u64, u32, *const u32);
}

macro_rules! own_functions {
    ($($(#[$doc:meta])* $field:ident: $name:literal = fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// The functions of the queries, which the replay's table has not; a missing one says so where it is needed.
        #[derive(Clone, Copy)]
        pub(super) struct Own {
            $($(#[$doc])* pub $field: Option<unsafe extern "C" fn($($arg),*) $(-> $ret)?>,)*
        }

        impl Own {
            /// # Safety
            ///
            /// `d` holds the device and its own `vkGetDeviceProcAddr`.
            unsafe fn load(d: &PnVkbExecDevice) -> Self {
                type Get = unsafe extern "C" fn(Handle, *const c_char) -> PnVkbFn;
                // SAFETY: as documented; `Option` of a function pointer keeps its layout.
                let get: Option<Get> = unsafe { std::mem::transmute(d.proc_addr) };
                Self {
                    $($field: get.and_then(|get| {
                        // SAFETY: as documented; the function has the type Vulkan gives this name.
                        unsafe { std::mem::transmute(get(d.device, $name.as_ptr())) }
                    }),)*
                }
            }
        }
    };
}

own_functions! {
    create_pool: c"vkCreateQueryPool" = fn(Handle, *const QueryPoolInfo, *const c_void, *mut u64) -> i32;
    /// Reset by the host.
    reset: c"vkResetQueryPool" = fn(Handle, u64, u32, u32);
    results: c"vkGetQueryPoolResults" = fn(Handle, u64, u32, u32, usize, *mut u64, u64, u32) -> i32;
    cmd_reset: c"vkCmdResetQueryPool" = fn(Handle, u64, u32, u32);
    cmd_time: c"vkCmdWriteTimestamp" = fn(Handle, u32, u64, u32);
}

/// A device and its functions.
pub(super) struct Device {
    pub d: PnVkbExecDevice,
    pub fns: Fns,
    pub own: Own,
}

// SAFETY: a device and its functions may be used from any thread; what Vulkan wants serialized, the callers serialize.
unsafe impl Send for Device {}
// SAFETY: as above; nothing in it changes.
unsafe impl Sync for Device {}

impl Device {
    /// # Safety
    ///
    /// The functions are the Vulkan ones they are named after.
    pub unsafe fn new(d: &PnVkbExecDevice) -> Self {
        // SAFETY: as documented.
        unsafe {
            Self {
                d: *d,
                fns: Fns::load(&d.fns),
                own: Own::load(d),
            }
        }
    }

    /// A pool of `count` queries, or the `VkResult`.
    pub fn pool(&self, kind: i32, count: u32) -> Result<u64, i32> {
        let create = self.own.create_pool.ok_or(FEATURE_NOT_PRESENT)?;
        let i = QueryPoolInfo {
            kind,
            count,
            ..Default::default()
        };
        // SAFETY: the device's own function and a complete description.
        made(|out| unsafe { create(self.d.device, &i, null(), out) })
    }

    /// `N` words a query from `first` on into `out`, without waiting: the `VkResult`.
    pub fn results<const N: usize>(
        &self,
        pool: u64,
        first: u32,
        out: &mut [[u64; N]],
        flags: u32,
    ) -> i32 {
        let Some(get) = self.own.results else {
            return FEATURE_NOT_PRESENT;
        };
        let stride = size_of::<[u64; N]>();
        // SAFETY: `out` has room for as many queries as are asked for.
        unsafe {
            get(
                self.d.device,
                pool,
                first,
                out.len() as u32,
                size_of_val(out),
                out.as_mut_ptr().cast(),
                stride as u64,
                RESULT_64 | flags,
            )
        }
    }

    pub fn reset(&self, pool: u64, first: u32, count: u32) {
        if let Some(reset) = self.own.reset {
            // SAFETY: queries of the pool that no command buffer in flight uses.
            unsafe { reset(self.d.device, pool, first, count) }
        }
    }

    /// A pipeline layout without sets, with push constants of `bytes` for `stages`.
    pub fn layout(&self, stages: u32, bytes: u32) -> Result<u64, i32> {
        self.layout_with(&[], stages, bytes)
    }

    /// [`Self::layout`] with sets.
    pub fn layout_with(&self, sets: &[u64], stages: u32, bytes: u32) -> Result<u64, i32> {
        let create = self.fns.create_pipeline_layout.ok_or(FEATURE_NOT_PRESENT)?;
        let push = [stages, 0, bytes];
        let i = PipelineLayoutInfo {
            sets: sets.len() as u32,
            set_layouts: sets.as_ptr(),
            ranges: 1,
            push: &push,
            ..Default::default()
        };
        // SAFETY: as `pool`.
        made(|out| unsafe { create(self.d.device, &i, null(), out) })
    }

    pub fn set_layout(&self, i: &SetLayoutInfo) -> Result<u64, i32> {
        let create = self.fns.create_set_layout.ok_or(FEATURE_NOT_PRESENT)?;
        // SAFETY: as `pool`.
        made(|out| unsafe { create(self.d.device, i, null(), out) })
    }

    /// Destroys a pipeline layout and a set layout nothing uses, 0 = there is none.
    pub fn drop_layouts(&self, layout: u64, set_layout: u64) {
        let f = &self.fns;
        // SAFETY: objects of the device that nothing uses.
        unsafe {
            if layout != 0 {
                call!(f.drop_pipeline_layout(self.d.device, layout, null()));
            }
            if set_layout != 0 {
                call!(f.drop_set_layout(self.d.device, set_layout, null()));
            }
        }
    }

    pub fn sampler(&self, i: &SamplerInfo) -> Result<u64, i32> {
        let create = self.fns.create_sampler.ok_or(FEATURE_NOT_PRESENT)?;
        // SAFETY: as `pool`.
        made(|out| unsafe { create(self.d.device, i, null(), out) })
    }

    pub fn shader(&self, code: &super::PnVkbSpirv) -> Result<u64, i32> {
        let create = self.fns.create_shader.ok_or(FEATURE_NOT_PRESENT)?;
        let i = ShaderInfo {
            bytes: code.bytes,
            words: code.words,
            ..Default::default()
        };
        // SAFETY: as `pool`.
        made(|out| unsafe { create(self.d.device, &i, null(), out) })
    }

    pub fn pipeline(&self, i: &Graphics) -> Result<u64, i32> {
        let create = self.fns.create_pipelines.ok_or(FEATURE_NOT_PRESENT)?;
        // SAFETY: as `pool`.
        made(|out| unsafe { create(self.d.device, 0, 1, i, null(), out) })
    }
}

/// What `make` writes when its `VkResult` is success.
pub(super) fn made(make: impl FnOnce(&mut u64) -> i32) -> Result<u64, i32> {
    let mut object = 0;
    match make(&mut object) {
        0 => Ok(object),
        r => Err(r),
    }
}
