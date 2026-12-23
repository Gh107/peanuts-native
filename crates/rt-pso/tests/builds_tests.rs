// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The list of the pipelines being made, and what a compile waits for by it.

use rt_pso::builds::{MOST, begin, end, hold, now};
use rt_pso::compile_guard::thread;
use rt_pso::heavy::pn_heavy_add;

#[test]
fn a_compile_waits_for_its_own_shader_and_long_ones_for_each_other() {
    let a = begin(c"pipeline", [1, 2]);
    assert!(hold(1, false) && hold(2, false));
    assert!(!hold(3, true) && !hold(0, false));
    let b = now().next().unwrap();
    assert_eq!(
        (b.what, b.shaders, b.thread),
        (c"pipeline", [1, 2], thread())
    );
    for long in [2, 3] {
        // SAFETY: no file.
        unsafe { pn_heavy_add(std::ptr::null(), long) };
    }
    assert!(hold(3, false) && !hold(4, false));

    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert!(hold(4, true) && !hold(4, false));
    assert_eq!(end(a).map(|(b, key)| (b.what, key)), Some((c"pipeline", 1)));
    assert!(now().next().is_none());

    let more: Vec<_> = (0..=MOST).map(|_| begin(c"pipeline", [2, 0])).collect();
    assert_eq!(more.iter().filter(|m| m.is_none()).count(), 1);
    assert!(more.into_iter().all(|m| end(m).is_none()), "quick ones");
}
