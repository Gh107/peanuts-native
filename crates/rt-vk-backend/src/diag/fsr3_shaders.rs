// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! FSR 3.1 compute shaders and their descriptor layouts, in dispatch order.
use crate::exec::upscale::PN_VKB_FSR3_NPASS;

// Sampled image, storage image, uniform buffer, in shader binding order.
pub(super) const KINDS: [&[u8]; PN_VKB_FSR3_NPASS] = [
    b"TTTIIIIIU",
    b"TTIIIIIIIIIUU",
    b"TTTTIIIIIIIUU",
    b"TIU",
    b"TTTTTTTTTIIIU",
    b"TTTTTTTIIU",
    b"TTTTTTTTTIIIU",
    b"TTTTTTTTTIIIU",
    b"TTIUU",
];
pub(super) fn kind(k: u8) -> i32 {
    match k {
        b'T' => 2,
        b'I' => 3,
        _ => 6,
    }
}

pub(super) fn shaders(quads: bool) -> [&'static [u32]; PN_VKB_FSR3_NPASS] {
    macro_rules! shader {
        ($name:literal) => {
            include!(concat!(env!("OUT_DIR"), "/fsr3_", $name, ".rs"))
        };
    }
    [
        shader!("prepare_inputs"),
        if quads {
            shader!("luma_pyramid")
        } else {
            shader!("luma_pyramid_nowave")
        },
        if quads {
            shader!("shading_change_pyramid")
        } else {
            shader!("shading_change_pyramid_nowave")
        },
        shader!("shading_change"),
        shader!("prepare_reactivity"),
        shader!("luma_instability"),
        shader!("accumulate"),
        shader!("accumulate_sharpen"),
        shader!("rcas"),
    ]
}

#[test]
fn fsr3_shader_bindings() {
    for quads in [false, true] {
        for (code, kinds) in shaders(quads).into_iter().zip(KINDS) {
            assert_eq!(code[0], 0x07230203);
            let mut instructions = &code[5..];
            // Propagate image types through OpTypePointer to OpVariable.
            let mut types = vec![0u8; code[3] as usize];
            let mut bindings = vec![None; kinds.len()];
            while !instructions.is_empty() {
                let op = instructions[0];
                let n = (op >> 16) as usize;
                assert!(n > 0);
                let w = &instructions[..n];
                match op & 0xffff {
                    25 => {
                        types[w[1] as usize] = match w[7] {
                            // OpTypeImage Sampled
                            1 => b'T',
                            2 => b'I',
                            _ => 0,
                        }
                    }
                    32 => {
                        types[w[1] as usize] = if w[2] == 2 {
                            b'U'
                        } else {
                            types[w[3] as usize]
                        }
                    }
                    59 => types[w[2] as usize] = types[w[1] as usize],
                    // OpDecorate Binding. Immutable samplers are at 1000 and 1001.
                    71 if w[2] == 33 && !matches!(w[3], 1000 | 1001) => {
                        assert!(bindings[w[3] as usize].replace(w[1] as usize).is_none());
                    }
                    _ => {}
                }
                instructions = &instructions[n..];
            }
            for (id, &expected) in bindings.into_iter().zip(kinds) {
                assert_eq!(types[id.expect("missing binding")], expected);
            }
            let images = kinds.iter().take_while(|&&k| kind(k) != 6).count();
            assert!(images <= 12 && kinds.len() <= 13);
            assert!(matches!(&kinds[images..], b"U" | b"UU"));
        }
    }
}
