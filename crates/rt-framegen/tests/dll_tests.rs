// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a `Lossless.dll` is found to hold, on files built here: no byte of Lossless Scaling is in the repository.
//! `PN_LOSSLESS_DLL=<path>` checks the reader against the player's own copy as well.

use rt_framegen::dxbc::{is_compute, tokens};
use rt_framegen::{
    DllContents, Lsfg4, Lsfg31, PN_LSFG_NATIVE_FP16_OFFSET, PN_LSFG4_FIRST, PN_LSFG4_PROGRAMS,
    PnPeStatus, extract_pe_shaders, inspect_dll, read_lsfg4, required_shader_ids,
};

fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// A compute shader that only returns.
fn empty_program() -> Vec<u8> {
    let shex = [0x0005_0050, 3, 0x0100_003e];
    let size = 32 + 4 + 8 + 4 * shex.len() as u32;
    let mut w = vec![u32::from_le_bytes(*b"DXBC"), 0, 0, 0, 0, 1, size, 1, 36];
    w.extend([u32::from_le_bytes(*b"SHEX"), 12]);
    w.extend(shex);
    words(&w)
}

fn spirv() -> Vec<u8> {
    words(&[0x0723_0203, 0x0001_0300, 0, 1, 0])
}

/// A 64-bit DLL with one section that holds these `RCDATA` resources.
fn dll(resources: &[(u32, Vec<u8>)]) -> Vec<u8> {
    const VA: u32 = 0x2000;
    let n = resources.len() as u32;
    let (names, langs, leaves) = (24, 40 + 8 * n, 40 + 32 * n);
    let dir = |count| [0, 0, 0, count << 16];
    let mut table: Vec<u32> = Vec::new();
    table.extend(dir(1));
    table.extend([10, 0x8000_0000 | names]);
    table.extend(dir(n));
    for (i, r) in resources.iter().enumerate() {
        table.extend([r.0, 0x8000_0000 | (langs + 24 * i as u32)]);
    }
    for i in 0..n {
        table.extend(dir(1));
        table.extend([1033, leaves + 16 * i]);
    }
    let mut at = VA + leaves + 16 * n;
    for r in resources {
        table.extend([at, r.1.len() as u32, 0, 0]);
        at += r.1.len() as u32;
    }
    let mut section = words(&table);
    for r in resources {
        section.extend(&r.1);
    }

    let mut file = vec![0u8; 0x400];
    let mut put = |at: usize, v: u32| file[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(0, 0x5a4d);
    put(0x3c, 0x80);
    put(0x80, 0x4550);
    put(0x84, 1 << 16); // one section
    put(0x94, 240); // the optional header's size
    put(0x98, 0x20b);
    put(0x98 + 112 + 16, VA);
    let header = 0x98 + 240;
    put(header + 8, section.len() as u32);
    put(header + 12, VA);
    put(header + 16, section.len() as u32);
    put(header + 20, 0x400);
    file.extend(section);
    file
}

fn set31(offset: u32, program: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let ids = required_shader_ids();
    ids.iter()
        .map(|id| (id + offset, program.to_vec()))
        .collect()
}

fn set4() -> Vec<(u32, Vec<u8>)> {
    (PN_LSFG4_FIRST..)
        .take(PN_LSFG4_PROGRAMS)
        .map(|id| (id, empty_program()))
        .collect()
}

#[test]
fn each_branch_of_lossless_scaling_is_told_apart() {
    let spirv_branch = dll(&set31(PN_LSFG_NATIVE_FP16_OFFSET, &spirv()));
    let found = inspect_dll(&spirv_branch).unwrap();
    assert_eq!((found.lsfg31, found.lsfg4), (Lsfg31::Spirv, Lsfg4::None));
    assert!(found.summary().contains("default branch"));
    assert_eq!(read_lsfg4(&spirv_branch), Err(PnPeStatus::OnlyLsfg31));

    // programs of LSFG 4 that are not the known ones are named as such, never run
    let mut both = set31(0, &empty_program());
    both.extend(set4());
    let found = inspect_dll(&dll(&both)).unwrap();
    assert_eq!(
        (found.lsfg31, found.lsfg4),
        (Lsfg31::OtherVersion, Lsfg4::OtherVersion)
    );
    assert_eq!(
        extract_pe_shaders(&dll(&both)),
        Err(PnPeStatus::OtherLsfg31)
    );
    let only31 = inspect_dll(&dll(&set31(0, &empty_program()))).unwrap();
    assert!(only31.summary().contains("a version of LSFG 3.1"));
    assert_eq!(read_lsfg4(&dll(&both)), Err(PnPeStatus::OtherLsfg4));

    let mut short = set4();
    short.pop();
    assert_eq!(inspect_dll(&dll(&short)).unwrap().lsfg4, Lsfg4::None);
    assert_eq!(read_lsfg4(&dll(&short)), Err(PnPeStatus::MissingShaders));

    let mut broken = set4();
    broken[7].1.pop();
    assert_eq!(inspect_dll(&dll(&broken)).unwrap().lsfg4, Lsfg4::None);
    assert_eq!(inspect_dll(b"MZ"), Err(PnPeStatus::NotPe));

    let known = DllContents {
        lsfg31: Lsfg31::Dxbc,
        lsfg4: Lsfg4::Known,
    };
    assert_eq!(known.summary(), "this DLL holds LSFG 4 and LSFG 3.1");
}

#[test]
fn a_damaged_program_is_refused_wherever_it_ends() {
    let whole = empty_program();
    assert_eq!(tokens(&whole).unwrap(), [0x0005_0050, 3, 0x0100_003e]);
    for n in 0..whole.len() {
        assert!(!is_compute(&whole[..n]));
        // with the size put right, so that the chunks are looked at
        let mut cut = whole[..n].to_vec();
        if n >= 28 {
            cut[24..28].copy_from_slice(&(n as u32).to_le_bytes());
        }
        assert!(!is_compute(&cut));
    }
    // every word made as large as it can be: refused or read, never a panic
    for at in (0..whole.len()).step_by(4) {
        let mut bad = whole.clone();
        bad[at..at + 4].fill(0xff);
        is_compute(&bad);
    }
}

#[test]
fn a_damaged_dll_is_read_or_refused() {
    let mut all = set31(0, &empty_program());
    all.extend(set4());
    let whole = dll(&all);
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut random = move |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below as u64) as usize
    };
    // the headers and the directories, where every byte is an offset, a count or an ID
    let tables = whole.len() - all.len() * empty_program().len();
    for _ in 0..5_000 {
        let mut bad = whole.clone();
        for _ in 0..=random(3) {
            bad[random(tables)] = random(256) as u8;
        }
        let _ = (
            inspect_dll(&bad),
            read_lsfg4(&bad),
            extract_pe_shaders(&bad),
        );
        let _ = inspect_dll(&whole[..random(whole.len())]);
    }
}

#[test]
fn the_players_own_dll() {
    let Some(path) = std::env::var_os("PN_LOSSLESS_DLL") else {
        eprintln!("PN_LOSSLESS_DLL is not set: only the files built here were read");
        return;
    };
    let data = std::fs::read(path).unwrap();
    let found = inspect_dll(&data).unwrap();
    eprintln!("{}", found.summary());
    if found.lsfg4 == Lsfg4::Known {
        assert_eq!(read_lsfg4(&data).unwrap().len(), PN_LSFG4_PROGRAMS);
    }
}

#[test]
fn a_program_that_binds_something_else_does_not_fit_the_chain() {
    use rt_framegen::dll::lsfg31_misfit;
    use rt_framegen::dxbc::{Binding, BindingKind::*, ComputeShader};
    let shader = |kinds: &[(rt_framegen::dxbc::BindingKind, u32)]| ComputeShader {
        words: Vec::new(),
        bindings: (0..)
            .zip(kinds)
            .map(|(slot, &(kind, register))| Binding {
                slot,
                kind,
                register,
            })
            .collect(),
        group: [8, 8, 1],
        shared: 0,
    };
    // 290: one sampler, one texture, one image
    let fits = shader(&[(Sampler, 0), (Texture, 0), (Image, 0)]);
    assert_eq!(lsfg31_misfit(290, &fits), None);
    let two = shader(&[(Sampler, 0), (Texture, 0), (Image, 0), (Image, 1)]);
    assert!(lsfg31_misfit(290, &two).unwrap().contains("bindings"));
    let gap = shader(&[(Sampler, 0), (Texture, 1), (Image, 0)]);
    assert!(lsfg31_misfit(290, &gap).unwrap().contains("register 1"));
    let large = ComputeShader {
        group: [64, 64, 1],
        ..fits
    };
    assert!(lsfg31_misfit(290, &large).unwrap().contains("4096 threads"));
}
