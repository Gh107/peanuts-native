// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Tests for `rt_gpu_hal::glattr` (EGL attribute rewrites and wide-call tables).

use core::ffi::c_char;
use core::ptr;
use std::ffi::CString;

use rt_gpu_hal::{
    GLATTR_WIDE_REFUSED, GLATTR_WIDE_WRAPPED, PN_GLATTR_CONFORMANT, PN_GLATTR_CONTEXT_FLAGS,
    PN_GLATTR_CONTEXT_PROFILE_MASK, PN_GLATTR_FORWARD_COMPATIBLE_BIT, PN_GLATTR_NONE,
    PN_GLATTR_OPENGL_API, PN_GLATTR_OPENGL_BIT, PN_GLATTR_OPENGL_ES_API, PN_GLATTR_OPENGL_ES3_BIT,
    PN_GLATTR_RENDERABLE_TYPE, PN_GLATTR_WIDE_REFUSED_COUNT, PN_GLATTR_WIDE_WRAPPED_COUNT,
    glattr_name_in, glattr_wide_is_refused, glattr_wide_is_wrapped, pn_hal_glattr_api,
    pn_hal_glattr_config_attrs, pn_hal_glattr_context_attrs, pn_hal_glattr_name_in,
    pn_hal_glattr_wide_is_refused, pn_hal_glattr_wide_is_wrapped,
};

#[test]
fn api_rewrites_desktop_gl_to_es_only() {
    assert_eq!(
        pn_hal_glattr_api(PN_GLATTR_OPENGL_API),
        PN_GLATTR_OPENGL_ES_API
    );
    assert_eq!(
        pn_hal_glattr_api(PN_GLATTR_OPENGL_ES_API),
        PN_GLATTR_OPENGL_ES_API
    );
    assert_eq!(pn_hal_glattr_api(0), 0);
    assert_eq!(pn_hal_glattr_api(0x30A1), 0x30A1); // EGL_OPENVG_API passes unchanged
}

#[test]
fn config_attrs_rewrites_desktop_bits_and_preserves_others() {
    let cfg = [
        0x3024,
        8,
        0x3023,
        8,
        0x3022,
        8,
        0x3021,
        8,
        0x3025,
        24,
        0x3033,
        0x5,
        PN_GLATTR_RENDERABLE_TYPE,
        PN_GLATTR_OPENGL_BIT,
        PN_GLATTR_CONFORMANT,
        PN_GLATTR_OPENGL_BIT | 0x4,
        PN_GLATTR_NONE,
    ];
    let mut out = [-1i32; 64];
    // SAFETY: `cfg` is terminated by `PN_GLATTR_NONE`, `out` has 64 writable ints.
    let n = unsafe { pn_hal_glattr_config_attrs(cfg.as_ptr(), out.as_mut_ptr(), 64) };
    assert_eq!(n, 8);
    assert_eq!(out[16], PN_GLATTR_NONE);
    assert_eq!(out[12], PN_GLATTR_RENDERABLE_TYPE);
    assert_eq!(out[13], PN_GLATTR_OPENGL_ES3_BIT);
    assert_eq!(out[14], PN_GLATTR_CONFORMANT);
    assert_eq!(out[15], PN_GLATTR_OPENGL_ES3_BIT | 0x4);
    assert_eq!((out[0], out[1], out[10], out[11]), (0x3024, 8, 0x3033, 0x5));

    // ES2 bit alone is untouched.
    let es2_only = [PN_GLATTR_RENDERABLE_TYPE, 0x4, PN_GLATTR_NONE];
    let mut out_es2 = [-1i32; 8];
    // SAFETY: valid terminated input and writable output.
    assert_eq!(
        unsafe { pn_hal_glattr_config_attrs(es2_only.as_ptr(), out_es2.as_mut_ptr(), 8) },
        1
    );
    assert_eq!(
        &out_es2[..3],
        &[PN_GLATTR_RENDERABLE_TYPE, 0x4, PN_GLATTR_NONE]
    );

    // Renderable type with both desktop GL and ES2 keeps ES2 and swaps GL -> ES3.
    let combo = [
        PN_GLATTR_RENDERABLE_TYPE,
        PN_GLATTR_OPENGL_BIT | 0x4,
        PN_GLATTR_NONE,
    ];
    // SAFETY: valid terminated input and writable output.
    assert_eq!(
        unsafe { pn_hal_glattr_config_attrs(combo.as_ptr(), out_es2.as_mut_ptr(), 8) },
        1
    );
    assert_eq!(
        &out_es2[..3],
        &[
            PN_GLATTR_RENDERABLE_TYPE,
            PN_GLATTR_OPENGL_ES3_BIT | 0x4,
            PN_GLATTR_NONE
        ]
    );
}

#[test]
fn config_attrs_handles_null_empty_and_small_caps() {
    let cfg = [0x3024, 8, 0x3023, 8, 0x3022, 8, PN_GLATTR_NONE];
    let mut out = [-1i32; 64];

    // NULL input -> empty list.
    // SAFETY: null input is allowed, `out` is writable.
    assert_eq!(
        unsafe { pn_hal_glattr_config_attrs(ptr::null(), out.as_mut_ptr(), 64) },
        0
    );
    assert_eq!(out[0], PN_GLATTR_NONE);

    // Empty input -> empty list.
    let empty = [PN_GLATTR_NONE];
    // SAFETY: valid empty terminated input.
    assert_eq!(
        unsafe { pn_hal_glattr_config_attrs(empty.as_ptr(), out.as_mut_ptr(), 64) },
        0
    );
    assert_eq!(out[0], PN_GLATTR_NONE);

    // cap == 5 keeps 2 whole pairs and terminator.
    out.fill(-1);
    // SAFETY: valid input and cap matches buffer.
    assert_eq!(
        unsafe { pn_hal_glattr_config_attrs(cfg.as_ptr(), out.as_mut_ptr(), 5) },
        2
    );
    assert_eq!(out[4], PN_GLATTR_NONE);
    assert_eq!(out[5], -1);

    // cap == 1 or cap == 2 writes only terminator.
    for cap in [1, 2] {
        out.fill(-1);
        // SAFETY: valid input and cap matches buffer.
        assert_eq!(
            unsafe { pn_hal_glattr_config_attrs(cfg.as_ptr(), out.as_mut_ptr(), cap) },
            0
        );
        assert_eq!(out[0], PN_GLATTR_NONE);
        assert_eq!(out[1], -1);
    }

    // cap <= 0 and null output return 0 without writing.
    out.fill(-1);
    // SAFETY: zero/negative cap and null output are guarded.
    assert_eq!(
        unsafe { pn_hal_glattr_config_attrs(cfg.as_ptr(), out.as_mut_ptr(), 0) },
        0
    );
    // SAFETY: negative cap is guarded.
    assert_eq!(
        unsafe { pn_hal_glattr_config_attrs(cfg.as_ptr(), out.as_mut_ptr(), -4) },
        0
    );
    assert_eq!(out[0], -1);
    // SAFETY: null output is guarded.
    assert_eq!(
        unsafe { pn_hal_glattr_config_attrs(cfg.as_ptr(), ptr::null_mut(), 64) },
        0
    );
}

#[test]
fn context_attrs_strips_profile_and_forward_compat_bit() {
    let ctx = [
        0x3098,
        3,
        PN_GLATTR_CONTEXT_PROFILE_MASK,
        0x1,
        PN_GLATTR_CONTEXT_FLAGS,
        PN_GLATTR_FORWARD_COMPATIBLE_BIT | 0x1,
        PN_GLATTR_NONE,
    ];
    let mut out = [-1i32; 64];
    // SAFETY: valid terminated input and writable output.
    let n = unsafe { pn_hal_glattr_context_attrs(ctx.as_ptr(), out.as_mut_ptr(), 64) };
    assert_eq!(n, 2);
    assert_eq!(
        &out[..5],
        &[0x3098, 3, PN_GLATTR_CONTEXT_FLAGS, 0x1, PN_GLATTR_NONE]
    );

    // Skipping profile mask frees space so both remaining pairs fit in cap == 5.
    out.fill(-1);
    // SAFETY: valid terminated input and cap == 5.
    assert_eq!(
        unsafe { pn_hal_glattr_context_attrs(ctx.as_ptr(), out.as_mut_ptr(), 5) },
        2
    );
    assert_eq!(out[4], PN_GLATTR_NONE);
    assert_eq!(out[5], -1);

    // Forward-compat bit alone clears to 0.
    let fwd_only = [
        PN_GLATTR_CONTEXT_FLAGS,
        PN_GLATTR_FORWARD_COMPATIBLE_BIT,
        PN_GLATTR_NONE,
    ];
    // SAFETY: valid terminated input and writable output.
    assert_eq!(
        unsafe { pn_hal_glattr_context_attrs(fwd_only.as_ptr(), out.as_mut_ptr(), 8) },
        1
    );
    assert_eq!(&out[..3], &[PN_GLATTR_CONTEXT_FLAGS, 0, PN_GLATTR_NONE]);

    // Null input, zero/negative cap, null output.
    // SAFETY: null input is allowed.
    assert_eq!(
        unsafe { pn_hal_glattr_context_attrs(ptr::null(), out.as_mut_ptr(), 8) },
        0
    );
    assert_eq!(out[0], PN_GLATTR_NONE);
    out[0] = -1;
    // SAFETY: non-positive cap is guarded.
    assert_eq!(
        unsafe { pn_hal_glattr_context_attrs(ctx.as_ptr(), out.as_mut_ptr(), 0) },
        0
    );
    assert_eq!(out[0], -1);
    // SAFETY: null output is guarded.
    assert_eq!(
        unsafe { pn_hal_glattr_context_attrs(ctx.as_ptr(), ptr::null_mut(), 8) },
        0
    );
}

#[test]
fn wide_wrapped_and_refused_tables_match_expected_entries() {
    let expected_wrapped = [
        "glTexSubImage3D",
        "glTexSubImage3DOES",
        "glCompressedTexSubImage3D",
        "glCompressedTexSubImage3DOES",
        "glCopyImageSubData",
        "glCopyImageSubDataEXT",
        "glCopyImageSubDataOES",
    ];
    let expected_refused = [
        "glCopyImageSubDataNV",
        "glTexSubImage3DNV",
        "glCompressedTexSubImage3DNV",
        "glExtGetTexSubImageQCOM",
        "glClearTexSubImageEXT",
        "glGetPerfCounterInfoINTEL",
    ];

    assert_eq!(GLATTR_WIDE_WRAPPED, expected_wrapped);
    assert_eq!(GLATTR_WIDE_REFUSED, expected_refused);
    assert_eq!(PN_GLATTR_WIDE_WRAPPED_COUNT, expected_wrapped.len());
    assert_eq!(PN_GLATTR_WIDE_REFUSED_COUNT, expected_refused.len());

    for name in expected_wrapped {
        assert!(glattr_wide_is_wrapped(name));
        assert!(!glattr_wide_is_refused(name));
        let c = CString::new(name).unwrap();
        // SAFETY: valid NUL-terminated CString.
        assert_eq!(unsafe { pn_hal_glattr_wide_is_wrapped(c.as_ptr()) }, 1);
        // SAFETY: valid NUL-terminated CString.
        assert_eq!(unsafe { pn_hal_glattr_wide_is_refused(c.as_ptr()) }, 0);
    }
    for name in expected_refused {
        assert!(glattr_wide_is_refused(name));
        assert!(!glattr_wide_is_wrapped(name));
        let c = CString::new(name).unwrap();
        // SAFETY: valid NUL-terminated CString.
        assert_eq!(unsafe { pn_hal_glattr_wide_is_refused(c.as_ptr()) }, 1);
        // SAFETY: valid NUL-terminated CString.
        assert_eq!(unsafe { pn_hal_glattr_wide_is_wrapped(c.as_ptr()) }, 0);
    }

    // Names with ten or fewer arguments are neither wrapped nor refused.
    for name in [
        "glTexSubImage2D",
        "glTexImage3D",
        "",
        "glCopyImageSubDataFOO",
    ] {
        assert!(!glattr_wide_is_wrapped(name));
        assert!(!glattr_wide_is_refused(name));
        let c = CString::new(name).unwrap();
        // SAFETY: valid NUL-terminated CString.
        assert_eq!(unsafe { pn_hal_glattr_wide_is_wrapped(c.as_ptr()) }, 0);
        // SAFETY: valid NUL-terminated CString.
        assert_eq!(unsafe { pn_hal_glattr_wide_is_refused(c.as_ptr()) }, 0);
    }

    // Null pointers return 0 safely.
    // SAFETY: null pointers are explicitly handled.
    assert_eq!(unsafe { pn_hal_glattr_wide_is_wrapped(ptr::null()) }, 0);
    // SAFETY: null pointers are explicitly handled.
    assert_eq!(unsafe { pn_hal_glattr_wide_is_refused(ptr::null()) }, 0);
}

#[test]
fn name_in_matches_exact_strings_and_handles_nulls() {
    assert!(glattr_name_in(&["alpha", "beta"], "beta"));
    assert!(!glattr_name_in(&["alpha", "beta"], "bet"));
    assert!(!glattr_name_in(&[], "alpha"));

    let a = CString::new("alpha").unwrap();
    let b = CString::new("beta").unwrap();
    let miss = CString::new("bet").unwrap();
    let ptrs: [*const c_char; 3] = [a.as_ptr(), ptr::null(), b.as_ptr()];
    // SAFETY: `ptrs` holds 3 valid pointers (one null) and CStrings are NUL-terminated.
    unsafe {
        assert_eq!(
            pn_hal_glattr_name_in(ptrs.as_ptr(), ptrs.len(), a.as_ptr()),
            1
        );
        assert_eq!(
            pn_hal_glattr_name_in(ptrs.as_ptr(), ptrs.len(), b.as_ptr()),
            1
        );
        assert_eq!(
            pn_hal_glattr_name_in(ptrs.as_ptr(), ptrs.len(), miss.as_ptr()),
            0
        );
        assert_eq!(pn_hal_glattr_name_in(ptrs.as_ptr(), 0, a.as_ptr()), 0);
        assert_eq!(pn_hal_glattr_name_in(ptr::null(), 3, a.as_ptr()), 0);
        assert_eq!(
            pn_hal_glattr_name_in(ptrs.as_ptr(), ptrs.len(), ptr::null()),
            0
        );
    }
}
