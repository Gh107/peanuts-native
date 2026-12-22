// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

// The C ABI: null pointers answer safely, the lifetime table works through it, the strategy choice
// follows the probes, and the checked-in header matches cbindgen.

use core::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;

use rt_memory::*;

#[test]
fn null_pointers_answer_safely() {
    unsafe {
        assert_eq!(
            pn_mem_tl_limit(core::ptr::null(), core::ptr::null(), false),
            PN_MEM_TL_FLOOR
        );
        assert_eq!(pn_mem_tl_target(1000, 0, core::ptr::null(), false), 1000);
        assert!(!pn_mem_tl_psi_update(
            core::ptr::null_mut(),
            core::ptr::null(),
            50.0,
            0,
            0
        ));
        let c = PnTexLimitCfg::default();
        assert_eq!(
            pn_mem_tl_prune_plan(
                core::ptr::null(),
                3,
                10,
                0,
                &c,
                false,
                false,
                core::ptr::null_mut(),
                0,
                core::ptr::null_mut()
            ),
            0
        );
        assert_eq!(
            pn_mem_tl_cfg_check(core::ptr::null()),
            PnTexLimitCfg::default()
        );
        let lt = core::ptr::null_mut();
        assert!(pn_mem_lt_create(lt, 1, PnResHandle::NULL).is_null());
        assert_eq!(
            pn_mem_lt_release(lt, PnResHandle::NULL, 0, core::ptr::null_mut()),
            PnLtRelease::Failed
        );
        assert_eq!(pn_mem_lt_collect(lt, 0, None, core::ptr::null_mut()), 0);
        assert_eq!(
            pn_mem_choose(core::ptr::null()),
            PnMemChoice::ShadowBufferPool
        );
        assert!(!pn_mem_ahb_probe_due(core::ptr::null()));
    }
    assert_eq!(pn_mem_abi_version(), PN_MEM_ABI_VERSION);
}

unsafe extern "C" fn push(ctx: *mut c_void, payload: u64) {
    unsafe { (*(ctx as *mut Vec<u64>)).push(payload) };
}

#[test]
fn lifetime_table_through_the_abi() {
    unsafe {
        let lt = pn_mem_lt_new();
        assert!(!lt.is_null());
        let img = pn_mem_lt_create(lt, 0x1000, PnResHandle::NULL);
        let view = pn_mem_lt_create(lt, 0x2000, img);
        assert!(!img.is_null() && !view.is_null());
        let mut p = 0;
        assert!(pn_mem_lt_use(lt, view, 7, &mut p) && p == 0x2000);
        assert!(pn_mem_lt_pin(lt, img));
        let mut at = 0;
        assert_eq!(pn_mem_lt_release(lt, img, 5, &mut at), PnLtRelease::Pinned);
        assert!(pn_mem_lt_unpin(lt, img));
        assert_eq!(pn_mem_lt_release(lt, img, 5, &mut at), PnLtRelease::Ok);
        assert_eq!(at, 7);
        assert!(!pn_mem_lt_live(lt, view) && !pn_mem_lt_use(lt, view, 8, &mut p));
        assert_eq!(pn_mem_lt_release(lt, img, 5, &mut at), PnLtRelease::Stale);
        let mut got: Vec<u64> = Vec::new();
        let ctx = &mut got as *mut Vec<u64> as *mut c_void;
        assert_eq!(pn_mem_lt_collect(lt, 6, Some(push), ctx), 0);
        assert_eq!(pn_mem_lt_collect(lt, 7, Some(push), ctx), 2);
        assert_eq!(got, vec![0x2000, 0x1000]);
        pn_mem_lt_free(lt);
    }
}

#[test]
fn prune_plan_through_the_abi_respects_out_cap() {
    let c = PnTexLimitCfg::default();
    let cands: Vec<PnEvictCand> = (0..5)
        .map(|i| PnEvictCand {
            last_frame: 50 - i,
            bytes: 1,
            ..Default::default()
        })
        .collect();
    let mut out = [u32::MAX; 3];
    let n = unsafe {
        pn_mem_tl_prune_plan(
            cands.as_ptr(),
            cands.len(),
            100,
            0,
            &c,
            false,
            false,
            out.as_mut_ptr(),
            out.len(),
            core::ptr::null_mut(),
        )
    };
    assert_eq!(n, 3);
    assert_eq!(out, [4, 3, 2], "oldest first");
}

#[test]
fn ahb_fd_pick_takes_the_dmabuf() {
    let n = 65536;
    // Arm's gralloc: the dmabuf first
    let arm = |fd: i32| match fd {
        5 => Some(("/dmabuf:G:pid [1]".to_string(), 65536)),
        6 => Some(("/memfd:gralloc_shared_memory (deleted)".to_string(), 6480)),
        _ => None,
    };
    assert_eq!(ahb_fd_pick(&[5, 6], n, arm), 0);
    // MediaTek's (razr 2025, Mali-G615, Android 16): gralloc_extra (no mmap, no length), dmabuf, metadata memfd
    let mtk = |fd: i32| match fd {
        7 => Some(("anon_inode:gralloc_extra".to_string(), 0)),
        8 => Some(("/dmabuf:G:pid [14023]".to_string(), 65536)),
        9 => Some(("/memfd:gralloc_shared_memory (deleted)".to_string(), 6480)),
        _ => None,
    };
    assert_eq!(ahb_fd_pick(&[7, 8, 9], n, mtk), 1);
    // an older kernel's name, and a dmabuf too short for the buffer
    let old = |fd: i32| match fd {
        1 => Some(("anon_inode:dmabuf".to_string(), 4096)),
        2 => Some(("anon_inode:dmabuf".to_string(), 1 << 20)),
        _ => None,
    };
    assert_eq!(ahb_fd_pick(&[1, 2], n, old), 1);
    // no name says dmabuf: the first long enough; nothing readable or long enough: the first
    let unnamed = |fd: i32| match fd {
        3 => Some(("anon_inode:[x]".to_string(), 16)),
        4 => Some(("/somewhere".to_string(), 65536)),
        _ => None,
    };
    assert_eq!(ahb_fd_pick(&[3, 4], n, unnamed), 1);
    assert_eq!(ahb_fd_pick(&[3, 9], n, unnamed), 0);
    assert_eq!(ahb_fd_pick(&[], n, unnamed), 0);
    // through the C ABI: null, no fds and an fd that is not open answer 0
    assert_eq!(unsafe { pn_mem_ahb_fd_pick(core::ptr::null(), 2, n) }, 0);
    assert_eq!(unsafe { pn_mem_ahb_fd_pick([-1].as_ptr(), 0, n) }, 0);
    assert_eq!(unsafe { pn_mem_ahb_fd_pick([-1, -2].as_ptr(), 2, n) }, 0);
}

#[test]
fn strategy_follows_the_probes() {
    let p = |force_shadow, placed_ok, fd_ok, prefer_fd, ahb_wanted, ahb_ok| PnMemProbe {
        force_shadow,
        placed_ok,
        fd_ok,
        prefer_fd,
        ahb_wanted,
        ahb_ok,
    };
    // Mali's system driver: no placed maps, no exportable fd (export allocation -8), AHB probe passed
    assert_eq!(
        choose(&p(false, false, false, false, true, true)),
        PnMemChoice::AhbAlias
    );
    assert!(ahb_probe_due(&p(false, false, false, false, true, false)));
    // its probe failed, or it is not wanted: shadow buffers
    assert_eq!(
        choose(&p(false, false, false, false, true, false)),
        PnMemChoice::ShadowBufferPool
    );
    assert_eq!(
        choose(&p(false, false, false, false, false, true)),
        PnMemChoice::ShadowBufferPool
    );
    // force_shadow wins and skips the AHB probe
    assert_eq!(
        choose(&p(true, true, true, true, true, true)),
        PnMemChoice::ShadowBufferPool
    );
    assert!(!ahb_probe_due(&p(true, false, false, false, true, false)));
    // placed maps and the driver's own fd come before AHB, and AHB is not probed then
    assert_eq!(
        choose(&p(false, true, false, false, true, true)),
        PnMemChoice::PlacedMap
    );
    assert_eq!(
        choose(&p(false, false, true, false, true, true)),
        PnMemChoice::ExportedAlias
    );
    assert!(
        !ahb_probe_due(&p(false, true, false, false, true, false))
            && !ahb_probe_due(&p(false, false, true, false, true, false))
    );
    // Qualcomm's driver prefers its fd over placed maps
    assert_eq!(
        choose(&p(false, true, true, true, false, false)),
        PnMemChoice::ExportedAlias
    );
    assert_eq!(
        choose(&p(false, true, true, false, false, false)),
        PnMemChoice::PlacedMap
    );
    assert_eq!(
        unsafe { pn_mem_choose(&p(false, false, false, false, true, true)) },
        PnMemChoice::AhbAlias
    );
}

fn find_cbindgen() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("CBINDGEN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let exe = if cfg!(windows) {
        "cbindgen.exe"
    } else {
        "cbindgen"
    };
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(exe);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    for home_var in ["CARGO_HOME", "USERPROFILE", "HOME"] {
        if let Ok(base) = std::env::var(home_var) {
            let cand = if home_var == "CARGO_HOME" {
                Path::new(&base).join("bin").join(exe)
            } else {
                Path::new(&base).join(".cargo").join("bin").join(exe)
            };
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

#[test]
fn checked_in_header_matches_cbindgen() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = crate_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/rt-memory lives two levels below the repo root");
    let header_path = repo_root.join("engine").join("include").join("pn_memory.h");
    assert!(
        header_path.is_file(),
        "missing checked-in header at {}",
        header_path.display()
    );
    let Some(cbindgen_bin) = find_cbindgen() else {
        if std::env::var("CI").is_ok() {
            panic!("cbindgen binary must be installed in CI to verify header parity");
        }
        eprintln!("skipping checked_in_header_matches_cbindgen: cbindgen not found locally");
        return;
    };
    let output = Command::new(cbindgen_bin)
        .arg("--config")
        .arg(crate_dir.join("cbindgen.toml"))
        .arg("--crate")
        .arg("rt-memory")
        .arg(crate_dir)
        .output()
        .expect("failed to invoke cbindgen");
    assert!(
        output.status.success(),
        "cbindgen failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let generated = String::from_utf8(output.stdout)
        .expect("cbindgen output must be UTF-8")
        .replace("\r\n", "\n");
    let checked_in = std::fs::read_to_string(&header_path).expect("read pn_memory.h");
    assert!(
        !checked_in.contains('\r'),
        "pn_memory.h must use LF line endings"
    );
    assert_eq!(
        checked_in, generated,
        "pn_memory.h is stale: regenerate it with cbindgen from crates/rt-memory"
    );
}

#[test]
fn the_rules_one_by_one_through_the_abi() {
    use rt_memory::texlimit;
    let c = PnTexLimitCfg::default();
    unsafe {
        assert_eq!(
            pn_mem_tl_reserve(11 << 30, &c, true),
            texlimit::reserve(11 << 30, &c, true)
        );
        assert_eq!(
            pn_mem_tl_reserve(11 << 30, core::ptr::null(), false),
            texlimit::reserve(11 << 30, &c, false)
        );
        assert!(
            pn_mem_tl_skip_ws(&c, false, 100, 95)
                && !pn_mem_tl_skip_ws(core::ptr::null(), false, 100, 95)
        );
        assert!(
            pn_mem_tl_guard_ws(&c, false, 600 << 20, 128 << 20, 0)
                && pn_mem_tl_guard_ws(core::ptr::null(), false, 0, 0, 0)
        );
        let (mut wl, mut run) = (0u64, 0u32);
        pn_mem_tl_gpu_wrote(&mut wl, &mut run, 10);
        pn_mem_tl_gpu_wrote(core::ptr::null_mut(), &mut run, 11);
        assert_eq!((wl, run), (10, 1));
        let text = c"some avg10=2.50 avg60=1.00\n";
        assert!((pn_mem_tl_psi_field(text.as_ptr(), c"some avg10=".as_ptr()) - 2.5).abs() < 1e-9);
        assert_eq!(pn_mem_tl_psi_field(core::ptr::null(), c"x".as_ptr()), -1.0);
        assert_eq!(
            pn_mem_tl_psi_field(text.as_ptr(), c"".as_ptr()),
            -1.0,
            "an empty key is not looked for"
        );
    }
    assert!(pn_mem_tl_prune_due(2, 1, 0, false) && pn_mem_tl_budget_spent(5, 8, 5));
    assert!(pn_mem_tl_evictable(
        100, 98, false, false, false, false, false
    ));
    assert_eq!(
        pn_mem_tl_dead_kind(1000, 1, true, false, false, true, false),
        2
    );
    assert!(pn_mem_tl_gpu_allow(true, false, 300, 10, 1));
    assert_eq!(
        (
            PN_MEM_MIB,
            PN_MEM_TL_KEEP_FRAMES,
            PN_MEM_TL_WS_FRAMES,
            PN_MEM_TL_GPU_FRAMES,
            PN_MEM_TL_FLOOR
        ),
        (
            texlimit::MIB,
            texlimit::KEEP_FRAMES,
            texlimit::WS_FRAMES,
            texlimit::GPU_FRAMES,
            texlimit::FLOOR
        )
    );
    assert_eq!(
        (PN_MEM_TL_PSI_HOLD, PN_MEM_TL_PSI_EASE, PN_MEM_TL_PSI_SHRINK),
        (texlimit::PSI_HOLD, texlimit::PSI_EASE, texlimit::PSI_SHRINK)
    );
}

#[test]
fn prune_plan_through_the_abi() {
    let c = PnTexLimitCfg::default();
    let cands: Vec<PnEvictCand> = (0..4)
        .map(|i| PnEvictCand {
            last_frame: 50 - i,
            bytes: 1,
            gpu_owned: i == 3,
            ..Default::default()
        })
        .collect();
    let mut out = [u32::MAX; 4];
    let mut kept = PnPruneKept {
        gpu_kept_n: 9,
        ..Default::default()
    };
    let n = unsafe {
        pn_mem_tl_prune_plan(
            cands.as_ptr(),
            cands.len(),
            100,
            0,
            &c,
            false,
            false,
            out.as_mut_ptr(),
            out.len(),
            &mut kept,
        )
    };
    assert_eq!((n, &out[..n]), (3, &[2u32, 1, 0][..]));
    assert_eq!((kept.gpu_kept_n, kept.gpu_kept_bytes), (1, 1));
    let n = unsafe {
        pn_mem_tl_prune_plan(
            core::ptr::null(),
            2,
            100,
            0,
            &c,
            false,
            false,
            out.as_mut_ptr(),
            4,
            &mut kept,
        )
    };
    assert_eq!((n, kept), (0, PnPruneKept::default()));
}

#[test]
fn the_hole_table_through_the_abi() {
    unsafe {
        let h = pn_mem_holes_new();
        pn_mem_holes_add(h, 100, 200);
        pn_mem_holes_add(h, 300, 400);
        let mut n = 0usize;
        let r = pn_mem_holes_ranges(h, &mut n);
        assert_eq!(
            core::slice::from_raw_parts(r, n),
            &[
                PnMemRange { lo: 100, hi: 200 },
                PnMemRange { lo: 300, hi: 400 }
            ]
        );
        assert_eq!(
            (
                pn_mem_holes_len(h),
                pn_mem_holes_find(h, 150),
                pn_mem_holes_find(h, 200)
            ),
            (2, 0, 1)
        );
        assert!(
            pn_mem_holes_over(h, 150, 160)
                && !pn_mem_holes_over(h, 200, 300)
                && pn_mem_holes_covers(h, 310, 390)
        );
        assert_eq!(pn_mem_holes_bytes(h), 200);
        let (mut lo, mut hi) = (0u64, 0u64);
        assert!(pn_mem_holes_piece(h, 0, 1000, 250, &mut lo, &mut hi) && (lo, hi) == (200, 300));
        assert!(!pn_mem_holes_piece(h, 0, 1000, 150, &mut lo, &mut hi));
        let mut i = pn_mem_holes_find(h, 150);
        let mut got = Vec::new();
        while pn_mem_holes_next_hole(h, 150, 350, &mut i, &mut lo, &mut hi) {
            got.push((lo, hi));
        }
        assert_eq!(got, vec![(150, 200), (300, 350)]);
        let mut at = 0u64;
        let mut parts = Vec::new();
        while pn_mem_holes_next_piece(h, 0, 500, &mut at, &mut lo, &mut hi) {
            parts.push((lo, hi));
        }
        assert_eq!((parts, at), (vec![(0, 100), (200, 300), (400, 500)], 500));
        let mut out = core::ptr::null_mut();
        let k = pn_mem_holes_copy(h, 150, 350, &mut out);
        assert_eq!(
            core::slice::from_raw_parts(out, k),
            &[
                PnMemRange { lo: 150, hi: 200 },
                PnMemRange { lo: 300, hi: 350 }
            ]
        );
        pn_mem_ranges_free(out, k);
        assert!(pn_mem_holes_copy(h, 200, 300, &mut out) == 0 && out.is_null());
        assert_eq!(
            pn_mem_holes_release(h, 1000, 2000, 1500, 1600, true, &mut lo, &mut hi),
            PN_MEM_HOLE_ADDED
        );
        assert_eq!((lo, hi), (1500, 1600));
        assert_eq!(
            pn_mem_holes_release(h, 1000, 2000, 0, 3000, false, &mut lo, &mut hi),
            PN_MEM_HOLE_GO
        );
        assert_eq!(
            pn_mem_holes_release(h, 1000, 2000, 2000, 3000, true, &mut lo, &mut hi),
            PN_MEM_HOLE_NONE
        );
        pn_mem_holes_cut(h, 0, 5000);
        assert_eq!(pn_mem_holes_bytes(h), 0);
        pn_mem_holes_free(h);
        let null = core::ptr::null_mut();
        assert!(
            !pn_mem_holes_over(null, 0, 10)
                && pn_mem_holes_bytes(null) == 0
                && pn_mem_holes_len(null) == 0
        );
        assert!(
            pn_mem_holes_piece(null, 10, 20, 15, &mut lo, &mut hi) && (lo, hi) == (10, 20),
            "no table: the whole segment"
        );
        assert_eq!(
            pn_mem_holes_release(null, 10, 20, 0, 30, true, &mut lo, &mut hi),
            PN_MEM_HOLE_GO
        );
        pn_mem_holes_add(null, 1, 2);
        pn_mem_holes_free(null);
    }
}

#[test]
fn the_guest_map_through_the_abi() {
    unsafe {
        assert_eq!(
            core::mem::size_of::<PnMemGsAnswer>(),
            56,
            "seven u64, as in pn_memory.h"
        );
        let mut o = PnMemGsAnswer::default();
        let holes = pn_mem_holes_new();
        pn_mem_gs_insert(0x7000_0000, 0x7001_0000, 3, 0x9_0000_0000, 30, 0x1234);
        pn_mem_gs_insert(0x7002_0000, 0x7003_0000, 4, 0, 40, 0);
        assert_eq!(
            pn_mem_gs_lookup(core::ptr::null(), 0x7000_0100, &mut o),
            PN_MEM_GS_PART
        );
        assert_eq!(
            (o.lo, o.hi, o.boff, o.buf, o.bda, o.mem, o.shadow),
            (0x7000_0000, 0x7001_0000, 0, 3, 0x9_0000_0000, 30, 0x1234)
        );
        assert_eq!(pn_mem_gs_lookup(holes, 0x7001_8000, &mut o), PN_MEM_GS_GAP);
        assert_eq!(
            (o.lo, o.hi, o.buf),
            (0x7001_0000, 0x7002_0000, 0),
            "the gap between the two"
        );
        pn_mem_holes_add(holes, 0x7000_4000, 0x7000_5000);
        assert_eq!(
            pn_mem_gs_lookup(holes, 0x7000_4800, core::ptr::null_mut()),
            PN_MEM_GS_HOLE
        );
        assert_eq!(pn_mem_gs_lookup(holes, 0x7000_5000, &mut o), PN_MEM_GS_PART);
        assert_eq!(
            (o.lo, o.hi, o.boff, o.bda),
            (0x7000_5000, 0x7001_0000, 0x5000, 0x9_0000_5000),
            "the part after the hole: its buffer offset and device address that far in"
        );
        assert_eq!(pn_mem_gs_lookup(holes, 0x7002_0000, &mut o), PN_MEM_GS_PART);
        assert_eq!(
            (o.boff, o.bda),
            (0, 0),
            "a segment without a device address"
        );
        assert!(
            !pn_mem_gs_remove_run(0x7000_0000, 0x7003_0000, 3),
            "two went, not three"
        );
        assert_eq!(pn_mem_gs_lookup(holes, 0x7002_0000, &mut o), PN_MEM_GS_GAP);
        pn_mem_gs_insert(0x7000_0000, 0x7001_0000, 3, 0, 0, 0);
        assert!(
            pn_mem_gs_remove_run(0x7000_0000, 0x7000_0001, 1),
            "detach: the one at lo"
        );
        assert!(
            !pn_mem_gs_remove_run(0x7000_0000, 0x7000_0001, 1),
            "a segment the map did not have"
        );
        assert_eq!(pn_mem_gs_lookup(holes, 0x7000_0000, &mut o), PN_MEM_GS_GAP);
        pn_mem_holes_free(holes);
    }
}

#[test]
fn the_window_table_through_the_abi() {
    unsafe {
        let mut why = [0 as core::ffi::c_char; 160];
        let (lo, hi) = (0x6e00_0000_0000u64, 0x6e00_0000_0000u64 + (2 << 20));
        assert!(pn_mem_vw_admit(
            lo,
            hi,
            PN_MEM_VW_MIRROR,
            why.as_mut_ptr(),
            why.len()
        ));
        let w = pn_mem_vw_add(lo, hi, PN_MEM_VW_MIRROR, 0x77);
        assert!(w >= 0);
        assert_eq!(pn_mem_vw_find(lo + 0x1000, 0x1000), w);
        let mut info = PnVwInfo::default();
        assert!(pn_mem_vw_window(w, &mut info));
        assert_eq!(
            (info.lo, info.hi, info.buf, info.mirror, info.pieces),
            (lo, hi, 0x77, true, 0)
        );
        assert!(!pn_mem_vw_window(-1, &mut info) && !pn_mem_vw_window(9999, core::ptr::null_mut()));
        assert!(pn_mem_vw_stale(w, 3, 4));
        pn_mem_vw_piece(lo, 1 << 20, 5, 0, 4 << 20, 6);
        assert_eq!(
            pn_mem_vw_commit(w, 3, 4, why.as_mut_ptr(), why.len()),
            0,
            "a mirror binds nothing"
        );
        assert!(!pn_mem_vw_stale(w, 3, 4));
        assert!(!pn_mem_vw_bind(0, core::ptr::null_mut()));
        assert_eq!(
            pn_mem_vw_copies(w, 1),
            2,
            "the piece, then zeros to the end"
        );
        let mut c = PnVwCopy::default();
        assert!(
            pn_mem_vw_copy(0, &mut c)
                && pn_mem_vw_copy(1, core::ptr::null_mut())
                && !pn_mem_vw_copy(2, &mut c)
        );
        assert_eq!((c.src, c.src_off, c.dst_off, c.size), (6, 0, 0, 1 << 20));
        pn_mem_vw_copied(w, 1);
        assert_eq!(pn_mem_vw_copies(w, 1), 0);
        assert_eq!(pn_mem_vw_commit(-1, 0, 0, why.as_mut_ptr(), why.len()), -1);
        let text = core::ffi::CStr::from_ptr(why.as_ptr()).to_string_lossy();
        assert_eq!(text, "no such window");

        // Null pointer safety for decide_mirror
        let null_plan = pn_mem_vw_decide_mirror(core::ptr::null());
        assert!(!null_plan.allow_mirror && !null_plan.auto_triggered);
        assert_eq!(null_plan.reason, PnVwMirrorReason::Disabled);

        let inp = PnVwAutoIn {
            vmirror_live: -1,
            sparse_ok: false,
            is_replay_thread: true,
            is_rw: false,
            mem_strategy: PnMemChoice::PlacedMap,
            ram_tier: PnRamTier::LowMem,
            sparse_refused: false,
        };
        let plan = pn_mem_vw_decide_mirror(&inp);
        assert!(plan.allow_mirror && plan.auto_triggered);
        assert_eq!(plan.mirror_cap_bytes, PN_MEM_VW_MIRROR_CAP_LOW);
        assert_eq!(plan.reason, PnVwMirrorReason::AutoNoSparse);

        // admit_cap enforces caller cap and reports the tier cap in text
        assert!(!pn_mem_vw_admit_cap(
            0x7000_0000_0000,
            0x7000_0000_0000 + (130 << 20),
            PN_MEM_VW_MIRROR,
            PN_MEM_VW_MIRROR_CAP_LOW,
            why.as_mut_ptr(),
            why.len()
        ));
        assert_eq!(
            core::ffi::CStr::from_ptr(why.as_ptr()).to_string_lossy(),
            "the mirrors would hold more than 128 MiB"
        );
        assert!(pn_mem_vw_admit_mirror_cap(
            0x7000_0000_0000,
            0x7000_0000_0000 + (2 << 20),
            PN_MEM_VW_MIRROR_CAP_MID,
            why.as_mut_ptr(),
            why.len()
        ));

        // Sparse window granule refusal returns -2 and demote_to_mirror converts in place
        let slo = 0x7100_0000_0000u64;
        let sw = pn_mem_vw_add(slo, slo + (4 << 20), PN_MEM_VW_SPARSE, 0xaa);
        assert!(sw >= 0 && pn_mem_vw_stale(sw, 9, 9));
        pn_mem_vw_piece(slo + 0x1000, 0x1000, 1, 0, 4 << 20, 2);
        assert_eq!(pn_mem_vw_commit(sw, 9, 9, why.as_mut_ptr(), why.len()), -2);
        assert_eq!(pn_mem_vw_demote_to_mirror(-1, 0xcc), 0);
        assert_eq!(pn_mem_vw_demote_to_mirror(i32::MAX, 0xcc), 0);
        assert_eq!(pn_mem_vw_demote_to_mirror(sw, 0xbb), 0xaa);
        assert_eq!(pn_mem_vw_demote_to_mirror(sw, 0xcc), 0);
        assert!(pn_mem_vw_window(sw, &mut info) && info.mirror && info.buf == 0xbb);

        // Pool policy B1 helpers through C ABI
        assert_eq!(
            pn_mem_pool_part_min(1024, false, PnRamTier::LowMem),
            256 << 20
        );
        assert_eq!(pn_mem_join_floor_mb(PnRamTier::LowMem), 128);
        assert_eq!(pn_mem_join_floor_mb(PnRamTier::Mid), 256);

        // RW mirror gather/dirty/scatter/invalidate cycle through C ABI
        assert_eq!(pn_mem_vw_rw_win_cap(PnRamTier::LowMem), 64 << 20);
        assert_eq!(pn_mem_vw_rw_win_cap(PnRamTier::Mid), 128 << 20);
        assert_eq!(pn_mem_vw_rw_win_cap(PnRamTier::High), 128 << 20);
        assert!(!pn_mem_vw_any_dirty());
        let rlo = 0x7200_0000_0000u64;
        let rw = pn_mem_vw_add(rlo, rlo + (4 << 20), PN_MEM_VW_MIRROR, 0xdd);
        assert!(rw >= 0 && pn_mem_vw_stale(rw, 11, 12));
        pn_mem_vw_piece_phys(rlo, 1 << 20, 10, 0x1000, 4 << 20, 20, 0x3_0000_1000);
        assert_eq!(pn_mem_vw_commit(rw, 11, 12, why.as_mut_ptr(), why.len()), 0);
        assert!(pn_mem_vw_need_gather(rw, true));
        assert_eq!(pn_mem_vw_plan_gather(rw), 2);
        pn_mem_vw_mark_gathered(rw);
        assert!(!pn_mem_vw_need_gather(rw, true));
        pn_mem_vw_mark_dirty(rw, rlo + 0x2000, 0x4000);
        assert!(pn_mem_vw_any_dirty());
        assert_eq!(pn_mem_vw_plan_scatter_all(), 1);
        assert!(!pn_mem_vw_any_dirty());
        let mut sc = PnVwScatter::default();
        assert!(pn_mem_vw_scatter(0, &mut sc));
        assert_eq!(pn_mem_vw_scatter_src(0), 0xdd);
        assert_eq!(
            sc,
            PnVwScatter {
                dst_buf: 20,
                dst_off: 0x3000,
                src_off: 0x2000,
                size: 0x4000,
                phys_addr: 0x3_0000_3000,
            }
        );
        assert!(!pn_mem_vw_scatter(1, &mut sc));
        pn_mem_vw_invalidate_gathered();
        assert!(pn_mem_vw_need_gather(rw, true));
        assert!(!pn_mem_linger_evict_for_cover(
            0x1000, 0x3000, 0x1000, 0x3000
        ));
        assert!(!pn_mem_linger_evict_for_cover(
            0x0000, 0x1000, 0x1000, 0x3000
        ));
        assert!(pn_mem_linger_evict_for_cover(
            0x1000, 0x2000, 0x1000, 0x3000
        ));
        assert!(pn_mem_linger_evict_for_cover(
            0x0000, 0x2000, 0x1000, 0x3000
        ));
        assert!(pn_mem_linger_evict_for_cover(
            0x2000, 0x4000, 0x1000, 0x3000
        ));
    }
}
