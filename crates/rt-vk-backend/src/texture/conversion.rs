// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Images a copy between two textures goes through, to be converted between their formats: used for transfers only, and
//! kept for the process.

use super::vk::*;
use super::{Tex, tex};

fn make(t: &Tex, info: &ImageInfo, image: &mut u64, memory: &mut u64) -> Result<u64, i32> {
    *image = Vk::make(t.device(), t.vk.create_image, info)?;
    let mut need = MemoryRequirements::default();
    // SAFETY: an image of this device.
    unsafe { (t.vk.image_requirements)(t.device(), *image, &mut need) };
    // SAFETY: a plain query.
    let memory_type = unsafe { (t.host.memory_type)(need.types, MEMORY_DEVICE_LOCAL, 0) };
    if memory_type == !0 {
        return Err(OUT_OF_DEVICE_MEMORY);
    }
    let info = AllocateInfo {
        size: need.size,
        memory_type,
        ..Default::default()
    };
    *memory = Vk::make(t.device(), t.vk.allocate_memory, &info)?;
    // SAFETY: both made just now, for each other.
    match unsafe { (t.vk.bind_image_memory)(t.device(), *image, *memory, 0) } {
        0 => Ok(need.size),
        r => Err(r),
    }
}

/// A colour image of one level and layer, with memory of its own: the image and its bytes. `refused` gets the `VkResult`
/// when it cannot be made.
pub(crate) fn conversion_image(
    format: i32,
    (width, height): (u32, u32),
    refused: impl FnOnce(i32),
) -> Option<(u64, u64)> {
    let t = tex()?;
    let info = ImageInfo {
        image_type: 1,
        format,
        extent: [width, height, 1],
        levels: 1,
        layers: 1,
        samples: 1,
        usage: USAGE_TRANSFER_SRC | USAGE_TRANSFER_DST,
        ..Default::default()
    };
    let (mut image, mut memory) = (0, 0);
    match make(t, &info, &mut image, &mut memory) {
        Ok(bytes) => Some((image, bytes)),
        Err(r) => {
            refused(r);
            for (object, destroy) in [(image, t.vk.destroy_image), (memory, t.vk.free_memory)] {
                if object != 0 {
                    // SAFETY: made just now, in use by nothing.
                    unsafe { destroy(t.device(), object, std::ptr::null()) }
                }
            }
            None
        }
    }
}
