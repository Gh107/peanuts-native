// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the resolution scale Auto finds in runs of testers' phones (`load_logs.txt`), and at its edges.

use rt_gpu_hal::guard::{GuardState, file_name, pn_guard_scale_auto};
use rt_gpu_hal::scale::Play;
use std::ffi::CStr;

#[test]
fn only_games_the_gpu_alone_holds_back_get_a_smaller_picture() {
    let mut smaller = vec![];
    for run in include_str!("load_logs.txt").split("\nrun ").skip(1) {
        let (name, windows) = run.split_once('\n').unwrap();
        let mut play = Play::new(4);
        for (i, w) in windows.split_whitespace().enumerate() {
            let v: Vec<f64> = w.split('/').map(|v| v.parse().unwrap()).collect();
            let target = if v[1] > 0.0 { v[1].min(60.0) } else { 60.0 };
            if let Some(next) = play.window(5.0, v[0], target, v[2], v[3]) {
                println!(
                    "{name}: {}x from the next start, after {} s",
                    f64::from(next) / 4.0,
                    (i + 1) * 5
                );
                smaller.push((name, next));
            }
        }
    }
    let want = [
        "05-Adreno-735-mesa-1",
        "14-Mali-G720-MC8-system-1",
        "14-Mali-G720-MC8-system-2",
        "20-Mali-G57-MC2-system-1",
    ];
    assert_eq!(smaller, want.map(|n| (n, 3)));
}

fn after(scale: u32, windows: u32, came: f64, gpu: f64, recording: f64) -> Option<u32> {
    let mut play = Play::new(scale);
    (0..windows)
        .filter_map(|_| play.window(5.0, came, 60.0, gpu, recording))
        .last()
}

#[test]
fn the_edges() {
    assert_eq!(after(4, 35, 40.0, 25.0, 5.0), None, "too short to say");
    assert_eq!(after(4, 36, 40.0, 25.0, 5.0), Some(3));
    assert_eq!(
        after(4, 90, 40.0, 25.0, 16.0),
        None,
        "the recording has its share"
    );
    assert_eq!(after(4, 90, 58.0, 16.0, 5.0), None, "it holds its rate");
    assert_eq!(after(4, 90, 40.0, 14.0, 5.0), None, "the GPU has room");
    assert_eq!(after(4, 90, 40.0, 0.0, 0.0), None, "no GPU times");
    // back only with room at the game's own size: 6.5 ms at 0.75x are 11.6 there
    assert_eq!(after(3, 36, 60.0, 6.5, 5.0), Some(4));
    assert_eq!(after(3, 90, 60.0, 7.0, 5.0), None);
    assert_eq!(after(3, 90, 40.0, 25.0, 5.0), None, "no smaller than that");
    // around the half nothing flaps: taken back once, when clearly less of the play was short
    let mut play = Play::new(4);
    let said: Vec<_> = (0..200)
        .filter_map(|i| {
            let gpu = if i % 2 == 0 && i < 100 { 25.0 } else { 9.0 };
            play.window(5.0, if gpu > 9.0 { 40.0 } else { 60.0 }, 60.0, gpu, 5.0)
        })
        .collect();
    assert_eq!(said, [3, 4]);
}

#[test]
fn the_next_start_reads_what_a_run_kept() {
    let dir = std::env::temp_dir().join(format!("pn-scale-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let temp = std::ffi::CString::new(dir.to_str().unwrap()).unwrap();
    let none = std::ptr::null();
    // SAFETY: NUL-terminated or null.
    let scale = |asked: &'static CStr| unsafe {
        let asked = pn_guard_scale_auto(asked.as_ptr(), temp.as_ptr(), none, 1, 2, 3, none, true);
        CStr::from_ptr(asked).to_str().unwrap()
    };
    assert_eq!(scale(c"auto"), "1");
    let s = GuardState {
        scale: 3,
        ..GuardState::default()
    };
    assert_eq!(GuardState::parse(&s.render()), s);
    std::fs::write(dir.join(file_name(1, 2, 3, None)), s.render()).unwrap();
    assert_eq!((scale(c"auto"), scale(c"1.5")), ("0.75", "1.5"));
    std::fs::write(dir.join(file_name(1, 2, 3, None)), "pn-guard 1\nscale 9\n").unwrap();
    assert_eq!(scale(c"auto"), "1");
    // SAFETY: as above.
    assert!(
        unsafe { pn_guard_scale_auto(none, temp.as_ptr(), none, 1, 2, 3, none, true) }.is_null()
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
