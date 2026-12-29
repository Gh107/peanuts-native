// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// has_cap: the leading OpCapability instructions, and where the scan stops (the cut-off, header-only, after-another and zero-length cases).

use rt_pso::has_cap;

const HEAD: [u32; 5] = [0x0723_0203, 0x0001_0300, 0, 20, 0];
const CAP: u32 = (2 << 16) | 17;

fn module(rest: &[u32]) -> Vec<u32> {
    let mut w = HEAD.to_vec();
    w.extend_from_slice(rest);
    w
}

#[test]
fn has_cap_reads_the_leading_capabilities_only() {
    let mv = module(&[CAP, 1, CAP, 2, CAP, 57]);
    assert!(has_cap(&mv, 2));
    assert!(has_cap(&mv, 57));
    assert!(!has_cap(&mv, 11));
    assert!(
        !has_cap(&mv[..6], 1),
        "a capability cut off by the module's end is not read"
    );
    assert!(
        !has_cap(&mv[..5], 1),
        "a header-only module declares nothing"
    );
    assert!(
        !has_cap(&module(&[(3 << 16) | 14, 0, 1, CAP, 57]), 57),
        "a capability after another instruction is not read"
    );
    assert!(
        !has_cap(&module(&[CAP, 1, 17, CAP, 57]), 57),
        "a zero-length instruction ends the scan"
    );
    assert!(!has_cap(&[], 1));
}

#[test]
fn malformed_capability_ends_the_prefix_for_rust_and_c() {
    for malformed in [&[1 << 16 | 17][..], &[3 << 16 | 17, 57, 0]] {
        let mut w = module(&[CAP, 1]);
        w.extend_from_slice(malformed);
        w.extend([CAP, 57]);
        assert!(has_cap(&w, 1));
        assert!(!has_cap(&w, 57));
        // SAFETY: the slice is readable for the duration of the call.
        assert_eq!(
            unsafe { rt_pso::pn_pso_has_cap(w.as_ptr(), w.len(), 57) },
            0
        );
    }
}
