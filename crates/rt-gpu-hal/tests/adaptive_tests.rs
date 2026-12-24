// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Unit tests for ADPF session policy, failure formatting, thermal scale mapping, and thread ranking.

use std::ffi::{CStr, CString, c_char};
use rt_gpu_hal::{
    PnHalAdpfPolicy, PnHalThreadSample, pn_hal_adpf_format_fail, pn_hal_adpf_session_policy,
    pn_hal_pace_cpu, pn_hal_pace_gpu, pn_hal_thermal_scale, pn_hal_top3_busiest, set_power_watts,
    top3_busiest,
};

#[test]
fn adpf_session_policy_clamps_target_and_enforces_latch_and_leak_guard() {
    // target_ns <= 0 clamps to 60 Hz (16_666_667 ns).
    assert_eq!(
        pn_hal_adpf_session_policy(0, false, false, false, 0),
        PnHalAdpfPolicy {
            target_ns: 16_666_667,
            skip_update: false,
        }
    );
    assert_eq!(
        pn_hal_adpf_session_policy(0, false, true, true, -500),
        PnHalAdpfPolicy {
            target_ns: 16_666_667,
            skip_update: false,
        }
    );
    assert_eq!(
        pn_hal_adpf_session_policy(0, false, true, true, 33_333_333),
        PnHalAdpfPolicy {
            target_ns: 33_333_333,
            skip_update: false,
        }
    );

    // Retry latch: fail_count 1 still retries; fail_count >= 2 skips.
    assert!(!pn_hal_adpf_session_policy(1, false, true, true, 16_666_667).skip_update);
    assert!(pn_hal_adpf_session_policy(2, false, true, true, 16_666_667).skip_update);
    assert!(pn_hal_adpf_session_policy(5, false, true, true, 16_666_667).skip_update);

    // Leak guard: live session without closeSession and without setThreads must skip update.
    assert!(pn_hal_adpf_session_policy(0, true, false, false, 16_666_667).skip_update);
    assert!(!pn_hal_adpf_session_policy(0, true, true, false, 16_666_667).skip_update);
    assert!(!pn_hal_adpf_session_policy(0, true, false, true, 16_666_667).skip_update);
    assert!(!pn_hal_adpf_session_policy(0, true, true, true, 16_666_667).skip_update);
}

#[test]
fn adpf_format_fail_full_output_and_edge_cases() {
    let soc = CString::new("T820").unwrap();
    let err = CString::new("Invalid argument").unwrap();
    let tids = [101i32, 202, 303];
    let mut buf = [0u8; 320];

    let n = unsafe {
        pn_hal_adpf_format_fail(
            buf.as_mut_ptr().cast::<c_char>(),
            buf.len(),
            33,
            soc.as_ptr(),
            tids.as_ptr(),
            tids.len() as i32,
            16_666_667,
            22,
            err.as_ptr(),
            true,
            false,
            false,
            true,
        )
    };
    let s = unsafe { CStr::from_ptr(buf.as_ptr().cast::<c_char>()) }
        .to_str()
        .unwrap();
    assert_eq!(n, s.len());
    assert_eq!(
        s,
        "ADPF session of 3 threads not made (api=33 soc=T820 tids=[101,202,303] target_ms=16.67 errno=22 (Invalid argument) sym=threads:1/report2:0/create_cfg:0/close:1)"
    );

    // Null output / cap == 0 return 0 safely.
    assert_eq!(
        unsafe {
            pn_hal_adpf_format_fail(
                std::ptr::null_mut(),
                64,
                33,
                soc.as_ptr(),
                tids.as_ptr(),
                3,
                16_666_667,
                0,
                std::ptr::null(),
                false,
                false,
                false,
                false,
            )
        },
        0
    );
    let mut tiny = [0xAAu8; 4];
    assert_eq!(
        unsafe {
            pn_hal_adpf_format_fail(
                tiny.as_mut_ptr().cast::<c_char>(),
                0,
                33,
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
                0,
                std::ptr::null(),
                false,
                false,
                false,
                false,
            )
        },
        0
    );
    assert_eq!(tiny[0], 0xAA);

    // Null soc / err_str / tids with positive nt still produce valid NUL-terminated output.
    let mut null_buf = [0u8; 256];
    let n_null = unsafe {
        pn_hal_adpf_format_fail(
            null_buf.as_mut_ptr().cast::<c_char>(),
            null_buf.len(),
            34,
            std::ptr::null(),
            std::ptr::null(),
            2,
            0,
            0,
            std::ptr::null(),
            false,
            false,
            false,
            false,
        )
    };
    let s_null = unsafe { CStr::from_ptr(null_buf.as_ptr().cast::<c_char>()) }
        .to_str()
        .unwrap();
    assert_eq!(n_null, s_null.len());
    assert!(s_null.contains("soc=unknown"));
    assert!(s_null.contains("tids=[]"));
    assert!(s_null.contains("errno=0 (none)"));

    // cap == 1 writes only the NUL terminator.
    let mut one = [0x55u8; 2];
    let n_one = unsafe {
        pn_hal_adpf_format_fail(
            one.as_mut_ptr().cast::<c_char>(),
            1,
            33,
            soc.as_ptr(),
            tids.as_ptr(),
            3,
            16_666_667,
            22,
            err.as_ptr(),
            true,
            true,
            true,
            true,
        )
    };
    assert_eq!(n_one, 0);
    assert_eq!(one[0], 0);
    assert_eq!(one[1], 0x55);

    // Truncation leaves a valid NUL-terminated prefix and exact byte count.
    let mut short = [0x7Fu8; 20];
    let n_short = unsafe {
        pn_hal_adpf_format_fail(
            short.as_mut_ptr().cast::<c_char>(),
            short.len(),
            33,
            soc.as_ptr(),
            tids.as_ptr(),
            3,
            16_666_667,
            22,
            err.as_ptr(),
            true,
            true,
            true,
            true,
        )
    };
    assert_eq!(n_short, 19);
    assert_eq!(short[19], 0);
    let s_short = unsafe { CStr::from_ptr(short.as_ptr().cast::<c_char>()) }
        .to_str()
        .unwrap();
    assert_eq!(s_short, "ADPF session of 3 t");
}

#[test]
fn thermal_scale_matches_legacy_mapping() {
    let cases = [
        (-10, -1.0),
        (-1, -1.0),
        (0, 0.0),
        (1, 1.0),
        (2, 1.0),
        (3, 2.0),
        (4, 3.0),
        (5, 3.0),
        (6, 3.0),
    ];
    for (status, expected) in cases {
        assert_eq!(pn_hal_thermal_scale(status), expected, "status={status}");
    }
}

#[test]
fn top3_busiest_ranks_deltas_and_handles_new_threads() {
    let base = [
        PnHalThreadSample { tid: 1, ns: 100 },
        PnHalThreadSample { tid: 2, ns: 500 },
        PnHalThreadSample { tid: 3, ns: 10 },
    ];
    let now = [
        PnHalThreadSample { tid: 1, ns: 150 },  // +50
        PnHalThreadSample { tid: 2, ns: 500 },  // +0 (excluded)
        PnHalThreadSample { tid: 3, ns: 410 },  // +400
        PnHalThreadSample { tid: 4, ns: 250 },  // new thread: +250
        PnHalThreadSample { tid: 5, ns: 120 },  // new thread: +120
    ];
    let (top, n) = top3_busiest(&base, &now);
    assert_eq!(n, 3);
    assert_eq!(top[0], PnHalThreadSample { tid: 3, ns: 400 });
    assert_eq!(top[1], PnHalThreadSample { tid: 4, ns: 250 });
    assert_eq!(top[2], PnHalThreadSample { tid: 5, ns: 120 });

    let mut tids = [0i32; 3];
    let mut ds = [0u64; 3];
    let got = unsafe {
        pn_hal_top3_busiest(
            base.as_ptr(),
            base.len(),
            now.as_ptr(),
            now.len(),
            tids.as_mut_ptr(),
            ds.as_mut_ptr(),
        )
    };
    assert_eq!(got, 3);
    assert_eq!(tids, [3, 4, 5]);
    assert_eq!(ds, [400, 250, 120]);
    assert_eq!(
        unsafe {
            pn_hal_top3_busiest(
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                tids.as_mut_ptr(),
                ds.as_mut_ptr(),
            )
        },
        0
    );
}

#[test]
fn pace_cpu_and_gpu_are_null_and_cap_safe() {
    unsafe {
        pn_hal_pace_cpu(std::ptr::null_mut(), 32);
        pn_hal_pace_gpu(std::ptr::null_mut(), 32);
    }
    let mut cpu = [0xEEu8; 32];
    let mut gpu = [0xEEu8; 32];
    unsafe {
        pn_hal_pace_cpu(cpu.as_mut_ptr().cast::<c_char>(), cpu.len());
        pn_hal_pace_gpu(gpu.as_mut_ptr().cast::<c_char>(), gpu.len());
    }
    assert!(cpu.contains(&0));
    assert!(gpu.contains(&0));
    // the pace line ends with the battery's power, and not while it charges (NaN)
    let end = |watts: f32| {
        let mut b = [0u8; 48];
        set_power_watts(watts);
        // SAFETY: `b` is writable for its length.
        unsafe { pn_hal_pace_gpu(b.as_mut_ptr().cast::<c_char>(), b.len()) };
        CStr::from_bytes_until_nul(&b).unwrap().to_str().unwrap().to_string()
    };
    assert!(end(5.28).ends_with("; power 5.3 W"));
    assert!([f32::NAN, 0.0, -1.0].iter().all(|&w| !end(w).contains("power")));
}
