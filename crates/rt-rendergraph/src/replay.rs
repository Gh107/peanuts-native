// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Mesh look-ahead boundaries and replay counters, owned by the replay thread.
use rt_ir::*;
use std::fmt::Write;

#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_mesh_stop(op: u32) -> i32 {
    match op {
        OP_END | OP_JUMP | OP_BEGIN | OP_CALL | OP_DRAW | OP_DRAW_IDX | OP_SCISSOR
        | OP_COPY_STRIDE | OP_CLEAR_COLOR | OP_CLEAR_DS | OP_REPORT_COUNTER | OP_RESET_COUNTER
        | OP_FENCE_SYNC | OP_VIEWPORTS | OP_DEPTH_RANGE | OP_BIND_PROGRAM | OP_BIND_STATE
        | OP_BIND_VATTR | OP_BIND_VSTREAM | OP_BIND_VBUF | OP_BIND_VBUF1 | OP_BIND_UBO
        | OP_BIND_UBO_SMALL | OP_BIND_SSBO | OP_BIND_TEX | OP_BIND_TEX1 | OP_BIND_SAMP
        | OP_BIND_IMG | OP_STENCIL | OP_POLY_OFFSET | OP_SET_TEX_POOL | OP_SET_SAMP_POOL
        | OP_BLEND_COLOR | OP_DEPTH_CLAMP | OP_TF_BIND | OP_TF_STATE | OP_RAST_DISCARD
        | OP_VP_SWIZZLE | OP_PRIM_RESTART | OP_ALPHA_REF | OP_PUSH_CONST | OP_PATCH_SIZE
        | OP_DISCARD | OP_TILED_CACHE => -1,
        OP_BARRIER => 0,
        OP_UPDATE_UB => 1,
        OP_SET_RT => 2,
        OP_DISPATCH => 3,
        OP_CLEAR_BUF | OP_CLEAR_TEX | OP_COPY_B2B | OP_COPY_B2T | OP_COPY_T2B | OP_COPY_T2T => 4,
        OP_WAIT_EVENT | OP_WAIT_SYNC | OP_SIGNAL_EVENT => 5,
        OP_RENDER_COND => 6,
        _ => 7,
    }
}

#[derive(Default)]
#[repr(C)]
pub struct PnReplayStats {
    pub stops: [u64; 10],
    pub discard: [u64; 9],
    pub in_pass: u64,
    pub tiled: [u64; 7],
}

impl PnReplayStats {
    fn report(&self, frames: f64) -> String {
        let mut s = String::new();
        if frames <= 0.0 {
            return s;
        }
        let dn: u64 = self.discard.iter().sum();
        let tn: u64 = self.tiled.iter().sum();
        if dn != 0 || tn != 0 {
            let percent = 100.0 * self.in_pass as f64 / dn.max(1) as f64;
            let _ = write!(
                s,
                "discard census per frame: {:.2} discards ({percent:.0} % in an open pass):",
                dn as f64 / frames
            );
            for (i, n) in self.discard.iter().enumerate() {
                if *n == 0 {
                    continue;
                }
                if i == 8 {
                    s.push_str(" depth-stencil");
                } else {
                    let _ = write!(s, " colour {i}");
                }
                let _ = write!(s, " {:.2}", *n as f64 / frames);
            }
            let _ = write!(s, "; {:.2} tiled cache actions:", tn as f64 / frames);
            for (label, n) in [
                "other",
                "enable",
                "disable",
                "flush",
                "flush-no-tiling",
                "binning-on",
                "binning-off",
            ]
            .into_iter()
            .zip(self.tiled)
            {
                if n != 0 {
                    let _ = write!(s, " {label} {:.2}", n as f64 / frames);
                }
            }
        }
        if self.stops != [0; 10] {
            if !s.is_empty() {
                s.push('\n');
            }
            s.push_str("mesh look-ahead stops per frame:");
            for (label, n) in [
                "barrier",
                "inline update",
                "render targets",
                "dispatch",
                "copy / clear",
                "wait / event",
                "render condition",
                "other",
                "128 draws",
                "a draw past a barrier",
            ]
            .into_iter()
            .zip(self.stops)
            {
                if n != 0 {
                    let _ = write!(s, " {label} {:.1},", n as f64 / frames);
                }
            }
            s.pop();
        }
        s
    }
}

/// # Safety
/// The replay thread exclusively owns stats and the n writable output bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_replay_stats(
    stats: &mut PnReplayStats,
    b: *mut std::ffi::c_char,
    n: usize,
    frames: f64,
) {
    let report = std::mem::take(stats).report(frames);
    if n == 0 {
        return;
    }
    let len = report.len().min(n - 1);
    // SAFETY: the output capacity includes the terminator.
    unsafe {
        std::ptr::copy_nonoverlapping(report.as_ptr(), b.cast(), len);
        *b.add(len) = 0;
    }
}

/// Without a worker reservation the recording submission takes the next fence.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_retire_at(current: u64, last: u64) -> u64 {
    if current != 0 {
        current
    } else {
        last.wrapping_add(1)
    }
}

/// No mesh draw can be ahead before the guest has recorded one.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_mesh_look_ahead(enabled: i32, recorded: i32, always: i32) -> i32 {
    (enabled != 0 && (recorded != 0 || always != 0)).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mesh_boundaries() {
        assert_eq!(pn_rg_mesh_stop(OP_DRAW), -1);
        assert_eq!(pn_rg_mesh_stop(OP_DRAW_TEX), 7);
        assert_eq!(pn_rg_mesh_stop(OP_BARRIER), 0);
        assert_eq!(pn_rg_mesh_stop(u32::MAX), 7);
    }
    #[test]
    fn counters() {
        let mut stats = PnReplayStats::default();
        assert!(stats.report(300.).is_empty());
        stats.stops[4] = 2;
        stats.discard[8] = 4;
        stats.in_pass = 1;
        stats.tiled[6] = 2;
        assert_eq!(
            stats.report(2.),
            "discard census per frame: 2.00 discards (25 % in an open pass): depth-stencil 2.00; 1.00 tiled cache actions: binning-off 1.00\nmesh look-ahead stops per frame: copy / clear 1.0"
        );
    }
    #[test]
    fn recording_rules() {
        assert_eq!(pn_rg_retire_at(0, 42), 43);
        assert_eq!(pn_rg_retire_at(41, 42), 41);
        assert_eq!(pn_rg_mesh_look_ahead(1, 0, 0), 0);
        assert_eq!(pn_rg_mesh_look_ahead(1, 0, 1), 1);
    }
}
