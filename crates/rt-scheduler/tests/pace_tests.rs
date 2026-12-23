// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Tests for pace-line interval math, percentiles, formatting, and `/proc` counter parsing.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use rt_scheduler::{
    PN_PACE_N, PnPace, PnPaceThr, pn_sched_pace_frame, pn_sched_pace_gpu_sample,
    pn_sched_pace_interval, pn_sched_pace_intervals, pn_sched_pace_pct, pn_sched_pace_reset,
    pn_sched_pace_schedstat, pn_sched_pace_status, pn_sched_pace_thr_delta, pn_sched_pace_us,
};

fn format_intervals(p: &PnPace, cap: usize) -> String {
    let mut buf = vec![0xAAu8; cap];
    unsafe {
        pn_sched_pace_intervals(p, buf.as_mut_ptr().cast::<c_char>(), cap);
    }
    let cstr = CStr::from_bytes_until_nul(&buf).expect("buffer must be NUL-terminated");
    cstr.to_str().expect("valid UTF-8").to_owned()
}

#[test]
fn interval_rounding_and_bounds() {
    assert_eq!(pn_sched_pace_interval(1.0 / 60.0), 1);
    assert_eq!(pn_sched_pace_interval(2.0 / 60.0), 2);
    assert_eq!(pn_sched_pace_interval(0.05), 3);
    assert_eq!(pn_sched_pace_interval(0.0172), 1);
    assert_eq!(pn_sched_pace_interval(0.0345), 2);
    assert_eq!(pn_sched_pace_interval(6.4 / 60.0), 6);
    assert_eq!(pn_sched_pace_interval(6.6 / 60.0), 0);
    assert_eq!(pn_sched_pace_interval(0.0), 0);
    assert_eq!(pn_sched_pace_interval(0.002), 0);
    assert_eq!(pn_sched_pace_interval(0.004), 0);
    assert_eq!(pn_sched_pace_interval(0.2), 0);
    assert_eq!(pn_sched_pace_interval(-0.05), 0);
    assert_eq!(pn_sched_pace_interval(f64::NAN), 0);
    assert_eq!(pn_sched_pace_interval(f64::INFINITY), 0);
    assert_eq!(pn_sched_pace_interval(f64::NEG_INFINITY), 0);
    assert_eq!(pn_sched_pace_interval(1e300), 0);
}

#[test]
fn us_clamp_and_rounding() {
    assert_eq!(pn_sched_pace_us(1e300), 1_000_000_000);
    assert_eq!(pn_sched_pace_us(f64::INFINITY), 1_000_000_000);
    assert_eq!(pn_sched_pace_us(1e6), 1_000_000_000);
    assert_eq!(pn_sched_pace_us(0.0004), 0);
    assert_eq!(pn_sched_pace_us(16.6666), 16_667);
    assert_eq!(pn_sched_pace_us(0.0), 0);
    assert_eq!(pn_sched_pace_us(-12.3), 0);
    assert_eq!(pn_sched_pace_us(f64::NAN), 0);
    assert_eq!(pn_sched_pace_us(f64::NEG_INFINITY), 0);
}

#[test]
fn frame_intervals_formatting_truncation_and_reset() {
    let mut p = PnPace::default();
    unsafe {
        pn_sched_pace_reset(&mut p, 1, 100, 10, 20, 30);
    }
    assert_eq!(format_intervals(&p, 96), "none");

    for _ in 0..60 {
        unsafe {
            pn_sched_pace_frame(&mut p, 2.0 / 60.0);
        }
    }
    for _ in 0..40 {
        unsafe {
            pn_sched_pace_frame(&mut p, 3.0 / 60.0);
        }
    }
    assert_eq!(format_intervals(&p, 96), "2 60 %, 3 40 %");

    unsafe {
        pn_sched_pace_frame(&mut p, 0.3);
    }
    assert!(format_intervals(&p, 96).contains("other 1 %"));

    let short = format_intervals(&p, 8);
    assert_eq!(short.len(), 7);
    assert_eq!(short, "2 59 %,");

    // 1-byte buffer only stores NUL terminator.
    assert_eq!(format_intervals(&p, 1), "");

    unsafe {
        pn_sched_pace_reset(&mut p, 2, 200, 0, 0, 0);
    }
    assert_eq!(format_intervals(&p, 96), "none");
    assert_eq!(p.ng, 0);
    assert_eq!(p.ns, 0);
    assert_eq!(p.t0, 2);
    assert_eq!(p.f0, 200);
}

#[test]
fn gpu_samples_percentiles_and_bound() {
    let mut p = PnPace::default();
    for i in (1..=100).rev() {
        let span = if i % 2 != 0 { 0.0 } else { 2.0 * i as f64 };
        unsafe {
            pn_sched_pace_gpu_sample(&mut p, i as f64, span);
        }
    }
    unsafe {
        pn_sched_pace_gpu_sample(&mut p, -1.0, -1.0);
        pn_sched_pace_gpu_sample(&mut p, f64::NAN, f64::NAN);
        pn_sched_pace_gpu_sample(&mut p, 0.0, 0.0);
    }
    assert_eq!(p.ng, 100);
    assert_eq!(p.ns, 50);

    unsafe {
        assert!((pn_sched_pace_pct(p.gpu_us.as_mut_ptr(), p.ng, 50) - 51.0).abs() < 1e-9);
        assert!((pn_sched_pace_pct(p.gpu_us.as_mut_ptr(), p.ng, 90) - 91.0).abs() < 1e-9);
        assert!((pn_sched_pace_pct(p.gpu_us.as_mut_ptr(), p.ng, 100) - 100.0).abs() < 1e-9);
        assert!((pn_sched_pace_pct(p.gpu_us.as_mut_ptr(), p.ng, 0) - 1.0).abs() < 1e-9);
        assert!((pn_sched_pace_pct(p.gpu_us.as_mut_ptr(), p.ng, -10) - 1.0).abs() < 1e-9);
        assert!((pn_sched_pace_pct(p.gpu_us.as_mut_ptr(), p.ng, 150) - 100.0).abs() < 1e-9);
        assert_eq!(pn_sched_pace_pct(p.gpu_us.as_mut_ptr(), 0, 50), -1.0);
        assert_eq!(pn_sched_pace_pct(p.gpu_us.as_mut_ptr(), -5, 50), -1.0);
    }

    for _ in 0..(PN_PACE_N + 50) {
        unsafe {
            pn_sched_pace_gpu_sample(&mut p, 10.0, 10.0);
        }
    }
    assert_eq!(p.ng, PN_PACE_N as i32);
    assert_eq!(p.ns, PN_PACE_N as i32);
}

#[test]
fn schedstat_status_and_delta() {
    let mut a = PnPaceThr::default();
    let s1 = CString::new("123456789 2345678 901\n").unwrap();
    assert_eq!(unsafe { pn_sched_pace_schedstat(s1.as_ptr(), &mut a) }, 1);
    assert_eq!(a.run_ns, 123_456_789);
    assert_eq!(a.wait_ns, 2_345_678);

    let mut z = PnPaceThr::default();
    let empty = CString::new("").unwrap();
    let one = CString::new("12").unwrap();
    assert_eq!(
        unsafe { pn_sched_pace_schedstat(empty.as_ptr(), &mut z) },
        0
    );
    assert_eq!(unsafe { pn_sched_pace_schedstat(one.as_ptr(), &mut z) }, 0);
    assert_eq!(
        unsafe { pn_sched_pace_schedstat(std::ptr::null(), &mut z) },
        0
    );

    let st = CString::new(
        "Name:\tvk-replay\nState:\tS (sleeping)\nvoluntary_ctxt_switches:\t4321\nnonvoluntary_ctxt_switches:\t87\n",
    )
    .unwrap();
    assert_eq!(unsafe { pn_sched_pace_status(st.as_ptr(), &mut a) }, 1);
    assert_eq!(a.vol, 4321);
    assert_eq!(a.invol, 87);
    // Preserves schedstat fields.
    assert_eq!(a.run_ns, 123_456_789);
    assert_eq!(a.wait_ns, 2_345_678);

    let rev =
        CString::new("Name:\tx\nnonvoluntary_ctxt_switches:\t5\nvoluntary_ctxt_switches:\t6\n")
            .unwrap();
    assert_eq!(unsafe { pn_sched_pace_status(rev.as_ptr(), &mut z) }, 1);
    assert_eq!(z.vol, 6);
    assert_eq!(z.invol, 5);

    let missing_vol = CString::new("Name:\tx\nnonvoluntary_ctxt_switches:\t5\n").unwrap();
    assert_eq!(
        unsafe { pn_sched_pace_status(missing_vol.as_ptr(), &mut z) },
        0
    );
    assert_eq!(unsafe { pn_sched_pace_status(std::ptr::null(), &mut z) }, 0);

    let prev = PnPaceThr {
        run_ns: 100,
        wait_ns: 70,
        vol: 4,
        invol: 1,
    };
    let curr = PnPaceThr {
        run_ns: 200,
        wait_ns: 50,
        vol: 10,
        invol: 3,
    };
    let d = unsafe { pn_sched_pace_thr_delta(&prev, &curr) };
    assert_eq!(
        d,
        PnPaceThr {
            run_ns: 100,
            wait_ns: 0,
            vol: 6,
            invol: 2,
        }
    );
}

#[test]
fn null_pointers_are_safe() {
    let thr = PnPaceThr::default();
    let s = CString::new("10 20 30\n").unwrap();
    let mut buf = [0u8; 16];
    unsafe {
        pn_sched_pace_frame(std::ptr::null_mut(), 1.0 / 60.0);
        pn_sched_pace_gpu_sample(std::ptr::null_mut(), 1.0, 2.0);
        pn_sched_pace_reset(std::ptr::null_mut(), 1, 2, 3, 4, 5);
        assert_eq!(pn_sched_pace_pct(std::ptr::null_mut(), 10, 50), -1.0);
        pn_sched_pace_intervals(std::ptr::null(), buf.as_mut_ptr().cast::<c_char>(), 16);
        assert_eq!(
            CStr::from_bytes_until_nul(&buf).unwrap().to_str().unwrap(),
            "none"
        );
        pn_sched_pace_intervals(std::ptr::null(), std::ptr::null_mut(), 16);
        pn_sched_pace_intervals(std::ptr::null(), buf.as_mut_ptr().cast::<c_char>(), 0);
        assert_eq!(pn_sched_pace_schedstat(s.as_ptr(), std::ptr::null_mut()), 0);
        assert_eq!(pn_sched_pace_status(s.as_ptr(), std::ptr::null_mut()), 0);
        assert_eq!(
            pn_sched_pace_thr_delta(std::ptr::null(), &thr),
            PnPaceThr::default()
        );
        let mut nonzero = thr;
        nonzero.run_ns = 1;
        assert_eq!(
            pn_sched_pace_thr_delta(&nonzero, std::ptr::null()),
            PnPaceThr::default()
        );
        assert_eq!(
            pn_sched_pace_thr_delta(std::ptr::null(), std::ptr::null()),
            PnPaceThr::default()
        );
    }
}
