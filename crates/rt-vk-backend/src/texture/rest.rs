// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the slots of the pool's tables hold whose image is gone: zeros in the shape the shader expects, in images of one
//! texel that are made when a slot needs one and stay. Not a null descriptor, although most drivers take one: Qualcomm's
//! reads through a null image view in `vkUpdateDescriptorSets` and crashes (issue #249).
//!
//! A shader may write into those of storage images. What it writes is seen in other such slots, never in a sampled one.

use super::vk::*;
use super::{Tex, lock};
use rt_texture::image::PnTexMemory;
use rt_texture::pool::Rest;
use std::collections::BTreeMap;
use std::ptr::{from_ref, null};
use std::sync::Mutex;
use std::sync::atomic::AtomicI32;

/// `VK_FORMAT_R8G8B8A8_UNORM`, `_UINT` and `_SINT`, by a [`Rest::class`].
const FORMATS: [i32; 3] = [37, 41, 42];

/// The views made.
static VIEWS: Mutex<BTreeMap<Rest, u64>> = Mutex::new(BTreeMap::new());

impl Tex {
    /// The view for a slot at rest, made and cleared in `cmd` at the first time. 0: there is no memory for it.
    pub(super) fn rest_view(&self, rest: Rest, cmd: Handle) -> u64 {
        let mut views = lock(&VIEWS);
        if let Some(&view) = views.get(&rest) {
            return view;
        }
        if cmd.is_null() {
            return 0;
        }
        match self.make_rest(rest, cmd) {
            Ok(view) => *views.entry(rest).or_insert(view),
            Err(why) => {
                static SAID: AtomicI32 = AtomicI32::new(0);
                self.red(&SAID, 4, || {
                    format!("texture pool: no image of zeros for {rest:?}: {why}")
                });
                0
            }
        }
    }

    fn make_rest(&self, rest: Rest, cmd: Handle) -> Result<u64, i32> {
        let volume = rest.view == VIEW_3D;
        let format = FORMATS[usize::from(rest.class)];
        let mut info = ImageInfo {
            flags: if rest.layers() == 6 { CREATE_CUBES } else { 0 },
            image_type: if volume { IMAGE_3D } else { IMAGE_2D },
            format,
            extent: [1; 3],
            levels: 1,
            layers: rest.layers(),
            samples: 1,
            usage: USAGE_TRANSFER_DST
                | if rest.storage {
                    USAGE_STORAGE
                } else {
                    USAGE_SAMPLED
                },
            ..Default::default()
        };
        if rest.multisampled {
            let mut can = ImageFormatProperties::default();
            // SAFETY: a plain query, with room for the answer.
            let r = unsafe {
                (self.vk.image_format_properties)(
                    self.dev.physical,
                    format,
                    info.image_type,
                    info.tiling,
                    info.usage,
                    0,
                    &mut can,
                )
            };
            // four samples, else two, else one: a view of a single-sampled image, which such a shader reads as zeros too
            let counts = if r == 0 { can.samples } else { 0 };
            info.samples = [4, 2].into_iter().find(|n| counts & n != 0).unwrap_or(1);
        }
        let device = self.device();
        let image = Vk::make(device, self.vk.create_image, &info)?;
        self.bind_rest(image).inspect_err(|_| {
            // SAFETY: nothing uses it yet.
            unsafe { (self.vk.destroy_image)(device, image, null()) }
        })?;
        let range = Range {
            aspect: ASPECT_COLOR,
            ..Range::WHOLE
        };
        let general = ImageBarrier {
            range,
            ..ImageBarrier::layout(
                image,
                LAYOUT_UNDEFINED,
                LAYOUT_GENERAL,
                ACCESS_TRANSFER_WRITE,
            )
        };
        let (at, general) = (STAGE_TRANSFER, from_ref(&general).cast());
        // SAFETY: the command buffer being recorded, outside a pass, and an image nothing uses yet.
        unsafe {
            (self.vk.cmd_pipeline_barrier)(
                cmd,
                STAGE_TOP_OF_PIPE,
                at,
                0,
                0,
                null(),
                0,
                null(),
                1,
                general,
            );
            (self.vk.cmd_clear_color_image)(cmd, image, LAYOUT_GENERAL, &[0; 4], 1, &range);
        }
        self.barrier(cmd, at, STAGE_ALL, ACCESS_TRANSFER_WRITE, ACCESS_MEMORY);
        let view = ImageViewInfo {
            image,
            view_type: rest.view,
            format,
            range,
            ..Default::default()
        };
        // without a view the image stays unused: the clear just recorded names it
        Vk::make(device, self.vk.create_image_view, &view)
    }

    /// Memory for `image`, for good.
    fn bind_rest(&self, image: u64) -> Result<(), i32> {
        let mut needs = MemoryRequirements::default();
        // SAFETY: an image just made, with room for the answers; the memory is never given back.
        let bound = unsafe {
            (self.vk.image_requirements)(self.device(), image, &mut needs);
            let kind = (self.host.memory_type)(needs.types, MEMORY_DEVICE_LOCAL, 0);
            if kind == u32::MAX {
                return Err(OUT_OF_DEVICE_MEMORY);
            }
            let mut memory: PnTexMemory = std::mem::zeroed();
            (self.host.images.bind_own)(image, kind, from_ref(&needs).cast(), &mut memory)
        };
        if bound == 0 { Ok(()) } else { Err(bound) }
    }
}
