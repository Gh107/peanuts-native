// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Typed patch operations (`patch-ops/1`), gated raw code cuts, and named anchors (`pnk-anchors/1`).

#![deny(unsafe_code)]

mod anchors;
mod patches;

pub use anchors::{AnchorEntry, AnchorKind, AnchorsManifest, parse_anchors, parse_anchors_with_capabilities};
pub use patches::{
    AspectFormula, ObsActionKind, ObsLoadAdaptive, PatchManifest, PatchSite, RawCut, TypedPatch, TypedPatchOp,
    parse_byte_pattern, parse_hex_bytes, parse_patches, parse_patches_with_capabilities,
};

#[cfg(test)]
mod tests {
    use pnk_format::Capabilities;

    use super::*;

    #[test]
    fn parses_typed_ops_and_enforces_bounds() {
        let toml = br#"format = "patch-ops/1"

[[op]]
id = "fps"
op = "fps_interval"
site = 0x1040
expect = "1F 20 03 D5"
mode = "from_target_fps"

[[op]]
id = "aspect"
op = "aspect_float"
site = { find = "00 10 2E 1E ?? ?? ?? 94", offset = 0, section = "code" }
expect = "00 10 2E 1E"
formula = "ratio"

[[raw_cut]]
id = "custom"
site = 0x2000
expect = "1F 20 03 D5"
bytes = "00 00 80 52"
reason = "Test raw cut."
"#;
        let parsed = parse_patches(toml).unwrap();
        assert_eq!(parsed.ops.len(), 2);
        assert_eq!(parsed.raw_cuts.len(), 1);
        assert!(matches!(parsed.ops[0].op, TypedPatchOp::FpsInterval { .. }));
        assert!(matches!(
            parsed.ops[1].op,
            TypedPatchOp::AspectFloat {
                formula: AspectFormula::Ratio
            }
        ));

        let caps_no_raw = {
            let mut v = Capabilities::default();
            v.typed_patches = true;
            v.raw_code_cuts = false;
            v
        };
        assert_eq!(
            parse_patches_with_capabilities(toml, &caps_no_raw).unwrap_err().code,
            "capability"
        );

        let bad_nop =
            b"format = \"patch-ops/1\"\n[[op]]\nop = \"nop\"\nsite = 0x10\nexpect = \"1F 20 03 D5\"\ncount = 9\n";
        assert_eq!(parse_patches(bad_nop).unwrap_err().code, "schema:op.count");

        let bad_reg =
            b"format = \"patch-ops/1\"\n[[op]]\nop = \"mov_imm\"\nsite = 0x10\nexpect = \"1F 20 03 D5\"\nreg = \"w29\"\nvalue = 1\n";
        assert_eq!(parse_patches(bad_reg).unwrap_err().code, "schema:op.reg");

        assert!(parse_byte_pattern("?? 20 03 D5").is_none());
        assert!(parse_byte_pattern("1F 20 03").is_none());
        assert!(parse_byte_pattern("1F ?? ?? D5").is_some());
    }

    #[test]
    fn parses_anchors_and_enforces_capability() {
        let toml = br#"format = "pnk-anchors/1"

[[anchor]]
name = "game.display.set_res"
kind = "code_hook"
site = "0x1B4D0"
expect = "E0 03 1F AA"
pattern = "E0 03 1F AA ?? ?? ?? 94"
"#;
        let caps_off = Capabilities::default();
        assert_eq!(
            parse_anchors_with_capabilities(toml, &caps_off).unwrap_err().code,
            "capability"
        );
        let caps_on = {
            let mut v = Capabilities::default();
            v.anchors = true;
            v
        };
        let parsed = parse_anchors_with_capabilities(toml, &caps_on).unwrap();
        assert_eq!(parsed.anchors.len(), 1);
        assert_eq!(parsed.anchors[0].kind, AnchorKind::CodeHook);
        assert_eq!(parsed.anchors[0].pattern.as_ref().unwrap().len(), 8);
    }

    #[test]
    fn parses_switch2_typed_ops_frame_step_code_word_and_obs_action() {
        let toml = br#"format = "patch-ops/1"

[[op]]
id = "fstep-main"
op = "frame_step"
site = 0x1200
expect = "1F 20 03 D5"
mode = "vsync_hold"
target_fps = 60
hold_vsyncs = true
state_slot = "frame_state"

[[op]]
id = "cw-startup"
op = "code_word"
site = 0x2400
expect = "00 00 80 D2 00 00 80 D2"
replace = "20 00 80 D2 C0 03 5F D6"

[[op]]
id = "obs-tls-scale"
op = "obs_action"
site = 0x3000
expect = "E0 03 1F AA"
action = "tls_float_scale"
reg = "x19"
offset = 0x48
scale = 1.25
anchor = "game.view.scale"
load_adaptive = { metric = "gpu_ms", low = 10.0, high = 16.0, min_scale = 0.75 }

[[op]]
id = "obs-array-clamp"
op = "obs_action"
site = 0x3100
expect = "E1 03 1F AA"
action = "array_clamp"
reg = "x0"
offset = 0x10
count = 4
stride = 4
min = 1.0
max = 250.0

[[op]]
id = "obs-reg-scale"
op = "obs_action"
site = 0x3200
expect = "00 10 2E 1E"
action = "reg_float_scale"
reg = "s0"
scale = 0.85
"#;
        let caps_off = Capabilities::default();
        assert_eq!(
            parse_patches_with_capabilities(toml, &caps_off).unwrap_err().code,
            "capability"
        );
        let mut caps_on = Capabilities::default();
        caps_on.typed_patches = true;
        let parsed = parse_patches_with_capabilities(toml, &caps_on).unwrap();
        assert_eq!(parsed.ops.len(), 5);
        assert!(matches!(
            &parsed.ops[0].op,
            TypedPatchOp::FrameStep { mode, target_fps: Some(60), hold_vsyncs: true, state_slot: Some(slot) }
                if mode == "vsync_hold" && slot == "frame_state"
        ));
        assert!(matches!(
            &parsed.ops[1].op,
            TypedPatchOp::CodeWord { replace } if replace.len() == 8
        ));
        assert!(matches!(
            &parsed.ops[2].op,
            TypedPatchOp::ObsAction {
                action: ObsActionKind::TlsFloatScale,
                reg,
                offset: 0x48,
                load_adaptive: Some(env),
                ..
            } if reg == "x19" && env.metric == "gpu_ms" && (env.min_scale - 0.75).abs() < 1e-6
        ));
        assert!(matches!(
            &parsed.ops[3].op,
            TypedPatchOp::ObsAction {
                action: ObsActionKind::ArrayClamp,
                count: 4,
                stride: 4,
                ..
            }
        ));
        assert!(matches!(
            &parsed.ops[4].op,
            TypedPatchOp::ObsAction { action: ObsActionKind::RegFloatScale, reg, offset: 0, .. } if reg == "s0"
        ));

        // Reject invalid cases
        for (bad, want_code) in [
            (
                "format = \"patch-ops/1\"\n[[op]]\nop = \"code_word\"\nsite = 0x102\nexpect = \"1F 20 03 D5\"\nreplace = \"00 00 80 D2\"\n",
                "schema:op.site",
            ),
            (
                "format = \"patch-ops/1\"\n[[op]]\nop = \"code_word\"\nsite = 0x100\nexpect = \"1F 20 03 D5\"\nreplace = \"00 00 80 D2 1F 20 03 D5\"\n",
                "schema:op.replace",
            ),
            (
                "format = \"patch-ops/1\"\n[[op]]\nop = \"frame_step\"\nsite = 0x100\nexpect = \"1F 20 03 D5\"\nmode = \"bogus\"\n",
                "schema:op.mode",
            ),
            (
                "format = \"patch-ops/1\"\n[[op]]\nop = \"obs_action\"\nsite = 0x100\nexpect = \"1F 20 03 D5\"\naction = \"reg_float_scale\"\nreg = \"x0\"\nscale = 1.0\n",
                "schema:op.reg",
            ),
            (
                "format = \"patch-ops/1\"\n[[op]]\nop = \"obs_action\"\nsite = 0x100\nexpect = \"1F 20 03 D5\"\naction = \"array_clamp\"\nreg = \"x0\"\nmin = 10.0\nmax = 2.0\n",
                "schema:op.max",
            ),
            (
                "format = \"patch-ops/1\"\n[[op]]\nop = \"obs_action\"\nsite = 0x100\nexpect = \"1F 20 03 D5\"\naction = \"tls_float_scale\"\nreg = \"x1\"\nscale = 1.0\nload_adaptive = { metric = \"gpu_ms\", low = 16.0, high = 10.0, min_scale = 0.5 }\n",
                "schema:op[0].load_adaptive",
            ),
        ] {
            let err = parse_patches(bad.as_bytes()).unwrap_err();
            assert_eq!(err.code, want_code, "bad input: {bad}\ngot: {err}");
        }
    }
}
