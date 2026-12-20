// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use core::ffi::{c_char, c_void};
use rt_pso::{pn_pso_dual_src_alloc, pn_pso_spec_freeze_alloc};

unsafe extern "C" {
    fn free(p: *mut c_void);
}

fn ins(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![((a.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(a);
    v
}

/// A compute module with a bool spec constant (SpecId 0) and a lane built-in: spec_freeze rewrites it.
fn freezable() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 16, 0];
    for x in [
        ins(17, &[1]),
        ins(14, &[0, 1]),
        ins(71, &[10, 1, 0]),
        ins(71, &[12, 11, 41]),
        ins(20, &[4]),
        ins(49, &[4, 10]),
        ins(253, &[]),
    ] {
        w.extend(x);
    }
    w
}

#[test]
fn allocated_rewrites() {
    let m = freezable();
    let want = rt_pso::spec_freeze(&m, 0, 1).expect("the module is rewritten");
    let mut n = 0usize;
    // SAFETY: valid module and length slot; the adapters return malloc'd memory.
    unsafe {
        let (mut err, mut dn) = ([0 as c_char; 64], 0usize);
        let p = pn_pso_spec_freeze_alloc(m.as_ptr(), m.len(), 0, 1, &mut n);
        assert!(!p.is_null());
        assert_eq!(
            core::slice::from_raw_parts(p, n),
            want.as_slice(),
            "allocated module"
        );
        free(p.cast());
        let p = pn_pso_dual_src_alloc([0u32; 2].as_ptr(), 2, &mut dn, err.as_mut_ptr(), 64);
        assert!(p.is_null());
        assert_eq!(
            core::ffi::CStr::from_ptr(err.as_ptr()).to_str().unwrap(),
            "not SPIR-V",
            "dual-source refusal"
        );
    }
}

#[test]
fn replay_fixture_modules() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/spvn");
    let mut vertices = 0;
    for entry in dir.read_dir().unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "spv") {
            continue;
        }
        let data = std::fs::read(&path).unwrap();
        let words: Vec<_> = data
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        no_pool_reads(&words, &path.display().to_string());
        // Output word counts and refusals from the retired C implementation.
        let expected = match path.file_name().unwrap().to_str().unwrap() {
            "003a98f300733dbb.vs.spv" => [3885, 3901, 3897],
            "56b44280a3d68465.vs.spv" => [567, 583, 575],
            "89d963640c93098e.vs.spv" => [0; 3],
            _ => continue,
        };
        vertices += 1;
        for ((u, s), len) in [(1, 0), (1, 2), (3, 0)].into_iter().zip(expected) {
            let out = rt_pso::vin_retype(&words, u, s);
            if len == 0 {
                assert_eq!(out.unwrap_err(), "no vec4 float input type");
            } else {
                assert_eq!(out.unwrap().len(), len);
            }
        }
    }
    assert_eq!(vertices, 3);
}

#[test]
fn replay_selftest_shaders() {
    let header = include_str!("../../../engine/gfx/vk_android/vka_selftest_spv.h");
    let mut triangles = 0;
    for array in header.split("static const uint32_t ").skip(1) {
        let (name, body) = array.split_once('[').unwrap();
        let words: Vec<_> = body
            .split_once('{')
            .unwrap()
            .1
            .split_once('}')
            .unwrap()
            .0
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| u32::from_str_radix(s.strip_prefix("0x").unwrap(), 16).unwrap())
            .collect();
        no_pool_reads(&words, name);
        if name == "SPV_TRI_VERT" {
            capture(&words, true);
            triangles += 1;
            for (u, s, len) in [
                (1, 2, 501),
                (1, 0, 485),
                (0, 2, 473),
                (3, 0, 489),
                (2, 1, 501),
                (1 | 1 << 16, 2, 501),
                (1, 2 | 2 << 16, 501),
            ] {
                assert_eq!(rt_pso::vin_retype(&words, u, s).unwrap().len(), len);
            }
            assert_eq!(
                rt_pso::vin_retype(&words, 0xffff, 0).unwrap_err(),
                "inputs 0xfffc are not vec4 float Input variables"
            );
        } else if name == "SPV_TRI_FRAG" {
            capture(&words, false);
            triangles += 1;
            assert_eq!(rt_pso::vin_retype(&words, 1, 0).unwrap().len(), 757);
            assert!(rt_pso::vin_retype(&words, 2, 0).is_err());
        }
    }
    assert_eq!(triangles, 2);
}

fn no_pool_reads(words: &[u32], name: &str) {
    for flags in [2, 3] {
        let args = rt_pso::PoolFbArgs {
            set: 1,
            tex_binding: 0,
            fb_set: 2,
            fb_binding: 0,
            flags,
            alpha_spec: 1,
        };
        assert!(
            matches!(rt_pso::pool_fb(words, &args), Ok(None)),
            "{}",
            name
        );
    }
}

fn capture(words: &[u32], vertex: bool) {
    let mut l = rt_pso::PnTfLayout {
        stride: [12, 28, 0, 0],
        n: [1, 3, 0, 0],
        ..Default::default()
    };
    l.loc[1][2] = 5;
    l.comp[0][0] = 3;
    l.comp[1][..3].copy_from_slice(&[4, 1, 2]);
    if !vertex {
        assert_eq!(
            rt_pso::xfb(words, &l, 16).unwrap_err(),
            "no vertex entry point"
        );
        return;
    }
    let out = rt_pso::xfb(words, &l, 16).unwrap();
    assert!(out.len() > words.len() && out[3] > words[3]);
    assert_eq!(&out[5..7], &[2 << 16 | 17, 53]);
    fn instructions(w: &[u32]) -> impl Iterator<Item = &[u32]> {
        let mut rest = &w[5..];
        std::iter::from_fn(move || {
            let n = (*rest.first()? >> 16) as usize;
            assert!(n > 0);
            let (ins, next) = rest.split_at(n);
            rest = next;
            Some(ins)
        })
    }
    let count = |w: &[u32], op: u32| instructions(w).filter(|x| x[0] & 0xffff == op).count();
    for (op, extra) in [(16, 1), (59, 4), (62, 4 * count(words, 253)), (46, 1)] {
        assert_eq!(count(&out, op), count(words, op) + extra);
    }
    for (dec, value, extra) in [
        (36, 0, 1),
        (36, 1, 3),
        (37, 12, 1),
        (37, 28, 3),
        (35, 0, 2),
        (35, 16, 1),
        (35, 20, 1),
        (30, 1, 1),
        (30, 4, 1),
    ] {
        let decorations = |w: &[u32]| {
            instructions(w)
                .filter(|x| x[0] == 4 << 16 | 71 && x[2..] == [dec, value])
                .count()
        };
        assert_eq!(decorations(&out), decorations(words) + extra);
    }
    assert!(rt_pso::xfb(&out, &l, 16).is_err());
    assert!(rt_pso::xfb(words, &l, 3).is_err());
    assert!(rt_pso::xfb(words, &Default::default(), 16).is_err());
    assert!(rt_pso::xfb(&words[..words.len() - 3], &l, 16).is_err());
    let mut bad = words.to_vec();
    bad[3] = 4;
    let _ = rt_pso::xfb(&bad, &l, 16);
    l.n[0] = 33;
    assert!(rt_pso::xfb(words, &l, 16).is_err());
}
