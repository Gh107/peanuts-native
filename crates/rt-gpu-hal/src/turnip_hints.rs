// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/gfx/vk_android/vka_driver.c.
//! The environment variable Turnip needs on an Adreno 740 (`DM_VK_TU_UBWC_HINT`, on by default), selected by rt-vk-backend's
//! `pn_vkb_ubwc_hint`.
//!
//! The texture unit's UBWC flag hint is one register for every driver on that GPU, so Turnip has to set it as the system's driver
//! does: Qualcomm's v6xx leave it off, v7xx set it. A mismatch can corrupt compressed buffers when Android composites on the GPU.

use core::ffi::CStr;

/// What Mesa's Adreno drivers read their device's features from.
pub const FEATURES: &CStr = c"FD_DEV_FEATURES";

/// Whether a driver library is Turnip, Mesa's Adreno driver, by its file name.
pub fn is_turnip(library: &[u8]) -> bool {
    library.starts_with(b"vulkan.ad0") || library == b"libvulkan_freedreno.so"
}

/// Whether the GPU, by the kernel's `gpu_model`, is the one that needs the hint.
pub fn needs_ubwc_hint(gpu_model: &[u8]) -> bool {
    gpu_model.starts_with(b"Adreno740")
}

/// [`FEATURES`] for a system driver of this version (863 for 512.863).
pub fn ubwc_hint(system_version: i32) -> &'static CStr {
    if system_version >= 700 {
        c"enable_tp_ubwc_flag_hint=1"
    } else {
        c"enable_tp_ubwc_flag_hint=0"
    }
}

/// The version in a piece of Qualcomm's `libGLESv2_adreno.so`: the number of the first `V@0863` in it that is not 0.
pub fn system_version(piece: &[u8]) -> Option<i32> {
    piece.windows(7).enumerate().find_map(|(at, w)| {
        if !w.starts_with(b"V@") || !w[2].is_ascii_digit() || !w[5].is_ascii_digit() {
            return None;
        }
        let number = piece[at + 2..].iter().take_while(|c| c.is_ascii_digit());
        let version = number.fold(0i32, |v, c| {
            v.saturating_mul(10).saturating_add(i32::from(c - b'0'))
        });
        (version != 0).then_some(version)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hint_follows_the_system_drivers_version() {
        let set = |v| ubwc_hint(v).to_str().unwrap().ends_with("=1");
        assert_eq!([615, 699, 700, 863].map(set), [false, false, true, true]);
    }

    #[test]
    fn the_version_is_the_first_number_after_v_at() {
        assert_eq!(system_version(b"..V@0863.21 V@0615.1"), Some(863));
        assert_eq!(system_version(b"V@0000.1 V@0676.."), Some(676));
        assert_eq!(system_version(b"V@0676."), Some(676));
        for none in [
            &b""[..],
            b"V@",
            b"V@0676",
            b"V@ab12..",
            b"V@12ab..",
            b"v@0676.",
            b"V@0000..",
        ] {
            assert_eq!(system_version(none), None);
        }
    }

    #[test]
    fn turnip_and_the_gpu_are_told_by_their_names() {
        assert!(
            is_turnip(b"vulkan.ad07xx.so")
                && is_turnip(b"libvulkan_freedreno.so")
                && !is_turnip(b"vulkan.adreno.so")
                && !is_turnip(b"libvulkan_freedreno_other.so")
        );
        assert!(
            needs_ubwc_hint(b"Adreno740v2\n")
                && !needs_ubwc_hint(b"Adreno750\n")
                && !needs_ubwc_hint(b"")
        );
    }
}
