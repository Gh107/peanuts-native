// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How a vertex shader selects the layer or the viewport it draws into (`gl_Layer`, `gl_ViewportIndex`) on this device.
//!
//! The library's modules ask for it as `VK_EXT_shader_viewport_index_layer` has it. Arm's drivers do not have that
//! extension: the newer ones (Mali-G610, G615, G7xx, G925) say they have Vulkan 1.2's features instead, which a module asks
//! for in another way, and the older ones (Mali-G57, G68, G77, G78) neither. The features do not hold on a Mali-G720, so on
//! Arm's drivers a geometry shader does it. A module that asks for what the device lacks is accepted without a word, and
//! every layer is drawn into the first one: Pokémon Violet and Legends: Z-A fill the 32 planes of their colour table this
//! way, and all that had some blue in it was black.

use crate::hal::{VK_DRIVER_ID_ARM_PROPRIETARY, VK_DRIVER_ID_QUALCOMM_PROPRIETARY};
use core::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// `VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES` and `_FEATURES_2`.
const VULKAN_1_2_FEATURES: i32 = 51;
const FEATURES_2: i32 = 1_000_059_000;
const EXTENSION_BIT: u32 = 1;
/// Which bit a feature is: its structure, and where it is among the `VkBool32`s there.
const FEATURES: [(i32, usize, u32); 6] = [
    (VULKAN_1_2_FEATURES, 45, 2), // shaderOutputLayer
    (VULKAN_1_2_FEATURES, 44, 4), // shaderOutputViewportIndex
    (FEATURES_2, 18, 8),          // multiViewport
    (FEATURES_2, 27, 16),         // shaderTessellationAndGeometryPointSize
    (FEATURES_2, 37, 32),         // shaderClipDistance
    (FEATURES_2, 38, 64),         // shaderCullDistance
];
const EXTENSION: &[u8] = b"VK_EXT_shader_viewport_index_layer";

/// What the device was made with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VertexLayer {
    /// `VK_EXT_shader_viewport_index_layer`, which covers both, or a driver measured to do what it says without it.
    pub extension: bool,
    /// Vulkan 1.2's `shaderOutputLayer` and `shaderOutputViewportIndex`.
    pub layer: bool,
    pub viewport: bool,
    /// What a geometry shader may write besides the layer: the viewport's index, a point's size, the distances.
    pub viewports: bool,
    pub point_size: bool,
    pub clip: bool,
    pub cull: bool,
}

/// How a module gets there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerWay {
    /// As the library has it, with the extension.
    Built,
    /// With the capabilities of Vulkan 1.2.
    Core,
    /// A geometry shader takes it from the vertex shader and selects it.
    Geometry,
    /// Not at all: all is drawn into the first layer.
    Lost,
    /// The same on purpose, to see on a good device what a game looks like then.
    First,
}

impl VertexLayer {
    /// The way for a module that selects a `layer` or a `viewport`. `asked` (`DM_VK_VS_LAYER`): 0, 1 and 2 are the first
    /// three and 3 the last whatever the device says, to compare them; anything else is what it can do.
    pub fn way(self, layer: bool, viewport: bool, geometry: bool, asked: i32) -> LayerWay {
        match asked {
            0 => LayerWay::Built,
            1 => LayerWay::Core,
            2 => LayerWay::Geometry,
            3 => LayerWay::First,
            _ if self.extension => LayerWay::Built,
            _ if (self.layer || !layer) && (self.viewport || !viewport) => LayerWay::Core,
            _ if geometry => LayerWay::Geometry,
            _ => LayerWay::Lost,
        }
    }
}

/// The device's, as bits. Before there is one, modules are as they are.
static MADE: AtomicU32 = AtomicU32::new(EXTENSION_BIT);
/// Its bits that count.
static COUNTED: AtomicU32 = AtomicU32::new(u32::MAX);

/// The device counts as one that has none of it (`DM_VK_CAPS_OFF=shader_layer`).
pub(crate) fn without() {
    COUNTED.store(!7, Relaxed);
}

/// What the replay's device was made with, as far as it counts.
pub fn vertex_layer() -> VertexLayer {
    let bits = MADE.load(Relaxed) & COUNTED.load(Relaxed);
    VertexLayer {
        extension: bits & EXTENSION_BIT != 0,
        layer: bits & 2 != 0,
        viewport: bits & 4 != 0,
        viewports: bits & 8 != 0,
        point_size: bits & 16 != 0,
        clip: bits & 32 != 0,
        cull: bits & 64 != 0,
    }
}

/// Reads it off the `pNext` chain and the `extensions` a device is made with, and keeps it.
///
/// # Safety
/// `next` is a valid chain of Vulkan structures and `names` points to `extensions` strings.
pub(crate) unsafe fn note(
    mut next: *const c_void,
    names: *const *const c_char,
    extensions: u32,
    driver_id: i32,
) -> VertexLayer {
    // Qualcomm's driver has neither the extension nor the features, and draws every layer of the library's modules right
    // all the same (the conformance scenario tex.layers on an Adreno 740, driver E031.41.03.47)
    let mut bits = u32::from(driver_id == VK_DRIVER_ID_QUALCOMM_PROPRIETARY) * EXTENSION_BIT;
    // SAFETY: as the caller's; each structure begins with its type and the next one.
    unsafe {
        while !next.is_null() {
            let kind = next.cast::<i32>().read();
            let on = next.cast::<*const c_void>().add(2).cast::<u32>();
            for (_, at, bit) in FEATURES.iter().filter(|f| f.0 == kind) {
                bits |= u32::from(on.add(*at).read() != 0) * bit;
            }
            next = next.cast::<*const c_void>().add(1).read();
        }
        let has = |i| CStr::from_ptr(names.add(i).read()).to_bytes() == EXTENSION;
        bits |= u32::from((0..extensions as usize).any(has));
    }
    // Arm's driver has the features on a Mali-G720 (r49p1), and of 32 layers a vertex shader selects only the first 8 are
    // right (the conformance scenario tex.layers): the geometry shader, which is right on a Mali-G57
    if driver_id == VK_DRIVER_ID_ARM_PROPRIETARY {
        bits &= !(2 | 4);
    }
    MADE.store(bits, Relaxed);
    vertex_layer()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_device_gets_the_way_it_has() {
        let of = |extension, layer, viewport| VertexLayer {
            extension,
            layer,
            viewport,
            ..Default::default()
        };
        // Turnip has all of it, and keeps the modules as they are
        assert_eq!(
            of(true, true, true).way(true, true, true, -1),
            LayerWay::Built
        );
        // The features alone
        assert_eq!(
            of(false, true, true).way(true, false, true, -1),
            LayerWay::Core
        );
        assert_eq!(
            of(false, true, false).way(true, false, true, -1),
            LayerWay::Core
        );
        assert_eq!(
            of(false, true, false).way(true, true, true, -1),
            LayerWay::Geometry
        );
        // Mali-G57
        assert_eq!(
            of(false, false, false).way(true, false, true, -1),
            LayerWay::Geometry
        );
        assert_eq!(
            of(false, false, false).way(true, false, false, -1),
            LayerWay::Lost
        );
        for (asked, way) in [
            LayerWay::Built,
            LayerWay::Core,
            LayerWay::Geometry,
            LayerWay::First,
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                of(false, false, false).way(true, true, false, asked as i32),
                way
            );
        }
    }

    #[test]
    fn it_is_read_off_what_the_device_is_made_with() {
        #[repr(C)]
        struct Features {
            kind: i32,
            next: *const c_void,
            on: [u32; 55],
        }
        let mut second = Features {
            kind: VULKAN_1_2_FEATURES,
            next: core::ptr::null(),
            on: [0; 55],
        };
        second.on[45] = 1;
        let mut middle = Features {
            kind: FEATURES_2,
            next: (&raw const second).cast(),
            on: [0; 55],
        };
        (middle.on[18], middle.on[37]) = (1, 1);
        let first = Features {
            kind: 49,
            next: (&raw const middle).cast(),
            on: [1; 55],
        };
        let names = [
            c"VK_KHR_swapchain".as_ptr(),
            c"VK_EXT_shader_viewport_index_layer".as_ptr(),
        ];
        // SAFETY: a chain of three, and two names.
        unsafe {
            let next = (&raw const first).cast();
            let got = note(next, names.as_ptr(), 1, 20);
            assert_eq!(
                (got.extension, got.layer, got.viewport),
                (false, true, false)
            );
            let arm = note(next, names.as_ptr(), 1, VK_DRIVER_ID_ARM_PROPRIETARY);
            assert_eq!(
                arm,
                VertexLayer {
                    layer: false,
                    ..got
                }
            );
            assert_eq!(arm.way(true, false, true, -1), LayerWay::Geometry);
            assert_eq!(arm.way(true, false, true, 1), LayerWay::Core, "asked for");
            assert_eq!(
                (got.viewports, got.point_size, got.clip, got.cull),
                (true, false, true, false)
            );
            assert!(note(next, names.as_ptr(), 2, 9).extension);
            assert!(note(next, names.as_ptr(), 1, 8).extension, "Qualcomm");
            assert_eq!(
                note(core::ptr::null(), names.as_ptr(), 0, 9),
                VertexLayer::default()
            );
        }
    }
}
