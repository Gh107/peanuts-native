// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! DM_VK_CAPS_OFF: the capabilities a device has that the replay counts as missing.

use rt_gpu_hal::{
    bcn_mode_name, evaluate_hal, parse_caps_off, pn_hal_caps_off, PnHalProbeInput,
    PN_CAP_OFF_DUAL_SRC, PN_CAP_OFF_IMAGE_ALIAS, PN_CAP_OFF_INST_DIV, PN_CAP_OFF_LOGIC_OP,
    PN_CAP_OFF_NULL_DESC, PN_CAP_OFF_SHADER_LAYER, PN_QUIRK_NO_IMAGE_ALIASING, PN_QUIRK_NO_NULL_DESCRIPTOR,
    VK_DRIVER_ID_MESA_TURNIP, VK_VENDOR_QUALCOMM, VertexLayer, vertex_layer,
};

const ALL: u32 = PN_CAP_OFF_NULL_DESC
    | PN_CAP_OFF_IMAGE_ALIAS
    | PN_CAP_OFF_INST_DIV
    | PN_CAP_OFF_DUAL_SRC
    | PN_CAP_OFF_LOGIC_OP
    | PN_CAP_OFF_SHADER_LAYER;

#[test]
fn names_parse_to_their_bits_and_unknown_ones_are_returned() {
    assert_eq!(parse_caps_off(""), (0, vec![]));
    assert_eq!(parse_caps_off("none"), (0, vec![]));
    assert_eq!(parse_caps_off("0"), (0, vec![]));
    assert_eq!(
        parse_caps_off(" null_desc , dual_src,,"),
        (PN_CAP_OFF_NULL_DESC | PN_CAP_OFF_DUAL_SRC, vec![])
    );
    assert_eq!(
        parse_caps_off("null_desc,image_alias,inst_div,dual_src,logic_op,shader_layer"),
        (ALL, vec![])
    );
    assert_eq!(parse_caps_off("all"), (ALL, vec![]));
    assert_eq!(
        parse_caps_off("logic_op,nulldesc"),
        (PN_CAP_OFF_LOGIC_OP, vec!["nulldesc".to_string()])
    );
}

#[test]
fn the_flags_it_names_are_cleared_and_the_others_kept() {
    let (mut null_desc, mut inst_div, mut dual_src, mut logic_op) = (1, 1, 1, 1);
    let bits = unsafe {
        pn_hal_caps_off(
            c"inst_div,logic_op,image_alias".as_ptr(),
            &mut null_desc,
            &mut inst_div,
            &mut dual_src,
            &mut logic_op,
        )
    };
    assert_eq!(bits, PN_CAP_OFF_INST_DIV | PN_CAP_OFF_LOGIC_OP | PN_CAP_OFF_IMAGE_ALIAS);
    assert_eq!((null_desc, inst_div, dual_src, logic_op), (1, 0, 1, 0));

    // unset: nothing changes; NULL flag pointers are skipped
    let bits = unsafe {
        pn_hal_caps_off(core::ptr::null(), &mut null_desc, &mut inst_div, &mut dual_src, &mut logic_op)
    };
    assert_eq!((bits, null_desc, dual_src), (0, 1, 1));
    let null = core::ptr::null_mut();
    assert!(vertex_layer().extension, "as it is until a device says otherwise");
    assert_eq!(unsafe { pn_hal_caps_off(c"all".as_ptr(), null, null, null, null) }, ALL);
    assert_eq!(vertex_layer(), VertexLayer::default());
}

#[test]
fn the_hal_counts_image_aliasing_and_null_descriptors_as_missing() {
    let turnip = PnHalProbeInput {
        driver_id: VK_DRIVER_ID_MESA_TURNIP,
        vendor_id: VK_VENDOR_QUALCOMM,
        ..Default::default()
    };
    let plain = evaluate_hal(&turnip);
    assert_eq!(plain.quirks & (PN_QUIRK_NO_IMAGE_ALIASING | PN_QUIRK_NO_NULL_DESCRIPTOR), 0);
    assert!(!plain.lsfg_defaults.use_dummy_descriptor);

    let off = evaluate_hal(&PnHalProbeInput {
        caps_off: PN_CAP_OFF_IMAGE_ALIAS | PN_CAP_OFF_NULL_DESC,
        ..turnip
    });
    assert_ne!(off.quirks & PN_QUIRK_NO_IMAGE_ALIASING, 0);
    assert_ne!(off.quirks & PN_QUIRK_NO_NULL_DESCRIPTOR, 0);
    assert!(off.lsfg_defaults.use_dummy_descriptor);
    assert_eq!(off.backend, plain.backend, "the backend stays the device's own");
}

#[test]
fn bcn_mode_names_for_the_log() {
    assert_eq!(bcn_mode_name(true, 0x7F), c"software-forced");
    assert_eq!(bcn_mode_name(false, 0), c"software");
    assert_eq!(bcn_mode_name(false, 0x7F), c"native");
    assert_eq!(bcn_mode_name(false, 0x07), c"partial");
}
