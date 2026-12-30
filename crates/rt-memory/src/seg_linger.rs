// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Bounded placed-segment linger cache (`refs == 0` grace period) with sliding-window churn
//! detection.
//!
//! When a pool's reference count on a placed segment drops to zero (`PlacedMap`), keeping the
//! segment briefly avoids expensive allocate / copy churn when the game re-maps the same guest
//! range moments later. Urgent OS memory trims (`trim_level >= 10`) and high map pressure
//! (`map_pressure_pct >= 65`) end it at once.
//!
//! A segment is given back by a thread of its own ([`SegLinger::on_release_later`], [`SegLinger::sweep`]): the copy takes
//! milliseconds, and the game's thread that finalized the pool waited for it. Until that thread takes the segment it is
//! placed with the bytes in it, so whoever reads the memory finds them, and a pool made over it has it back without a copy.
//! With `DM_VK_GIVEBACK_ASYNC=0` ([`SegLinger::on_release`]) what cannot linger goes on the game's thread, and only
//! `PlacedMap` lingers.

use crate::pool_policy::PnRamTier;
use crate::strategy::PnMemChoice;

const MIB: u64 = 1024 * 1024;
const SEC_NS: u64 = 1_000_000_000;

/// Sliding window for give-back rate measurement: 10 buckets of 100 ms (= 1 s).
const CHURN_BUCKETS: usize = 10;
const CHURN_BUCKET_NS: u64 = 100_000_000;
/// Give-backs per second at or below which (after cooldown) the `High` tier's cap shrinks again.
const HIGH_BOOST_EXIT_RATE: u32 = 16;
/// Give-backs per second above which `High` tier expands its linger cap (when `trim_level == 0`).
const HIGH_BOOST_RATE: u32 = 32;
/// Cooldown duration before the boost turns off.
const HYSTERESIS_COOLDOWN_NS: u64 = 2 * SEC_NS;
/// How long the give-back thread leaves a segment that may not linger (too large, or not `PlacedMap`): a game that ends a pool
/// to make one there does it within a few frames.
const GRACE_NS: u64 = SEC_NS / 4;

/// Trim level at or above which lingering is disabled and all entries are evicted.
pub const PN_MEM_LINGER_TRIM_CUTOFF: i32 = 10;
/// Map-count percentage at or above which lingering is disabled and all entries are evicted.
pub const PN_MEM_LINGER_MAP_PRESSURE_CUTOFF: u32 = 65;

/// Parses an integer boolean environment switch (`0` or non-numeric = `false`, non-zero integer
/// = `true`), matching `rt_config::env_store::switch`.
pub fn parse_unplace_async_env(raw: Option<&str>) -> bool {
    let Some(value) = raw else {
        return false;
    };
    let digits = value.trim_start().trim_start_matches(['+', '-']);
    let mut number = digits.bytes().take_while(u8::is_ascii_digit);
    number.any(|d| d != b'0')
}

/// Reads `DM_VK_UNPLACE_ASYNC` from `rt_config::env_store`.
pub fn unplace_async_from_env() -> bool {
    // SAFETY: static NUL-terminated UTF-8 key; pointer remains valid for process lifetime.
    let ptr = unsafe { rt_config::env_store::pn_rt_env_get(c"DM_VK_UNPLACE_ASYNC".as_ptr()) };
    if ptr.is_null() {
        return false;
    }
    // SAFETY: non-null NUL-terminated string owned by `rt_config::env_store`.
    let raw = unsafe { core::ffi::CStr::from_ptr(ptr) }.to_str().ok();
    parse_unplace_async_env(raw)
}

/// Resolves whether GPU-retired pool unplace/give-back runs asynchronously on the give-back thread.
///
/// Harmonized precedence:
/// - Explicit `DM_VK_GIVEBACK_ASYNC=0` always wins and forces synchronous give-back (even when
///   `DM_VK_UNPLACE_ASYNC=1`).
/// - Explicit `DM_VK_GIVEBACK_ASYNC=1` always enables async give-back.
/// - When `DM_VK_GIVEBACK_ASYNC` is unset/auto (`< 0`), `DM_VK_UNPLACE_ASYNC=1` enables async
///   give-back; otherwise `hal_default` applies.
pub fn resolve_giveback_async(
    giveback_async: i32,
    hal_default: bool,
    unplace_async_env: Option<&str>,
) -> bool {
    if giveback_async == 0 {
        return false;
    }
    if giveback_async > 0 {
        return true;
    }
    if parse_unplace_async_env(unplace_async_env) {
        return true;
    }
    hal_default
}

/// Maximum ratio of a lingering superset segment's size to the requested pool size
/// for bounded reuse in [`should_evict_for_cover_bounded`].
const SUPERSET_MAX_RATIO: u64 = 4;

/// Total extra bytes (slack) that live superset reuses may hold pinned for `ram_tier`.
///
/// Half of the tier's base linger cap: 16 MiB (LowMem), 32 MiB (Mid), 64 MiB (High).
pub fn superset_slack_cap(ram_tier: u8) -> u64 {
    tier_limits(decode_tier(ram_tier), false).max_bytes / 2
}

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

/// As [`should_evict_for_cover`], but optionally reuses a lingering superset segment
/// (`seg_lo <= req_lo && seg_hi >= req_hi`) when it is at most `max_single_bytes` for
/// `ram_tier` and at most [`SUPERSET_MAX_RATIO`] times the requested size.
///
/// Claiming a bounded superset avoids synchronously copying back and re-allocating when a
/// first-fit heap splits a freed pool, without fragmenting the segment table or pinning
/// oversized grace segments under tiny pools.
pub fn should_evict_for_cover_bounded(
    seg_lo: u64,
    seg_hi: u64,
    req_lo: u64,
    req_hi: u64,
    ram_tier: u8,
    allow_superset: bool,
) -> bool {
    if !should_evict_for_cover(seg_lo, seg_hi, req_lo, req_hi) {
        return false;
    }
    if !allow_superset {
        return true;
    }
    if seg_lo <= req_lo && seg_hi >= req_hi {
        let seg_len = seg_hi - seg_lo;
        let req_len = req_hi - req_lo;
        let max_single = tier_limits(decode_tier(ram_tier), false).max_single_bytes;
        if seg_len <= max_single && seg_len <= req_len.saturating_mul(SUPERSET_MAX_RATIO) {
            return false;
        }
    }
    true
}

/// Byte budget for spare segment/alias reuse (`SPARES` and `SmallBlocks` retention).
///
/// Enabled on every driver where `frees_late` holds (Turnip, PanVK, Mali Stock `AhbAlias`,
/// Qualcomm Stock `ExportedAlias`) once `vk-maps` has read `/proc/self/maps`, unless
/// explicitly disabled (`giveback_async_cfg == 0`), under any Android trim level, or under
/// high map-count pressure.
pub fn spare_bytes_budget(
    frees_late: bool,
    giveback_async_cfg: i32,
    maps_aging: bool,
    trim_level: i32,
    map_pressure_pct: u32,
    ram_tier: u8,
) -> u64 {
    if !frees_late
        || giveback_async_cfg == 0
        || !maps_aging
        || trim_level > 0
        || map_pressure_pct >= PN_MEM_LINGER_MAP_PRESSURE_CUTOFF
    {
        return 0;
    }
    u64::from(decode_tier(ram_tier) as u8) * (32 * MIB)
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

    /// Nanoseconds until it goes; 0 = now.
    fn due_in(&self, now_ns: u64) -> u64 {
        self.ttl_ns
            .saturating_sub(now_ns.saturating_sub(self.released_ns))
    }
}

#[derive(Clone, Debug)]
struct ChurnTracker {
    buckets: [(u64, u32); CHURN_BUCKETS],
    high_boost: bool,
    boost_last_high_ns: u64,
}

impl Default for ChurnTracker {
    fn default() -> Self {
        Self {
            buckets: [(u64::MAX, 0); CHURN_BUCKETS],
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
        if trim_level != 0 {
            self.high_boost = false;
        } else if rate > HIGH_BOOST_RATE {
            self.high_boost = true;
            self.boost_last_high_ns = now_ns;
        } else if self.high_boost
            && rate <= HIGH_BOOST_EXIT_RATE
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
    superset_pinned: Vec<(u64, u64, u64)>,
    superset_slack_bytes: u64,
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
        self.unpin_superset_range(lo, hi);

        let allow = cfg.enabled && strategy_allows_linger(cfg.strategy);
        let size = hi.saturating_sub(lo);

        // Urgent trim, map pressure, or disabled: drop cap to 0 and evict as many as fit.
        if !cfg.enabled || is_urgent_cutoff(cfg.trim_level, cfg.map_pressure_pct) {
            self.remove_exact(lo);
            let evicted = self.evict_front_up_to(self.entries.len(), evict_out);
            return PnSegLingerDecision {
                keep: false,
                evict_count: evicted as u32,
            };
        }

        // Non-PlacedMap strategies (or invalid strategy) bypass lingering entirely.
        if !allow || size == 0 {
            self.remove_exact(lo);
            return PnSegLingerDecision {
                keep: false,
                evict_count: 0,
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
        }
    }

    /// As [`Self::on_release`] where a thread gives the segments back: the segment stays, and what is over a cap goes when that
    /// thread comes to it ([`Self::next_due`]). `false`: as much as the tier's cap waits for it already, or the segment is
    /// none that can stay: the caller gives it back itself.
    pub fn on_release_later(
        &mut self,
        lo: u64,
        hi: u64,
        now_ns: u64,
        cfg: &PnSegLingerCfg,
    ) -> bool {
        let rate = self.churn.record_and_rate(now_ns);
        self.churn.update_hysteresis(rate, now_ns, cfg.trim_level);
        self.last_tier = cfg.ram_tier;
        self.unpin_superset_range(lo, hi);
        self.remove_exact(lo);
        let limits = tier_limits(decode_tier(cfg.ram_tier), self.churn.high_boost);
        let lingers = |e: &LingerEntry| e.ttl_ns > GRACE_NS;
        let going: u64 = self
            .entries
            .iter()
            .filter(|e| !lingers(e))
            .map(LingerEntry::size)
            .sum();
        let size = hi.saturating_sub(lo);
        if size == 0
            || cfg.strategy == PnMemChoice::ShadowBufferPool as u8
            || going > limits.max_bytes
        {
            return false;
        }
        let cutoff = is_urgent_cutoff(cfg.trim_level, cfg.map_pressure_pct);
        let stays =
            cfg.enabled && strategy_allows_linger(cfg.strategy) && size <= limits.max_single_bytes;
        self.entries.push(LingerEntry {
            lo,
            hi,
            released_ns: now_ns,
            ttl_ns: if stays { limits.ttl_ns } else { GRACE_NS },
        });
        self.bytes = self.bytes.saturating_add(size);
        // From the newest on: what does not fit goes now (keep GRACE_NS for the newest
        // non-lingering entry even when larger than the cap or followed by a lingering pool,
        // while expiring older overflowing ones so the give-back thread wakes immediately).
        let (mut bytes, mut segs, mut going_bytes) = (0u64, 0usize, 0u64);
        for e in self.entries.iter_mut().rev() {
            if lingers(e) {
                bytes = bytes.saturating_add(e.size());
                segs += 1;
                if cutoff || bytes > limits.max_bytes || segs > limits.max_segs {
                    e.ttl_ns = 0;
                }
            } else {
                going_bytes = going_bytes.saturating_add(e.size());
                if cutoff || (going_bytes > e.size() && going_bytes > limits.max_bytes) {
                    e.ttl_ns = 0;
                }
            }
        }
        true
    }

    /// Checks whether lingering segment `[seg_lo, seg_hi)` should be evicted for a cover
    /// request `[req_lo, req_hi)`, tracking pinned slack for live superset reuses against
    /// [`superset_slack_cap`].
    pub fn evict_for_cover_bounded(
        &mut self,
        seg_lo: u64,
        seg_hi: u64,
        req_lo: u64,
        req_hi: u64,
        ram_tier: u8,
        allow_superset: bool,
    ) -> bool {
        if !should_evict_for_cover(seg_lo, seg_hi, req_lo, req_hi) {
            return false;
        }
        if should_evict_for_cover_bounded(seg_lo, seg_hi, req_lo, req_hi, ram_tier, allow_superset)
        {
            return true;
        }
        let slack = (seg_hi - seg_lo).saturating_sub(req_hi - req_lo);
        let cap = superset_slack_cap(ram_tier);
        self.unpin_superset_range(seg_lo, seg_hi);
        if self.superset_slack_bytes.saturating_add(slack) > cap {
            return true;
        }
        if slack > 0 {
            self.superset_pinned.push((seg_lo, seg_hi, slack));
            self.superset_slack_bytes = self.superset_slack_bytes.saturating_add(slack);
        }
        false
    }

    /// Returns total slack bytes currently pinned by live superset reuses.
    pub fn superset_slack_bytes(&self) -> u64 {
        self.superset_slack_bytes
    }

    /// Nanoseconds until the next segment goes (0 = one is due); `None`: none is left.
    pub fn next_due(&self, now_ns: u64) -> Option<u64> {
        self.entries.iter().map(|e| e.due_in(now_ns)).min()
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
        if hi <= lo {
            return 0;
        }
        self.unpin_superset_range(lo, hi);
        if self.entries.is_empty() {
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
        // (what may not linger has its own short time, and is no part of the cap)
        let lingers = |e: &&LingerEntry| e.ttl_ns > GRACE_NS;
        let mut need = 0usize;
        let mut bytes: u64 = self
            .entries
            .iter()
            .filter(lingers)
            .map(LingerEntry::size)
            .sum();
        let mut segs = self.entries.iter().filter(lingers).count();
        while (bytes > limits.max_bytes || segs > limits.max_segs) && need < self.entries.len() {
            if lingers(&&self.entries[need]) {
                bytes = bytes.saturating_sub(self.entries[need].size());
                segs -= 1;
            }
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

    /// Whether the churn has the `High` tier's cap raised.
    pub fn high_boost(&self) -> bool {
        self.churn.high_boost
    }

    fn unpin_superset(pinned: &mut Vec<(u64, u64, u64)>, slack_bytes: &mut u64, lo: u64, hi: u64) {
        if hi <= lo || pinned.is_empty() {
            return;
        }
        let mut released = 0u64;
        pinned.retain(|&(slo, shi, slack)| {
            if slo < hi && lo < shi {
                released = released.saturating_add(slack);
                false
            } else {
                true
            }
        });
        *slack_bytes = slack_bytes.saturating_sub(released);
    }

    fn unpin_superset_range(&mut self, lo: u64, hi: u64) {
        Self::unpin_superset(
            &mut self.superset_pinned,
            &mut self.superset_slack_bytes,
            lo,
            hi,
        );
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
            Self::unpin_superset(
                &mut self.superset_pinned,
                &mut self.superset_slack_bytes,
                e.lo,
                e.hi,
            );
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
            if e.due_in(now_ns) == 0 {
                self.entries.remove(i);
                self.unpin_superset_range(e.lo, e.hi);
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
        assert_eq!(d2.evict_count, 1);
        assert_eq!(ev[0], 0x2000);
        assert_eq!(l.stats().3, 0);
    }

    #[test]
    fn a_release_for_the_thread_stays_until_it_is_due() {
        let mut l = SegLinger::new();
        let mut one = [0u64; 1];
        let c = cfg(PnMemChoice::PlacedMap, PnRamTier::LowMem);
        let release = |l: &mut SegLinger, at: u64, mib: u64, now| {
            l.on_release_later(at << 28, (at << 28) + mib * MIB, now, &c)
        };
        assert_eq!(l.next_due(0), None);
        // It lingers as ever; one too large to linger is left alone for a moment, and whoever makes a pool there has it back
        assert!(release(&mut l, 1, 8, 0) && release(&mut l, 2, 12, 0));
        assert_eq!(l.next_due(0), Some(GRACE_NS));
        assert_eq!(l.sweep(GRACE_NS - 1, 0, 0, &mut one), 0);
        assert!(l.claim(2 << 28) && !l.claim(2 << 28));
        assert_eq!(l.next_due(GRACE_NS), Some(3 * SEC_NS - GRACE_NS));
        // Over the cap (32 MiB) the oldest is due, one at a time, and can be had back until it is taken
        for at in 2..6 {
            assert!(release(&mut l, at, 8, 1));
        }
        assert_eq!(l.next_due(1), Some(0));
        assert_eq!((l.sweep(1, 0, 0, &mut one), one[0]), (1, 1 << 28));
        assert_eq!(l.sweep(1, 0, 0, &mut one), 0);
        assert_eq!(l.stats().2, 32 * MIB);
        // A thread that does not keep up: past one more cap the game's thread gives back itself. One segment may be larger
        assert!(release(&mut l, 6, 400, 2));
        assert!(!release(&mut l, 7, 1, 2));
        assert_eq!(l.sweep(2 + GRACE_NS, 0, 0, &mut one), 1);
        assert!(release(&mut l, 7, 1, 2));
        // Trim: all of it now
        let trim = PnSegLingerCfg {
            trim_level: 10,
            ..c
        };
        assert!(l.on_release_later(1, 2, 3, &trim));
        let mut all = [0u64; 64];
        assert_eq!(l.sweep(3, 0, 0, &mut all), l.stats().3 as usize + 6);
        assert_eq!(l.stats().2, 0);
    }

    #[test]
    fn a_release_for_the_thread_by_strategy() {
        let mut l = SegLinger::new();
        for (at, strategy, due) in [
            (1, PnMemChoice::AhbAlias, Some(GRACE_NS)),
            (2, PnMemChoice::ExportedAlias, Some(GRACE_NS)),
            (3, PnMemChoice::PlacedMap, Some(5 * SEC_NS)),
        ] {
            assert!(l.on_release_later(
                at << 20,
                (at + 1) << 20,
                0,
                &cfg(strategy, PnRamTier::Mid)
            ));
            assert_eq!(l.next_due(0), due);
            assert!(l.claim(at << 20));
        }
        let shadow = cfg(PnMemChoice::ShadowBufferPool, PnRamTier::Mid);
        assert!(!l.on_release_later(1 << 20, 2 << 20, 0, &shadow));
        assert_eq!(l.next_due(0), None);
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
    fn churn_raises_the_high_tiers_cap_until_a_trim() {
        let mut ev = [0u64; 16];
        let c = cfg(PnMemChoice::PlacedMap, PnRamTier::High);
        // High boost allows 12 x 16 MiB = 192 MiB while trim_level == 0.
        let mut l_cap = SegLinger::new();
        let t0 = 20_000_000_000u64;
        for i in 0..34u64 {
            let lo = (i + 1) * 0x10_0000;
            let _ = l_cap.on_release(lo, lo + 4096, t0 + i * 1_000_000, &c, &mut ev);
        }
        assert!(l_cap.high_boost());
        let mut ev_none = [0u64; 64];
        let _ = l_cap.sweep(t0 + 50_000_000, 15, 0, &mut ev_none); // trim clears boost immediately
        assert!(!l_cap.high_boost());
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

    #[test]
    fn resolve_giveback_async_combinations() {
        // Default (DM_VK_UNPLACE_ASYNC unset): follows giveback_async, else HAL default.
        assert!(!resolve_giveback_async(-1, false, None));
        assert!(resolve_giveback_async(-1, true, None));
        assert!(!resolve_giveback_async(0, true, None));
        assert!(resolve_giveback_async(1, false, None));

        // DM_VK_UNPLACE_ASYNC=1 enables async when giveback_async is unset/auto (-1).
        assert!(resolve_giveback_async(-1, false, Some("1")));
        assert!(resolve_giveback_async(-1, true, Some("1")));
        assert!(resolve_giveback_async(1, false, Some("1")));

        // Explicit DM_VK_GIVEBACK_ASYNC=0 wins over DM_VK_UNPLACE_ASYNC=1.
        assert!(!resolve_giveback_async(0, false, Some("1")));
        assert!(!resolve_giveback_async(0, true, Some("1")));

        // DM_VK_UNPLACE_ASYNC=0 leaves auto (-1) at HAL default and does not disable explicit 1.
        assert!(!resolve_giveback_async(-1, false, Some("0")));
        assert!(resolve_giveback_async(-1, true, Some("0")));
        assert!(resolve_giveback_async(1, false, Some("0")));
        assert!(!resolve_giveback_async(0, true, Some("0")));
    }

    #[test]
    fn parse_unplace_async_env_cases() {
        assert!(!parse_unplace_async_env(None));
        assert!(!parse_unplace_async_env(Some("")));
        assert!(!parse_unplace_async_env(Some("0")));
        assert!(!parse_unplace_async_env(Some(" 0 ")));
        assert!(!parse_unplace_async_env(Some("abc")));
        assert!(parse_unplace_async_env(Some("1")));
        assert!(parse_unplace_async_env(Some(" 1 ")));
        assert!(parse_unplace_async_env(Some("2")));
    }

    #[test]
    fn going_overflow_wakes_giveback_thread_immediately() {
        let mut l = SegLinger::new();
        let ahb = cfg(PnMemChoice::AhbAlias, PnRamTier::LowMem);
        // 4 x 8 MiB fits in LowMem going budget (32 MiB): all keep GRACE_NS.
        for i in 0..4u64 {
            let lo = (i + 1) * 0x0100_0000;
            assert!(l.on_release_later(lo, lo + 8 * MIB, 1_000, &ahb));
        }
        assert_eq!(l.next_due(1_000), Some(GRACE_NS));

        // 5th 8 MiB pushes going_bytes to 40 MiB (> 32 MiB): oldest becomes due immediately.
        assert!(l.on_release_later(0x0500_0000, 0x0500_0000 + 8 * MIB, 1_000, &ahb));
        assert_eq!(l.next_due(1_000), Some(0));
        let mut ev = [0u64; 8];
        assert_eq!(l.sweep(1_000, 0, 0, &mut ev), 1);
        assert_eq!(ev[0], 0x0100_0000);
        assert_eq!(l.next_due(1_000), Some(GRACE_NS));

        // PlacedMap > max_single_bytes also uses GRACE_NS and wakes on overflow.
        let mut l2 = SegLinger::new();
        let placed = cfg(PnMemChoice::PlacedMap, PnRamTier::LowMem);
        assert!(l2.on_release_later(0x1000_0000, 0x1000_0000 + 20 * MIB, 2_000, &placed));
        assert_eq!(l2.next_due(2_000), Some(GRACE_NS));
        assert!(l2.on_release_later(0x2000_0000, 0x2000_0000 + 20 * MIB, 2_000, &placed));
        assert_eq!(l2.next_due(2_000), Some(0));
        assert_eq!(l2.sweep(2_000, 0, 0, &mut ev), 1);
        assert_eq!(ev[0], 0x1000_0000);

        // A single newest non-lingering segment larger than max_bytes still keeps its 250 ms
        // grace period, even when a smaller lingering PlacedMap pool is released right after it.
        let mut l3 = SegLinger::new();
        let mid = cfg(PnMemChoice::AhbAlias, PnRamTier::Mid);
        assert!(l3.on_release_later(0x1000_0000, 0x1000_0000 + 96 * MIB, 3_000, &mid));
        assert_eq!(l3.next_due(3_000), Some(GRACE_NS));
        assert_eq!(l3.sweep(3_000, 0, 0, &mut ev), 0);
        // With going > max_bytes (96 MiB > 64 MiB), on_release_later returns false (caller handles synchronously).
        assert!(!l3.on_release_later(0x2000_0000, 0x2000_0000 + 96 * MIB, 3_000, &mid));
        // If a High-tier boost lets a 140 MiB GRACE_NS pool enter and a small lingering PlacedMap pool
        // arrives under trim (dropping max_bytes back to 128 MiB), the 140 MiB pool keeps GRACE_NS
        // because it is still the newest non-lingering entry (going_bytes == e.size()).
        let mut l3b = SegLinger::new();
        let high = cfg(PnMemChoice::PlacedMap, PnRamTier::High);
        for i in 0..34u64 {
            let lo = 0x4000_0000 + i * 0x0100_0000;
            assert!(l3b.on_release_later(lo, lo + MIB, 10_000 + i * 1_000_000, &high));
        }
        assert!(l3b.high_boost());
        let high_alias = cfg(PnMemChoice::AhbAlias, PnRamTier::High);
        assert!(l3b.on_release_later(
            0x7000_0000,
            0x7000_0000 + 140 * MIB,
            10_000 + 50_000_000,
            &high_alias
        ));
        let mut high_trim = cfg(PnMemChoice::PlacedMap, PnRamTier::High);
        high_trim.trim_level = 1;
        assert!(!l3b.on_release_later(
            0x8000_0000,
            0x8000_0000 + 4 * MIB,
            10_000 + 50_000_000,
            &high_trim
        ));
        assert!(!l3b.high_boost());
        assert_eq!(l3b.next_due(10_000 + 50_000_000), Some(GRACE_NS));
        // If two segments overflow together via an earlier smaller entry, older goes now and newest keeps GRACE_NS.
        let mut l4 = SegLinger::new();
        assert!(l4.on_release_later(0x1000_0000, 0x1000_0000 + 48 * MIB, 4_000, &mid));
        assert!(l4.on_release_later(0x2000_0000, 0x2000_0000 + 48 * MIB, 4_000, &mid));
        assert_eq!(l4.next_due(4_000), Some(0));
        assert_eq!(l4.sweep(4_000, 0, 0, &mut ev), 1);
        assert_eq!(ev[0], 0x1000_0000);
        assert_eq!(l4.next_due(4_000), Some(GRACE_NS));
    }

    #[test]
    fn evict_for_cover_bounded_enforces_total_superset_slack_cap() {
        let mut l = SegLinger::new();
        let mid = PnRamTier::Mid as u8;
        assert_eq!(superset_slack_cap(PnRamTier::LowMem as u8), 16 * MIB);
        assert_eq!(superset_slack_cap(mid), 32 * MIB);
        assert_eq!(superset_slack_cap(PnRamTier::High as u8), 64 * MIB);

        // Pin 4 supersets of 16 MiB for 8 MiB requests (8 MiB slack each = 32 MiB total on Mid).
        for i in 0..4u64 {
            let lo = (i + 1) * 0x1000_0000;
            assert!(!l.evict_for_cover_bounded(lo, lo + 16 * MIB, lo, lo + 8 * MIB, mid, true));
        }
        assert_eq!(l.superset_slack_bytes(), 32 * MIB);

        // A 5th superset would exceed the 32 MiB Mid cap and must evict instead.
        assert!(l.evict_for_cover_bounded(
            0x5000_0000,
            0x5000_0000 + 16 * MIB,
            0x5000_0000,
            0x5000_0000 + 8 * MIB,
            mid,
            true
        ));
        assert_eq!(l.superset_slack_bytes(), 32 * MIB);

        // Releasing or removing a pinned segment frees its slack so reuse resumes.
        let c = cfg(PnMemChoice::PlacedMap, PnRamTier::Mid);
        let mut ev = [0u64; 8];
        let _ = l.on_release(0x1000_0000, 0x1000_0000 + 16 * MIB, 1_000, &c, &mut ev);
        assert_eq!(l.superset_slack_bytes(), 24 * MIB);
        assert!(!l.evict_for_cover_bounded(
            0x5000_0000,
            0x5000_0000 + 16 * MIB,
            0x5000_0000,
            0x5000_0000 + 8 * MIB,
            mid,
            true
        ));
        assert_eq!(l.superset_slack_bytes(), 32 * MIB);

        // remove_range unpins even when lingering entries are empty.
        let mut l2 = SegLinger::new();
        assert!(!l2.evict_for_cover_bounded(
            0x1000_0000,
            0x1000_0000 + 16 * MIB,
            0x1000_0000,
            0x1000_0000 + 8 * MIB,
            mid,
            true
        ));
        assert_eq!(l2.superset_slack_bytes(), 8 * MIB);
        assert_eq!(l2.remove_range(0x1000_0000, 0x1000_0000 + 16 * MIB), 0);
        assert_eq!(l2.superset_slack_bytes(), 0);
    }

    #[test]
    fn unclaimed_superset_slack_released_on_eviction() {
        let c = cfg(PnMemChoice::PlacedMap, PnRamTier::Mid);
        let mid = PnRamTier::Mid as u8;
        let mut ev = [0u64; 8];

        // 1. Eviction via evict_expired() (sweep past TTL) releases slack.
        let mut l1 = SegLinger::new();
        assert!(
            l1.on_release(0x1000_0000, 0x1000_0000 + 16 * MIB, 0, &c, &mut ev)
                .keep
        );
        assert!(!l1.evict_for_cover_bounded(
            0x1000_0000,
            0x1000_0000 + 16 * MIB,
            0x1000_0000,
            0x1000_0000 + 8 * MIB,
            mid,
            true
        ));
        assert_eq!(l1.superset_slack_bytes(), 8 * MIB);
        assert_eq!(l1.sweep(10 * SEC_NS, 0, 0, &mut ev), 1);
        assert_eq!(ev[0], 0x1000_0000);
        assert_eq!(l1.superset_slack_bytes(), 0);

        // 2. Eviction via evict_front_up_to() on urgent trim sweep releases slack.
        let mut l2 = SegLinger::new();
        assert!(
            l2.on_release(0x2000_0000, 0x2000_0000 + 16 * MIB, 0, &c, &mut ev)
                .keep
        );
        assert!(!l2.evict_for_cover_bounded(
            0x2000_0000,
            0x2000_0000 + 16 * MIB,
            0x2000_0000,
            0x2000_0000 + 8 * MIB,
            mid,
            true
        ));
        assert_eq!(l2.superset_slack_bytes(), 8 * MIB);
        assert_eq!(l2.sweep(100, PN_MEM_LINGER_TRIM_CUTOFF, 0, &mut ev), 1);
        assert_eq!(ev[0], 0x2000_0000);
        assert_eq!(l2.superset_slack_bytes(), 0);

        // 3. Eviction via evict_front_up_to() on LRU cap eviction in on_release releases slack.
        let mut l3 = SegLinger::new();
        assert!(
            l3.on_release(0x3000_0000, 0x3000_0000 + 16 * MIB, 100, &c, &mut ev)
                .keep
        );
        assert!(!l3.evict_for_cover_bounded(
            0x3000_0000,
            0x3000_0000 + 16 * MIB,
            0x3000_0000,
            0x3000_0000 + 8 * MIB,
            mid,
            true
        ));
        assert_eq!(l3.superset_slack_bytes(), 8 * MIB);
        for i in 1..4u64 {
            let lo = 0x3000_0000 + i * 0x1000_0000;
            assert!(l3.on_release(lo, lo + 16 * MIB, 100 + i, &c, &mut ev).keep);
        }
        assert_eq!(l3.superset_slack_bytes(), 8 * MIB);
        let d = l3.on_release(0x7000_0000, 0x7000_0000 + 16 * MIB, 200, &c, &mut ev);
        assert!(d.keep);
        assert_eq!(d.evict_count, 1);
        assert_eq!(ev[0], 0x3000_0000);
        assert_eq!(l3.superset_slack_bytes(), 0);
    }

    #[test]
    fn should_evict_for_cover_bounded_reuses_bounded_superset() {
        let mid = PnRamTier::Mid as u8;
        let low = PnRamTier::LowMem as u8;
        // Exact match never evicts.
        assert!(!should_evict_for_cover_bounded(
            0x0,
            4 * MIB,
            0x0,
            4 * MIB,
            mid,
            true
        ));
        // Bounded superset within max_single_bytes and <= 4x ratio is reused.
        assert!(!should_evict_for_cover_bounded(
            0x0,
            8 * MIB,
            0x0,
            4 * MIB,
            mid,
            true
        ));
        assert!(!should_evict_for_cover_bounded(
            0x0,
            12 * MIB,
            0x0,
            4 * MIB,
            mid,
            true
        ));
        assert!(!should_evict_for_cover_bounded(
            0x0,
            12 * MIB,
            2 * MIB,
            10 * MIB,
            mid,
            true
        ));
        // Exact 4x boundary is reused.
        assert!(!should_evict_for_cover_bounded(
            0x0,
            4 * MIB,
            0x0,
            MIB,
            mid,
            true
        ));
        // Over 4x ratio evicts (prevents tiny pool pinning large segment).
        assert!(should_evict_for_cover_bounded(
            0x0,
            4 * MIB,
            0x0,
            256 * 1024,
            mid,
            true
        ));
        // Over max_single_bytes evicts (Mid: 16 MiB, LowMem: 8 MiB).
        assert!(should_evict_for_cover_bounded(
            0x0,
            20 * MIB,
            0x0,
            16 * MIB,
            mid,
            true
        ));
        assert!(should_evict_for_cover_bounded(
            0x0,
            12 * MIB,
            0x0,
            8 * MIB,
            low,
            true
        ));
        // Inner or partial overlap still evicts to avoid fragmentation.
        assert!(should_evict_for_cover_bounded(
            0x0,
            2 * MIB,
            0x0,
            4 * MIB,
            mid,
            true
        ));
        assert!(should_evict_for_cover_bounded(
            0x0,
            3 * MIB,
            MIB,
            4 * MIB,
            mid,
            true
        ));
        // allow_superset = false preserves strict exact-match behavior.
        assert!(should_evict_for_cover_bounded(
            0x0,
            8 * MIB,
            0x0,
            4 * MIB,
            mid,
            false
        ));
    }

    #[test]
    fn spare_bytes_budget_enables_all_frees_late_drivers() {
        assert_eq!(
            spare_bytes_budget(true, -1, true, 0, 0, PnRamTier::LowMem as u8),
            0
        );
        assert_eq!(
            spare_bytes_budget(true, -1, true, 0, 0, PnRamTier::Mid as u8),
            32 * MIB
        );
        assert_eq!(
            spare_bytes_budget(true, -1, true, 0, 0, PnRamTier::High as u8),
            64 * MIB
        );
        assert_eq!(
            spare_bytes_budget(true, 1, true, 0, 0, PnRamTier::High as u8),
            64 * MIB
        );
        // Disabled when frees_late is false, giveback_async=0, maps_aging=false, trim>0, or map pressure >= 65%.
        assert_eq!(
            spare_bytes_budget(false, -1, true, 0, 0, PnRamTier::High as u8),
            0
        );
        assert_eq!(
            spare_bytes_budget(true, 0, true, 0, 0, PnRamTier::High as u8),
            0
        );
        assert_eq!(
            spare_bytes_budget(true, -1, false, 0, 0, PnRamTier::High as u8),
            0
        );
        assert_eq!(
            spare_bytes_budget(true, -1, true, 1, 0, PnRamTier::High as u8),
            0
        );
        assert_eq!(
            spare_bytes_budget(true, -1, true, 0, 65, PnRamTier::High as u8),
            0
        );
    }
}
