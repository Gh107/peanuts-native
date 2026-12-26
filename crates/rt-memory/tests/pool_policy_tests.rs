// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Tests for deferred pool materialization, zero-slack sizing, gmem_active gating, and C ABI.

use rt_memory::pool_policy::{
    HIGH_MEM_FLOOR_MB, LOW_MEM_CEIL_MB, allocation_size_with_slack, can_finalize_now,
    classify_ram_tier, decide_init, decide_lookup, effective_ue_texture_pool_mb,
    finish_materialize, gmem_active, mark_gmem_active, next_on_finalize, set_gmem_active,
    zero_slack,
};
use rt_memory::*;

fn cfg(strategy: PnMemChoice, ram_tier: PnRamTier, gmem_active: bool) -> PnPoolPolicyCfg {
    PnPoolPolicyCfg {
        strategy,
        ram_tier,
        gmem_active,
        defer_ordinary: true,
        gate_tex_on_gmem: true,
        part_min_bytes: 1024 << 20,
        part_gran_bytes: 16 << 20,
    }
}

#[test]
fn ram_tier_classification_edges() {
    assert_eq!(classify_ram_tier(0), PnRamTier::Mid);
    assert_eq!(classify_ram_tier(4096), PnRamTier::LowMem);
    assert_eq!(classify_ram_tier(LOW_MEM_CEIL_MB - 1), PnRamTier::LowMem);
    assert_eq!(classify_ram_tier(LOW_MEM_CEIL_MB), PnRamTier::Mid);
    assert_eq!(classify_ram_tier(8192), PnRamTier::Mid);
    assert_eq!(classify_ram_tier(HIGH_MEM_FLOOR_MB - 1), PnRamTier::Mid);
    assert_eq!(classify_ram_tier(HIGH_MEM_FLOOR_MB), PnRamTier::High);
    assert_eq!(classify_ram_tier(12288), PnRamTier::High);
    assert_eq!(classify_ram_tier(16384), PnRamTier::High);

    assert!(zero_slack(PnRamTier::LowMem));
    assert!(!zero_slack(PnRamTier::Mid));
    assert!(!zero_slack(PnRamTier::High));
}

#[test]
fn all_strategies_defer_ordinary_pools_and_set_zero_slack_on_low_mem() {
    let strategies = [
        PnMemChoice::PlacedMap,
        PnMemChoice::ExportedAlias,
        PnMemChoice::AhbAlias,
        PnMemChoice::ShadowBufferPool,
    ];
    for strat in strategies {
        for (mb, expect_zs) in [(4096, true), (8192, false), (12288, false)] {
            let tier = classify_ram_tier(mb);
            let c = cfg(strat, tier, false);
            let plan = decide_init(PnPoolKind::Ordinary, 64 << 20, &c);
            assert!(!plan.should_materialize, "{strat:?} mb={mb}");
            assert_eq!(plan.zero_slack, expect_zs, "{strat:?} mb={mb}");
            assert!(!plan.stay_staging, "{strat:?} mb={mb}");
            assert_eq!(plan.next_state, PnPoolState::Deferred);
        }
    }
}

#[test]
fn ahb_alias_and_low_mem_force_defer_even_when_defer_ordinary_disabled() {
    let mut c = cfg(PnMemChoice::AhbAlias, PnRamTier::High, true);
    c.defer_ordinary = false;
    let ahb_plan = decide_init(PnPoolKind::Ordinary, 64 << 20, &c);
    assert!(!ahb_plan.should_materialize);
    assert_eq!(ahb_plan.next_state, PnPoolState::Deferred);

    c.strategy = PnMemChoice::PlacedMap;
    c.ram_tier = PnRamTier::LowMem;
    let low_plan = decide_init(PnPoolKind::Ordinary, 64 << 20, &c);
    assert!(!low_plan.should_materialize);
    assert!(low_plan.zero_slack);

    c.ram_tier = PnRamTier::High;
    let high_plan = decide_init(PnPoolKind::Ordinary, 64 << 20, &c);
    assert!(high_plan.should_materialize);
    assert_eq!(high_plan.next_state, PnPoolState::Materializing);
}

#[test]
fn parts_enabled_only_for_non_shadow_strategies_above_threshold() {
    let big = 2048 << 20;
    for strat in [
        PnMemChoice::PlacedMap,
        PnMemChoice::ExportedAlias,
        PnMemChoice::AhbAlias,
    ] {
        let c = cfg(strat, PnRamTier::Mid, false);
        let p = decide_init(PnPoolKind::Ordinary, big, &c);
        assert!(p.use_parts, "{strat:?}");
        assert_eq!(p.part_gran_bytes, 16 << 20);
        let small = decide_init(PnPoolKind::Ordinary, 512 << 20, &c);
        assert!(!small.use_parts, "{strat:?}");
    }
    let shadow_cfg = cfg(PnMemChoice::ShadowBufferPool, PnRamTier::Mid, false);
    let sp = decide_init(PnPoolKind::Ordinary, big, &shadow_cfg);
    assert!(!sp.use_parts);
    assert_eq!(sp.part_gran_bytes, 0);
}

#[test]
fn texture_only_pools_gate_on_gmem_active_until_bound() {
    for strat in [
        PnMemChoice::AhbAlias,
        PnMemChoice::PlacedMap,
        PnMemChoice::ShadowBufferPool,
    ] {
        let off = cfg(strat, PnRamTier::LowMem, false);
        let init_off = decide_init(PnPoolKind::TextureOnly, 128 << 20, &off);
        assert!(!init_off.should_materialize);
        assert!(init_off.stay_staging);
        assert_eq!(init_off.next_state, PnPoolState::StagingOnly);

        let lk_tex = decide_lookup(
            PnPoolKind::TextureOnly,
            PnPoolState::StagingOnly,
            128 << 20,
            false,
            true,
            &off,
        );
        assert!(!lk_tex.should_materialize);
        assert!(lk_tex.stay_staging);
        assert_eq!(lk_tex.next_state, PnPoolState::StagingOnly);

        let lk_gmem = decide_lookup(
            PnPoolKind::TextureOnly,
            PnPoolState::StagingOnly,
            128 << 20,
            true,
            true,
            &off,
        );
        assert!(lk_gmem.should_materialize);
        assert!(!lk_gmem.stay_staging);
        assert_eq!(lk_gmem.next_state, PnPoolState::Materializing);

        let on = cfg(strat, PnRamTier::LowMem, true);
        let init_on = decide_init(PnPoolKind::TextureOnly, 128 << 20, &on);
        assert!(!init_on.stay_staging);
        assert_eq!(init_on.next_state, PnPoolState::Deferred);
    }
}

#[test]
fn virtual_and_zero_size_pools_never_materialize() {
    let mut c = cfg(PnMemChoice::PlacedMap, PnRamTier::High, true);
    c.defer_ordinary = false;
    let vp = decide_init(PnPoolKind::Virtual, 1 << 30, &c);
    assert!(!vp.should_materialize);
    let zp = decide_init(PnPoolKind::Ordinary, 0, &c);
    assert!(!zp.should_materialize);
    let lk = decide_lookup(
        PnPoolKind::Virtual,
        PnPoolState::Deferred,
        1 << 30,
        true,
        false,
        &c,
    );
    assert!(!lk.should_materialize);
}

#[test]
fn finalize_and_race_state_transitions() {
    assert!(can_finalize_now(PnPoolState::Deferred));
    assert!(can_finalize_now(PnPoolState::StagingOnly));
    assert!(can_finalize_now(PnPoolState::Resident));
    assert!(!can_finalize_now(PnPoolState::Materializing));

    assert_eq!(
        next_on_finalize(PnPoolState::Materializing),
        PnPoolState::Finalizing
    );
    assert_eq!(
        next_on_finalize(PnPoolState::Deferred),
        PnPoolState::Finalized
    );
    assert_eq!(
        next_on_finalize(PnPoolState::Resident),
        PnPoolState::Finalized
    );
    assert_eq!(
        finish_materialize(PnPoolState::Materializing),
        PnPoolState::Resident
    );
    assert_eq!(
        finish_materialize(PnPoolState::Finalizing),
        PnPoolState::Finalizing
    );

    let c = cfg(PnMemChoice::PlacedMap, PnRamTier::Mid, true);
    for st in [
        PnPoolState::Finalizing,
        PnPoolState::Finalized,
        PnPoolState::Resident,
        PnPoolState::Materializing,
    ] {
        let p = decide_lookup(PnPoolKind::Ordinary, st, 16 << 20, true, false, &c);
        assert!(!p.should_materialize, "state={st:?}");
        assert_eq!(p.next_state, st);
    }
}

#[test]
fn zero_slack_alignment_and_overflow_safety() {
    assert_eq!(allocation_size_with_slack(0, 4096, PnRamTier::LowMem), 0);
    assert_eq!(
        allocation_size_with_slack(4097, 4096, PnRamTier::LowMem),
        8192
    );
    assert_eq!(
        allocation_size_with_slack(4096, 4096, PnRamTier::LowMem),
        4096
    );
    assert_eq!(allocation_size_with_slack(100, 64, PnRamTier::Mid), 128);
    assert_eq!(allocation_size_with_slack(10, 3, PnRamTier::High), 12);
    assert_eq!(
        allocation_size_with_slack(u64::MAX, 4096, PnRamTier::LowMem),
        u64::MAX
    );
    assert_eq!(
        allocation_size_with_slack(u64::MAX - 10, 4096, PnRamTier::Mid),
        u64::MAX
    );
}

#[test]
fn gmem_active_latch_and_c_abi_safety() {
    set_gmem_active(false);
    assert!(!gmem_active());
    assert!(mark_gmem_active());
    assert!(!mark_gmem_active());
    assert!(gmem_active());
    assert!(pn_mem_pool_set_gmem_active(false));
    assert!(!pn_mem_pool_gmem_active());

    unsafe {
        let null_init = pn_mem_pool_decide_init(PnPoolKind::Ordinary, 1024, core::ptr::null());
        assert!(!null_init.should_materialize);
        let null_lk = pn_mem_pool_decide_lookup(
            PnPoolKind::Ordinary,
            PnPoolState::Deferred,
            1024,
            false,
            false,
            core::ptr::null(),
        );
        assert!(!null_lk.should_materialize);

        let c = cfg(PnMemChoice::AhbAlias, PnRamTier::LowMem, false);
        let p = pn_mem_pool_decide_init(PnPoolKind::TextureOnly, 64 << 20, &c);
        assert!(p.stay_staging && p.zero_slack && !p.should_materialize);
        assert_eq!(pn_mem_pool_ram_tier(4096), PnRamTier::LowMem);
        assert!(pn_mem_pool_zero_slack(PnRamTier::LowMem));
        assert_eq!(pn_mem_pool_alloc_size(4097, 4096, PnRamTier::LowMem), 8192);
        assert!(pn_mem_pool_can_finalize(PnPoolState::Deferred));
        assert_eq!(
            pn_mem_pool_on_finalize(PnPoolState::Materializing),
            PnPoolState::Finalizing
        );
    }
}

#[test]
fn low_mem_part_min_and_join_floor_helpers() {
    // LowMem lowers default 1024 MiB threshold to 256 MiB when env is not explicit
    assert_eq!(
        effective_part_min_bytes(1024, false, PnRamTier::LowMem),
        256 << 20
    );
    assert_eq!(
        effective_part_min_bytes(1024, true, PnRamTier::LowMem),
        1024 << 20
    );
    assert_eq!(
        effective_part_min_bytes(512, false, PnRamTier::LowMem),
        256 << 20
    );
    assert_eq!(
        effective_part_min_bytes(128, false, PnRamTier::LowMem),
        128 << 20
    );
    assert_eq!(effective_part_min_bytes(0, false, PnRamTier::LowMem), 0);
    assert_eq!(effective_part_min_bytes(0, true, PnRamTier::LowMem), 0);
    assert_eq!(
        effective_part_min_bytes(1024, false, PnRamTier::Mid),
        1024 << 20
    );
    assert_eq!(
        effective_part_min_bytes(1024, false, PnRamTier::High),
        1024 << 20
    );

    // Pressed join floor halves to 128 MiB on LowMem only
    assert_eq!(low_mem_join_floor_mb(PnRamTier::LowMem), 128);
    assert_eq!(low_mem_join_floor_mb(PnRamTier::Mid), 256);
    assert_eq!(low_mem_join_floor_mb(PnRamTier::High), 256);

    // C ABI parity
    assert_eq!(
        pn_mem_pool_part_min(1024, false, PnRamTier::LowMem),
        256 << 20
    );
    assert_eq!(
        pn_mem_pool_part_min(1024, true, PnRamTier::LowMem),
        1024 << 20
    );
    assert_eq!(pn_mem_pool_part_min(0, false, PnRamTier::LowMem), 0);
    assert_eq!(pn_mem_join_floor_mb(PnRamTier::LowMem), 128);
    assert_eq!(pn_mem_join_floor_mb(PnRamTier::Mid), 256);
    assert_eq!(pn_mem_join_floor_mb(PnRamTier::High), 256);
}

#[test]
fn ue_texture_pool_ram_tier_scaling() {
    // LowMem (< 6 GiB) caps 1000 MB to 300 MB
    assert_eq!(effective_ue_texture_pool_mb(1000, false, 4096), 300);
    assert_eq!(effective_ue_texture_pool_mb(1000, false, 5147), 300);
    // Mid (6..10 GiB) caps 1000 MB to 400 MB
    assert_eq!(effective_ue_texture_pool_mb(1000, false, 7391), 400);
    assert_eq!(effective_ue_texture_pool_mb(1000, false, 8192), 400);
    // High (>= 10 GiB) keeps 1000 MB untouched
    assert_eq!(effective_ue_texture_pool_mb(1000, false, 11265), 1000);
    assert_eq!(effective_ue_texture_pool_mb(1000, false, 15109), 1000);
    // Unknown RAM, disabled (0), smaller profile values, and explicit env overrides pass through
    assert_eq!(effective_ue_texture_pool_mb(1000, false, 0), 1000);
    assert_eq!(effective_ue_texture_pool_mb(0, false, 4096), 0);
    assert_eq!(effective_ue_texture_pool_mb(0, false, 8192), 0);
    assert_eq!(effective_ue_texture_pool_mb(250, false, 4096), 250);
    assert_eq!(effective_ue_texture_pool_mb(250, false, 8192), 250);
    assert_eq!(effective_ue_texture_pool_mb(1000, true, 4096), 1000);
    assert_eq!(effective_ue_texture_pool_mb(1000, true, 8192), 1000);
    // C ABI parity
    assert_eq!(pn_mem_ue_texture_pool_mb(1000, false, 5147), 300);
    assert_eq!(pn_mem_ue_texture_pool_mb(1000, false, 7391), 400);
    assert_eq!(pn_mem_ue_texture_pool_mb(1000, false, 11265), 1000);
    assert_eq!(pn_mem_ue_texture_pool_mb(1000, true, 4096), 1000);
    assert_eq!(pn_mem_ue_texture_pool_mb(1000, false, 0), 1000);
    assert_eq!(pn_mem_ue_texture_pool_mb(0, false, 4096), 0);
    assert_eq!(pn_mem_ue_texture_pool_mb(250, false, 4096), 250);
}

#[test]
fn ue_pool_override_replaces_the_profile_even_when_disabled() {
    assert_eq!(pn_mem_ue_pool_target_mb(1000, true, 0), 0);
    assert_eq!(pn_mem_ue_pool_target_mb(1000, true, -1), 0);
    assert_eq!(pn_mem_ue_pool_target_mb(0, true, 1200), 1200);
    assert_eq!(pn_mem_ue_pool_target_mb(1000, true, 250), 250);
    assert_eq!(pn_mem_ue_pool_target_mb(0, false, 1200), 0);
    assert_eq!(pn_mem_ue_pool_target_mb(-1, false, 1200), 0);
    assert_eq!(pn_mem_ue_pool_target_mb(250, false, 0), 250);
}
