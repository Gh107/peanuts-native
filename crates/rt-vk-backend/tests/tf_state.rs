// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Where each capture goes and what Begin, Pause, Resume and End leave behind, against what the C of `vka_tf.c` made of the
//! same inputs before this moved here: `c_tf/sums.txt`, made by `c_tf/generate.py` from `c_tf/inputs.c`.

use rt_vk_backend::state::PnVkbState;
use rt_vk_backend::tf::*;

#[test]
fn the_c_counted_the_same() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut below = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let mut sum = 0xcbf2_9ce4_8422_2325u64;
    let add = |sum: &mut u64, v: u64| *sum = (*sum ^ v).wrapping_mul(0x100_0000_01b3);
    let mut t = PnVkbTf::default();
    // SAFETY: plain integers and floats: all zero is a value of each.
    let mut state: Box<PnVkbState> = unsafe { Box::new_zeroed().assume_init() };
    let mut captures = 0;
    for line in include_str!("c_tf/sums.txt").lines() {
        for _ in 0..4096 {
            let op = below(8) as i32;
            if op < 4 {
                let control = below(20) * 32;
                // SAFETY: valid. (Without a control buffer the caller writes none.)
                let ended = unsafe { pn_vkb_tf_state(&mut t, op, control) } && control != 0;
                add(&mut sum, ended.into());
                if ended {
                    let mut words = [0u32; 8];
                    // SAFETY: valid, 32 bytes to write.
                    unsafe { pn_vkb_tf_control(&t, words.as_mut_ptr().cast()) };
                    words.iter().for_each(|&w| add(&mut sum, w.into()));
                }
                continue;
            }
            let mut strides = [0u16; 4];
            for (stride, buffer) in strides.iter_mut().zip(&mut state.tf) {
                *stride = if below(2) != 0 {
                    1 + below(600) as u16
                } else {
                    0
                };
                buffer[1] = if below(64) != 0 {
                    0x1000 + below(1 << 30)
                } else {
                    0
                };
                buffer[2] = if below(64) != 0 {
                    let bits = 8 + below(24);
                    below(1 << bits)
                } else {
                    0
                };
            }
            let per = 1 + below(3) as i32;
            let count = if below(16) != 0 {
                below(5000) as i32
            } else {
                i32::MAX - below(8) as i32
            };
            let instances = if below(16) != 0 {
                below(4) as i32
            } else {
                i32::MAX
            } - 1;
            let max = if below(8) != 0 { 1 << 28 } else { 1 << 14 };
            // SAFETY: all valid. (The caller refuses a draw without one whole primitive.)
            let made = count >= per
                && unsafe {
                    pn_vkb_tf_plan(
                        &mut t,
                        strides.as_ptr(),
                        &*state,
                        count,
                        instances,
                        per,
                        max,
                        7,
                    )
                };
            add(&mut sum, made.into());
            if !made {
                continue;
            }
            captures += 1;
            add(&mut sum, t.count.into());
            add(&mut sum, t.total);
            for b in (0..4).filter(|&b| t.len[b] != 0) {
                assert_ne!(strides[b], 0);
                add(&mut sum, t.at[b]);
                add(&mut sum, t.len[b]);
                add(&mut sum, t.dst[b]);
            }
            // SAFETY: valid.
            unsafe { pn_vkb_tf_captured(&mut t) };
        }
        assert_eq!(format!("{sum:016x}"), line);
    }
    assert!(captures > 10_000, "{captures}");
}
