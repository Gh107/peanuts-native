// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the device can do with a format, and what an NVN format is on it: each asked once, answered without a lock from
//! then on (the draws ask for every target and texture view).

use super::vk::FormatProperties;
use super::{Tex, lock, tex};
use crate::diag::cfmt::Hex;
use rt_texture::bcn::is_bcn_nvn_format;
use rt_texture::format::{self, PnFormatPlan};
use std::ffi::c_int;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// `VkFormatFeatureFlags` of a format: of optimally tiled images, and of texel buffers.
#[derive(Clone, Copy)]
struct Features {
    image: u32,
    buffer: u32,
}

impl Tex {
    fn ask(&self, format: i32) -> Features {
        let mut p = FormatProperties::default();
        // SAFETY: a query of this device.
        unsafe { (self.vk.format_properties)(self.dev.physical, format, &mut p) };
        Features {
            image: p.optimal,
            buffer: p.buffer,
        }
    }

    fn features(&self, format: i32) -> Features {
        /// The formats of Vulkan 1.0; the numbers of later ones lie far apart.
        static CORE: [OnceLock<Features>; 256] = [const { OnceLock::new() }; 256];
        static LATER: Mutex<Vec<(i32, Features)>> = Mutex::new(Vec::new());
        if let Some(kept) = usize::try_from(format).ok().and_then(|f| CORE.get(f)) {
            return *kept.get_or_init(|| self.ask(format));
        }
        let mut later = lock(&LATER);
        if let Some((_, f)) = later.iter().find(|(f, _)| *f == format) {
            return *f;
        }
        let f = self.ask(format);
        later.push((format, f));
        f
    }

    pub(super) fn image_features(&self, format: i32) -> u32 {
        self.features(format).image
    }

    pub(super) fn buffer_features(&self, format: i32) -> u32 {
        self.features(format).buffer
    }

    fn plan(&self, nvn: i32, bcn_fallback: bool) -> Option<PnFormatPlan> {
        // one bit per format: a format without one is said once
        static SAID: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
        match format::plan(nvn, bcn_fallback, |f| self.image_features(f)) {
            Ok(p) => Some(p),
            Err(tried) => {
                let (word, bit) = ((nvn as usize & 255) >> 6, 1 << (nvn & 63));
                if SAID[word].fetch_or(bit, Relaxed) & bit == 0 {
                    self.red(&AtomicI32::new(0), 1, || {
                        format!(
                            "NVN format {} has no Vulkan format on this device (VkFormat {tried})",
                            Hex(u64::from(nvn as u32))
                        )
                    });
                }
                None
            }
        }
    }

    /// What `NVNformat` `nvn` is on this device.
    pub(super) fn format(&self, nvn: i32) -> Option<PnFormatPlan> {
        type Kept = OnceLock<Option<PnFormatPlan>>;
        static PLAIN: [Kept; 512] = [const { OnceLock::new() }; 512];
        /// BCn, blocks as they are and decoded: the answer follows the device's quirks, which can come after the first use.
        static BCN: [[Kept; 16]; 2] = [const { [const { OnceLock::new() }; 16] }; 2];
        let (kept, fallback) = if is_bcn_nvn_format(nvn) {
            // SAFETY: a plain query.
            let fallback = unsafe { (self.host.bcn_fallback)(nvn) } != 0;
            (
                BCN[usize::from(fallback)].get((nvn & 15) as usize),
                fallback,
            )
        } else {
            (usize::try_from(nvn).ok().and_then(|n| PLAIN.get(n)), false)
        };
        match kept {
            Some(kept) => *kept.get_or_init(|| self.plan(nvn, fallback)),
            None => self.plan(nvn, fallback),
        }
    }
}

/// What `NVNformat` `nvn` is on this device into `out`; 0 = nothing (logged once per format). Any thread.
///
/// # Safety
///
/// `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_format(nvn: c_int, out: *mut PnFormatPlan) -> c_int {
    let Some(f) = tex().and_then(|t| t.format(nvn)) else {
        return 0;
    };
    // SAFETY: as documented.
    unsafe { *out = f };
    1
}

/// `VkFormatFeatureFlags` of optimally tiled images in `format`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tex_image_features(format: i32) -> u32 {
    tex().map_or(0, |t| t.image_features(format))
}

/// `VkFormatFeatureFlags` of texel buffers in `format`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tex_buffer_features(format: i32) -> u32 {
    tex().map_or(0, |t| t.buffer_features(format))
}
