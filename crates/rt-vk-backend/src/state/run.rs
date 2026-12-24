// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Consume consecutive state records without crossing the replay boundary for each one.
//! The caller keeps the ordinary path when it needs to observe individual records.

use super::PnVkbState;
use rt_ir::*;

/// State handled entirely by PnVkbState::take. The literal lets cbindgen emit the same mask for C.
/// Programs, pools and deferred texture handles need the host. Vertex attributes use the
/// submission's whole-attribute switch. OP_TF_STATE has work beyond binding the feedback buffers.
pub const PN_VKB_STATE_OPS: u64 = 0x0237_e90a_01de_a800;

const _: () = assert!(PN_VKB_STATE_OPS & crate::diag::PN_VKB_WORK_OPS == 0);

/// The first record still to replay and the number taken for the render graph's record index.
#[repr(C)]
pub struct PnVkbStateRun {
    pub next: *const u8,
    pub count: u32,
}

/// Apply state in order, keeping the regular handler's stamps and range checks. Stop before
/// control flow, work, host-assisted state or a bad header, leaving it to the ordinary replay.
///
/// # Safety
/// `state` is the queue's initialised, exclusively held state. `p` starts a readable command
/// list with first header (`op`, `size`). As for single-record replay, each accepted record
/// must hold its aligned payload (including counted data) and be followed by a readable header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_state_run(
    state: *mut PnVkbState,
    mut p: *const u8,
    mut op: u32,
    mut size: u32,
) -> PnVkbStateRun {
    // SAFETY: the replay owns this queue until the run returns.
    let state = unsafe { &mut *state };
    let mut count = 0u32;
    while op < 64 && PN_VKB_STATE_OPS >> op & 1 != 0 {
        if size & 7 != 0 || size < OP_MIN_SIZE[op as usize] {
            break;
        }
        // SAFETY: the current record and its successor's header are readable by contract.
        // Only OP_BIND_VATTR uses whole_attributes, and it always goes through the host.
        unsafe {
            if !state.take(op, p.add(8).cast(), false) {
                break;
            }
            p = p.add(size as usize);
            [op, size] = p.cast::<[u32; 2]>().read_unaligned();
        }
        count = count.wrapping_add(1);
    }
    PnVkbStateRun { next: p, count }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPS: &[u32] = &[
        OP_VIEWPORTS,
        OP_DEPTH_RANGE,
        OP_BIND_STATE,
        OP_BIND_VSTREAM,
        OP_BIND_VBUF,
        OP_BIND_UBO,
        OP_BIND_SSBO,
        OP_BIND_SAMP,
        OP_STENCIL,
        OP_POLY_OFFSET,
        OP_BLEND_COLOR,
        OP_BIND_IMG,
        OP_DEPTH_CLAMP,
        OP_TF_BIND,
        OP_RAST_DISCARD,
        OP_VP_SWIZZLE,
        OP_BIND_TEX1,
        OP_PRIM_RESTART,
        OP_BIND_UBO_SMALL,
        OP_BIND_VBUF1,
        OP_ALPHA_REF,
        OP_PUSH_CONST,
        OP_PATCH_SIZE,
    ];

    fn header(op: u32, size: u32) -> u64 {
        u64::from(op) | (u64::from(size) << 32)
    }

    fn run(state: &mut PnVkbState, words: &[u64]) -> (usize, u32) {
        let p = words.as_ptr().cast::<u8>();
        // SAFETY: the test lists are aligned and terminate in a header the run must leave alone.
        let r = unsafe { pn_vkb_state_run(state, p, words[0] as u32, (words[0] >> 32) as u32) };
        (r.next.addr() - p.addr(), r.count)
    }

    #[test]
    fn only_plain_state_is_taken() {
        let mut mask = 0;
        let mut words = Vec::new();
        for &op in OPS {
            mask |= 1u64 << op;
            assert_eq!(OP_FLAGS[op as usize], 0);
            words.push(header(op, 400));
            words.extend([0; 49]);
        }
        assert_eq!(mask, PN_VKB_STATE_OPS);
        words.push(header(OP_END, 8));
        assert_eq!(
            run(&mut PnVkbState::fresh(), &words),
            (400 * OPS.len(), OPS.len() as u32)
        );
    }

    #[test]
    fn stops_at_every_other_op_and_preserves_order() {
        let mut state = PnVkbState::fresh();
        for stop in (0..64).chain([64, u32::MAX]).filter(|op| !OPS.contains(op)) {
            let words = [
                header(OP_PATCH_SIZE, 16),
                4,
                header(OP_BIND_VBUF1, 24),
                32 << 32,
                1234,
                header(OP_PATCH_SIZE, 16),
                7,
                header(stop, 400),
                header(OP_PATCH_SIZE, 16),
                9,
            ];
            assert_eq!(run(&mut state, &words), (56, 3));
            assert_eq!(state.patch, 7);
            assert_eq!((state.vbuf[0].addr, state.vbuf[0].size), (1234, 32));
        }
    }

    #[test]
    fn malformed_header_is_left_to_the_caller() {
        for size in [0, 7, 8, 16, 25] {
            let words = [header(OP_PATCH_SIZE, 16), 5, header(OP_BIND_VBUF1, size)];
            assert_eq!(run(&mut PnVkbState::fresh(), &words), (16, 1));
            assert_eq!(run(&mut PnVkbState::fresh(), &words[2..]), (0, 0));
        }
    }
}
