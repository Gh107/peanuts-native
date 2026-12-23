// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use rt_pso::gmem_bypass::gmem_bypass;

mod modules;
use modules::*;

#[test]
fn gmem_bypass_rewrites_non_c0_and_is_idempotent() {
    let (out, sites) = gmem_bypass(&CS_GMEM_BYPASS, 0, 1 << 1, 1 << 2, 3)
        .expect("should succeed")
        .expect("should rewrite");
    assert_eq!(sites, 1);
    assert_eq!(out[3], CS_GMEM_BYPASS[3] + 1); // synthesized OpConstantFalse

    // Running again on the rewritten module must be a no-op.
    assert!(
        gmem_bypass(&out, 0, 1 << 1, 1 << 2, 3)
            .expect("should succeed")
            .is_none()
    );
}

#[test]
fn gmem_bypass_noop_and_malformed() {
    assert!(gmem_bypass(&[], 0, 1, 2, 3).expect("ok").is_none());
    assert!(gmem_bypass(&CS_GMEM_BYPASS, 0, 0, 1 << 2, 3).expect("ok").is_none());
    assert!(gmem_bypass(&CS_GMEM_BYPASS, 0, 1 << 1, 0, 3).expect("ok").is_none());

    let mut bad = CS_GMEM_BYPASS[..10].to_vec();
    bad[5] = 0x00ff_0011;
    assert!(gmem_bypass(&bad, 0, 1 << 1, 1 << 2, 3).is_err());
}
