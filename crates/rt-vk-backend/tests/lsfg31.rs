// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the player reads when LSFG 3.1 cannot be taken from the DLL, asked for as `vka_framegen.c` does: by the C
//! functions, from a file. `PN_LOSSLESS_DLL=<path>` reads the player's own copy as well.

use rt_framegen::PnLsfgShaderArchive;
use rt_vk_backend::framegen::{
    PnVkbFgDevice, pn_vkb_fg_device, pn_vkb_lsfg31_load, pn_vkb_lsfg31_ready,
};
use std::ffi::{CStr, CString, c_char};

/// What the status line says for the DLL `path`.
fn said(path: &str) -> String {
    let path = CString::new(path).unwrap();
    // SAFETY: numbers, and pointers that may be null.
    let mut device: PnVkbFgDevice = unsafe { std::mem::zeroed() };
    device.dll = path.as_ptr();
    let mut why: [c_char; 200] = [0; 200];
    let mut out = PnLsfgShaderArchive::default();
    // SAFETY: a device, a text and an archive of this function.
    unsafe {
        pn_vkb_fg_device(&device);
        if pn_vkb_lsfg31_load(why.as_mut_ptr(), 200) == 1 {
            loop {
                let r = pn_vkb_lsfg31_ready(&mut out, why.as_mut_ptr(), 200);
                match r {
                    0 => std::thread::sleep(std::time::Duration::from_millis(5)),
                    1 => return format!("{} programs", out.count),
                    _ => break,
                }
            }
        }
        CStr::from_ptr(why.as_ptr()).to_str().unwrap().to_string()
    }
}

/// The way of the status line, from the file to the words `vka_framegen.c` hands on.
#[test]
fn the_status_line_says_what_is_wrong_with_the_dll() {
    assert!(said("").starts_with("no Lossless.dll"));
    assert!(said("nowhere/Lossless.dll").ends_with("no Lossless.dll"));
    let dir = std::env::temp_dir().join(format!("pn-fg31-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Lossless.dll");
    let path = file.to_str().unwrap();
    for (bytes, says) in [
        (b"not a DLL".to_vec(), "not a Windows DLL (PE image)"),
        (
            other_version(),
            "the DLL holds a version of LSFG 3.1 this build does not know yet",
        ),
    ] {
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(said(path), format!("{path}: {says}"));
    }
    std::fs::remove_dir_all(&dir).unwrap();
    if let Ok(own) = std::env::var("PN_LOSSLESS_DLL") {
        assert_eq!(said(&own), "25 programs");
    }
}

/// A 64-bit DLL with a program that only returns under each of LSFG 3.1's IDs.
fn other_version() -> Vec<u8> {
    let program: Vec<u8> = [
        u32::from_le_bytes(*b"DXBC"),
        0,
        0,
        0,
        0,
        1,
        56,
        1,
        36,
        u32::from_le_bytes(*b"SHEX"),
        12,
        0x0005_0050,
        3,
        0x0100_003e,
    ]
    .iter()
    .flat_map(|w: &u32| w.to_le_bytes())
    .collect();
    const VA: u32 = 0x2000;
    let ids = rt_framegen::required_shader_ids();
    let n = ids.len() as u32;
    // one type, its names, a language for each, and all of them the same leaf
    let (names, langs, leaf) = (24, 40 + 8 * n, 40 + 32 * n);
    let mut table = vec![0, 0, 0, 1 << 16, 10, 0x8000_0000 | names, 0, 0, 0, n << 16];
    for (id, at) in ids.iter().zip(0..) {
        table.extend([*id, 0x8000_0000 | (langs + 24 * at)]);
    }
    for _ in 0..n {
        table.extend([0, 0, 0, 1 << 16, 1033, leaf]);
    }
    table.extend([VA + leaf + 16, program.len() as u32, 0, 0]);
    let mut section: Vec<u8> = table.iter().flat_map(|w: &u32| w.to_le_bytes()).collect();
    section.extend(program);
    let mut file = vec![0u8; 0x400];
    let size = section.len() as u32;
    let header = 0x98 + 240;
    for (at, v) in [
        (0, 0x5a4d),
        (0x3c, 0x80),
        (0x80, 0x4550),
        (0x84, 1 << 16),
        (0x94, 240),
        (0x98, 0x20b),
        (0x98 + 128, VA),
        (header + 8, size),
        (header + 12, VA),
        (header + 16, size),
        (header + 20, 0x400),
    ] {
        file[at..at + 4].copy_from_slice(&u32::to_le_bytes(v));
    }
    file.extend(section);
    file
}
