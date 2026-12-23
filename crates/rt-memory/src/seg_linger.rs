// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Bounded placed-segment linger cache (`refs == 0` grace period) with sliding-window churn
//! detection and adaptive async give-back hysteresis.
//!
//! When a pool's reference count on a placed segment drops to zero (`PlacedMap`), keeping the
//! segment briefly avoids expensive allocate / copy churn when the game re-maps the same guest
//! range moments later. Urgent OS memory trims (`trim_level >= 10`), high map pressure
//! (`map_pressure_pct >= 65`), `AhbAlias`, `ExportedAlias`, and `ShadowBufferPool` bypass
//! lingering completely (and never route give-backs onto the async worker).

use crate::pool_policy::PnRamTier;
use crate::strategy::PnMemChoice;

const MIB: u64 = 1024 * 1024;
const SEC_NS: u64 = 1_000_000_000;

/// Sliding window for give-back rate measurement: 10 buckets of 100 ms (= 1 s).
const CHURN_BUCKETS: usize = 10;
const CHURN_BUCKET_NS: u64 = 100_000_000;
/// Give-backs per second that turn adaptive async give-back on.
const ASYNC_GB_ENTER_RATE: u32 = 16;
/// Give-backs per second below which (after cooldown) async give-back turns back off.
const ASYNC_GB_EXIT_RATE: u32 = 8;
/// Give-backs per second above which `High` tier expands its linger cap (when `trim_level == 0`).
const HIGH_BOOST_RATE: u32 = 32;
/// Cooldown duration before turning hysteresis latches back off.
const HYSTERESIS_COOLDOWN_NS: u64 = 2 * SEC_NS;

/// Trim level at or above which lingering is disabled and all entries are evicted.
pub const PN_MEM_LINGER_TRIM_CUTOFF: i32 = 10;
/// Map-count percentage at or above which lingering is disabled and all entries are evicted.
pub const PN_MEM_LINGER_MAP_PRESSURE_CUTOFF: u32 = 65;

/// Returns `true` when a lingering (`refs == 0`) segment `[seg_lo, seg_hi)` overlaps
/// `[req_lo, req_hi)` and does not match it exactly.
///
/// Evicting any non-exact overlapping linger segment (including segments strictly inside
/// `[req_lo, req_hi)`) prevents `cover()` from fragmenting the requested range into multiple
/// page-split segments, while exact matches remain eligible for reuse.
pub fn should_evict_for_cover(seg_lo: u64, seg_hi: u64, req_lo: u64, req_hi: u64) -> bool {
    if seg_hi <= seg_lo || req_hi <= req_lo {
        return false;
    }
    seg_lo < req_hi && seg_hi > req_lo && (seg_lo != req_lo || seg_hi != req_hi)
}

/// Policy inputs supplied on segment release.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnSegLingerCfg {
    /// `PnMemChoice` discriminant (`ShadowBufferPool` bypasses lingering).
    pub strategy: u8,
    /// `PnRamTier` discriminant (`LowMem`, `Mid`, `High`).
    pub ram_tier: u8,
    /// Android OS trim level (`0` = none, `>= 10` = urgent cutoff).
    pub trim_level: i32,
    /// Current `vm.max_map_count` usage percentage (`0..=100`, `>= 65` = cutoff).
    pub map_pressure_pct: u32,
    /// Master enable switch.
    pub enabled: bool,
}

impl Default for PnSegLingerCfg {
    fn default() -> Self {
        Self {
            strategy: PnMemChoice::PlacedMap as u8,
            ram_tier: PnRamTier::Mid as u8,
            trim_level: 0,
            map_pressure_pct: 0,
            enabled: true,
        }
    }
}

/// Decision returned by [`SegLinger::on_release`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnSegLingerDecision {
    /// `true` when the released segment stays placed with `refs == 0`.
    pub keep: bool,
    /// Number of victim start addresses written into `evict_lo_out`.
    pub evict_count: u32,
    /// `true` when overflow give-backs should be routed through the async give-back worker.
    pub async_gb: bool,
}

#[derive(Clone, Copy, Debug)]
struct TierLimits {
    max_bytes: u64,
    max_segs: usize,
    max_single_bytes: u64,
    ttl_ns: u64,
}

fn strategy_allows_linger(strategy: u8) -> bool {
    strategy == PnMemChoice::PlacedMap as u8
}

fn decode_tier(ram_tier: u8) -> PnRamTier {
    match ram_tier {
        0 => PnRamTier::LowMem,
        2 => PnRamTier::High,
        _ => PnRamTier::Mid,
    }
}

fn tier_limits(tier: PnRamTier, high_boost: bool) -> TierLimits {
    match tier {
        PnRamTier::LowMem => TierLimits {
            max_bytes: 32 * MIB,
            max_segs: 32,
            max_single_bytes: 8 * MIB,
            ttl_ns: 3 * SEC_NS,
        },
        PnRamTier::Mid => TierLimits {
            max_bytes: 64 * MIB,
            max_segs: 48,
            max_single_bytes: 16 * MIB,
            ttl_ns: 5 * SEC_NS,
        },
        PnRamTier::High => {
            if high_boost {
                TierLimits {
                    max_bytes: 192 * MIB,
                    max_segs: 96,
                    max_single_bytes: 16 * MIB,
                    ttl_ns: 5 * SEC_NS,
                }
            } else {
                TierLimits {
                    max_bytes: 128 * MIB,
                    max_segs: 64,
                    max_single_bytes: 16 * MIB,
                    ttl_ns: 5 * SEC_NS,
                }
            }
        }
    }
}

fn is_urgent_cutoff(trim_level: i32, map_pressure_pct: u32) -> bool {
    trim_level >= PN_MEM_LINGER_TRIM_CUTOFF || map_pressure_pct >= PN_MEM_LINGER_MAP_PRESSURE_CUTOFF
}

#[derive(Clone, Copy, Debug)]
struct LingerEntry {
    lo: u64,
    hi: u64,
    released_ns: u64,
    ttl_ns: u64,
}

impl LingerEntry {
    fn size(&self) -> u64 {
        self.hi.saturating_sub(self.lo)
    }
}

#[derive(Clone, Debug)]
struct ChurnTracker {
    buckets: [(u64, u32); CHURN_BUCKETS],
    async_gb: bool,
    async_last_high_ns: u64,
    high_boost: bool,
    boost_last_high_ns: u64,
}

impl Default for ChurnTracker {
    fn default() -> Self {
        Self {
            buckets: [(u64::MAX, 0); CHURN_BUCKETS],
            async_gb: false,
            async_last_high_ns: 0,
            high_boost: false,
            boost_last_high_ns: 0,
        }
    }
}

impl ChurnTracker {
    fn record_and_rate(&mut self, now_ns: u64) -> u32 {
        let b = now_ns / CHURN_BUCKET_NS;
        let slot = (b as usize) % CHURN_BUCKETS;
        if self.buckets[slot].0 != b {
            self.buckets[slot] = (b, 0);
        }
        self.buckets[slot].1 = self.buckets[slot].1.saturating_add(1);
        self.rate_at(now_ns)
    }

    fn rate_at(&self, now_ns: u64) -> u32 {
        let b_now = now_ns / CHURN_BUCKET_NS;
        let mut total: u32 = 0;
        for &(b, count) in &self.buckets {
            if b != u64::MAX && b <= b_now && b_now.saturating_sub(b) < CHURN_BUCKETS as u64 {
                total = total.saturating_add(count);
            }
        }
        total
    }

    fn update_hysteresis(&mut self, rate: u32, now_ns: u64, trim_level: i32) {
        if rate >= ASYNC_GB_ENTER_RATE {
            self.async_gb = true;
            self.async_last_high_ns = now_ns;
        } else if self.async_gb
            && rate < ASYNC_GB_EXIT_RATE
            && now_ns.saturating_sub(self.async_last_high_ns) >= HYSTERESIS_COOLDOWN_NS
        {
            self.async_gb = false;
        }

        if trim_level != 0 {
            self.high_boost = false;
        } else if rate > HIGH_BOOST_RATE {
            self.high_boost = true;
            self.boost_last_high_ns = now_ns;
        } else if self.high_boost
            && rate <= ASYNC_GB_ENTER_RATE
            && now_ns.saturating_sub(self.boost_last_high_ns) >= HYSTERESIS_COOLDOWN_NS
        {
            self.high_boost = false;
        }
    }
}

/// Bounded LRU placed-segment linger cache.
///
/// Entries are ordered from oldest (index `0`) to newest (back). Every evicted entry is
/// guaranteed to be written to the caller's `evict_out` slice so the caller never leaks a
/// `refs == 0` segment in the segment table.
#[derive(Clone, Debug, Default)]
pub struct SegLinger {
    entries: Vec<LingerEntry>,
    bytes: u64,
    hits: u64,
    misses: u64,
    churn: ChurnTracker,
    last_tier: u8,
}

impl SegLinger {
    /// Creates an empty linger cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Handles a segment whose reference count just dropped `1 -> 0`.
    pub fn on_release(
        &mut self,
        lo: u64,
        hi: u64,
        now_ns: u64,
        cfg: &PnSegLingerCfg,
        evict_out: &mut [u64],
    ) -> PnSegLingerDecision {
        let rate = self.churn.record_and_rate(now_ns);
        self.churn.update_hysteresis(rate, now_ns, cfg.trim_level);
        self.last_tier = cfg.ram_tier;

        let allow = cfg.enabled && strategy_allows_linger(cfg.strategy);
        let async_gb = allow && self.churn.async_gb;
        let size = hi.saturating_sub(lo);

        // Urgent trim, map pressure, or disabled: drop cap to 0 and evict as many as fit.
        if !cfg.enabled || is_urgent_cutoff(cfg.trim_level, cfg.map_pressure_pct) {
            self.remove_exact(lo);
            let evicted = self.evict_front_up_to(self.entries.len(), evict_out);
            return PnSegLingerDecision {
                keep: false,
                evict_count: evicted as u32,
                async_gb,
            };
        }

        // Non-PlacedMap strategies (or invalid strategy) bypass lingering entirely.
        if !allow || size == 0 {
            self.remove_exact(lo);
            return PnSegLingerDecision {
                keep: false,
                evict_count: 0,
                async_gb,
            };
        }

        let limits = tier_limits(decode_tier(cfg.ram_tier), self.churn.high_boost);

        // First drop expired entries that fit in `evict_out`.
        let mut evicted = self.evict_expired(now_ns, evict_out);

        // Segments exceeding the per-segment limit are released immediately.
        if size > limits.max_single_bytes {
            self.remove_exact(lo);
            return PnSegLingerDecision {
                keep: false,
                evict_count: evicted as u32,
                async_gb,
            };
        }

        // Replace any stale duplicate entry for the same `lo` before checking caps.
        self.remove_exact(lo);

        // Count how many LRU victims must be evicted to fit the new entry within both caps.
        let mut need_bytes = self.bytes.saturating_add(size);
        let mut need_segs = self.entries.len() + 1;
        let mut victims_needed = 0usize;
        while (need_bytes > limits.max_bytes || need_segs > limits.max_segs)
            && victims_needed < self.entries.len()
        {
            need_bytes = need_bytes.saturating_sub(self.entries[victims_needed].size());
            need_segs -= 1;
            victims_needed += 1;
        }

        let room = evict_out.len().saturating_sub(evicted);
        if victims_needed > room || need_bytes > limits.max_bytes || need_segs > limits.max_segs {
            // Caller cannot accept all required victims; do not admit (and never drop unreported entries).
            return PnSegLingerDecision {
                keep: false,
                evict_count: evicted as u32,
                async_gb,
            };
        }

        if victims_needed > 0 {
            evicted += self.evict_front_up_to(victims_needed, &mut evict_out[evicted..]);
        }

        self.entries.push(LingerEntry {
            lo,
            hi,
            released_ns: now_ns,
            ttl_ns: limits.ttl_ns,
        });
        self.bytes = self.bytes.saturating_add(size);

        PnSegLingerDecision {
            keep: true,
            evict_count: evicted as u32,
            async_gb,
        }
    }

    /// Reclaims a lingering segment whose reference count just transitioned `0 -> 1`.
    pub fn claim(&mut self, lo: u64) -> bool {
        if self.remove_exact(lo) {
            self.hits = self.hits.saturating_add(1);
            true
        } else {
            self.misses = self.misses.saturating_add(1);
            false
        }
    }

    /// Whether a lingering segment overlaps `[lo, hi)`.
    pub fn over(&self, lo: u64, hi: u64) -> bool {
        self.entries.iter().any(|e| e.lo < hi && lo < e.hi)
    }

    /// Removes all lingering entries overlapping `[lo, hi)` and returns how many were removed.
    pub fn remove_range(&mut self, lo: u64, hi: u64) -> usize {
        if hi <= lo || self.entries.is_empty() {
            return 0;
        }
        let mut removed = 0usize;
        let mut reclaimed = 0u64;
        self.entries.retain(|e| {
            if e.lo < hi && lo < e.hi {
                removed += 1;
                reclaimed = reclaimed.saturating_add(e.size());
                false
            } else {
                true
            }
        });
        self.bytes = self.bytes.saturating_sub(reclaimed);
        removed
    }

    /// Sweeps expired entries (or all entries under urgent trim / high map pressure).
    ///
    /// Only entries written into `evict_out` are removed; any remainder stays tracked for the next
    /// sweep call.
    pub fn sweep(
        &mut self,
        now_ns: u64,
        trim_level: i32,
        map_pressure_pct: u32,
        evict_out: &mut [u64],
    ) -> usize {
        let rate = self.churn.rate_at(now_ns);
        self.churn.update_hysteresis(rate, now_ns, trim_level);

        if evict_out.is_empty() || self.entries.is_empty() {
            return 0;
        }

        if is_urgent_cutoff(trim_level, map_pressure_pct) {
            return self.evict_front_up_to(self.entries.len(), evict_out);
        }

        let mut evicted = self.evict_expired(now_ns, evict_out);

        // Enforce lowered cap if High-tier adaptive boost cooled down.
        let limits = tier_limits(decode_tier(self.last_tier), self.churn.high_boost);
        let mut need = 0usize;
        let mut bytes = self.bytes;
        let mut segs = self.entries.len();
        while (bytes > limits.max_bytes || segs > limits.max_segs) && need < self.entries.len() {
            bytes = bytes.saturating_sub(self.entries[need].size());
            segs -= 1;
            need += 1;
        }
        let room = evict_out.len().saturating_sub(evicted);
        let take = need.min(room);
        if take > 0 {
            evicted += self.evict_front_up_to(take, &mut evict_out[evicted..]);
        }
        evicted
    }

    /// Returns `(hits, misses, bytes, count)`.
    pub fn stats(&self) -> (u64, u64, u64, u32) {
        (
            self.hits,
            self.misses,
            self.bytes,
            self.entries.len() as u32,
        )
    }

    /// Returns the current sliding-window churn state (`async_gb`, `high_boost`).
    pub fn churn_state(&self) -> (bool, bool) {
        (self.churn.async_gb, self.churn.high_boost)
    }

    fn remove_exact(&mut self, lo: u64) -> bool {
        if let Some(pos) = self.entries.iter().position(|e| e.lo == lo) {
            let e = self.entries.remove(pos);
            self.bytes = self.bytes.saturating_sub(e.size());
            true
        } else {
            false
        }
    }

    fn evict_front_up_to(&mut self, count: usize, out: &mut [u64]) -> usize {
        let take = count.min(self.entries.len()).min(out.len());
        if take == 0 {
            return 0;
        }
        let mut reclaimed = 0u64;
        for (slot, e) in out[..take].iter_mut().zip(self.entries.drain(..take)) {
            *slot = e.lo;
            reclaimed = reclaimed.saturating_add(e.size());
        }
        self.bytes = self.bytes.saturating_sub(reclaimed);
        take
    }

    fn evict_expired(&mut self, now_ns: u64, out: &mut [u64]) -> usize {
        if out.is_empty() || self.entries.is_empty() {
            return 0;
        }
        let cap = out.len();
        let mut evicted = 0usize;
        let mut reclaimed = 0u64;
        let mut i = 0usize;
        while i < self.entries.len() && evicted < cap {
            let e = self.entries[i];
            if now_ns.saturating_sub(e.released_ns) >= e.ttl_ns {
                self.entries.remove(i);
                out[evicted] = e.lo;
                evicted += 1;
                reclaimed = reclaimed.saturating_add(e.size());
            } else {
                i += 1;
            }
        }
        self.bytes = self.bytes.saturating_sub(reclaimed);
        evicted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(strategy: PnMemChoice, tier: PnRamTier) -> PnSegLingerCfg {
        PnSegLingerCfg {
            strategy: strategy as u8,
            ram_tier: tier as u8,
            trim_level: 0,
            map_pressure_pct: 0,
            enabled: true,
        }
    }

    #[test]
    fn admit_claim_and_stats() {
        let mut l = SegLinger::new();
        let mut ev = [0u64; 8];
        let c = cfg(PnMemChoice::PlacedMap, PnRamTier::Mid);
        let d = l.on_release(0x1000, 0x1000 + 4 * MIB, 1_000, &c, &mut ev);
        assert!(d.keep);
        assert_eq!(d.evict_count, 0);
        assert_eq!(l.stats(), (0, 0, 4 * MIB, 1));

        assert!(l.claim(0x1000));
        assert!(!l.claim(0x1000));
        assert_eq!(l.stats(), (1, 1, 0, 0));
    }

    #[test]
    fn over_is_true_until_the_segment_is_claimed_or_gone() {
        let mut l = SegLinger::new();
        let c = cfg(PnMemChoice::PlacedMap, PnRamTier::Mid);
        assert!(l.on_release(0x1000, 0x3000, 0, &c, &mut [0; 8]).keep);
        assert!(l.over(0x2000, 0x2001) && l.over(0, 0x1001));
        assert!(!l.over(0, 0x1000) && !l.over(0x3000, 0x4000));
        assert!(l.claim(0x1000));
        assert!(!l.over(0x1000, 0x3000));
        assert!(l.on_release(0x1000, 0x3000, 0, &c, &mut [0; 8]).keep);
        assert_eq!(l.sweep(10 * SEC_NS, 0, 0, &mut [0; 8]), 1);
        assert!(!l.over(0x1000, 0x3000));
    }

    #[test]
    fn non_placed_and_disabled_bypass_linger() {
        let mut l = SegLinger::new();
        let mut ev = [0u64; 8];
        for strat in [
            PnMemChoice::ShadowBufferPool,
            PnMemChoice::AhbAlias,
            PnMemChoice::ExportedAlias,
        ] {
            let sc = cfg(strat, PnRamTier::High);
            let d = l.on_release(0x1000, 0x1000 + MIB, 1_000, &sc, &mut ev);
            assert!(!d.keep);
            assert!(!d.async_gb);
            assert_eq!(d.evict_count, 0);
            assert_eq!(l.stats().3, 0);
        }

        let placed = cfg(PnMemChoice::PlacedMap, PnRamTier::Mid);
        assert!(
            l.on_release(0x2000, 0x2000 + MIB, 1_000, &placed, &mut ev)
                .keep
        );
        let mut off = placed;
        off.enabled = false;
        let d2 = l.on_release(0x3000, 0x3000 + MIB, 2_000, &off, &mut ev);
        assert!(!d2.keep);
        assert!(!d2.async_gb);
        assert_eq!(d2.evict_count, 1);
        assert_eq!(ev[0], 0x2000);
        assert_eq!(l.stats().3, 0);
    }

    #[test]
    fn alias_strategies_reject_linger_and_async_gb_under_churn() {
        let mut l = SegLinger::new();
        let mut ev = [0u64; 16];
        let placed = cfg(PnMemChoice::PlacedMap, PnRamTier::High);
        // Warm up churn hysteresis so async_gb is active for PlacedMap.
        let mut last = PnSegLingerDecision::default();
        for i in 0..20u64 {
            let lo = (i + 1) * 0x0100_0000;
            last = l.on_release(
                lo,
                lo + MIB,
                1_000_000_000 + i * 10_000_000,
                &placed,
                &mut ev,
            );
        }
        assert!(last.async_gb);

        // AhbAlias and ExportedAlias must always return keep == false and async_gb == false.
        for strat in [PnMemChoice::AhbAlias, PnMemChoice::ExportedAlias] {
            let c = cfg(strat, PnRamTier::High);
            for i in 0..24u64 {
                let lo = 0x4000_0000 + (i + 1) * 0x0100_0000;
                let d = l.on_release(lo, lo + MIB, 1_200_000_000 + i * 10_000_000, &c, &mut ev);
                assert!(!d.keep);
                assert!(!d.async_gb);
            }
        }
    }

    #[test]
    fn low_mem_caps_and_lru_eviction() {
        let mut l = SegLinger::new();
        let mut ev = [0u64; 8];
        let c = cfg(PnMemChoice::PlacedMap, PnRamTier::LowMem);
        // Single segment > 8 MiB is rejected.
        let big = l.on_release(0x1000_0000, 0x1000_0000 + 12 * MIB, 0, &c, &mut ev);
        assert!(!big.keep);

        // Admit 4 segments of 8 MiB = 32 MiB cap.
        for i in 0..4u64 {
            let lo = (i + 1) * 0x0100_0000;
            let d = l.on_release(lo, lo + 8 * MIB, i * 1000, &c, &mut ev);
            assert!(d.keep);
            assert_eq!(d.evict_count, 0);
        }
        assert_eq!(l.stats().2, 32 * MIB);
        assert_eq!(l.stats().3, 4);

        // 5th 8 MiB segment evicts the oldest (0x0100_0000).
        let d = l.on_release(0x0500_0000, 0x0500_0000 + 8 * MIB, 5000, &c, &mut ev);
        assert!(d.keep);
        assert_eq!(d.evict_count, 1);
        assert_eq!(ev[0], 0x0100_0000);
        assert_eq!(l.stats().2, 32 * MIB);
        assert_eq!(l.stats().3, 4);

        // Segment count cap: 32 x 256 KiB.
        let mut l2 = SegLinger::new();
        for i in 0..32u64 {
            let lo = (i + 1) * 0x10_0000;
            let d2 = l2.on_release(lo, lo + 256 * 1024, i * 100, &c, &mut ev);
            assert!(d2.keep);
            assert_eq!(d2.evict_count, 0);
        }
        let d3 = l2.on_release(0x9900_0000, 0x9900_0000 + 256 * 1024, 4000, &c, &mut ev);
        assert!(d3.keep);
        assert_eq!(d3.evict_count, 1);
        assert_eq!(ev[0], 0x10_0000);
    }

    #[test]
    fn mid_and_high_tier_caps_and_ttl() {
        let mut ev = [0u64; 16];
        let mut mid = SegLinger::new();
        let cm = cfg(PnMemChoice::PlacedMap, PnRamTier::Mid);
        for i in 0..4u64 {
            let lo = (i + 1) * 0x0200_0000;
            assert!(mid.on_release(lo, lo + 16 * MIB, 1_000, &cm, &mut ev).keep);
        }
        assert_eq!(mid.stats().2, 64 * MIB);
        let d = mid.on_release(0x1000_0000, 0x1000_0000 + 16 * MIB, 2_000, &cm, &mut ev);
        assert!(d.keep);
        assert_eq!(d.evict_count, 1);
        assert_eq!(ev[0], 0x0200_0000);

        // LowMem TTL is 3 s, Mid/High TTL is 5 s.
        let mut low = SegLinger::new();
        let cl = cfg(PnMemChoice::PlacedMap, PnRamTier::LowMem);
        assert!(
            low.on_release(0x1000, 0x1000 + MIB, 1_000_000_000, &cl, &mut ev)
                .keep
        );
        assert_eq!(low.sweep(3_999_999_999, 0, 0, &mut ev), 0);
        assert_eq!(low.sweep(4_000_000_000, 0, 0, &mut ev), 1);
        assert_eq!(ev[0], 0x1000);

        assert_eq!(mid.sweep(5_001_000, 0, 0, &mut ev), 0);
        assert_eq!(mid.sweep(5_000_001_000, 0, 0, &mut ev), 3);
        assert_eq!(mid.sweep(5_000_002_000, 0, 0, &mut ev), 1);
    }

    #[test]
    fn urgent_trim_and_map_pressure_evict_all() {
        let mut l = SegLinger::new();
        let mut ev = [0u64; 8];
        let c = cfg(PnMemChoice::PlacedMap, PnRamTier::High);
        assert!(l.on_release(0x1000, 0x1000 + MIB, 0, &c, &mut ev).keep);
        assert!(l.on_release(0x2000, 0x2000 + MIB, 0, &c, &mut ev).keep);

        // Trim level >= 10 evicts all on release.
        let mut trim_cfg = c;
        trim_cfg.trim_level = 10;
        let d = l.on_release(0x3000, 0x3000 + MIB, 100, &trim_cfg, &mut ev);
        assert!(!d.keep);
        assert_eq!(d.evict_count, 2);
        assert_eq!(l.stats().3, 0);

        // Map pressure >= 65% evicts all on sweep.
        assert!(l.on_release(0x4000, 0x4000 + MIB, 200, &c, &mut ev).keep);
        assert!(l.on_release(0x5000, 0x5000 + MIB, 200, &c, &mut ev).keep);
        assert_eq!(l.sweep(201, 0, 64, &mut ev), 0);
        assert_eq!(l.sweep(202, 0, 65, &mut ev), 2);
        assert_eq!(l.stats().3, 0);
    }

    #[test]
    fn churn_triggers_async_gb_and_high_boost_with_hysteresis() {
        let mut l = SegLinger::new();
        let mut ev = [0u64; 16];
        let c = cfg(PnMemChoice::PlacedMap, PnRamTier::High);
        // 16 releases within 1 second enable async_gb.
        let mut last = PnSegLingerDecision::default();
        for i in 0..16u64 {
            let lo = (i + 1) * 0x0100_0000;
            last = l.on_release(lo, lo + MIB, 10_000_000_000 + i * 10_000_000, &c, &mut ev);
        }
        assert!(last.async_gb);
        assert!(!l.churn_state().1); // boost requires > 32/s

        // Push rate > 32/s within the same 1 s window to activate High-tier boost (192 MiB / 96 segs).
        for i in 16..34u64 {
            let lo = (i + 1) * 0x0100_0000;
            let _ = l.on_release(lo, lo + MIB, 10_000_000_000 + i * 10_000_000, &c, &mut ev);
        }
        assert!(l.churn_state().1);

        // High boost allows 12 x 16 MiB = 192 MiB while trim_level == 0.
        let mut l_cap = SegLinger::new();
        let t0 = 20_000_000_000u64;
        for i in 0..34u64 {
            let lo = (i + 1) * 0x10_0000;
            let _ = l_cap.on_release(lo, lo + 4096, t0 + i * 1_000_000, &c, &mut ev);
        }
        assert!(l_cap.churn_state().1);
        let mut ev_none = [0u64; 64];
        let _ = l_cap.sweep(t0 + 50_000_000, 15, 0, &mut ev_none); // trim clears boost immediately
        assert!(!l_cap.churn_state().1);

        // Hysteresis keeps async_gb on during cooldown until rate < 8 and >= 2s elapsed.
        assert_eq!(l.sweep(11_500_000_000, 0, 0, &mut ev), 0);
        assert!(l.churn_state().0);
        let _ = l.sweep(13_000_000_000, 0, 0, &mut ev);
        assert!(!l.churn_state().0);
    }

    #[test]
    fn remove_range_and_small_evict_buf_preserve_invariant() {
        let mut l = SegLinger::new();
        let mut ev = [0u64; 2];
        let c = cfg(PnMemChoice::PlacedMap, PnRamTier::LowMem);
        assert!(
            l.on_release(0x1000_0000, 0x1000_0000 + 8 * MIB, 0, &c, &mut ev)
                .keep
        );
        assert!(
            l.on_release(0x2000_0000, 0x2000_0000 + 8 * MIB, 1, &c, &mut ev)
                .keep
        );
        assert!(
            l.on_release(0x3000_0000, 0x3000_0000 + 8 * MIB, 2, &c, &mut ev)
                .keep
        );
        assert!(
            l.on_release(0x4000_0000, 0x4000_0000 + 8 * MIB, 3, &c, &mut ev)
                .keep
        );

        // Zero-capacity evict buffer refuses admission rather than dropping an unreported victim.
        let mut none = [];
        let d = l.on_release(0x5000_0000, 0x5000_0000 + 8 * MIB, 4, &c, &mut none);
        assert!(!d.keep);
        assert_eq!(d.evict_count, 0);
        assert_eq!(l.stats().3, 4);

        // remove_range removes all overlapping entries.
        let removed = l.remove_range(0x1500_0000, 0x3500_0000);
        assert_eq!(removed, 2);
        assert_eq!(l.stats().2, 16 * MIB);
        assert_eq!(l.stats().3, 2);
    }

    #[test]
    fn should_evict_for_cover_cases() {
        // Exact match is reused (not evicted).
        assert!(!should_evict_for_cover(0x1000, 0x3000, 0x1000, 0x3000));
        // Disjoint and merely touching segments are not evicted.
        assert!(!should_evict_for_cover(0x0000, 0x1000, 0x2000, 0x3000));
        assert!(!should_evict_for_cover(0x0000, 0x1000, 0x1000, 0x3000));
        assert!(!should_evict_for_cover(0x3000, 0x4000, 0x1000, 0x3000));
        assert!(!should_evict_for_cover(0x4000, 0x5000, 0x1000, 0x3000));
        // Extending left, right, or both sides is evicted.
        assert!(should_evict_for_cover(0x0000, 0x2000, 0x1000, 0x3000));
        assert!(should_evict_for_cover(0x2000, 0x4000, 0x1000, 0x3000));
        assert!(should_evict_for_cover(0x0000, 0x4000, 0x1000, 0x3000));
        // Strictly inside (aligned left, aligned right, or middle) is evicted to avoid splits.
        assert!(should_evict_for_cover(0x1000, 0x2000, 0x1000, 0x3000));
        assert!(should_evict_for_cover(0x2000, 0x3000, 0x1000, 0x3000));
        assert!(should_evict_for_cover(0x2000, 0x3000, 0x1000, 0x4000));
        // Empty or inverted intervals never trigger eviction.
        assert!(!should_evict_for_cover(0x2000, 0x2000, 0x1000, 0x3000));
        assert!(!should_evict_for_cover(0x3000, 0x1000, 0x1000, 0x3000));
        assert!(!should_evict_for_cover(0x1000, 0x2000, 0x2000, 0x2000));
        assert!(!should_evict_for_cover(0x1000, 0x2000, 0x3000, 0x1000));
    }
}
