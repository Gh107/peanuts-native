// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Background pipeline compile gate and preparing-step memory guard.
//!
//! Pure arithmetic and admission rules: the gate is rt-vk-backend's `pipeline/gate.rs`, the queue `pipeline_queue.rs`,
//! the preparing step (rt-vk-backend `pipeline/prepare.rs`).

/// A build lasting at least this many milliseconds records its shader in `.heavy`.
pub const PN_PSO_GATE_HEAVY_MS: u32 = 1000;
/// Default maximum concurrent background pipeline compiles (`DM_VK_PSO_SLOTS`; 1 on Turnip).
pub const PN_PSO_GATE_CAP: i32 = 4;
/// Upper bound accepted for `DM_VK_PSO_SLOTS`.
pub const PN_PSO_GATE_CAP_MAX: i32 = 8;
/// `MemAvailable` floor (MiB) at or below which only one compile runs at a time.
pub const PN_PSO_GATE_MEM_FREE_MB: u64 = 2048;
/// Additional `MemAvailable` (MiB) required per extra concurrent compile slot.
pub const PN_PSO_GATE_MEM_PER_MB: u64 = 512;
/// Percentage of `vm.max_map_count` treated as the mapping headroom budget.
pub const PN_PSO_GATE_MAPS_BUDGET_PCT: i64 = 75;
/// Mapping headroom required per extra concurrent compile slot.
pub const PN_PSO_GATE_MAPS_PER: i64 = 10000;
/// Milliseconds the oldest queued compile waits before taking turns with the cheapest.
pub const PN_PSO_GATE_FAIR_MS: u64 = 2000;
/// Default `MemAvailable` floor (MiB) for the preparing step (`0` disables the check).
pub const PN_PSO_PREP_MIN_AVAIL_MB: u64 = 1024;

/// Gate counters held under the caller's mutex (excluding the asking thread).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnPsoGateState {
    pub busy: i32,
    pub heavy_busy: i32,
    pub frame_wait: i32,
    pub frame_heavy_wait: i32,
    pub spec_wait: i32,
    pub spec_heavy_wait: i32,
}

/// Computes concurrent background compile slots allowed by `avail_mb` and mapping headroom.
///
/// Always returns at least `1` and at most `cap.clamp(1, PN_PSO_GATE_CAP_MAX)`.
/// `avail_mb == 0` disables the memory bound; `maps_max <= 0 || maps < 0` disables the map bound.
pub fn pn_pso_gate_slots(avail_mb: u64, maps: i64, maps_max: i64, cap: i32) -> i32 {
    let mut n = cap.clamp(1, PN_PSO_GATE_CAP_MAX);
    if avail_mb != 0 {
        let m = if avail_mb <= PN_PSO_GATE_MEM_FREE_MB {
            1
        } else {
            let extra = (avail_mb - PN_PSO_GATE_MEM_FREE_MB) / PN_PSO_GATE_MEM_PER_MB;
            1i32.saturating_add(i32::try_from(extra).unwrap_or(i32::MAX))
        };
        if m < n {
            n = m;
        }
    }
    if maps_max > 0 && maps >= 0 {
        let room = (i128::from(maps_max) * i128::from(PN_PSO_GATE_MAPS_BUDGET_PCT) / 100)
            .saturating_sub(i128::from(maps));
        let m = if room <= 0 {
            1
        } else {
            let extra = room / i128::from(PN_PSO_GATE_MAPS_PER);
            1i32.saturating_add(i32::try_from(extra).unwrap_or(i32::MAX))
        };
        if m < n {
            n = m;
        }
    }
    n.max(1)
}

/// Whether the process has used up the budget of memory maps, the bound [`pn_pso_gate_slots`] keeps: the preparing step then
/// ends and goes on at the next start, while a draw's compile always has its one slot. Not known (as there): it has not.
pub fn prep_maps_full(maps: i64, maps_max: i64) -> bool {
    maps_max > 0
        && i128::from(maps)
            >= i128::from(maps_max) * i128::from(PN_PSO_GATE_MAPS_BUDGET_PCT) / 100
}

/// Returns the default `DM_VK_PSO_SLOTS` cap: `1` on Turnip, `PN_PSO_GATE_CAP` elsewhere.
pub fn pn_pso_gate_cap_default(turnip: bool) -> i32 {
    if turnip { 1 } else { PN_PSO_GATE_CAP }
}

/// Returns `true` when the oldest queued job has waited at least `fair_ns` and `credit >= 0`.
pub fn pn_pso_gate_take_oldest(oldest_wait_ns: u64, fair_ns: u64, credit: i64) -> bool {
    oldest_wait_ns >= fair_ns && credit >= 0
}

/// Returns `true` when a compile thread may enter the gate now.
///
/// Returns `false` if `s` is null. A known heavy compile runs alone; frame compiles take
/// priority over speculative compiles; waiting heavy frame compiles drain the gate.
///
/// # Safety
/// `s` must be null or point to a valid readable `PnPsoGateState`.
pub unsafe fn pn_pso_gate_may_enter(
    s: *const PnPsoGateState,
    slots: i32,
    frame: bool,
    heavy: bool,
) -> bool {
    if s.is_null() {
        return false;
    }
    let st = unsafe { &*s };
    let slots = slots.max(1);
    if st.heavy_busy > 0 {
        return false;
    }
    if !frame && (st.frame_wait > 0 || st.frame_heavy_wait > 0) {
        return false;
    }
    if heavy {
        return st.busy == 0;
    }
    if st.frame_heavy_wait > 0 {
        return false;
    }
    if !frame && st.spec_heavy_wait > 0 {
        return false;
    }
    st.busy < slots
}

/// Returns `true` when `avail_mb` is known (non-zero) and strictly below `floor_mb` (non-zero).
pub fn pn_pso_prep_low_mem(avail_mb: u64, floor_mb: u64) -> bool {
    floor_mb != 0 && avail_mb != 0 && avail_mb < floor_mb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_default_and_slots_bounds() {
        assert_eq!(pn_pso_gate_cap_default(true), 1);
        assert_eq!(pn_pso_gate_cap_default(false), PN_PSO_GATE_CAP);
        assert_eq!(pn_pso_gate_slots(6430, 10616, 65530, 1), 1);

        // Unknown memory and maps keep the clamped cap.
        assert_eq!(pn_pso_gate_slots(0, -1, 0, 4), 4);
        assert_eq!(pn_pso_gate_slots(0, 100, 0, 4), 4);
        assert_eq!(pn_pso_gate_slots(0, -1, 65530, 4), 4);
        assert_eq!(pn_pso_gate_slots(6430, -1, 0, 0), 1);
        assert_eq!(pn_pso_gate_slots(6430, -1, 0, -5), 1);
        assert_eq!(pn_pso_gate_slots(64000, -1, 0, 99), PN_PSO_GATE_CAP_MAX);

        // Memory thresholds.
        assert_eq!(pn_pso_gate_slots(1700, -1, 0, 4), 1);
        assert_eq!(pn_pso_gate_slots(2048, -1, 0, 4), 1);
        assert_eq!(pn_pso_gate_slots(2048 + 511, -1, 0, 4), 1);
        assert_eq!(pn_pso_gate_slots(2048 + 512, -1, 0, 4), 2);
        assert_eq!(pn_pso_gate_slots(6430, -1, 0, 4), 4);
        assert_eq!(pn_pso_gate_slots(6430, -1, 0, 2), 2);

        // Map thresholds.
        assert_eq!(pn_pso_gate_slots(6430, 10616, 65530, 4), 4);
        assert_eq!(pn_pso_gate_slots(6430, 33600, 65530, 4), 2);
        assert_eq!(pn_pso_gate_slots(6430, 49200, 65530, 4), 1);
        assert_eq!(pn_pso_gate_slots(6430, 65530, 65530, 4), 1);

        // Overflow safety on huge values.
        assert_eq!(
            pn_pso_gate_slots(u64::MAX, 0, i64::MAX, PN_PSO_GATE_CAP_MAX),
            PN_PSO_GATE_CAP_MAX
        );
        assert_eq!(pn_pso_gate_slots(u64::MAX, i64::MAX, i64::MAX, 4), 1);
    }

    #[test]
    fn take_oldest_fairness() {
        assert!(!pn_pso_gate_take_oldest(1999, 2000, 0));
        assert!(pn_pso_gate_take_oldest(2000, 2000, 0));
        assert!(pn_pso_gate_take_oldest(5000, 2000, 100));
        assert!(!pn_pso_gate_take_oldest(5000, 2000, -1));
    }

    #[test]
    fn may_enter_admission_rules() {
        unsafe {
            assert!(!pn_pso_gate_may_enter(std::ptr::null(), 4, true, false));
            assert!(!pn_pso_gate_may_enter(std::ptr::null(), 4, false, false));

            let idle = PnPsoGateState::default();
            assert!(pn_pso_gate_may_enter(&idle, 0, true, false));
            assert!(pn_pso_gate_may_enter(&idle, 1, false, false));
            assert!(pn_pso_gate_may_enter(&idle, 4, true, true));
            assert!(pn_pso_gate_may_enter(&idle, 4, false, true));

            let busy1 = PnPsoGateState {
                busy: 1,
                ..Default::default()
            };
            assert!(!pn_pso_gate_may_enter(&busy1, 1, true, false));
            assert!(pn_pso_gate_may_enter(&busy1, 2, true, false));
            assert!(pn_pso_gate_may_enter(&busy1, 2, false, false));
            assert!(!pn_pso_gate_may_enter(&busy1, 4, true, true));

            let frame_waiting = PnPsoGateState {
                busy: 1,
                frame_wait: 1,
                ..Default::default()
            };
            assert!(pn_pso_gate_may_enter(&frame_waiting, 2, true, false));
            assert!(!pn_pso_gate_may_enter(&frame_waiting, 2, false, false));

            let heavy_running = PnPsoGateState {
                busy: 1,
                heavy_busy: 1,
                ..Default::default()
            };
            assert!(!pn_pso_gate_may_enter(&heavy_running, 4, true, false));
            assert!(!pn_pso_gate_may_enter(&heavy_running, 4, true, true));
            assert!(!pn_pso_gate_may_enter(&heavy_running, 4, false, false));

            let frame_heavy_waiting = PnPsoGateState {
                busy: 1,
                frame_heavy_wait: 1,
                ..Default::default()
            };
            assert!(!pn_pso_gate_may_enter(&frame_heavy_waiting, 4, true, false));
            assert!(!pn_pso_gate_may_enter(
                &frame_heavy_waiting,
                4,
                false,
                false
            ));

            let spec_heavy_waiting = PnPsoGateState {
                busy: 1,
                spec_heavy_wait: 1,
                ..Default::default()
            };
            assert!(pn_pso_gate_may_enter(&spec_heavy_waiting, 4, true, false));
            assert!(!pn_pso_gate_may_enter(&spec_heavy_waiting, 4, false, false));

            let idle_frame_wait = PnPsoGateState {
                busy: 0,
                frame_wait: 1,
                ..Default::default()
            };
            assert!(!pn_pso_gate_may_enter(&idle_frame_wait, 4, false, true));
        }
    }

    #[test]
    fn the_preparing_step_ends_at_the_budget_of_maps() {
        assert!(!prep_maps_full(49_146, 65_530));
        assert!(prep_maps_full(49_147, 65_530));
        assert!(!prep_maps_full(1000, 0) && !prep_maps_full(-1, 65_530), "not known");
    }

    #[test]
    fn prep_low_mem_checks() {
        assert!(pn_pso_prep_low_mem(500, PN_PSO_PREP_MIN_AVAIL_MB));
        assert!(!pn_pso_prep_low_mem(1024, PN_PSO_PREP_MIN_AVAIL_MB));
        assert!(!pn_pso_prep_low_mem(6000, PN_PSO_PREP_MIN_AVAIL_MB));
        assert!(!pn_pso_prep_low_mem(100, 0));
        assert!(!pn_pso_prep_low_mem(0, PN_PSO_PREP_MIN_AVAIL_MB));
        assert!(!pn_pso_prep_low_mem(0, 0));
    }
}
