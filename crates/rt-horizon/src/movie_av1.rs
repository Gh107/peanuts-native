// SPDX-License-Identifier: GPL-3.0-only
//! AV1 decoder selection and dav1d frame-parallel settings from hle_movie_av1.c.
//! The host probes the codec and owns all decoder and picture lifetimes.

use std::ffi::{CStr, c_char, c_long};

#[repr(C)]
pub struct PnAv1Policy {
    pub hardware: bool,
    pub parallel: bool,
}

/// Hardware availability is negative before the first probe. Only zero rules out a probe.
///
/// # Safety
/// `setting` is null or a valid C string for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_av1_policy(setting: *const c_char, available: i32) -> PnAv1Policy {
    let value = if setting.is_null() {
        &[][..]
    } else {
        // SAFETY: the host supplies DM_AV1_DAV1D as a C string.
        unsafe { CStr::from_ptr(setting) }.to_bytes()
    };
    PnAv1Policy {
        hardware: available != 0 && (value.is_empty() || value.starts_with(b"0")),
        parallel: value == b"fp",
    }
}

/// Software MediaCodec implementations for which the host uses dav1d instead.
///
/// # Safety
/// `name` is the terminated codec name copied by the host.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_av1_software(name: *const c_char) -> bool {
    // SAFETY: mc_open terminates the name with snprintf.
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    name.starts_with(b"c2.android.")
        || name.starts_with(b"OMX.google.")
        || [b"dav1d".as_slice(), b"gav1", b".sw."]
            .iter()
            .any(|&tag| name.windows(tag.len()).any(|part| part == tag))
}

#[repr(C)]
pub struct PnAv1Workers {
    pub threads: i32,
    pub delay: i32,
}

/// Zero means no override. The default frame delay follows the resolved thread count.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_av1_workers(cores: c_long, threads: i32, delay: i32) -> PnAv1Workers {
    let threads = if threads == 0 {
        match cores {
            8.. => 8,
            6.. => 6,
            4.. => 4,
            _ => 2,
        }
    } else {
        threads.clamp(1, 16)
    };
    let delay = if delay == 0 {
        match threads {
            8.. => 5,
            4.. => 3,
            _ => 1,
        }
    } else {
        delay.clamp(1, 8)
    };
    PnAv1Workers { threads, delay }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_probe_and_dav1d_overrides() {
        for available in [-1, 0, 1] {
            for (value, hardware, parallel) in [
                (std::ptr::null(), true, false),
                (c"".as_ptr(), true, false),
                (c"0".as_ptr(), true, false),
                (c"0x".as_ptr(), true, false),
                (c"1".as_ptr(), false, false),
                (c"fp".as_ptr(), false, true),
                (c"fp2".as_ptr(), false, false),
            ] {
                // SAFETY: null or a static C string.
                let p = unsafe { pn_hz_av1_policy(value, available) };
                assert_eq!(
                    (p.hardware, p.parallel),
                    (hardware && available != 0, parallel)
                );
            }
        }
    }

    #[test]
    fn software_names_preserve_prefix_and_substring_rules() {
        for (name, soft) in [
            (c"c2.android.av1.decoder", true),
            (c"OMX.google.av1", true),
            (c"vendor.dav1d", true),
            (c"vendor.gav1.decoder", true),
            (c"vendor.sw.av1", true),
            (c"c2.qti.av1.decoder", false),
            (c"vendor.c2.android.av1", false),
        ] {
            // SAFETY: static C strings.
            assert_eq!(unsafe { pn_hz_av1_software(name.as_ptr()) }, soft);
        }
    }

    #[test]
    fn workers_follow_cpu_count_and_overrides() {
        for (cores, threads, delay, expected) in [
            (-1, 0, 0, (2, 1)),
            (4, 0, 0, (4, 3)),
            (7, 0, 0, (6, 3)),
            (8, 0, 0, (8, 5)),
            (8, 3, 0, (3, 1)),
            (2, 20, 10, (16, 8)),
            (8, 1, 1, (1, 1)),
        ] {
            let plan = pn_hz_av1_workers(cores, threads, delay);
            assert_eq!((plan.threads, plan.delay), expected);
        }
    }
}
