// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Pure render-pass and draw-input helpers ported from vka_dloop.h, vka_draw_range.h,
// vka_imgstore.h, and vka_bindprog.h.

/// `NVN_SHADER_STAGE_COMPUTE_BIT`: its own binding, never a graphics stage.
pub const PN_RG_BINDPROG_COMPUTE: u32 = 0x20;

/// Action for a draw that samples the open pass's depth attachment (`vka_dloop.h`).
#[repr(i32)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum PnRgDreadAct {
    #[default]
    None = 0,
    Mark = 1,
    Keep = 2,
}

/// Decide whether a depth-sampling draw marks `R.dread` or keeps the pass open in a feedback loop.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_dloop_action(
    ds: bool,
    dw_d: bool,
    fb_loop: bool,
    dloop_keep: bool,
) -> PnRgDreadAct {
    if !ds {
        PnRgDreadAct::None
    } else if dw_d && (fb_loop || dloop_keep) {
        PnRgDreadAct::Keep
    } else {
        PnRgDreadAct::Mark
    }
}

/// Decide whether a draw sampling the open pass's depth/stencil attachment after the pass wrote it
/// must end the pass first (`DM_VK_DEPTH_FEEDBACK_SPLIT`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_dfeed_split(ds: bool, dwrote: bool, act: PnRgDreadAct, on: bool) -> bool {
    on && ds && dwrote && act != PnRgDreadAct::Keep
}

/// Byte span covered by `n` indirect draw argument records separated by `stride` bytes.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_arg_span(n: u32, stride: u32, record_bytes: u32) -> u64 {
    if n == 0 {
        0
    } else {
        ((n - 1) as u64)
            .saturating_mul(stride as u64)
            .saturating_add(record_bytes as u64)
    }
}

/// Index count produced by host-side expansion (`expand == 1`: quads as triangles; 2: line loop; 3: a triangle list with
/// restarts, at most as many as it has, [`pn_rg_restarted_triangles`] says how many).
/// Returns 0 if empty or the result does not fit in `u32`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_expanded_count(expand: i32, count: u32) -> u32 {
    let n = match expand {
        1 => u64::from(count / 4) * 6,
        3 => u64::from(count),
        _ => u64::from(count) + 1,
    };
    if count != 0 && n <= u32::MAX as u64 {
        n as u32
    } else {
        0
    }
}

/// Writes the 32-bit indices of a primitive Vulkan has no topology for: `count` vertices as quads (`expand` 1: two triangles
/// each) or as a line loop closed by its first vertex, [`pn_rg_expanded_count`] of them. `src` holds the draw's own indices of
/// `size` bytes (1, 2, else 4); null: the vertices from `base` on.
///
/// # Safety
/// `src` must be null or hold `count` indices, and `out` have room for the expanded count.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_expand_indices(
    expand: i32,
    src: *const u8,
    size: u32,
    base: u32,
    count: u32,
    out: *mut u32,
) {
    let index = |i: u32| {
        let at = i as usize;
        // SAFETY: `i` is below `count`; the guest's bytes may lie unaligned.
        match size {
            _ if src.is_null() => base.wrapping_add(i),
            1 => u32::from(unsafe { src.add(at).read() }),
            2 => u32::from(unsafe { src.cast::<u16>().add(at).read_unaligned() }),
            _ => unsafe { src.cast::<u32>().add(at).read_unaligned() },
        }
    };
    // SAFETY: the caller has room for as many as `pn_rg_expanded_count` says, which both loops write.
    let put = |i: usize, v: u32| unsafe { out.add(i).write(v) };
    if expand == 1 {
        for quad in 0..count / 4 {
            for (j, corner) in [0, 1, 2, 0, 2, 3].into_iter().enumerate() {
                put(6 * quad as usize + j, index(4 * quad + corner));
            }
        }
    } else {
        for i in 0..count {
            put(i as usize, index(i));
        }
        put(count as usize, index(0));
    }
}

/// Writes the triangles of a list that restarts as 32-bit indices, and returns how many indices they are. The index
/// `restart` ends the triangle begun before it and is no corner itself; a triangle cut short by it or by the end is left
/// out. `src` holds the draw's `count` indices of `size` bytes (1, 2, else 4), compared as they are, before the base vertex.
///
/// # Safety
/// `src` must hold `count` indices, and `out` have room for as many.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_restarted_triangles(
    src: *const u8,
    size: u32,
    count: u32,
    restart: u32,
    out: *mut u32,
) -> u32 {
    /// `N` bytes an index
    unsafe fn run<const N: usize>(
        src: *const u8,
        count: usize,
        restart: u32,
        out: *mut u32,
        index: impl Fn([u8; N]) -> u32,
    ) -> u32 {
        let (mut corners, mut have, mut written) = ([0; 3], 0, 0);
        for i in 0..count {
            // SAFETY: `i` is below `count`.
            let v = index(unsafe { src.add(i * N).cast::<[u8; N]>().read() });
            if v == restart {
                have = 0;
                continue;
            }
            corners[have] = v;
            have += 1;
            if have == 3 {
                // SAFETY: no more indices are written than were read.
                unsafe { out.add(written).cast::<[u32; 3]>().write(corners) };
                written += 3;
                have = 0;
            }
        }
        written as u32
    }
    let count = count as usize;
    // SAFETY: as the caller's.
    unsafe {
        match size {
            1 => run(src, count, restart, out, |[b]| b.into()),
            2 => run(src, count, restart, out, |b| u16::from_ne_bytes(b).into()),
            _ => run(src, count, restart, out, u32::from_ne_bytes),
        }
    }
}

/// Check whether an open render pass can keep its colour storeOps across a draw (`vka_imgstore.h`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_keeps_color_store(c_load: u8, c_dc: u8, rmask: u8, img_mask: u8) -> bool {
    (c_dc & rmask) == 0 && (c_load & !c_dc & img_mask & !rmask) == 0
}

/// Return the graphics stage bits whose binding a `BindProgram` record replaces (`vka_bindprog.h`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_bindprog_mask(
    stages: u32,
    prog: bool,
    known: bool,
    has_vs: bool,
    has_mesh: bool,
) -> u32 {
    let mut m = stages & !PN_RG_BINDPROG_COMPUTE;
    if prog && known && !has_vs && !has_mesh {
        m &= !1;
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dloop_and_dfeed_split_matrix() {
        for ds in [false, true] {
            for dw_d in [false, true] {
                for fb in [false, true] {
                    for keep in [false, true] {
                        let got = pn_rg_dloop_action(ds, dw_d, fb, keep);
                        let want = if !ds {
                            PnRgDreadAct::None
                        } else if dw_d && (fb || keep) {
                            PnRgDreadAct::Keep
                        } else {
                            PnRgDreadAct::Mark
                        };
                        assert_eq!(got, want);
                    }
                }
            }
        }
        assert_eq!(
            pn_rg_dloop_action(true, true, false, false),
            PnRgDreadAct::Mark
        );
        assert_eq!(
            pn_rg_dloop_action(true, true, false, true),
            PnRgDreadAct::Keep
        );
        assert_eq!(
            pn_rg_dloop_action(true, false, false, true),
            PnRgDreadAct::Mark
        );
        assert_eq!(
            pn_rg_dloop_action(true, false, true, true),
            PnRgDreadAct::Mark
        );

        for ds in [false, true] {
            for wr in [false, true] {
                for a in [PnRgDreadAct::None, PnRgDreadAct::Mark, PnRgDreadAct::Keep] {
                    for on in [false, true] {
                        assert_eq!(
                            pn_rg_dfeed_split(ds, wr, a, on),
                            on && ds && wr && a != PnRgDreadAct::Keep
                        );
                    }
                }
            }
        }
        assert!(pn_rg_dfeed_split(
            true,
            true,
            pn_rg_dloop_action(true, false, true, false),
            true
        ));
        assert!(pn_rg_dfeed_split(
            true,
            true,
            pn_rg_dloop_action(true, false, false, false),
            true
        ));
        assert!(!pn_rg_dfeed_split(
            true,
            false,
            pn_rg_dloop_action(true, false, true, false),
            true
        ));
        assert!(!pn_rg_dfeed_split(
            true,
            true,
            pn_rg_dloop_action(true, true, true, false),
            true
        ));
        assert!(!pn_rg_dfeed_split(
            true,
            true,
            pn_rg_dloop_action(true, true, false, true),
            true
        ));
        assert!(pn_rg_dfeed_split(
            true,
            true,
            pn_rg_dloop_action(true, true, false, false),
            true
        ));
        assert!(!pn_rg_dfeed_split(
            false,
            true,
            pn_rg_dloop_action(false, true, true, true),
            true
        ));
        assert!(!pn_rg_dfeed_split(true, true, PnRgDreadAct::Mark, false));
    }

    #[test]
    fn draw_range_bounds() {
        assert_eq!(pn_rg_arg_span(1, 64, 20), 20);
        assert_eq!(pn_rg_arg_span(3, 64, 20), 148);
        assert_eq!(pn_rg_arg_span(65536, 65537, 16), 0x1_0000_000f);
        assert_eq!(pn_rg_arg_span(0, 64, 20), 0);

        assert_eq!(pn_rg_expanded_count(1, 3), 0);
        assert_eq!(pn_rg_expanded_count(1, 9), 12);
        let last_quad = (u32::MAX / 6) * 4;
        assert_eq!(pn_rg_expanded_count(1, last_quad + 3), (u32::MAX / 6) * 6);
        assert_eq!(pn_rg_expanded_count(1, last_quad + 4), 0);
        assert_eq!(pn_rg_expanded_count(2, 0), 0);
        assert_eq!(pn_rg_expanded_count(2, 4), 5);
        assert_eq!(pn_rg_expanded_count(2, u32::MAX - 1), u32::MAX);
        assert_eq!(pn_rg_expanded_count(2, u32::MAX), 0);
        assert_eq!(pn_rg_expanded_count(3, 7), 7);
        assert_eq!(pn_rg_expanded_count(3, u32::MAX), u32::MAX);
    }

    #[test]
    fn a_restarted_list_keeps_its_whole_triangles() {
        const R: u32 = 0xff;
        let cases: [(&[u32], &[u32]); 9] = [
            (&[1, 2, 3, 4, 5, 6], &[1, 2, 3, 4, 5, 6]),
            (&[1, 2, 3, R, 4, 5, 6], &[1, 2, 3, 4, 5, 6]),
            (&[R, R, 1, 2, 3, R], &[1, 2, 3]),
            (&[1, R, 2, 3, 4], &[2, 3, 4]),
            (&[1, 2, R, 3, 4, 5, R, 6], &[3, 4, 5]),
            (&[1, 2, 3, 4, 5], &[1, 2, 3]),
            (&[1, 2, R, 3, 4], &[]),
            (&[R], &[]),
            (&[], &[]),
        ];
        for (list, want) in cases {
            for size in [1, 2, 4] {
                // the bytes one off, as a guest's may lie
                let mut src = vec![0];
                for i in list {
                    src.extend(&i.to_le_bytes()[..size]);
                }
                let mut out = vec![0xdead; list.len() + 1];
                // SAFETY: the source holds the list and `out` has the room.
                let n = unsafe {
                    pn_rg_restarted_triangles(
                        src.as_ptr().add(1),
                        size as u32,
                        list.len() as u32,
                        R,
                        out.as_mut_ptr(),
                    )
                };
                assert_eq!(&out[..n as usize], want, "{list:?}, {size} bytes");
                assert!(out[n as usize..].iter().all(|i| *i == 0xdead));
            }
        }
    }

    #[test]
    fn quads_and_line_loops_are_written_out() {
        let expand = |kind, src: Option<&[u8]>, size, base, count| {
            let mut out = vec![0; pn_rg_expanded_count(kind, count) as usize];
            let src = src.map_or(std::ptr::null(), <[u8]>::as_ptr);
            // SAFETY: the sources hold `count` indices and `out` has the room.
            unsafe { pn_rg_expand_indices(kind, src, size, base, count, out.as_mut_ptr()) };
            out
        };
        assert_eq!(
            expand(1, None, 4, 10, 9),
            [10, 11, 12, 10, 12, 13, 14, 15, 16, 14, 16, 17]
        );
        assert_eq!(expand(2, None, 4, 10, 3), [10, 11, 12, 10]);
        assert_eq!(expand(2, Some(&[7, 8, 9]), 1, 10, 3), [7, 8, 9, 7]);
        let shorts: Vec<u8> = [1u16, 300, 2, 5]
            .iter()
            .flat_map(|i| i.to_ne_bytes())
            .collect();
        assert_eq!(expand(1, Some(&shorts), 2, 0, 4), [1, 300, 2, 1, 2, 5]);
        let words: Vec<u8> = [70_000u32, 1]
            .iter()
            .flat_map(|i| i.to_ne_bytes())
            .collect();
        assert_eq!(expand(2, Some(&words), 4, 0, 2), [70_000, 1, 70_000]);
    }

    #[test]
    fn imgstore_color_store_rules() {
        assert!(pn_rg_keeps_color_store(0x1, 0x1, 0x0, 0x1));
        assert!(!pn_rg_keeps_color_store(0x1, 0x1, 0x1, 0x0));
        assert!(!pn_rg_keeps_color_store(0x1, 0x1, 0x1, 0x1));
        assert!(pn_rg_keeps_color_store(0x1, 0x0, 0x1, 0x0));
        assert!(!pn_rg_keeps_color_store(0x1, 0x0, 0x0, 0x1));
        assert!(pn_rg_keeps_color_store(0x1, 0x0, 0x1, 0x1));
        assert!(pn_rg_keeps_color_store(0x0, 0x0, 0x0, 0x1));
        assert!(pn_rg_keeps_color_store(0x1, 0x0, 0x0, 0x2));
        assert!(pn_rg_keeps_color_store(0x3, 0x2, 0x1, 0x2));
        assert!(!pn_rg_keeps_color_store(0x3, 0x2, 0x2, 0x0));
    }

    #[test]
    fn bindprog_stage_masks() {
        fn bind(bst: &mut [i32; 8], prog: i32, stages: u32, has_vs: bool) {
            let m = pn_rg_bindprog_mask(stages, prog != 0, true, has_vs, false);
            for (st, slot) in bst.iter_mut().enumerate() {
                if st != 5 && (m >> st) & 1 != 0 {
                    *slot = prog;
                }
            }
        }
        assert_eq!(pn_rg_bindprog_mask(0x1f, true, true, true, false), 0x1f);
        assert_eq!(pn_rg_bindprog_mask(0x3, true, true, true, false), 0x3);
        assert_eq!(pn_rg_bindprog_mask(0x1f, true, true, false, false), 0x1e);
        assert_eq!(pn_rg_bindprog_mask(0x2, true, true, false, false), 0x2);
        assert_eq!(pn_rg_bindprog_mask(0x2, false, false, false, false), 0x2);
        assert_eq!(pn_rg_bindprog_mask(0x1f, false, false, false, false), 0x1f);
        assert_eq!(pn_rg_bindprog_mask(0x1f, true, false, false, false), 0x1f);
        assert_eq!(pn_rg_bindprog_mask(0xc3, true, true, false, true), 0xc3);
        assert_eq!(pn_rg_bindprog_mask(0x20, true, true, false, false), 0);
        assert_eq!(pn_rg_bindprog_mask(0x3f, true, true, false, false), 0x1e);

        let mut bst = [0i32; 8];
        for _ in 0..3 {
            bind(&mut bst, 1, 0x1f, true);
            bind(&mut bst, 2, 0x1f, false);
            assert_eq!(&bst[..5], &[1, 2, 2, 2, 2]);
        }
        bst[3] = 9;
        bind(&mut bst, 3, 0x1f, true);
        bind(&mut bst, 2, 0x1f, false);
        assert_eq!((bst[0], bst[1], bst[3]), (3, 2, 2));
        bind(&mut bst, 4, 0x1f, true);
        bind(&mut bst, 0, 0x2, false);
        assert_eq!((bst[0], bst[1]), (4, 0));
    }
}
