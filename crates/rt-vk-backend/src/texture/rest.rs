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

/// The views made; 0 = it could not be, until [`try_again`].
static VIEWS: Mutex<BTreeMap<Rest, u64>> = Mutex::new(BTreeMap::new());

/// What could not be made may be by the next submission.
pub(super) fn try_again() {
    lock(&VIEWS).retain(|_, view| *view != 0);
}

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
        let view = self.make_rest(rest, cmd).unwrap_or_else(|why| {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.red(&SAID, 4, || {
                format!("texture pool: no image of zeros for {rest:?}: {why}; its slots name views that are gone until there is one")
            });
            0
        });
        views.insert(rest, view);
        view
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
        let mut memory = None;
        let range = Range {
            aspect: ASPECT_COLOR,
            ..Range::WHOLE
        };
        let view = self.bind_rest(image).and_then(|bound| {
            memory = Some(bound);
            let view = ImageViewInfo {
                image,
                view_type: rest.view,
                format,
                range,
                ..Default::default()
            };
            Vk::make(device, self.vk.create_image_view, &view)
        });
        let view = view.inspect_err(|_| {
            // SAFETY: nothing uses the image, and then its memory.
            unsafe {
                (self.vk.destroy_image)(device, image, null());
                if let Some(memory) = &mut memory {
                    (self.host.lifetime.free_memory)(memory);
                }
            }
        })?;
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
        Ok(view)
    }

    /// Memory for `image`.
    fn bind_rest(&self, image: u64) -> Result<PnTexMemory, i32> {
        let mut needs = MemoryRequirements::default();
        // SAFETY: an image just made, with room for the answers.
        unsafe {
            (self.vk.image_requirements)(self.device(), image, &mut needs);
            let kind = (self.host.memory_type)(needs.types, MEMORY_DEVICE_LOCAL, 0);
            if kind == u32::MAX {
                return Err(OUT_OF_DEVICE_MEMORY);
            }
            let mut memory: PnTexMemory = std::mem::zeroed();
            let needs = from_ref(&needs).cast();
            match (self.host.images.bind_own)(image, kind, needs, &mut memory) {
                0 => Ok(memory),
                r => Err(r),
            }
        }
    }
}
