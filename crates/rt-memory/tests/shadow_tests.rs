// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

// The texture cache's shadow: the events of a well-behaved cache count no difference, and each
// kind of lifetime mistake is counted where it happens.

use rt_memory::shadow::MemShadow;
use rt_memory::*;

const IMG_A: u64 = 0x1000;
const IMG_B: u64 = 0x2000;
const VIEW_1: u64 = 0xa1;
const VIEW_2: u64 = 0xa2;
/// The tests of the C ABI share the process's one table: one at a time.
static PROCESS_TABLE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn a_well_behaved_cache_counts_nothing() {
    let mut s = MemShadow::new();
    s.view(VIEW_1, IMG_A);
    s.view(VIEW_2, IMG_A);
    assert!(s.use_view(VIEW_1, 5));
    assert!(s.use_view(VIEW_2, 7));
    s.release(IMG_A, 6, 7);
    s.destroyed(IMG_A, 7);
    assert_eq!(s.stats.differences(), 0, "{}", s.line());
    assert_eq!(
        (
            s.stats.views,
            s.stats.uses,
            s.stats.releases,
            s.stats.destroys
        ),
        (2, 2, 1, 1)
    );
    // the driver gives the handle out again for another image's view: that is a new view
    s.view(VIEW_1, IMG_B);
    assert!(s.use_view(VIEW_1, 9));
    assert_eq!(s.stats.stale_uses, 0);
}

#[test]
fn a_view_handed_out_after_its_image_was_released_is_a_stale_use() {
    let mut s = MemShadow::new();
    s.view(VIEW_1, IMG_A);
    s.use_view(VIEW_1, 3);
    s.release(IMG_A, 4, 4);
    assert!(
        s.use_view(VIEW_1, 4),
        "a use the cache's retire fence covers is not stale"
    );
    assert!(
        !s.use_view(VIEW_1, 5),
        "the field crash's class: a released image's view reaches a later submission"
    );
    assert_eq!(s.stats.stale_uses, 1);
    assert!(s.line().contains("1 of a released image"), "{}", s.line());
}

#[test]
fn a_short_retire_and_an_early_destroy_are_counted() {
    let mut s = MemShadow::new();
    s.view(VIEW_1, IMG_A);
    s.use_view(VIEW_1, 10);
    s.release(IMG_A, 6, 8);
    assert_eq!(
        s.stats.retire_short, 1,
        "the cache retires at 8, the newest use is 10"
    );
    s.destroyed(IMG_A, 9);
    assert_eq!(s.stats.destroy_early, 1);
    assert_eq!(s.stats.differences(), 2);
}

#[test]
fn an_image_destroyed_without_a_release_is_judged_by_its_newest_use() {
    let mut s = MemShadow::new();
    s.view(VIEW_1, IMG_A);
    s.use_view(VIEW_1, 12);
    s.destroyed(IMG_A, 12);
    assert_eq!(s.stats.differences(), 0);
    assert_eq!(s.stats.releases, 0, "a swap is not counted as a release");
    s.view(VIEW_2, IMG_B);
    s.use_view(VIEW_2, 20);
    s.destroyed(IMG_B, 19);
    assert_eq!(s.stats.destroy_early, 1);
    // its views are gone with it: a later use of the handle is a use of a destroyed view
    assert!(!s.use_view(VIEW_2, 21));
    assert_eq!(s.stats.stale_uses, 1);
}

#[test]
fn a_view_key_taken_over_by_another_image_stays_with_it() {
    let mut s = MemShadow::new();
    s.view(VIEW_1, IMG_A);
    s.view(VIEW_1, IMG_B); // the handle now belongs to B (A's view went without the shadow seeing it)
    s.release(IMG_A, 1, 1);
    assert!(
        s.use_view(VIEW_1, 2),
        "B's view is not stale because A went"
    );
    assert_eq!(s.stats.stale_uses, 0);
}

#[test]
fn unknown_images_and_views_are_not_differences() {
    let mut s = MemShadow::new();
    assert!(s.use_view(0x77, 1));
    s.release(0x99, 1, 1);
    s.destroyed(0x99, 1);
    assert_eq!(s.stats.unknown_uses, 1);
    assert_eq!(s.stats.differences(), 0);
}

#[test]
fn the_process_shadow_through_the_abi() {
    let _one = PROCESS_TABLE.lock().unwrap();
    pn_mem_sh_reset();
    pn_mem_sh_view(VIEW_1, IMG_A);
    assert!(pn_mem_sh_use(VIEW_1, 3));
    pn_mem_sh_release(IMG_A, 3, 3);
    assert!(!pn_mem_sh_use(VIEW_1, 4));
    assert!(!pn_mem_sh_tick(true));
    pn_mem_sh_destroyed(IMG_A, 4);
    let mut st = PnMemShadowStats::default();
    assert_eq!(unsafe { pn_mem_sh_stats(&mut st) }, 1);
    assert_eq!(st.stale_uses, 1);
    let mut buf = [0x55 as core::ffi::c_char; 48];
    assert_eq!(unsafe { pn_mem_sh_line(buf.as_mut_ptr(), buf.len()) }, 1);
    let text = unsafe { core::ffi::CStr::from_ptr(buf.as_ptr()) }
        .to_str()
        .unwrap();
    assert!(
        text.starts_with("memory lifetime table") && text.len() == 47,
        "cut to the buffer: {text}"
    );
    unsafe {
        assert_eq!(pn_mem_sh_line(core::ptr::null_mut(), 0), 1);
        assert_eq!(pn_mem_sh_stats(core::ptr::null_mut()), 1);
    }
    pn_mem_sh_shape_miss(IMG_A, PN_MEM_SH_SHAPE_CUBE);
    let mut sm = PnMemShadowStats::default();
    assert_eq!(
        unsafe { pn_mem_sh_stats(&mut sm) },
        1,
        "a shape miss is no difference"
    );
    assert_eq!(sm.shape_misses[PN_MEM_SH_SHAPE_CUBE as usize], 1);
    assert!(!pn_mem_sh_tick(false));
    assert_eq!(
        unsafe { pn_mem_sh_stats(core::ptr::null_mut()) },
        0,
        "off forgot the counts"
    );
    pn_mem_sh_reset();
    assert_eq!(unsafe { pn_mem_sh_stats(core::ptr::null_mut()) }, 0);
}

#[test]
fn a_covered_use_after_the_release_still_holds_the_destroy() {
    let mut s = MemShadow::new();
    s.view(VIEW_1, IMG_A);
    s.use_view(VIEW_1, 3);
    s.release(IMG_A, 3, 6);
    assert!(s.use_view(VIEW_1, 6));
    s.destroyed(IMG_A, 5);
    assert_eq!(
        s.stats.destroy_early, 1,
        "destroyed before the covered use at 6 was done"
    );
    assert_eq!(s.stats.stale_uses, 0);
}

#[test]
fn any_use_of_a_destroyed_view_is_stale() {
    let mut s = MemShadow::new();
    s.view(VIEW_1, IMG_A);
    s.release(IMG_A, 2, 9);
    s.destroyed(IMG_A, 9);
    assert!(
        !s.use_view(VIEW_1, 3),
        "destroyed: even an old fence is a use of a dead object"
    );
    assert_eq!(s.stats.stale_uses, 1);
    s.view(VIEW_1, IMG_B); // the driver gives the handle out again
    assert!(s.use_view(VIEW_1, 10));
    assert_eq!(s.stats.stale_uses, 1);
}

#[test]
fn a_swap_moves_the_views_to_the_old_storage() {
    let mut s = MemShadow::new();
    s.view(VIEW_1, IMG_A);
    s.use_view(VIEW_1, 7);
    s.move_views(IMG_A, IMG_B, 8); // IMG_B now holds A's old image and its views, destroyed after 8
    s.view(VIEW_2, IMG_A); // A's new image gets a new view
    s.destroyed(IMG_B, 7);
    assert_eq!(s.stats.differences(), 0, "{}", s.line());
    assert!(
        !s.use_view(VIEW_1, 8),
        "the old image's view, destroyed with it"
    );
    assert!(s.use_view(VIEW_2, 8));
    assert_eq!(
        s.stats.releases, 0,
        "a swap is not a release of the cache's"
    );
    s.release(IMG_A, 8, 8);
    assert!(!s.use_view(VIEW_2, 9));
    assert_eq!(s.stats.stale_uses, 2);
    assert_eq!(s.stats.views, 2, "a move is not a new view");
}

#[test]
fn ticks_log_every_thirtieth_and_off_forgets() {
    let mut s = MemShadow::new();
    s.view(VIEW_1, IMG_A);
    s.release(IMG_A, 1, 1);
    s.use_view(VIEW_1, 2);
    assert_eq!(s.stats.stale_uses, 1);
    assert_eq!((1..=60).filter(|_| s.tick(true)).count(), 2);
    assert!(!s.tick(false));
    assert_eq!(s.stats, PnMemShadowStats::default());
    assert!(
        s.use_view(VIEW_1, 3),
        "after a reset the old release is forgotten"
    );
}

#[test]
fn shape_misses_are_counted_by_reason_and_released_images_are_differences() {
    let mut s = MemShadow::new();
    s.view(VIEW_1, IMG_A);
    s.shape_miss(IMG_A, PN_MEM_SH_SHAPE_3D); // a cube array in a 3D binding
    s.shape_miss(IMG_A, PN_MEM_SH_SHAPE_CUBE);
    s.shape_miss(0x5555, PN_MEM_SH_SHAPE_RANGE); // an image the shadow never saw
    s.shape_miss(IMG_A, 99); // (an unknown reason counts with the last)
    assert_eq!(s.stats.shape_misses, [1, 0, 1, 2]);
    assert_eq!(s.stats.differences(), 0);
    s.release(IMG_A, 3, 3);
    s.shape_miss(IMG_A, PN_MEM_SH_SHAPE_3D);
    assert_eq!(
        s.stats.shape_of_released, 1,
        "a lookup still reaching a released image"
    );
    assert!(s.line().contains("3D of a non-3D image 2"), "{}", s.line());
    assert_eq!(
        s.stats.differences(),
        0,
        "counted apart, not as a difference"
    );
}

#[test]
fn release_returns_the_table_retire_fence_for_the_cache_to_take() {
    let mut s = MemShadow::new();
    s.view(VIEW_1, IMG_A);
    s.use_view(VIEW_1, 10);
    assert_eq!(
        s.release(IMG_A, 6, 8),
        10,
        "the newest use the table saw, past the cache's 8"
    );
    s.view(VIEW_2, IMG_B);
    s.use_view(VIEW_2, 3);
    assert_eq!(
        s.release(IMG_B, 7, 9),
        7,
        "the recording submission covers the release"
    );
    assert_eq!(
        s.release(0x777, 1, 4),
        4,
        "an image the table never saw: the cache's fence"
    );
}

#[test]
fn a_swapped_out_view_handed_out_later_is_stale_before_its_storage_goes() {
    let mut s = MemShadow::new();
    s.view(VIEW_1, IMG_A);
    s.use_view(VIEW_1, 5);
    s.move_views(IMG_A, IMG_B, 6);
    assert!(
        s.use_view(VIEW_1, 6),
        "the recording submission may still use it"
    );
    assert!(!s.use_view(VIEW_1, 7), "a later submission must not");
    s.destroyed(IMG_B, 6);
    assert_eq!((s.stats.stale_uses, s.stats.destroy_early), (1, 0));
}

#[test]
fn gpu_written_images_made_again_after_an_eviction_are_counted() {
    let mut s = MemShadow::new();
    s.gpu_dropped(17777, 1000, PN_MEM_SH_DROP_DEAD);
    s.gpu_dropped(18000, 1000, PN_MEM_SH_DROP_PRESSURE);
    s.made(17777, 1050); // soon after: what the game draws next reads empty
    s.made(18000, 5000); // much later
    s.made(17777, 6000); // no second count without a second eviction
    s.made(99, 10); // never dropped
    assert_eq!(s.stats.gpu_dropped, [1, 1]);
    assert_eq!(s.stats.gpu_remade, [1, 1]);
    assert_eq!(s.stats.gpu_remade_soon, [1, 0]);
    assert_eq!(s.stats.differences(), 0);
    assert!(
        s.line()
            .contains("evicted 1 by the dead sweep (1 made again, 1 within 120 frames)"),
        "{}",
        s.line()
    );
}

#[test]
fn a_storage_dropped_again_keeps_its_newest_entry() {
    let mut s = MemShadow::new();
    s.gpu_dropped(0x4000, 10, PN_MEM_SH_DROP_DEAD);
    s.made(0x4000, 20);
    s.gpu_dropped(0x4000, 30, PN_MEM_SH_DROP_DEAD);
    s.made(0x4000, 400);
    assert_eq!(s.stats.gpu_remade, [2, 0]);
    assert_eq!(s.stats.gpu_remade_soon, [1, 0]);
}

#[test]
fn live_only_mode_skips_diag_history_but_enforces_retire_fence() {
    let mut s = MemShadow::new_live_only();
    assert!(!s.diag_enabled());
    s.view(VIEW_1, IMG_A);
    assert!(s.use_view(VIEW_1, 10));
    assert_eq!(s.release(IMG_A, 6, 8), 10);
    assert_eq!(s.stats.retire_short, 1);
    // Released view still rejects later submissions in live-only mode.
    assert!(s.use_view(VIEW_1, 8));
    assert!(!s.use_view(VIEW_1, 9));
    assert_eq!(s.stats.stale_uses, 1);
    s.destroyed(IMG_A, 9);
    assert_eq!(s.stats.destroy_early, 1);
    assert!(!s.use_view(VIEW_1, 5));
    assert_eq!(s.stats.stale_uses, 2);
    // Diagnostic archive and diagnostic counters stay skipped in live-only mode.
    s.shape_miss(IMG_A, PN_MEM_SH_SHAPE_CUBE);
    s.gpu_dropped(0x5000, 100, PN_MEM_SH_DROP_PRESSURE);
    s.made(0x5000, 110);
    assert_eq!(s.stats.shape_misses, [0, 0, 0, 0]);
    assert_eq!(s.stats.gpu_dropped, [0, 0]);
    assert_eq!(s.stats.gpu_remade, [0, 0]);
    assert_eq!(s.diag_len().2, 0);
    assert_eq!(s.diag_len().3, 0);
    assert!(s.diag_len().0 > 0 && s.diag_len().1 > 0);

    // tick(false) preserves live-only diag setting.
    assert!(!s.tick(false));
    assert!(!s.diag_enabled());
    assert_eq!(s.diag_len(), (0, 0, 0, 0));

    // set_diag(true) re-enables diagnostic archive and counters.
    s.set_diag(true);
    assert!(s.diag_enabled());
    s.gpu_dropped(0x5000, 100, PN_MEM_SH_DROP_PRESSURE);
    assert_eq!(s.diag_len().2, 1);
    s.made(0x5000, 110);
    assert_eq!(s.stats.gpu_dropped, [0, 1]);
    assert_eq!(s.stats.gpu_remade, [0, 1]);

    // Disabling diag on an active diagnostic shadow clears only dropped/dropped_order,
    // keeping stale/gone intact for UAF rejection.
    let mut d = MemShadow::new();
    d.view(VIEW_2, IMG_B);
    d.release(IMG_B, 1, 1);
    d.destroyed(IMG_B, 1);
    d.gpu_dropped(0x6000, 10, PN_MEM_SH_DROP_DEAD);
    assert!(d.diag_len().0 > 0 && d.diag_len().1 > 0 && d.diag_len().2 > 0);
    d.set_diag(false);
    assert!(d.diag_len().0 > 0 && d.diag_len().1 > 0);
    assert_eq!(d.diag_len().2, 0);
    assert_eq!(d.diag_len().3, 0);
    assert!(!d.use_view(VIEW_2, 2));
    assert_eq!(d.stats.stale_uses, 1);

    // Verify FFI setter toggles live-only mode without disabling stale-view rejection.
    let _one = PROCESS_TABLE.lock().unwrap();
    pn_mem_sh_reset();
    pn_mem_sh_set_diag(false);
    pn_mem_sh_view(VIEW_1, IMG_A);
    pn_mem_sh_release(IMG_A, 1, 1);
    assert!(!pn_mem_sh_use(VIEW_1, 2));
    pn_mem_sh_gpu_dropped(0x7000, 10, PN_MEM_SH_DROP_DEAD);
    pn_mem_sh_made(0x7000, 11);
    let mut st = PnMemShadowStats::default();
    assert_eq!(unsafe { pn_mem_sh_stats(&mut st) }, 1);
    assert_eq!(st.stale_uses, 1);
    assert_eq!(st.gpu_dropped, [0, 0]);
    assert_eq!(st.gpu_remade, [0, 0]);
    pn_mem_sh_set_diag(true);
    pn_mem_sh_reset();
}

/// Uses noted beside the table decide as uses told to the table do: the same answers, the
/// same retire fences, the same differences.
#[test]
fn uses_noted_beside_the_table_decide_as_uses_told_to_it() {
    let _one = PROCESS_TABLE.lock().unwrap();
    pn_mem_sh_reset();
    let mut every = MemShadow::new();
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut rand = |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 20) % n
    };
    let mut fence = 1;
    let mut stale = 0;
    for _ in 0..200_000 {
        // more views than there are notes, on few images
        let (image, view) = (0x1000 + rand(40) * 0x40, 0xa000 + rand(4000) * 8);
        match rand(1000) {
            0..=9 => {
                pn_mem_sh_view(view, image);
                every.view(view, image);
            }
            10..=13 => {
                let (recorded, c) = (fence - rand(2).min(fence), fence + rand(3));
                assert_eq!(
                    pn_mem_sh_release(image, recorded, c),
                    every.release(image, recorded, c)
                );
            }
            14..=17 => {
                pn_mem_sh_destroyed(image, fence);
                every.destroyed(image, fence);
            }
            18 => {
                pn_mem_sh_move(image, image + 0x40, fence);
                every.move_views(image, image + 0x40, fence);
            }
            19..=29 => fence += 1,
            // a submission parked for another one and gone on with, on the same fence
            30..=32 => assert_eq!(
                pn_mem_sh_use(view, fence + 1),
                every.use_view(view, fence + 1)
            ),
            _ => {
                let alive = every.use_view(view, fence);
                stale += u32::from(!alive);
                assert_eq!(pn_mem_sh_use(view, fence), alive);
            }
        }
    }
    let mut st = PnMemShadowStats::default();
    assert_eq!(
        unsafe { pn_mem_sh_stats(&mut st) },
        every.stats.differences()
    );
    assert!(stale > 100, "{stale} stale uses met");
    assert!(st.uses < every.stats.uses, "{} uses asked", st.uses);
    pn_mem_sh_reset();
}

/// A frame's views stay noted from one submission to the next, also when many share a set.
#[test]
fn a_frames_views_do_not_drive_each_other_out() {
    let _one = PROCESS_TABLE.lock().unwrap();
    pn_mem_sh_reset();
    // (as a driver gives out handles: addresses a few hundred bytes apart)
    let views: Vec<u64> = (0..400)
        .map(|k| 0xb400_0071_2340_0000 + k * 0x1c0)
        .collect();
    for (k, v) in views.iter().enumerate() {
        pn_mem_sh_view(*v, 0x1000 + k as u64 / 2 * 0x40);
    }
    for fence in 1..=100 {
        for v in &views {
            assert!(pn_mem_sh_use(*v, fence));
        }
    }
    let mut st = PnMemShadowStats::default();
    unsafe { pn_mem_sh_stats(&mut st) };
    // 40,000 uses, 400 of them the first
    assert!(st.uses < 3000, "the table was asked {} times", st.uses);
    pn_mem_sh_reset();
}

/// An image is never let go before the newest use that was told it may go on.
#[test]
fn a_release_sees_every_use_it_does_not_refuse() {
    let _one = PROCESS_TABLE.lock().unwrap();
    pn_mem_sh_reset();
    let (made, released) = (std::sync::Barrier::new(2), std::sync::Barrier::new(2));
    let first_used = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|t| {
        let uses = t.spawn(|| {
            let mut newest = Vec::new();
            for round in 0..3000u64 {
                made.wait();
                let first = round << 20;
                let alive = |fence: &u64| {
                    let used = pn_mem_sh_use(VIEW_1, *fence);
                    if used {
                        // (now the note knows the submission; the first answer is the one that counts)
                        pn_mem_sh_use(VIEW_1, *fence);
                        if round % 2 == 0 && *fence == first + 1 {
                            first_used.store(true, std::sync::atomic::Ordering::Release);
                        }
                    }
                    used
                };
                newest.push((first + 1..).take_while(alive).last().unwrap_or(first));
                released.wait();
            }
            newest
        });
        let mut at = Vec::new();
        for round in 0..3000u64 {
            pn_mem_sh_view(VIEW_1, IMG_A);
            made.wait();
            // Even rounds guarantee the note is populated before release races against further uses.
            if round % 2 == 0 {
                while !first_used.load(std::sync::atomic::Ordering::Acquire) {
                    std::thread::yield_now();
                }
            }
            for _ in 0..round % 60 * 20 {
                std::hint::spin_loop();
            }
            at.push(pn_mem_sh_release(IMG_A, round << 20, 0));
            released.wait();
            first_used.store(false, std::sync::atomic::Ordering::Relaxed);
            pn_mem_sh_destroyed(IMG_A, u64::MAX);
        }
        let newest = uses.join().unwrap();
        let used = |n: &&u64| **n & 0xf_ffff != 0;
        assert!(newest.iter().filter(used).count() > 1000);
        for (round, (at, newest)) in at.iter().zip(&newest).enumerate() {
            assert!(
                at >= newest,
                "round {round}: let go at {at:#x}, used in {newest:#x}"
            );
        }
    });
    pn_mem_sh_reset();
}
