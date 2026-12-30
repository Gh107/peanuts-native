// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! ASTC transcode blacklist, telemetry counters, 64-hit summary formatter,
//! and GPU-owned demotion preservation planner (`vka_tex.c`).

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub use crate::format::{FEAT_BLIT_DST, FEAT_BLIT_SRC, FEAT_SAMPLED_IMAGE, FEAT_STORAGE_IMAGE};

/// `VkImageUsageFlagBits` values matching the Vulkan 1.0+ specification.
pub const USAGE_TRANSFER_SRC: u32 = 0x0000_0001;
pub const USAGE_TRANSFER_DST: u32 = 0x0000_0002;
pub const USAGE_STORAGE: u32 = 0x0000_0008;

/// Maximum unique addresses held by the fail-closed ASTC demotion blacklist.
pub const ASTC_BL_CAP: usize = 4096;

/// Skip reason codes for ASTC blacklist hits and runtime init failures
/// (continuing `PN_TEX_ASTC_*` `0..=7` from [`crate::format`]).
pub const PN_TEX_ASTC_SKIP_BL: u32 = 8;
pub const PN_TEX_ASTC_SKIP_INIT: u32 = 9;

const SKIP_BUCKETS: usize = 10;
const SUMMARY_THRESHOLD: u64 = 64;

/// How a GPU-owned ASTC-transcoded image preserves its contents when demoted.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PnAstcDemotePreserve {
    /// Cannot preserve with blit or compute decode; clear destination to zero.
    #[default]
    ClearZero = 0,
    /// Preserve via `vkCmdBlitImage` from the old ASTC image into the demoted image.
    BlitImage = 1,
    /// Preserve via a compute pass that reads the old image through its view's swizzle, and a buffer copy.
    ComputeDecode = 2,
}

/// Inputs describing a demoting ASTC image and its replacement image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnAstcDemotePlanIn {
    pub gpu_owned: bool,
    pub old_inited: bool,
    pub has_cb: bool,
    pub src_feats: u32,
    pub dst_feats: u32,
    pub src_usage: u32,
    pub dst_usage: u32,
    pub dst_kind: u8,
    /// The old image has a channel in another one's place ([`crate::format::astc_moves_channels`]): no blit brings it back.
    pub moved_channels: bool,
}

/// Chooses the preservation strategy for a demoted ASTC image.
#[inline]
pub fn astc_demote_plan(inp: &PnAstcDemotePlanIn) -> PnAstcDemotePreserve {
    if !inp.gpu_owned || !inp.old_inited || !inp.has_cb || inp.dst_kind >= 3 {
        return PnAstcDemotePreserve::ClearZero;
    }
    if (inp.dst_usage & USAGE_TRANSFER_DST) == 0 {
        return PnAstcDemotePreserve::ClearZero;
    }
    if inp.moved_channels {
        return if (inp.src_feats & FEAT_SAMPLED_IMAGE) != 0 {
            PnAstcDemotePreserve::ComputeDecode
        } else {
            PnAstcDemotePreserve::ClearZero
        };
    }
    if (inp.src_feats & FEAT_BLIT_SRC) != 0
        && (inp.dst_feats & FEAT_BLIT_DST) != 0
        && (inp.src_usage & USAGE_TRANSFER_SRC) != 0
    {
        return PnAstcDemotePreserve::BlitImage;
    }
    PnAstcDemotePreserve::ClearZero
}

/// Fail-closed `HashSet<u64>` blacklist capped at [`ASTC_BL_CAP`].
pub(crate) struct AstcBlacklist {
    addrs: HashSet<u64>,
    cap: usize,
    full: bool,
}

impl AstcBlacklist {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            addrs: HashSet::new(),
            cap,
            full: false,
        }
    }

    /// Inserts `addr`; returns `true` exactly once on the insert that fills the table.
    pub(crate) fn add(&mut self, addr: u64) -> bool {
        if addr == 0 || self.full {
            return false;
        }
        if !self.addrs.insert(addr) {
            return false;
        }
        if self.addrs.len() >= self.cap {
            self.full = true;
            return true;
        }
        false
    }

    /// Returns `true` when `addr` is blacklisted or the table has saturated (fail-closed).
    pub(crate) fn has(&self, addr: u64) -> bool {
        if self.full {
            return true;
        }
        addr != 0 && self.addrs.contains(&addr)
    }

    pub(crate) fn reset(&mut self) {
        self.addrs.clear();
        self.full = false;
    }
}

static ASTC_BL: Mutex<Option<AstcBlacklist>> = Mutex::new(None);
static ASTC_BL_FULL: AtomicBool = AtomicBool::new(false);

/// Adds `addr` to the global ASTC blacklist; returns `true` once when it transitions to full.
pub fn bl_add(addr: u64) -> bool {
    if addr == 0 || ASTC_BL_FULL.load(Ordering::Acquire) {
        return false;
    }
    let Ok(mut g) = ASTC_BL.lock() else {
        ASTC_BL_FULL.store(true, Ordering::Release);
        return false;
    };
    let became_full = g
        .get_or_insert_with(|| AstcBlacklist::new(ASTC_BL_CAP))
        .add(addr);
    if became_full {
        ASTC_BL_FULL.store(true, Ordering::Release);
    }
    became_full
}

/// Checks whether `addr` is in the global ASTC blacklist (fail-closed when full or poisoned).
pub fn bl_has(addr: u64) -> bool {
    if ASTC_BL_FULL.load(Ordering::Acquire) {
        return true;
    }
    if addr == 0 {
        return false;
    }
    let Ok(g) = ASTC_BL.lock() else {
        return true;
    };
    g.as_ref().is_some_and(|bl| bl.has(addr))
}

/// Clears the global ASTC blacklist (for unit tests).
pub fn bl_reset() {
    ASTC_BL_FULL.store(false, Ordering::Release);
    if let Ok(mut g) = ASTC_BL.lock() {
        if let Some(bl) = g.as_mut() {
            bl.reset();
        }
    }
}

/// Lock-free ASTC transcode decision counters and one-shot 64-hit summary latch.
pub(crate) struct AstcTelemetry {
    ok: AtomicU64,
    vpool_ok: AtomicU64,
    saved_bytes: AtomicU64,
    skip: [AtomicU64; SKIP_BUCKETS],
    decisions: AtomicU64,
    summary_logged: AtomicBool,
}

impl AstcTelemetry {
    pub(crate) const fn new() -> Self {
        Self {
            ok: AtomicU64::new(0),
            vpool_ok: AtomicU64::new(0),
            saved_bytes: AtomicU64::new(0),
            skip: [const { AtomicU64::new(0) }; SKIP_BUCKETS],
            decisions: AtomicU64::new(0),
            summary_logged: AtomicBool::new(false),
        }
    }

    pub(crate) fn note_skip(&self, reason: u32) {
        if (reason as usize) < SKIP_BUCKETS {
            self.skip[reason as usize].fetch_add(1, Ordering::Relaxed);
        }
        self.decisions.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn note_ok(&self, is_vpool: bool, saved_bytes: u64) {
        self.ok.fetch_add(1, Ordering::Relaxed);
        if is_vpool {
            self.vpool_ok.fetch_add(1, Ordering::Relaxed);
        }
        if saved_bytes > 0 {
            self.saved_bytes.fetch_add(saved_bytes, Ordering::Relaxed);
        }
        self.decisions.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn decisions(&self) -> u64 {
        self.decisions.load(Ordering::Relaxed)
    }

    pub(crate) fn format_summary(&self) -> String {
        let ok = self.ok.load(Ordering::Relaxed);
        let vpool = self.vpool_ok.load(Ordering::Relaxed);
        let saved_mib = self.saved_bytes.load(Ordering::Relaxed) as f64 / 1_048_576.0;
        let s = |i: usize| self.skip[i].load(Ordering::Relaxed);
        format!(
            "BCn->ASTC summary: ok={ok} (vpool={vpool}, saved {saved_mib:.1} MiB), \
             skip(cap={} samples={} vpool={} alias={} fmt={} target={} flags={} bl={} init={})",
            s(1),
            s(2),
            s(3),
            s(4),
            s(5),
            s(6),
            s(7),
            s(8),
            s(9)
        )
    }

    pub(crate) fn summary_due(&self) -> Option<String> {
        if self.decisions.load(Ordering::Relaxed) < SUMMARY_THRESHOLD {
            return None;
        }
        if self
            .summary_logged
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return None;
        }
        Some(self.format_summary())
    }
}

static ASTC_TEL: AstcTelemetry = AstcTelemetry::new();

/// Records a skipped BCn->ASTC transcode decision for `reason`.
pub fn note_skip(reason: u32) {
    ASTC_TEL.note_skip(reason);
}

/// Records an accepted BCn->ASTC transcode decision.
pub fn note_ok(is_vpool: bool, saved_bytes: u64) {
    ASTC_TEL.note_ok(is_vpool, saved_bytes);
}

/// Formats the summary string once `decisions >= 64` (one-shot latch).
pub fn summary_due() -> Option<String> {
    ASTC_TEL.summary_due()
}

/// Formats the current summary string if at least one decision has been recorded.
pub fn summary_fmt() -> Option<String> {
    (ASTC_TEL.decisions() > 0).then(|| ASTC_TEL.format_summary())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blacklist_transitions_and_one_shot_full_flag() {
        let mut bl = AstcBlacklist::new(ASTC_BL_CAP);
        assert!(!bl.has(0));
        assert!(!bl.has(0x1000));
        assert!(!bl.add(0));
        assert!(!bl.has(0));

        assert!(!bl.add(0x1000));
        assert!(bl.has(0x1000));
        assert!(!bl.has(0x2000));
        // Duplicate is idempotent and does not consume capacity.
        assert!(!bl.add(0x1000));

        for i in 1..(ASTC_BL_CAP - 1) as u64 {
            assert!(!bl.add(0x1000 + i * 0x100));
        }
        // 4096th unique entry triggers full exactly once.
        assert!(bl.add(0x1000 + (ASTC_BL_CAP - 1) as u64 * 0x100));
        assert!(!bl.add(0xDEAD_BEEF));
        assert!(bl.has(0));
        assert!(bl.has(0xDEAD_BEEF));

        bl.reset();
        assert!(!bl.has(0));
        assert!(!bl.has(0x1000));
    }

    #[test]
    fn telemetry_counts_and_64_hit_one_shot_summary() {
        let t = AstcTelemetry::new();
        for _ in 0..63 {
            t.note_skip(PN_TEX_ASTC_SKIP_BL);
            assert!(t.summary_due().is_none());
        }
        t.note_ok(true, 2 * 1_048_576);
        let msg = t.summary_due().expect("summary due at 64");
        assert!(msg.contains("ok=1 (vpool=1, saved 2.0 MiB)"), "{msg}");
        assert!(msg.contains("bl=63"), "{msg}");
        assert!(t.summary_due().is_none(), "summary latch must be one-shot");
    }

    #[test]
    fn demote_plan_decision_matrix() {
        let base = PnAstcDemotePlanIn {
            gpu_owned: true,
            old_inited: true,
            has_cb: true,
            src_feats: FEAT_BLIT_SRC | FEAT_SAMPLED_IMAGE,
            dst_feats: FEAT_BLIT_DST | FEAT_STORAGE_IMAGE,
            src_usage: USAGE_TRANSFER_SRC,
            dst_usage: USAGE_TRANSFER_DST | USAGE_STORAGE,
            dst_kind: 0,
            moved_channels: false,
        };
        assert_eq!(astc_demote_plan(&base), PnAstcDemotePreserve::BlitImage);

        // Guard conditions always clear to zero.
        assert_eq!(
            astc_demote_plan(&PnAstcDemotePlanIn {
                gpu_owned: false,
                ..base
            }),
            PnAstcDemotePreserve::ClearZero
        );
        assert_eq!(
            astc_demote_plan(&PnAstcDemotePlanIn {
                old_inited: false,
                ..base
            }),
            PnAstcDemotePreserve::ClearZero
        );
        assert_eq!(
            astc_demote_plan(&PnAstcDemotePlanIn {
                has_cb: false,
                ..base
            }),
            PnAstcDemotePreserve::ClearZero
        );
        assert_eq!(
            astc_demote_plan(&PnAstcDemotePlanIn {
                dst_kind: 3,
                ..base
            }),
            PnAstcDemotePreserve::ClearZero
        );

        // Missing any blit capability clears.
        for missing in [
            PnAstcDemotePlanIn {
                src_feats: FEAT_SAMPLED_IMAGE,
                ..base
            },
            PnAstcDemotePlanIn {
                dst_feats: 0,
                ..base
            },
            PnAstcDemotePlanIn {
                src_usage: 0,
                ..base
            },
            PnAstcDemotePlanIn {
                dst_usage: 0,
                ..base
            },
        ] {
            assert_eq!(astc_demote_plan(&missing), PnAstcDemotePreserve::ClearZero);
        }

        // Moved channels never blit, also where the formats could: they need a sampled source and a copy into the new image.
        let moved = PnAstcDemotePlanIn {
            moved_channels: true,
            ..base
        };
        assert_eq!(
            astc_demote_plan(&moved),
            PnAstcDemotePreserve::ComputeDecode
        );
        for bad in [
            PnAstcDemotePlanIn {
                src_feats: FEAT_BLIT_SRC,
                ..moved
            },
            PnAstcDemotePlanIn {
                dst_usage: 0,
                ..moved
            },
            PnAstcDemotePlanIn {
                gpu_owned: false,
                ..moved
            },
            PnAstcDemotePlanIn {
                old_inited: false,
                ..moved
            },
        ] {
            assert_eq!(astc_demote_plan(&bad), PnAstcDemotePreserve::ClearZero);
        }
    }
}
