// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the conformance suite (`vka_conformance.c`) asks of Rust: a value of the readiness report, and the shaders and the
//! check of `tex.layers`, a colour table whose planes one draw fills, an instance each, as Pokémon Legends: Z-A does.

use rt_gpu_hal::rgba8_max_diff;
use rt_pso::module::library::{Entry, FS};
use std::ffi::{CStr, c_char, c_int};

/// The planes of the table, and its texels across and down.
pub const PN_CONF_LAYERS: u32 = 32;
/// The library keys of its vertex and its pixel shader.
pub const PN_CONF_LAYERS_VS: u64 = 0x5e1f_7e57_0000_0011;
pub const PN_CONF_LAYERS_FS: u64 = 0x5e1f_7e57_0000_0012;

/// The text behind `"key":` in a flat JSON object.
fn behind<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let (_, rest) = json.split_once(&format!("\"{key}\""))?;
    Some(rest.split_once(':')?.1.trim_start())
}

fn text(json: &str, key: &str) -> Option<String> {
    let mut chars = behind(json, key)?.strip_prefix('"')?.chars();
    let mut out = String::new();
    while let Some(c) = chars.next().filter(|c| *c != '"') {
        out.push(if c == '\\' { chars.next()? } else { c });
    }
    Some(out)
}

fn number(json: &str, key: &str) -> Option<i32> {
    let rest = behind(json, key)?;
    let ends = |c: char| !(c.is_ascii_digit() || c == '-');
    rest[..rest.find(ends).unwrap_or(rest.len())].parse().ok()
}

/// The string `key` of the flat object `json`, cut to `cap` bytes with its zero; false, and an empty one: it has none.
///
/// # Safety
/// `json` and `key` are strings, `out` has room for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_conf_text(
    json: *const c_char,
    key: *const c_char,
    out: *mut c_char,
    cap: usize,
) -> bool {
    // SAFETY: the caller's strings.
    let [json, key] = unsafe { [json, key].map(|s| CStr::from_ptr(s).to_string_lossy()) };
    let found = text(&json, &key);
    // SAFETY: the caller's room.
    unsafe { put_text(found.as_deref().unwrap_or(""), out, cap) };
    found.is_some()
}

/// `text` to `out`, cut to `cap` bytes with its zero.
///
/// # Safety
/// `out` has room for `cap` bytes.
pub(super) unsafe fn put_text(text: &str, out: *mut c_char, cap: usize) {
    let n = text.len().min(cap.saturating_sub(1));
    if cap != 0 {
        // SAFETY: `n` + 1 of the `cap` bytes.
        unsafe {
            out.cast::<u8>().copy_from_nonoverlapping(text.as_ptr(), n);
            out.add(n).write(0);
        }
    }
}

/// The number `key` of it, `none` when it has none.
///
/// # Safety
/// `json` and `key` are strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_conf_number(
    json: *const c_char,
    key: *const c_char,
    none: c_int,
) -> c_int {
    // SAFETY: the caller's strings.
    let [json, key] = unsafe { [json, key].map(|s| CStr::from_ptr(s).to_string_lossy()) };
    number(&json, &key).unwrap_or(none)
}

/// The processor the suite was built for.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_conf_arch() -> *const c_char {
    let arch = match std::env::consts::ARCH {
        "aarch64" => c"aarch64",
        "x86_64" => c"x86_64",
        "arm" => c"arm",
        _ => c"unknown",
    };
    arch.as_ptr()
}

/// How far two RGBA8 colours are apart, in the channel where they are most.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_conf_apart(a: u32, b: u32) -> c_int {
    rgba8_max_diff(a, b)
}

/// The shader library of `tex.layers` (dmsh_abi_vk.h): `chains` are the build's two, 16 bytes each.
fn library(chains: [[u8; 16]; 2]) -> Vec<u8> {
    const HEAD: usize = 128;
    let modules: [&[u8]; 2] = [
        include_bytes!("layers/layers.vert.spv"),
        include_bytes!("layers/layers.frag.spv"),
    ];
    let entries = [
        Entry {
            key: PN_CONF_LAYERS_VS,
            mod_count: 1,
            ..Default::default()
        },
        Entry {
            key: PN_CONF_LAYERS_FS,
            stage: FS,
            mod_count: 1,
            module: 1,
            fout_mask: 1,
            ..Default::default()
        },
    ];
    let records = HEAD + size_of_val(&entries);
    let blob = records + 16 * modules.len();
    let second = modules[0].len().next_multiple_of(16);
    let size = second + modules[1].len().next_multiple_of(16);
    let mut o = Vec::with_capacity(blob + size);
    let name = |s: &[u8]| {
        let mut field = [0; 16];
        field[..s.len()].copy_from_slice(s);
        field
    };
    let words = |o: &mut Vec<u8>, w: &[u32]| o.extend(w.iter().flat_map(|w| w.to_le_bytes()));
    o.extend_from_slice(b"MSVK");
    words(&mut o, &[1]);
    for field in [chains[0], chains[1], name(b"conform"), name(b"conform")] {
        o.extend(field);
    }
    let n = modules.len() as u32;
    words(
        &mut o,
        &[n, HEAD as u32, 0, records as u32, n, records as u32],
    );
    o.extend((blob as u64).to_le_bytes());
    o.extend((size as u64).to_le_bytes());
    o.resize(HEAD, 0);
    for e in &entries {
        // SAFETY: integers without a gap between them.
        let bytes = unsafe { &*std::ptr::from_ref(e).cast::<[u8; size_of::<Entry>()]>() };
        o.extend_from_slice(bytes);
    }
    for (at, m) in [0, second].into_iter().zip(modules) {
        words(&mut o, &[at as u32, m.len() as u32, m.len() as u32, 0]);
    }
    for m in modules {
        o.extend_from_slice(m);
        o.resize(o.len().next_multiple_of(16), 0);
    }
    o
}

/// The library `tex.layers` draws with, for good; its length goes to `size`.
///
/// # Safety
/// `chain` and `vk_chain` are strings, `size` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_conf_layers_library(
    chain: *const c_char,
    vk_chain: *const c_char,
    size: *mut usize,
) -> *const u8 {
    // SAFETY: the caller's strings.
    let chains = unsafe { [chain, vk_chain].map(|s| CStr::from_ptr(s).to_bytes()) };
    let chains = chains.map(|s| std::array::from_fn(|i| s.get(i).copied().unwrap_or(0)));
    // words of 8 bytes: the reader's records are aligned
    let image = library(chains);
    let mut words = vec![0u64; image.len().div_ceil(8)];
    // SAFETY: as many bytes as there are, and the caller's place.
    unsafe {
        let to = words.as_mut_ptr().cast::<u8>();
        to.copy_from_nonoverlapping(image.as_ptr(), image.len());
        size.write(image.len());
    }
    words.leak().as_ptr().cast()
}

/// How many planes of the table read back (RGBA8, without gaps) are not wholly of the colour the vertex shader gives
/// them, and in `first` the first of them, -1: none.
///
/// # Safety
/// `texels` has the table's; `first` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_conf_layers_wrong(
    texels: *const [u8; 4],
    first: *mut c_int,
) -> u32 {
    let n = PN_CONF_LAYERS as usize;
    // SAFETY: the caller's texels.
    let texels = unsafe { std::slice::from_raw_parts(texels, n * n * n) };
    let right = |plane: usize, t: &[u8; 4]| {
        let want = [8 * plane as i32 + 1, 255 - 8 * plane as i32, 128, 255];
        t.iter()
            .zip(want)
            .all(|(a, b)| (i32::from(*a) - b).abs() <= 1)
    };
    let planes = texels.chunks_exact(n * n).enumerate();
    let mut wrong = planes.filter(|(i, p)| !p.iter().all(|t| right(*i, t)));
    let begin = wrong.next().map(|w| w.0);
    if !first.is_null() {
        // SAFETY: the caller's place.
        unsafe { first.write(begin.map_or(-1, |i| i as c_int)) };
    }
    begin.map_or(0, |_| 1 + wrong.count() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_of_a_flat_object() {
        let json = r#"{"gpu_name": "Mali \"G57\"", "driver_id":9,"vendor_id" : "ARM", "n": -4 }"#;
        assert_eq!(text(json, "gpu_name").as_deref(), Some("Mali \"G57\""));
        assert_eq!(text(json, "vendor_id").as_deref(), Some("ARM"));
        assert_eq!(
            (number(json, "driver_id"), number(json, "n")),
            (Some(9), Some(-4))
        );
        assert_eq!(
            (text(json, "driver_id"), number(json, "gone")),
            (None, None)
        );
        let mut out = [1; 4];
        // SAFETY: strings, and room for four bytes.
        let found = unsafe {
            pn_vkb_conf_text(
                c"{\"a\":\"bcdef\"}".as_ptr(),
                c"a".as_ptr(),
                out.as_mut_ptr(),
                4,
            )
        };
        assert_eq!((found, out.map(|c| c as u8)), (true, *b"bcd\0"));
    }

    #[test]
    fn the_library_is_one_the_reader_takes() {
        let mut size = 0;
        // SAFETY: strings, and a place for the length.
        let at =
            unsafe { pn_vkb_conf_layers_library(c"chain".as_ptr(), c"vk".as_ptr(), &mut size) };
        // SAFETY: that many bytes, kept for good.
        let image = unsafe { std::slice::from_raw_parts(at, size) };
        assert_eq!(
            (image.len(), &image[8..13], &image[24..26]),
            (size, &b"chain"[..], &b"vk"[..])
        );
        let word = |at: usize| u32::from_le_bytes(image[at..at + 4].try_into().unwrap()) as usize;
        assert_eq!([word(72), word(76), word(88), word(92)], [2, 128, 2, 256]);
        for (i, magic) in [0, 1].map(|i| (i, 0x0723_0203)) {
            assert_eq!(word(word(96) + word(256 + 16 * i)), magic, "module {i}");
        }
        // SAFETY: a string for good.
        let arch = unsafe { CStr::from_ptr(pn_vkb_conf_arch()) };
        assert_eq!(arch.to_str(), Ok(std::env::consts::ARCH));
    }

    #[test]
    fn a_table_with_all_in_the_first_plane_is_told() {
        let n = PN_CONF_LAYERS as usize;
        let colour = |i: usize| [8 * i as u8 + 1, 255 - 8 * i as u8, 128, 255];
        let mut texels: Vec<[u8; 4]> = (0..n * n * n).map(|t| colour(t / (n * n))).collect();
        let mut first = 0;
        // SAFETY: a whole table.
        let mut wrong =
            |t: &[[u8; 4]]| unsafe { (pn_vkb_conf_layers_wrong(t.as_ptr(), &mut first), first) };
        assert_eq!(wrong(&texels), (0, -1));
        texels[5 * n * n + 77][2] = 100;
        assert_eq!(wrong(&texels), (1, 5));
        texels[..n * n].fill(colour(n - 1));
        texels[n * n..].fill([0; 4]);
        assert_eq!(wrong(&texels), (n as u32, 0));
    }
}
