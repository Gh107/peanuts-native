// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The Vulkan the present's steps use beside what frame generation and the pipelines have here already.

use super::PnVkbPresentHost;
use crate::framegen::vk::{self as base, Create, Destroy, Handle, PipelineLayoutInfo, structures};
use crate::pipeline::vk::Graphics;
use crate::texture::{PnVkbFn, PnVkbTexFns};
use std::ffi::{CStr, c_void};
use std::mem::transmute;

pub const LAYOUT_COLOR: i32 = 2;
pub const LAYOUT_SHADER_READ: i32 = 5;
pub const LAYOUT_PRESENT: i32 = 1_000_001_002;
pub const USAGE_COLOR: u32 = 0x10;
pub const BUFFER_TRANSFER_SRC: u32 = 1;
pub const DESCRIPTOR_TEXTURE: i32 = 1;
pub const STAGE_VERTEX: u32 = 1;
pub const STAGE_FRAGMENT: u32 = 0x10;
pub const NEAREST: i32 = 0;
pub const LINEAR: i32 = 1;
pub const LOAD: i32 = 0;
pub const CLEAR: i32 = 1;
pub const DONT_CARE: i32 = 2;
pub const INITIALIZATION_FAILED: i32 = -3;
pub const OUT_OF_DEVICE_MEMORY: i32 = -2;

structures! {
    Rendering = 1_000_044_000 {
        flags: u32, area: Rect, layers: u32, view_mask: u32, colors: u32, color: *const Attachment,
        depth: *const c_void, stencil: *const c_void,
    }
    Attachment = 1_000_044_001 {
        view: u64, layout: i32, resolve: u32, resolve_view: u64, resolve_layout: i32, load: i32, store: i32,
        clear: [f32; 4],
    }
}

/// `VkRect2D`
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Rect {
    pub at: [i32; 2],
    pub size: [u32; 2],
}

/// `VkViewport`: x, y, width, height, and the depth range.
pub type Viewport = [f32; 6];

/// `VkPushConstantRange`
#[repr(C)]
pub struct PushRange {
    pub stages: u32,
    pub offset: u32,
    pub size: u32,
}

/// `VkBufferImageCopy` into level 0 of a colour image.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Upload {
    pub from: u64,
    pub row: u32,
    pub rows: u32,
    pub aspect: u32,
    pub level: u32,
    pub layer: u32,
    pub layers: u32,
    pub at: [i32; 3],
    pub size: [u32; 3],
}

const _: () = {
    assert!(size_of::<Rendering>() == 72);
    assert!(size_of::<Attachment>() == 72);
    assert!(size_of::<Upload>() == 56);
};

type CreateGraphics =
    unsafe extern "C" fn(Handle, u64, u32, *const Graphics, *const c_void, *mut u64) -> i32;

macro_rules! driver {
    ($($name:ident = $text:literal: $type:ty,)*) => {
        #[derive(Clone, Copy)]
        pub struct Vk {
            /// The replay's own functions.
            pub base: base::Vk,
            pub create_graphics_pipelines: CreateGraphics,
            pub begin_rendering: unsafe extern "C" fn(Handle, *const Rendering),
            pub end_rendering: unsafe extern "C" fn(Handle),
            pub copy_buffer_to_image: unsafe extern "C" fn(Handle, u64, u64, i32, u32, *const Upload),
            pub blit_image: unsafe extern "C" fn(
                Handle, u64, i32, u64, i32, u32, *const super::pane::BlitRegion, i32,
            ),
            pub copy_image_to_buffer: unsafe extern "C" fn(
                Handle, u64, i32, u64, u32, *const super::pane::BufferCopyRegion,
            ),
            // the driver's
            $(pub $name: $type,)*
        }

        impl Vk {
            /// The name of what is missing.
            ///
            /// # Safety
            ///
            /// The functions of `host` and `table` are the Vulkan ones they are named after, of `device`.
            pub unsafe fn load(host: &PnVkbPresentHost, table: &PnVkbTexFns, device: Handle) -> Result<Self, &'static str> {
                let get = host.get_proc.ok_or("vkGetDeviceProcAddr")?;
                let driver = |name: &'static CStr| -> Result<unsafe extern "C" fn(), &'static str> {
                    // SAFETY: as documented, a name that ends in zero.
                    unsafe { get(device, name.as_ptr()) }.ok_or(name.to_str().unwrap_or(""))
                };
                let own = |f: PnVkbFn, name| f.ok_or(name);
                // SAFETY: as documented; each is transmuted to the type of the function it is named after.
                unsafe {
                    Ok(Self {
                        base: base::Vk::load(table, device, get).ok_or("function of the textures")?,
                        create_graphics_pipelines: transmute::<unsafe extern "C" fn(), CreateGraphics>(
                            own(host.create_graphics_pipelines, "vkCreateGraphicsPipelines")?),
                        begin_rendering: transmute::<unsafe extern "C" fn(), unsafe extern "C" fn(Handle, *const Rendering)>(
                            own(host.begin_rendering, "vkCmdBeginRendering")?),
                        end_rendering: transmute::<unsafe extern "C" fn(), unsafe extern "C" fn(Handle)>(
                            own(host.end_rendering, "vkCmdEndRendering")?),
                        copy_buffer_to_image: transmute::<
                            unsafe extern "C" fn(),
                            unsafe extern "C" fn(Handle, u64, u64, i32, u32, *const Upload),
                        >(own(table.cmd_copy_buffer_to_image, "vkCmdCopyBufferToImage")?),
                        blit_image: transmute::<
                            unsafe extern "C" fn(),
                            unsafe extern "C" fn(
                                Handle, u64, i32, u64, i32, u32, *const super::pane::BlitRegion, i32,
                            ),
                        >(own(table.cmd_blit_image, "vkCmdBlitImage")?),
                        copy_image_to_buffer: transmute::<
                            unsafe extern "C" fn(),
                            unsafe extern "C" fn(
                                Handle, u64, i32, u64, u32, *const super::pane::BufferCopyRegion,
                            ),
                        >(own(table.cmd_copy_image_to_buffer, "vkCmdCopyImageToBuffer")?),
                        $($name: transmute::<unsafe extern "C" fn(), $type>(driver($text)?),)*
                    })
                }
            }
        }
    };
}

driver! {
    destroy_shader = c"vkDestroyShaderModule": Destroy,
    create_pipeline_layout = c"vkCreatePipelineLayout": Create<PipelineLayoutInfo>,
    destroy_pipeline = c"vkDestroyPipeline": Destroy,
    bind_pipeline = c"vkCmdBindPipeline": unsafe extern "C" fn(Handle, i32, u64),
    bind_sets = c"vkCmdBindDescriptorSets": unsafe extern "C" fn(
        Handle, i32, u64, u32, u32, *const u64, u32, *const u32,
    ),
    push_constants = c"vkCmdPushConstants": unsafe extern "C" fn(Handle, u64, u32, u32, u32, *const c_void),
    set_viewport = c"vkCmdSetViewport": unsafe extern "C" fn(Handle, u32, u32, *const Viewport),
    set_scissor = c"vkCmdSetScissor": unsafe extern "C" fn(Handle, u32, u32, *const Rect),
    draw = c"vkCmdDraw": unsafe extern "C" fn(Handle, u32, u32, u32, u32),
}
