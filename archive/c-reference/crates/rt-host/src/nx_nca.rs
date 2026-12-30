// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Pure `#![no_std]` helpers for the importer and the run-time dump reader (`engine/peanuts/import/nx_nca.c`,
//! which keeps file I/O, mutexes, thread-local errors, heap ownership, zlib and the shared LZ4 cache).
//!
//! Formats as documented publicly (switchbrew NCA/NSP/XCI/CNMT pages); hactool (ISC, SciresM) was consulted
//! for the CTR/BKTR counter conventions, Atmosphère's fssystem (as vendored by yuzu/Eden: fssystem_nca_header.h,
//! fssystem_compressed_storage.h, fssystem_nca_file_system_driver.cpp) for the compression layer.
//!
//! Compiled both as part of `librt_host.a` (`lib.rs`, linked into `libnxhost.so`) and with bare `rustc` via
//! `importer.rs` (`libnx_importer_rs.a`, linked without `core` panic handlers): nothing outside `#[cfg(test)]`
//! may panic or use `std`/`alloc`.
use core::{
    ffi::{CStr, c_char, c_int, c_void},
    mem::offset_of,
    ptr, slice,
};

use crate::nx_aes::aes_raw::Aes;

/// `NxTitleKey` (`engine/peanuts/import/nx_internal.h`)
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TitleKey {
    pub rights: [u8; 16],
    pub key: [u8; 16],
}
const _: () = assert!(size_of::<TitleKey>() == 32 && offset_of!(TitleKey, key) == 16);

/// `NxKeys` (`engine/peanuts/import/nx_internal.h`)
#[repr(C)]
pub struct Keys {
    pub loaded: c_int,
    pub header_key: [u8; 32],
    pub has_header_key: c_int,
    pub kaek: [[[u8; 16]; 32]; 3],
    pub has_kaek: [[u8; 32]; 3],
    pub titlekek: [[u8; 16]; 32],
    pub has_titlekek: [u8; 32],
    pub tk: *mut TitleKey,
    pub ntk: c_int,
}
const _: () = assert!(
    offset_of!(Keys, header_key) == 4
        && offset_of!(Keys, has_header_key) == 36
        && offset_of!(Keys, kaek) == 40
        && offset_of!(Keys, has_kaek) == 1576
        && offset_of!(Keys, titlekek) == 1672
        && offset_of!(Keys, has_titlekek) == 2184
        && offset_of!(Keys, tk) == 2216
        && offset_of!(Keys, ntk) == 2224
        && size_of::<Keys>() == 2232
);

/// Scratch keys collected from `prod.keys` before key derivation (`master_key_*` and the 6 source keys).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct KeyScratch {
    pub mk: [[u8; 16]; 32],
    pub has_mk: [u8; 32],
    pub src: [[u8; 16]; 6],
    pub has_src: [u8; 6],
}

/// `NxEntry` (`engine/peanuts/import/nx_internal.h`)
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Entry {
    pub name: [u8; 0x100],
    pub off: u64,
    pub size: u64,
}
const _: () = assert!(
    offset_of!(Entry, off) == 256 && offset_of!(Entry, size) == 264 && size_of::<Entry>() == 272
);

/// `NxContainer` (`engine/peanuts/import/nx_internal.h`)
#[repr(C)]
pub struct Container {
    pub fd: c_int,
    pub path: [u8; 1024],
    pub kind: c_int,
    pub e: *mut Entry,
    pub n: c_int,
    pub tik: *mut TitleKey,
    pub ntik: c_int,
    pub personal: c_int,
}
const _: () = assert!(
    offset_of!(Container, path) == 4
        && offset_of!(Container, kind) == 1028
        && offset_of!(Container, e) == 1032
        && offset_of!(Container, n) == 1040
        && offset_of!(Container, tik) == 1048
        && offset_of!(Container, ntik) == 1056
        && offset_of!(Container, personal) == 1060
        && size_of::<Container>() == 1064
);

/// Prefix of `NxNode` (`engine/peanuts/import/nx_internal.h`) used for sorted insertion and path lookup.
#[repr(C)]
pub struct Node {
    pub name: *const c_char,
    pub is_dir: c_int,
    pub kids: *const *mut Node,
    pub nkids: c_int,
    pub cap: c_int,
}
const _: () = assert!(
    offset_of!(Node, is_dir) == 8
        && offset_of!(Node, kids) == 16
        && offset_of!(Node, nkids) == 24
        && offset_of!(Node, cap) == 28
);

/// `NxTitle` (`engine/peanuts/import/nx_internal.h`)
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Title {
    pub title_id: u64,
    pub app_id: u64,
    pub kind: c_int,
    pub version: u32,
    pub program: [u8; 33],
    pub control: [u8; 33],
    pub data: [u8; 33],
    pub program_sha: [u8; 32],
    pub control_sha: [u8; 32],
    pub data_sha: [u8; 32],
    pub program_size: u64,
    pub control_size: u64,
    pub data_size: u64,
    pub programs: u32,
    pub c: *const c_void,
    pub meta: *const c_void,
    pub name: [u8; 256],
    pub publisher: [u8; 256],
}
const _: () = assert!(
    offset_of!(Title, kind) == 16
        && offset_of!(Title, program) == 24
        && offset_of!(Title, program_sha) == 123
        && offset_of!(Title, program_size) == 224
        && offset_of!(Title, programs) == 248
        && offset_of!(Title, c) == 256
        && offset_of!(Title, name) == 272
        && offset_of!(Title, publisher) == 528
        && size_of::<Title>() == 784
);

/// Parsed PFS0 or HFS0 header fields.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fs0Header {
    pub count: u32,
    pub str_size: u32,
    pub entry_size: u32,
    pub table_size: usize,
    pub data_off: u64,
}

/// Parsed PFS0 or HFS0 table entry.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fs0Entry {
    pub name_off: usize,
    pub name_len: usize,
    pub off: u64,
    pub size: u64,
}

/// Parsed NCA header metadata (`hdr[0x200..0x240]`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NcaMeta {
    pub nca_size: u64,
    pub title_id: u64,
    pub content_type: c_int,
    pub key_gen: c_int,
    pub kaek_idx: c_int,
    pub has_rights: c_int,
    pub rights_id: [u8; 16],
}

/// Parsed NCA section table entry + fs header summary.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SectionHeader {
    pub ms: u64,
    pub me: u64,
    pub off: u64,
    pub size: u64,
    pub data_off: u64,
    pub fs_type: c_int,
    pub hash_type: c_int,
    pub crypt_type: c_int,
    pub has_sparse: c_int,
    pub has_comp: c_int,
    pub comp_header_ok: c_int,
    pub ctr: [u8; 16],
}

/// Parsed `SparseInfo` header from an NCA fs header (`@0x148`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SparseInfo {
    pub table_off: u64,
    pub table_size: u64,
    pub phys_base: u64,
    pub entry_count: u32,
    pub generation: u16,
    pub ctr_tmpl: [u8; 16],
}

/// Parsed BKTR relocation & subsection table bounds from an NCA fs header (`@0x100`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BktrInfo {
    pub reloc_off: u64,
    pub reloc_size: u64,
    pub sub_off: u64,
    pub sub_size: u64,
    pub base_only: c_int,
    pub ctr_val: u32,
}

/// Parsed `CompressionInfo` header from an NCA fs header (`@0x178`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompInfo {
    pub table_off: u64,
    pub table_size: u64,
    pub need: u64,
    pub entry_count: u32,
    pub sets: u32,
}

/// Parsed RomFS 0x50-byte header.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RomfsHeader {
    pub dir_meta_off: u64,
    pub dir_meta_size: u64,
    pub file_meta_off: u64,
    pub file_meta_size: u64,
    pub data_base: u64,
    pub max_dirs: u64,
    pub max_files: u64,
}

/// Parsed RomFS directory metadata entry.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RomfsDirEntry {
    pub sibling: u32,
    pub child: u32,
    pub file: u32,
    pub name_off: u32,
    pub name_len: u32,
}

/// Parsed RomFS file metadata entry.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RomfsFileEntry {
    pub sibling: u32,
    pub off: u64,
    pub size: u64,
    pub name_off: u32,
    pub name_len: u32,
}

// ---------------------------------------------------------------- byte & formatting helpers

#[inline]
fn read_u16(b: &[u8], off: usize) -> u16 {
    match b.get(off..off + 2) {
        Some(&[a, c]) => u16::from_le_bytes([a, c]),
        _ => 0,
    }
}

#[inline]
fn read_u32(b: &[u8], off: usize) -> u32 {
    match b.get(off..off + 4) {
        Some(&[a, c, d, e]) => u32::from_le_bytes([a, c, d, e]),
        _ => 0,
    }
}

#[inline]
fn read_u64(b: &[u8], off: usize) -> u64 {
    match b.get(off..off + 8) {
        Some(&[a, c, d, e, f, g, h, i]) => u64::from_le_bytes([a, c, d, e, f, g, h, i]),
        _ => 0,
    }
}

#[inline]
fn hex_nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

#[inline]
fn is_c_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

fn trim_ascii(mut s: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = s.split_first() {
        if is_c_space(first) {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = s.split_last() {
        if is_c_space(last) {
            s = rest;
        } else {
            break;
        }
    }
    s
}

/// Parses exactly `2 * out.len()` ASCII hex digits from `s` into `out`.
fn parse_hex_exact(s: &[u8], out: &mut [u8]) -> bool {
    if s.len() != out.len().saturating_mul(2) {
        return false;
    }
    let mut i = 0;
    while i < out.len() {
        let Some(&hi_b) = s.get(2 * i) else {
            return false;
        };
        let Some(&lo_b) = s.get(2 * i + 1) else {
            return false;
        };
        let (Some(hi), Some(lo)) = (hex_nibble(hi_b), hex_nibble(lo_b)) else {
            return false;
        };
        if let Some(dst) = out.get_mut(i) {
            *dst = (hi << 4) | lo;
        }
        i += 1;
    }
    true
}

/// Formats 16 bytes as 32 lowercase hex digits plus trailing NUL into `out`.
fn write_hex_id(out: &mut [u8; 33], id: &[u8; 16]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut i = 0;
    while i < 16 {
        let b = id[i];
        out[2 * i] = HEX[(b >> 4) as usize];
        out[2 * i + 1] = HEX[(b & 0x0f) as usize];
        i += 1;
    }
    out[32] = 0;
}

/// Panic-free fixed buffer writer for NUL-terminated ASCII messages (`key_why[160]`).
struct MsgBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> MsgBuf<N> {
    fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    fn push_byte(&mut self, b: u8) {
        if self.len + 1 < N {
            if let Some(dst) = self.buf.get_mut(self.len) {
                *dst = b;
            }
            self.len += 1;
        }
    }

    fn push_bytes(&mut self, s: &[u8]) {
        for &b in s {
            self.push_byte(b);
        }
    }

    fn push_i32_dec(&mut self, v: i32) {
        let mut mag = if v < 0 {
            self.push_byte(b'-');
            v.unsigned_abs()
        } else {
            v as u32
        };
        let mut tmp = [0u8; 10];
        let mut n = 0usize;
        loop {
            if let Some(slot) = tmp.get_mut(n) {
                *slot = b'0' + (mag % 10) as u8;
            }
            n += 1;
            mag /= 10;
            if mag == 0 {
                break;
            }
        }
        while n > 0 {
            n -= 1;
            if let Some(&b) = tmp.get(n) {
                self.push_byte(b);
            }
        }
    }

    fn push_hex2(&mut self, v: u8) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        self.push_byte(HEX[(v >> 4) as usize]);
        self.push_byte(HEX[(v & 0x0f) as usize]);
    }
}

/// Parses a 2-character suffix identically to C `strtol(s, NULL, 16)` in the C locale.
fn parse_strtol_hex2(mut s: &[u8]) -> i32 {
    while let Some((&b, rest)) = s.split_first() {
        if is_c_space(b) {
            s = rest;
        } else {
            break;
        }
    }
    let mut neg = false;
    if let Some((&sign, rest)) = s.split_first() {
        if sign == b'-' {
            neg = true;
            s = rest;
        } else if sign == b'+' {
            s = rest;
        }
    }
    if s.len() >= 2 && s.first() == Some(&b'0') && matches!(s.get(1), Some(b'x' | b'X')) {
        s = s.get(2..).unwrap_or_default();
    }
    let mut acc: i32 = 0;
    for &b in s {
        let Some(d) = hex_nibble(b) else {
            break;
        };
        acc = (acc << 4) | i32::from(d);
    }
    if neg { -acc } else { acc }
}

/// Unsigned byte-order string comparison (`memcmp` order, shorter prefix first).
fn name_cmp(a: &[u8], b: &[u8]) -> core::cmp::Ordering {
    let n = a.len().min(b.len());
    let mut i = 0;
    while i < n {
        let (Some(&x), Some(&y)) = (a.get(i), b.get(i)) else {
            break;
        };
        if x != y {
            return x.cmp(&y);
        }
        i += 1;
    }
    a.len().cmp(&b.len())
}

// ---------------------------------------------------------------- hex C ABI

/// Parses exactly `2 * n` ASCII hex digits from NUL-terminated `s` into `out[0..n]`. Returns 0 on success, -1 otherwise.
///
/// # Safety
/// `s` must be a valid NUL-terminated C string; `out` must be writable for `n` bytes when `n > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_hex(s: *const c_char, out: *mut u8, n: usize) -> c_int {
    if s.is_null() || (n > 0 && out.is_null()) {
        return -1;
    }
    let p = s.cast::<u8>();
    let mut i = 0;
    while i < n {
        // SAFETY: reading byte-by-byte stops at the first NUL (hex_nibble(0) is None), so never reads past the string.
        let (hi, lo) = unsafe {
            let Some(h) = hex_nibble(p.add(2 * i).read()) else {
                return -1;
            };
            let Some(l) = hex_nibble(p.add(2 * i + 1).read()) else {
                return -1;
            };
            (h, l)
        };
        // SAFETY: `out` is writable for `n` bytes and `i < n`.
        unsafe { out.add(i).write((hi << 4) | lo) };
        i += 1;
    }
    // SAFETY: all preceding `2 * n` bytes were non-NUL, so byte `2 * n` is within the NUL-terminated string.
    if unsafe { p.add(2 * n).read() } == 0 {
        0
    } else {
        -1
    }
}

/// Parses the leading 32 ASCII hex digits of NUL-terminated `s` (an NCA id prefix) into `out[0..16]`. Returns 0 on success, -1 otherwise.
///
/// # Safety
/// `s` must be a valid NUL-terminated C string; `out` must be writable for 16 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_hex_prefix(s: *const c_char, out: *mut [u8; 16]) -> c_int {
    if s.is_null() || out.is_null() {
        return -1;
    }
    let p = s.cast::<u8>();
    let mut tmp = [0u8; 16];
    let mut i = 0;
    while i < 16 {
        // SAFETY: reading byte-by-byte stops at the first NUL (hex_nibble(0) is None).
        let (hi, lo) = unsafe {
            let Some(h) = hex_nibble(p.add(2 * i).read()) else {
                return -1;
            };
            let Some(l) = hex_nibble(p.add(2 * i + 1).read()) else {
                return -1;
            };
            (h, l)
        };
        tmp[i] = (hi << 4) | lo;
        i += 1;
    }
    // SAFETY: `out` is writable for 16 bytes.
    unsafe { out.write(tmp) };
    0
}

// ---------------------------------------------------------------- keys

/// The sources a key set derives its key area keys and title keks from, as `prod.keys` names them:
/// the three key areas in `NxKeys.kaek`'s order, then the rest.
const SRC_NAMES: [&[u8]; 6] = [
    b"key_area_key_application_source",
    b"key_area_key_ocean_source",
    b"key_area_key_system_source",
    b"aes_kek_generation_source",
    b"aes_key_generation_source",
    b"titlekek_source",
];

const KAEK_PREFIXES: [&[u8]; 3] = [
    b"key_area_key_application_",
    b"key_area_key_ocean_",
    b"key_area_key_system_",
];

/// Parses one `rights = key` line from `title.keys`. Returns 1 if parsed into `out`, 0 otherwise.
///
/// # Safety
/// `line` must be a valid NUL-terminated C string; `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_parse_title_key_line(
    line: *const c_char,
    out: *mut TitleKey,
) -> c_int {
    if line.is_null() || out.is_null() {
        return 0;
    }
    // SAFETY: `line` is a valid C string.
    let bytes = unsafe { CStr::from_ptr(line).to_bytes() };
    let Some(eq) = bytes.iter().position(|&b| b == b'=') else {
        return 0;
    };
    let (Some(left), Some(right)) = (bytes.get(..eq), bytes.get(eq + 1..)) else {
        return 0;
    };
    let k = trim_ascii(left);
    let v = trim_ascii(right);
    let mut tk = TitleKey::default();
    if parse_hex_exact(k, &mut tk.rights) && parse_hex_exact(v, &mut tk.key) {
        // SAFETY: `out` is writable.
        unsafe { out.write(tk) };
        1
    } else {
        0
    }
}

/// Parses one `name = hex` line from `prod.keys`, updating `nk` and `sc`.
///
/// # Safety
/// `line` must be a valid NUL-terminated C string; `nk` and `sc` must be valid initialized structs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_parse_prod_key_line(
    line: *const c_char,
    nk: *mut Keys,
    sc: *mut KeyScratch,
) {
    if line.is_null() || nk.is_null() || sc.is_null() {
        return;
    }
    // SAFETY: caller passes valid C string and initialized structs.
    let (bytes, nk, sc) = unsafe { (CStr::from_ptr(line).to_bytes(), &mut *nk, &mut *sc) };
    let Some(eq) = bytes.iter().position(|&b| b == b'=') else {
        return;
    };
    let (Some(left), Some(right)) = (bytes.get(..eq), bytes.get(eq + 1..)) else {
        return;
    };
    let k = trim_ascii(left);
    let v = trim_ascii(right);

    if k == b"header_key" {
        let mut hk = [0u8; 32];
        if parse_hex_exact(v, &mut hk) {
            nk.header_key = hk;
            nk.has_header_key = 1;
        }
        return;
    }

    let mut i = 0;
    while i < 3 {
        let pre = KAEK_PREFIXES[i];
        if k.len() == pre.len() + 2 && k.starts_with(pre) {
            if let Some(suffix) = k.get(pre.len()..) {
                let g = parse_strtol_hex2(suffix);
                if (0..32).contains(&g) {
                    let mut key = [0u8; 16];
                    if parse_hex_exact(v, &mut key) {
                        nk.kaek[i][g as usize] = key;
                        nk.has_kaek[i][g as usize] = 1;
                    }
                }
            }
        }
        i += 1;
    }

    if k.len() == 11 && k.starts_with(b"titlekek_") {
        if let Some(suffix) = k.get(9..) {
            let g = parse_strtol_hex2(suffix);
            if (0..32).contains(&g) {
                let mut key = [0u8; 16];
                if parse_hex_exact(v, &mut key) {
                    nk.titlekek[g as usize] = key;
                    nk.has_titlekek[g as usize] = 1;
                }
            }
        }
    }

    if k.len() == 13 && k.starts_with(b"master_key_") {
        if let Some(suffix) = k.get(11..) {
            let g = parse_strtol_hex2(suffix);
            if (0..32).contains(&g) {
                let mut key = [0u8; 16];
                if parse_hex_exact(v, &mut key) {
                    sc.mk[g as usize] = key;
                    sc.has_mk[g as usize] = 1;
                }
            }
        }
    }

    let mut s = 0;
    while s < 6 {
        if k == SRC_NAMES[s] {
            let mut key = [0u8; 16];
            if parse_hex_exact(v, &mut key) {
                sc.src[s] = key;
                sc.has_src[s] = 1;
            }
        }
        s += 1;
    }
}

/// A `prod.keys` that has `master_key_<g>` but not the keys derived from it (issue #1427: a DLC's meta NCA of
/// generation 0c, `"prod.keys has no key_area_key_application_0c"`) gets them derived as Eden and hactool do;
/// a key the file has is kept as it is.
///
/// # Safety
/// `nk` and `sc` must be valid initialized structs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_derive_keys(nk: *mut Keys, sc: *const KeyScratch) {
    if nk.is_null() || sc.is_null() {
        return;
    }
    // SAFETY: caller passes valid initialized structs.
    let (nk, sc) = unsafe { (&mut *nk, &*sc) };
    let mut g = 0;
    while g < 32 {
        if sc.has_mk[g] != 0 {
            let m = Aes::new(&sc.mk[g]);
            if nk.has_titlekek[g] == 0 && sc.has_src[5] != 0 {
                nk.titlekek[g] = m.decrypt_block(sc.src[5]);
                nk.has_titlekek[g] = 1;
            }
            if sc.has_src[3] != 0 && sc.has_src[4] != 0 {
                let kek = m.decrypt_block(sc.src[3]);
                let ka = Aes::new(&kek);
                let mut i = 0;
                while i < 3 {
                    if nk.has_kaek[i][g] == 0 && sc.has_src[i] != 0 {
                        let sk = ka.decrypt_block(sc.src[i]);
                        let ks = Aes::new(&sk);
                        nk.kaek[i][g] = ks.decrypt_block(sc.src[4]);
                        nk.has_kaek[i][g] = 1;
                    }
                    i += 1;
                }
            }
        }
        g += 1;
    }
}

/// Returns 1 when `a` and `b` hold identical key tables and title keys, 0 otherwise.
///
/// # Safety
/// `a` and `b` must be valid initialized `Keys` structs, with `tk` readable for `ntk` entries when `ntk > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_keys_same(a: *const Keys, b: *const Keys) -> c_int {
    if a.is_null() || b.is_null() {
        return 0;
    }
    // SAFETY: caller passes valid initialized `Keys`.
    let (a, b) = unsafe { (&*a, &*b) };
    if a.loaded != b.loaded
        || a.has_header_key != b.has_header_key
        || a.header_key != b.header_key
        || a.kaek != b.kaek
        || a.has_kaek != b.has_kaek
        || a.titlekek != b.titlekek
        || a.has_titlekek != b.has_titlekek
        || a.ntk != b.ntk
    {
        return 0;
    }
    if a.ntk <= 0 {
        return 1;
    }
    if a.tk.is_null() || b.tk.is_null() {
        return c_int::from(a.tk == b.tk);
    }
    // SAFETY: both pointers are non-null and hold `a.ntk` initialized `TitleKey` entries.
    let (ta, tb) = unsafe {
        (
            slice::from_raw_parts(a.tk, a.ntk as usize),
            slice::from_raw_parts(b.tk, b.ntk as usize),
        )
    };
    c_int::from(ta == tb)
}

// ---------------------------------------------------------------- containers & tickets

/// Parses a 0x10-byte PFS0 (`hfs == 0`) or HFS0 (`hfs != 0`) header at `base_off`.
/// Returns 0 on success, -1 on wrong magic, -2 if `count > max_count` or `str_size > max_str`.
///
/// # Safety
/// `h` must be readable for 16 bytes; `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_parse_fs0_header(
    h: *const [u8; 16],
    base_off: u64,
    hfs: c_int,
    max_count: u32,
    max_str: u32,
    out: *mut Fs0Header,
) -> c_int {
    if h.is_null() || out.is_null() {
        return -1;
    }
    // SAFETY: `h` points to 16 readable bytes.
    let h = unsafe { &*h };
    let magic = if hfs != 0 { b"HFS0" } else { b"PFS0" };
    if h.get(0..4) != Some(&magic[..]) {
        return -1;
    }
    let count = read_u32(h, 4);
    let str_size = read_u32(h, 8);
    if count > max_count || str_size > max_str {
        return -2;
    }
    let entry_size: u32 = if hfs != 0 { 0x40 } else { 0x18 };
    let Some(entries_bytes) = (entry_size as usize).checked_mul(count as usize) else {
        return -2;
    };
    let Some(table_size) = entries_bytes.checked_add(str_size as usize) else {
        return -2;
    };
    let data_off = base_off.wrapping_add(0x10u64.wrapping_add(table_size as u64));
    // SAFETY: `out` is writable.
    unsafe {
        out.write(Fs0Header {
            count,
            str_size,
            entry_size,
            table_size,
            data_off,
        });
    }
    0
}

/// Parses entry `idx` from a PFS0/HFS0 table buffer `tab[0..tab_len]`.
/// Returns 0 on success, -1 if out of range.
///
/// # Safety
/// `tab` must be readable for `tab_len` bytes when `tab_len > 0`; `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_parse_fs0_entry(
    tab: *const u8,
    tab_len: usize,
    count: u32,
    str_size: u32,
    hfs: c_int,
    idx: u32,
    data_off: u64,
    out: *mut Fs0Entry,
) -> c_int {
    if tab.is_null() || out.is_null() || idx >= count {
        return -1;
    }
    let es: usize = if hfs != 0 { 0x40 } else { 0x18 };
    let Some(st_off) = es.checked_mul(count as usize) else {
        return -1;
    };
    let Some(need) = st_off.checked_add(str_size as usize) else {
        return -1;
    };
    if tab_len < need {
        return -1;
    }
    // SAFETY: `tab` is non-null and readable for `tab_len` bytes.
    let buf = unsafe { slice::from_raw_parts(tab, tab_len) };
    let Some(e_off) = es.checked_mul(idx as usize) else {
        return -1;
    };
    let Some(entry) = buf.get(e_off..e_off + es) else {
        return -1;
    };
    let name_rel = read_u32(entry, 0x10);
    if name_rel >= str_size {
        return -1;
    }
    let name_off = st_off + name_rel as usize;
    let max_len = (str_size - name_rel) as usize;
    let Some(name_tail) = buf.get(name_off..name_off + max_len) else {
        return -1;
    };
    let name_len = name_tail.iter().position(|&b| b == 0).unwrap_or(max_len);
    let off = data_off.wrapping_add(read_u64(entry, 0));
    let size = read_u64(entry, 8);
    // SAFETY: `out` is writable.
    unsafe {
        out.write(Fs0Entry {
            name_off,
            name_len,
            off,
            size,
        });
    }
    0
}

/// Parses a Switch ticket buffer:
/// returns `1` for a common ticket (writing key + rights ID to `out`),
/// `2` for a personalized ticket (counted so a reader can explain a missing title key),
/// `0` if the buffer is too small for the ticket body.
///
/// # Safety
/// `buf` must be readable for `len` bytes when `len > 0`; `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_parse_ticket(
    buf: *const u8,
    len: usize,
    out: *mut TitleKey,
) -> c_int {
    if buf.is_null() || out.is_null() || len < 4 {
        return 0;
    }
    // SAFETY: `buf` is non-null and readable for `len` bytes.
    let t = unsafe { slice::from_raw_parts(buf, len) };
    let sig = read_u32(t, 0);
    let body: usize = match sig {
        0x10000 => 0x240,
        0x10001 | 0x10004 => 0x140,
        0x10002 | 0x10005 => 0x80,
        0x10003 => 0x60,
        _ => 0x140,
    };
    if body + 0x170 > len {
        return 0;
    }
    let Some(&title_key_type) = t.get(body + 0x141) else {
        return 0;
    };
    if title_key_type != 0 {
        return 2;
    }
    let (Some(key_src), Some(rights_src)) = (
        t.get(body + 0x40..body + 0x50),
        t.get(body + 0x160..body + 0x170),
    ) else {
        return 0;
    };
    let mut tk = TitleKey::default();
    for (d, &s) in tk.key.iter_mut().zip(key_src) {
        *d = s;
    }
    for (d, &s) in tk.rights.iter_mut().zip(rights_src) {
        *d = s;
    }
    // SAFETY: `out` is writable.
    unsafe { out.write(tk) };
    1
}

/// Checks whether the first 0x400 bytes of an NCA decrypt with `header_key` to `NCA3` or `NCA2`.
/// Returns 1 if so, 0 otherwise.
///
/// # Safety
/// `raw` must be readable for 0x400 bytes; `header_key` must be readable for 32 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_probe_header_magic(
    raw: *const [u8; 0x400],
    header_key: *const [u8; 32],
) -> c_int {
    if raw.is_null() || header_key.is_null() {
        return 0;
    }
    // SAFETY: pointers are valid for their fixed array sizes.
    let (mut hdr, hk) = unsafe { (*raw, &*header_key) };
    let mut k1 = [0u8; 16];
    let mut k2 = [0u8; 16];
    let mut i = 0;
    while i < 16 {
        k1[i] = hk[i];
        k2[i] = hk[16 + i];
        i += 1;
    }
    let a1 = Aes::new(&k1);
    let a2 = Aes::new(&k2);
    let p = hdr.as_mut_ptr();
    // SAFETY: `hdr` is 0x400 bytes, a multiple of 0x200; both pointers derive from one mutable provenance.
    unsafe { a1.xts(&a2, 0, 0x200, p, p, 0x400, false) };
    let m = hdr.get(0x200..0x204);
    c_int::from(m == Some(&b"NCA3"[..]) || m == Some(&b"NCA2"[..]))
}

/// Identifies a container from its leading 0x400 bytes:
/// - `0`: PFS0 (NSP)
/// - `1`: XCI (`HEAD` at +0x100; writes root HFS0 offset to `xci_root_off`)
/// - `2`: bare NCA (plaintext `NCA3`/`NCA2` or XTS-encrypted with `header_key`)
/// - `-1`: not NSP/XCI/plaintext NCA, and `has_header_key == 0`
/// - `-2`: not NSP, XCI, or NCA even after decrypting with `header_key`
///
/// # Safety
/// `h` must be readable for 0x400 bytes; `header_key` readable for 32 bytes when `has_header_key != 0`;
/// `xci_root_off` writable when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_probe_container(
    h: *const [u8; 0x400],
    has_header_key: c_int,
    header_key: *const [u8; 32],
    xci_root_off: *mut u64,
) -> c_int {
    if h.is_null() {
        return -2;
    }
    // SAFETY: `h` points to 0x400 readable bytes.
    let hb = unsafe { &*h };
    if hb.get(0..4) == Some(&b"PFS0"[..]) {
        return 0;
    }
    if hb.get(0x100..0x104) == Some(&b"HEAD"[..]) {
        if !xci_root_off.is_null() {
            // SAFETY: `xci_root_off` is non-null and writable.
            unsafe { xci_root_off.write(read_u64(hb, 0x130)) };
        }
        return 1;
    }
    let m = hb.get(0x200..0x204);
    if m == Some(&b"NCA3"[..]) || m == Some(&b"NCA2"[..]) {
        return 2;
    }
    if has_header_key == 0 {
        return -1;
    }
    // SAFETY: `h` and `header_key` validated by contract.
    if unsafe { nx_nca_probe_header_magic(h, header_key) } != 0 {
        2
    } else {
        -2
    }
}

/// Finds the last XCI root partition named `"secure"`, or returns -1 if none.
///
/// # Safety
/// `entries` must be readable for `n` entries when `n > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_xci_find_secure(entries: *const Entry, n: c_int) -> c_int {
    if entries.is_null() || n <= 0 {
        return -1;
    }
    // SAFETY: `entries` holds `n` initialized entries.
    let list = unsafe { slice::from_raw_parts(entries, n as usize) };
    let mut secure: c_int = -1;
    for (i, e) in list.iter().enumerate() {
        let len = e.name.iter().position(|&b| b == 0).unwrap_or(e.name.len());
        if e.name.get(..len) == Some(&b"secure"[..]) {
            secure = i as c_int;
        }
    }
    secure
}

/// Case-insensitive ASCII search for `name` in container `c` (`nx_internal.h`).
///
/// # Safety
/// `c` must be a valid initialized `Container` and `name` a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_container_find(
    c: *const Container,
    name: *const c_char,
) -> *const Entry {
    if c.is_null() || name.is_null() {
        return ptr::null();
    }
    // SAFETY: `c` and `name` are valid.
    let (c, want) = unsafe { (&*c, CStr::from_ptr(name).to_bytes()) };
    if c.e.is_null() || c.n <= 0 {
        return ptr::null();
    }
    // SAFETY: `c.e` holds `c.n` initialized `Entry` structs.
    let list = unsafe { slice::from_raw_parts(c.e, c.n as usize) };
    for e in list {
        let len = e.name.iter().position(|&b| b == 0).unwrap_or(e.name.len());
        if let Some(en) = e.name.get(..len) {
            if en.eq_ignore_ascii_case(want) {
                return e;
            }
        }
    }
    ptr::null()
}

// ---------------------------------------------------------------- NCA counter, header, keys, sections

/// Computes the 16-byte AES-CTR counter for absolute NCA offset `abs_off` using `tmpl[0..8]`.
/// `ctr` and `tmpl` may alias.
///
/// # Safety
/// `ctr` must be writable for 16 bytes and `tmpl` readable for 16 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_ctr_for(ctr: *mut [u8; 16], tmpl: *const [u8; 16], abs_off: u64) {
    if ctr.is_null() || tmpl.is_null() {
        return;
    }
    // SAFETY: `tmpl` is readable for 16 bytes; read before writing so aliasing is sound.
    let t = unsafe { *tmpl };
    let hi = (abs_off >> 4).to_be_bytes();
    let out = [
        t[0], t[1], t[2], t[3], t[4], t[5], t[6], t[7], hi[0], hi[1], hi[2], hi[3], hi[4], hi[5],
        hi[6], hi[7],
    ];
    // SAFETY: `ctr` is writable for 16 bytes.
    unsafe { ctr.write(out) };
}

/// A path's file name (after the last `'/'` or `'\\'`): the importer's messages about a file start with it,
/// which the app's card names to the player (`dev.peanuts.build.Compressed.failure`).
///
/// # Safety
/// `path` must be a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_leaf_name(path: *const c_char) -> *const c_char {
    if path.is_null() {
        return ptr::null();
    }
    // SAFETY: `path` is a valid C string.
    let bytes = unsafe { CStr::from_ptr(path).to_bytes() };
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'/' || b == b'\\' {
            start = i + 1;
        }
    }
    // SAFETY: `start <= bytes.len()`, pointing inside `path` or at its NUL terminator.
    unsafe { path.add(start) }
}

/// Decrypts an NCA's 0xC00-byte header in place using `header_key`.
/// Returns `3` for `NCA3`, `2` for `NCA2`, or `-1` if the decrypted magic is neither.
///
/// # Safety
/// `hdr` must be readable and writable for 0xC00 bytes; `header_key` readable for 32 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_decrypt_header(
    hdr: *mut [u8; 0xC00],
    header_key: *const [u8; 32],
) -> c_int {
    if hdr.is_null() || header_key.is_null() {
        return -1;
    }
    // SAFETY: valid fixed-size pointers.
    let (hdr, hk) = unsafe { (&mut *hdr, &*header_key) };
    let mut k1 = [0u8; 16];
    let mut k2 = [0u8; 16];
    let mut i = 0;
    while i < 16 {
        k1[i] = hk[i];
        k2[i] = hk[16 + i];
        i += 1;
    }
    let a1 = Aes::new(&k1);
    let a2 = Aes::new(&k2);
    let p = hdr.as_mut_ptr();
    // SAFETY: `hdr` is 0xC00 bytes; 0x400 is a multiple of 0x200; both pointers derive from one mutable provenance.
    unsafe { a1.xts(&a2, 0, 0x200, p, p, 0x400, false) };
    let magic = hdr.get(0x200..0x204);
    if magic == Some(&b"NCA3"[..]) {
        // SAFETY: `hdr[0x400..0xC00]` is 0x800 bytes (4 sectors of 0x200 starting at sector 2).
        unsafe {
            let p = hdr.as_mut_ptr().add(0x400);
            a1.xts(&a2, 2, 0x200, p, p, 0x800, false);
        }
        3
    } else if magic == Some(&b"NCA2"[..]) {
        let mut s = 0usize;
        while s < 4 {
            // SAFETY: each fs header sector is 0x200 bytes inside `hdr[0x400..0xC00]`.
            unsafe {
                let p = hdr.as_mut_ptr().add(0x400 + 0x200 * s);
                a1.xts(&a2, 0, 0x200, p, p, 0x200, false);
            }
            s += 1;
        }
        2
    } else {
        -1
    }
}

/// Extracts metadata fields from a decrypted 0xC00-byte NCA header into `out`.
///
/// # Safety
/// `hdr` must be readable for 0xC00 bytes; `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_parse_header(hdr: *const [u8; 0xC00], out: *mut NcaMeta) {
    if hdr.is_null() || out.is_null() {
        return;
    }
    // SAFETY: `hdr` is 0xC00 readable bytes.
    let h = unsafe { &*hdr };
    let kg = h[0x206].max(h[0x220]).saturating_sub(1);
    let mut rights_id = [0u8; 16];
    let mut has_rights = 0;
    let mut i = 0;
    while i < 16 {
        let b = h[0x230 + i];
        rights_id[i] = b;
        if b != 0 {
            has_rights = 1;
        }
        i += 1;
    }
    // SAFETY: `out` is writable.
    unsafe {
        out.write(NcaMeta {
            nca_size: read_u64(h, 0x208),
            title_id: read_u64(h, 0x210),
            content_type: c_int::from(h[0x205]),
            key_gen: c_int::from(kg),
            kaek_idx: c_int::from(h[0x207]),
            has_rights,
            rights_id,
        });
    }
}

/// Resolves an NCA's body CTR key from either a title key (`meta.has_rights != 0`) or its key area (`hdr[0x300..0x340]`).
/// Returns `1` on success (writing `key_raw_out` and `key_aes_out`), or `0` on failure (writing a NUL-terminated reason into `key_why`).
///
/// # Safety
/// All non-optional pointers must be valid; `tk` must be readable for 16 bytes when `has_tk != 0`.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_resolve_key(
    hdr: *const [u8; 0xC00],
    meta: *const NcaMeta,
    keys: *const Keys,
    has_tk: c_int,
    tk: *const [u8; 16],
    container_personal: c_int,
    key_raw_out: *mut [u8; 16],
    key_aes_out: *mut Aes,
    key_why: *mut [u8; 160],
) -> c_int {
    if hdr.is_null()
        || meta.is_null()
        || keys.is_null()
        || key_raw_out.is_null()
        || key_aes_out.is_null()
        || key_why.is_null()
    {
        return 0;
    }
    // SAFETY: validated non-null pointers.
    let (h, m, ks) = unsafe { (&*hdr, &*meta, &*keys) };
    let mut why = MsgBuf::<160>::new();

    if m.key_gen < 0 || m.key_gen >= 32 || m.kaek_idx < 0 || m.kaek_idx > 2 {
        why.push_bytes(b"key generation ");
        why.push_i32_dec(m.key_gen);
        why.push_bytes(b" / key area index ");
        why.push_i32_dec(m.kaek_idx);
        why.push_bytes(b" out of range");
        // SAFETY: `key_why` is writable for 160 bytes.
        unsafe { key_why.write(why.buf) };
        return 0;
    }

    let kg = m.key_gen as usize;
    let kaek = m.kaek_idx as usize;

    if m.has_rights != 0 {
        if has_tk == 0 || tk.is_null() {
            if container_personal != 0 {
                why.push_bytes(
                    b"no ticket it can be read with: the file's is personalized (its title key is wrapped for one console)",
                );
            } else {
                why.push_bytes(b"no ticket for its rights id (not in the file, nor in title.keys)");
            }
            // SAFETY: `key_why` is writable for 160 bytes.
            unsafe { key_why.write(why.buf) };
            return 0;
        }
        if ks.has_titlekek[kg] == 0 {
            why.push_bytes(b"prod.keys has no titlekek_");
            why.push_hex2(kg as u8);
            // SAFETY: `key_why` is writable for 160 bytes.
            unsafe { key_why.write(why.buf) };
            return 0;
        }
        // SAFETY: `has_tk != 0` and `tk` is non-null.
        let enc_tk = unsafe { *tk };
        let k = Aes::new(&ks.titlekek[kg]);
        let dec = k.decrypt_block(enc_tk);
        // SAFETY: output pointers are writable.
        unsafe {
            key_raw_out.write(dec);
            key_aes_out.write(Aes::new(&dec));
            key_why.write(why.buf);
        }
        1
    } else {
        if ks.has_kaek[kaek][kg] == 0 {
            let area_name: &[u8] = match kaek {
                0 => b"application",
                1 => b"ocean",
                _ => b"system",
            };
            why.push_bytes(b"prod.keys has no key_area_key_");
            why.push_bytes(area_name);
            why.push_byte(b'_');
            why.push_hex2(kg as u8);
            // SAFETY: `key_why` is writable for 160 bytes.
            unsafe { key_why.write(why.buf) };
            return 0;
        }
        let k = Aes::new(&ks.kaek[kaek][kg]);
        // Key 2 (at 0x20..0x30 of the 0x40-byte decrypted key area) is the CTR key.
        let mut enc_key2 = [0u8; 16];
        let mut i = 0;
        while i < 16 {
            enc_key2[i] = h[0x320 + i];
            i += 1;
        }
        let dec = k.decrypt_block(enc_key2);
        // SAFETY: output pointers are writable.
        unsafe {
            key_raw_out.write(dec);
            key_aes_out.write(Aes::new(&dec));
            key_why.write(why.buf);
        }
        1
    }
}

/// Parses section `sec_idx` (`0..4`) from a decrypted NCA header.
/// Returns `1` if the section is present (writing `out`), `0` if absent (`me == 0` or invalid index).
///
/// # Safety
/// `hdr` must be readable for 0xC00 bytes; `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_parse_section(
    hdr: *const [u8; 0xC00],
    sec_idx: c_int,
    out: *mut SectionHeader,
) -> c_int {
    if hdr.is_null() || out.is_null() || !(0..4).contains(&sec_idx) {
        return 0;
    }
    // SAFETY: `hdr` is 0xC00 readable bytes.
    let h = unsafe { &*hdr };
    let idx = sec_idx as usize;
    let te_off = 0x240 + 0x10 * idx;
    let fh_off = 0x400 + 0x200 * idx;
    let ms = u64::from(read_u32(h, te_off));
    let me = u64::from(read_u32(h, te_off + 4));
    if me == 0 {
        return 0;
    }
    let Some(fh) = h.get(fh_off..fh_off + 0x200) else {
        return 0;
    };
    let fs_type = c_int::from(fh.get(2).copied().unwrap_or(0));
    let hash_type = c_int::from(fh.get(3).copied().unwrap_or(0));
    let crypt_type = c_int::from(fh.get(4).copied().unwrap_or(0));
    let mut ctr = [0u8; 16];
    let mut j = 0;
    while j < 8 {
        ctr[j] = fh.get(0x140 + 7 - j).copied().unwrap_or(0);
        j += 1;
    }
    let has_sparse = c_int::from(
        fh.get(0x148..0x178)
            .is_some_and(|s| s.iter().any(|&b| b != 0)),
    );
    let has_comp = c_int::from(
        fh.get(0x178..0x1A0)
            .is_some_and(|s| s.iter().any(|&b| b != 0)),
    );
    let comp_header_ok = c_int::from(
        has_comp == 0 || (fh.get(0x188..0x18C) == Some(&b"BKTR"[..]) && read_u32(fh, 0x18C) == 1),
    );
    let data_off = if fs_type == 1 {
        // PFS0 superblock (at +8): master hash 0x20, block size, 2, hash table offset/size, pfs0_offset @+0x38
        read_u64(fh, 0x40)
    } else if fs_type == 0 {
        // IVFC level 6 (the data) logical offset
        read_u64(fh, 0x8 + 0x10 + 0x18 * 5)
    } else {
        0
    };
    // SAFETY: `out` is writable.
    unsafe {
        out.write(SectionHeader {
            ms,
            me,
            off: ms.wrapping_mul(0x200),
            size: me.wrapping_sub(ms).wrapping_mul(0x200),
            data_off,
            fs_type,
            hash_type,
            crypt_type,
            has_sparse,
            has_comp,
            comp_header_ok,
            ctr,
        });
    }
    1
}

/// Parses `SparseInfo` at `fh[0x148..0x178]` and builds the sparse-table CTR template.
/// Returns:
/// - `0`: ok (writes `out`)
/// - `-1`: bad sparse table header (`!"BKTR"` or version != 1)
/// - `-3`: `entry_count > 0` and `key_ready == 0`
/// - `-2`: `entry_count > 0` and table lies out of bounds of `nca_size`
///
/// # Safety
/// `fh` must be readable for 0x200 bytes; `sec_ctr` readable for 16 bytes; `out` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_parse_sparse_info(
    fh: *const [u8; 0x200],
    sec_ctr: *const [u8; 16],
    nca_size: u64,
    key_ready: c_int,
    out: *mut SparseInfo,
) -> c_int {
    if fh.is_null() || sec_ctr.is_null() || out.is_null() {
        return -1;
    }
    // SAFETY: fixed-size pointers.
    let (fh, sec_ctr) = unsafe { (&*fh, &*sec_ctr) };
    if fh.get(0x158..0x15C) != Some(&b"BKTR"[..]) || read_u32(fh, 0x15C) != 1 {
        return -1;
    }
    let table_off = read_u64(fh, 0x148);
    let table_size = read_u64(fh, 0x150);
    let phys_base = read_u64(fh, 0x168);
    let entry_count = read_u32(fh, 0x160);
    let generation = read_u16(fh, 0x170);
    let mut ctr_tmpl = *sec_ctr;
    let g_bytes = (u32::from(generation) << 16).to_be_bytes();
    ctr_tmpl[4] = g_bytes[0];
    ctr_tmpl[5] = g_bytes[1];
    ctr_tmpl[6] = g_bytes[2];
    ctr_tmpl[7] = g_bytes[3];

    if entry_count != 0 {
        if key_ready == 0 {
            return -3;
        }
        if !(0x8000..=(256u64 << 20)).contains(&table_size)
            || phys_base > nca_size
            || table_off > nca_size - phys_base
            || table_size > nca_size - phys_base - table_off
        {
            return -2;
        }
    }
    // SAFETY: `out` is writable.
    unsafe {
        out.write(SparseInfo {
            table_off,
            table_size,
            phys_base,
            entry_count,
            generation,
            ctr_tmpl,
        });
    }
    0
}

/// Parses BKTR relocation and subsection table headers from `fh[0x100..0x144]`.
/// Returns `0` ok, `-1` if either BKTR magic is missing, `-2` if tables are out of bounds of `sec_size`.
///
/// # Safety
/// `fh` must be readable for 0x200 bytes; `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_parse_bktr_info(
    fh: *const [u8; 0x200],
    sec_size: u64,
    out: *mut BktrInfo,
) -> c_int {
    if fh.is_null() || out.is_null() {
        return -1;
    }
    // SAFETY: `fh` is 0x200 readable bytes.
    let fh = unsafe { &*fh };
    if fh.get(0x110..0x114) != Some(&b"BKTR"[..]) || fh.get(0x130..0x134) != Some(&b"BKTR"[..]) {
        return -1;
    }
    let reloc_off = read_u64(fh, 0x100);
    let reloc_size = read_u64(fh, 0x108);
    let sub_off = read_u64(fh, 0x120);
    let sub_size = read_u64(fh, 0x128);
    // A code-only update can map the entire RomFS to the base, with no patch data or subsection entries.
    let base_only = reloc_off == 0 && sub_size == 0 && read_u32(fh, 0x138) == 0;
    let bounds_ok = (0x4000..=(256u64 << 20)).contains(&reloc_size)
        && (base_only || sub_size >= 0x4000)
        && sub_size <= (256u64 << 20)
        && reloc_off.checked_add(reloc_size) == Some(sub_off)
        && sub_off.checked_add(sub_size).is_some_and(|e| e <= sec_size);
    if !bounds_ok {
        return -2;
    }
    // SAFETY: `out` is writable.
    unsafe {
        out.write(BktrInfo {
            reloc_off,
            reloc_size,
            sub_off,
            sub_size,
            base_only: c_int::from(base_only),
            ctr_val: read_u32(fh, 0x140),
        });
    }
    0
}

/// Parses `CompressionInfo` at `fh[0x178..0x1A0]`.
/// Returns:
/// - `0`: ok (writes `out`)
/// - `-1`: bad compression table header (`!"BKTR"` or version != 1)
/// - `-2`: unsupported entry count (`0` or more sets than an L1 root holds; writes `out.entry_count`)
/// - `-3`: table out of bounds
///
/// # Safety
/// `fh` must be readable for 0x200 bytes; `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_parse_comp_info(
    fh: *const [u8; 0x200],
    out: *mut CompInfo,
) -> c_int {
    if fh.is_null() || out.is_null() {
        return -1;
    }
    // SAFETY: `fh` is 0x200 readable bytes.
    let fh = unsafe { &*fh };
    let Some(ci) = fh.get(0x178..0x1A0) else {
        return -1;
    };
    let table_off = read_u64(ci, 0);
    let table_size = read_u64(ci, 8);
    let entry_count = read_u32(ci, 0x18);
    if ci.get(0x10..0x14) != Some(&b"BKTR"[..]) || read_u32(ci, 0x14) != 1 {
        return -1;
    }
    const PER: u32 = (0x4000 - 0x10) / 0x18;
    const MAX_SETS: u32 = (0x4000 - 0x10) / 8;
    let sets = entry_count / PER + u32::from(entry_count % PER != 0);
    let need = 0x4000u64 * (1 + u64::from(sets));
    // SAFETY: `out` is writable.
    unsafe {
        out.write(CompInfo {
            table_off,
            table_size,
            need,
            entry_count,
            sets,
        });
    }
    if entry_count == 0 || sets > MAX_SETS {
        return -2;
    }
    if table_size < need || table_size > (256u64 << 20) || table_off > u64::MAX - table_size {
        return -3;
    }
    0
}

// ---------------------------------------------------------------- trees, RomFS, NACP, CNMT

/// Finds the sorted insertion index for `name` among `dir->kids[0..dir->nkids]` (memcmp order, shorter prefix first).
/// Returns `-1` if `name` is already present (duplicate).
///
/// # Safety
/// `dir` must be a valid initialized `Node` whose `kids[0..nkids]` are valid `Node` pointers with NUL-terminated names;
/// `name` must be a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_node_insert_pos(dir: *const Node, name: *const c_char) -> c_int {
    if dir.is_null() || name.is_null() {
        return -1;
    }
    // SAFETY: caller provides valid node and C string.
    let (dir, want) = unsafe { (&*dir, CStr::from_ptr(name).to_bytes()) };
    if dir.nkids <= 0 || dir.kids.is_null() {
        return 0;
    }
    // SAFETY: `dir.kids` holds `dir.nkids` valid node pointers.
    let kids = unsafe { slice::from_raw_parts(dir.kids, dir.nkids as usize) };
    let mut lo = 0usize;
    let mut hi = kids.len();
    while lo < hi {
        let m = lo + (hi - lo) / 2;
        let Some(&kid) = kids.get(m) else {
            break;
        };
        if kid.is_null() {
            return -1;
        }
        // SAFETY: each kid in `dir.kids` has a valid NUL-terminated name.
        let kname = unsafe {
            let np = (*kid).name;
            if np.is_null() {
                &b""[..]
            } else {
                CStr::from_ptr(np).to_bytes()
            }
        };
        match name_cmp(kname, want) {
            core::cmp::Ordering::Equal => return -1,
            core::cmp::Ordering::Less => lo = m + 1,
            core::cmp::Ordering::Greater => hi = m,
        }
    }
    lo as c_int
}

/// Finds a node by `/`-separated `path` under `root` (`nx_internal.h`).
///
/// # Safety
/// `root` must be a valid `Node` tree (or null); `path` must be a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_node_find(root: *mut Node, path: *const c_char) -> *mut Node {
    if root.is_null() || path.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: `path` is a valid C string.
    let mut rem = unsafe { CStr::from_ptr(path).to_bytes() };
    let mut cur = root;
    while !rem.is_empty() && !cur.is_null() {
        if let Some((&b'/', rest)) = rem.split_first() {
            rem = rest;
            continue;
        }
        let len = rem.iter().position(|&b| b == b'/').unwrap_or(rem.len());
        let Some(comp) = rem.get(..len) else {
            break;
        };
        // SAFETY: `cur` is a valid `Node`.
        let node = unsafe { &*cur };
        let mut next = ptr::null_mut();
        if node.nkids > 0 && !node.kids.is_null() {
            // SAFETY: `node.kids` holds `node.nkids` valid node pointers.
            let kids = unsafe { slice::from_raw_parts(node.kids, node.nkids as usize) };
            for &kid in kids {
                if kid.is_null() {
                    continue;
                }
                // SAFETY: each kid has a valid NUL-terminated name.
                let kname = unsafe {
                    let np = (*kid).name;
                    if np.is_null() {
                        continue;
                    }
                    CStr::from_ptr(np).to_bytes()
                };
                if kname == comp {
                    next = kid;
                    break;
                }
            }
        }
        cur = next;
        rem = rem.get(len..).unwrap_or_default();
    }
    cur
}

/// Parses a 0x50-byte RomFS header.
/// Returns `0` ok, `-1` if header size != 0x50, `-2` if dir/file metadata tables exceed 512 MiB.
///
/// # Safety
/// `h` must be readable for 0x50 bytes; `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_parse_romfs_header(
    h: *const [u8; 0x50],
    data_off: u64,
    out: *mut RomfsHeader,
) -> c_int {
    if h.is_null() || out.is_null() {
        return -1;
    }
    // SAFETY: `h` is 0x50 readable bytes.
    let h = unsafe { &*h };
    if read_u64(h, 0) != 0x50 {
        return -1;
    }
    let dir_meta_off = read_u64(h, 0x18);
    let dir_meta_size = read_u64(h, 0x20);
    let file_meta_off = read_u64(h, 0x38);
    let file_meta_size = read_u64(h, 0x40);
    let data_base = data_off.wrapping_add(read_u64(h, 0x48));
    if dir_meta_size > (512u64 << 20) || file_meta_size > (512u64 << 20) {
        return -2;
    }
    // SAFETY: `out` is writable.
    unsafe {
        out.write(RomfsHeader {
            dir_meta_off,
            dir_meta_size,
            file_meta_off,
            file_meta_size,
            data_base,
            max_dirs: dir_meta_size / 0x18,
            max_files: file_meta_size / 0x20,
        });
    }
    0
}

/// Parses one RomFS directory metadata entry at byte offset `off` in `dm[0..dms]`.
/// When `dirs_left` is non-null (child directory): checks/decrements `*dirs_left` and validates the name range.
/// Returns `0` ok, `-1` entry out of range, `-2` budget exhausted (`dirs_left == 0`), `-3` name out of range.
///
/// # Safety
/// `dm` must be readable for `dms` bytes when `dms > 0`; `out` writable; `dirs_left` readable/writable if non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_romfs_dir_entry(
    dm: *const u8,
    dms: u64,
    off: u32,
    dirs_left: *mut u64,
    out: *mut RomfsDirEntry,
) -> c_int {
    if dm.is_null() || out.is_null() || u64::from(off) + 0x18 > dms {
        return -1;
    }
    let Some(name_off) = off.checked_add(0x18) else {
        return -1;
    };
    let check_child = !dirs_left.is_null();
    if check_child {
        // SAFETY: `dirs_left` is non-null.
        let left = unsafe { &mut *dirs_left };
        if *left == 0 {
            return -2;
        }
        *left -= 1;
    }
    // SAFETY: `u64::from(off) + 0x18 <= dms` and `dm` is readable for `dms` bytes.
    let e = unsafe { slice::from_raw_parts(dm.add(off as usize), 0x18) };
    let name_len = read_u32(e, 0x14);
    if check_child && u64::from(off) + 0x18 + u64::from(name_len) > dms {
        return -3;
    }
    // SAFETY: `out` is writable.
    unsafe {
        out.write(RomfsDirEntry {
            sibling: read_u32(e, 4),
            child: read_u32(e, 8),
            file: read_u32(e, 12),
            name_off,
            name_len,
        });
    }
    0
}

/// Parses one RomFS file metadata entry at byte offset `off` in `fm[0..fms]`.
/// When `files_left` is non-null: checks/decrements `*files_left`.
/// Returns `0` ok, `-1` entry out of range, `-2` budget exhausted, `-3` name out of range.
///
/// # Safety
/// `fm` must be readable for `fms` bytes when `fms > 0`; `out` writable; `files_left` readable/writable if non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_romfs_file_entry(
    fm: *const u8,
    fms: u64,
    off: u32,
    data_base: u64,
    files_left: *mut u64,
    out: *mut RomfsFileEntry,
) -> c_int {
    if fm.is_null() || out.is_null() || u64::from(off) + 0x20 > fms {
        return -1;
    }
    let Some(name_off) = off.checked_add(0x20) else {
        return -1;
    };
    if !files_left.is_null() {
        // SAFETY: `files_left` is non-null.
        let left = unsafe { &mut *files_left };
        if *left == 0 {
            return -2;
        }
        *left -= 1;
    }
    // SAFETY: `u64::from(off) + 0x20 <= fms` and `fm` is readable for `fms` bytes.
    let f = unsafe { slice::from_raw_parts(fm.add(off as usize), 0x20) };
    let name_len = read_u32(f, 0x1C);
    if u64::from(off) + 0x20 + u64::from(name_len) > fms {
        return -3;
    }
    // SAFETY: `out` is writable.
    unsafe {
        out.write(RomfsFileEntry {
            sibling: read_u32(f, 4),
            off: data_base.wrapping_add(read_u64(f, 8)),
            size: read_u64(f, 16),
            name_off,
            name_len,
        });
    }
    0
}

/// Copies up to 255 bytes before NUL from `src` into a NUL-terminated 256-byte C buffer.
fn copy_c_field(src: &[u8], dst: &mut [u8; 256]) {
    let limit = src.len().min(255);
    let mut i = 0;
    while i < limit {
        let Some(&b) = src.get(i) else {
            break;
        };
        if b == 0 {
            break;
        }
        dst[i] = b;
        i += 1;
    }
    dst[i] = 0;
}

/// Scans `tb[0..tb_len]` (`0x300`-byte `control.nacp` title entries) for the first non-empty entry
/// (entry 0 is AmericanEnglish) and copies its name and publisher (up to 255 bytes + NUL each).
/// Returns `1` if an entry was copied, `0` if none had a non-empty name (leaving `name`/`publisher` untouched).
///
/// # Safety
/// `tb` must be readable for `tb_len` bytes when `tb_len > 0`; `name` and `publisher` must be writable for 256 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_nacp_first_title(
    tb: *const u8,
    tb_len: usize,
    name: *mut [u8; 256],
    publisher: *mut [u8; 256],
) -> c_int {
    if tb.is_null() || name.is_null() || publisher.is_null() || tb_len < 0x300 {
        return 0;
    }
    // SAFETY: `tb` is non-null and readable for `tb_len` bytes.
    let buf = unsafe { slice::from_raw_parts(tb, tb_len) };
    let nt = tb_len / 0x300;
    let mut i = 0;
    while i < nt {
        let off = 0x300 * i;
        if let Some(entry) = buf.get(off..off + 0x300) {
            if entry.first().copied().unwrap_or(0) != 0 {
                let mut n_out = [0u8; 256];
                let mut p_out = [0u8; 256];
                copy_c_field(entry.get(0..0x200).unwrap_or_default(), &mut n_out);
                copy_c_field(entry.get(0x200..0x300).unwrap_or_default(), &mut p_out);
                // SAFETY: `name` and `publisher` are writable for 256 bytes.
                unsafe {
                    name.write(n_out);
                    publisher.write(p_out);
                }
                return 1;
            }
        }
        i += 1;
    }
    0
}

/// Parses a `.cnmt` buffer (`buf[0..len]`) into `out` for program index `want_program`, updating `*program_max`
/// with the highest program index (`1..16`) seen on non-DLC titles.
/// Returns `0` on success (caller checks `out.kind < 0` for system/delta metas), or `-1` if `len < 0x20`.
///
/// # Safety
/// `buf` must be readable for `len` bytes when `len > 0`; `out` writable; `program_max` readable/writable if non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_nca_parse_cnmt(
    buf: *const u8,
    len: usize,
    want_program: c_int,
    program_max: *mut c_int,
    out: *mut Title,
) -> c_int {
    if buf.is_null() || out.is_null() || len < 0x20 {
        return -1;
    }
    // SAFETY: `buf` is non-null and readable for `len` bytes.
    let b = unsafe { slice::from_raw_parts(buf, len) };
    let title_id = read_u64(b, 0);
    let version = read_u32(b, 8);
    let cnmt_type = b.get(0xC).copied().unwrap_or(0);
    let ext = usize::from(read_u16(b, 0xE));
    let cc = usize::from(read_u16(b, 0x10));
    let kind: c_int = match cnmt_type {
        0x80 => 0,
        0x81 => 1,
        0x82 => 2,
        _ => -1,
    };
    let app_id = if kind == 0 {
        title_id
    } else if ext >= 8 && len >= 0x28 {
        read_u64(b, 0x20)
    } else {
        0
    };

    // SAFETY: `out` is writable; zeroing all bytes first initializes every field and padding byte before borrowing.
    let t = unsafe {
        ptr::write_bytes(out, 0, 1);
        &mut *out
    };
    t.title_id = title_id;
    t.app_id = app_id;
    t.kind = kind;
    t.version = version;

    let mut k = 0usize;
    while k < cc {
        let ro = 0x20 + ext + 0x38 * k;
        let Some(r) = b.get(ro..ro + 0x38) else {
            break;
        };
        let ct = r.get(0x36).copied().unwrap_or(0);
        let prog_idx = r.get(0x37).copied().unwrap_or(0);
        // A record: the content's SHA-256 (0x20), its NCA id (0x10), its size (6 bytes LE), its type, program index.
        let mut sz = 0u64;
        let mut q = 6usize;
        while q > 0 {
            q -= 1;
            sz = (sz << 8) | u64::from(r.get(0x30 + q).copied().unwrap_or(0));
        }
        // A multi-program application (Hotline Miami Collection: a picker and two games) has one Program and one Control
        // record per program index (0x37); a base's and an update's are read for one index (nx_program), an add-on's are its own.
        if t.kind != 2 {
            if ct == 1 && prog_idx < 32 {
                t.programs |= 1u32 << prog_idx;
            }
            if !program_max.is_null() {
                // SAFETY: `program_max` is non-null.
                let pm = unsafe { &mut *program_max };
                if c_int::from(prog_idx) > *pm && prog_idx < 16 {
                    *pm = c_int::from(prog_idx);
                }
            }
            if c_int::from(prog_idx) != want_program {
                k += 1;
                continue;
            }
        }
        let mut id = [0u8; 16];
        if let Some(src) = r.get(0x20..0x30) {
            for (d, &s) in id.iter_mut().zip(src) {
                *d = s;
            }
        }
        let mut sha = [0u8; 32];
        if let Some(src) = r.get(0..0x20) {
            for (d, &s) in sha.iter_mut().zip(src) {
                *d = s;
            }
        }
        if ct == 1 && t.program[0] == 0 {
            write_hex_id(&mut t.program, &id);
            t.program_sha = sha;
            t.program_size = sz;
        } else if ct == 3 && t.control[0] == 0 {
            write_hex_id(&mut t.control, &id);
            t.control_sha = sha;
            t.control_size = sz;
        } else if ct == 2 && t.data[0] == 0 {
            write_hex_id(&mut t.data, &id);
            t.data_sha = sha;
            t.data_size = sz;
        }
        k += 1;
    }

    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::MaybeUninit;

    fn zero_keys() -> Keys {
        Keys {
            loaded: 0,
            header_key: [0; 32],
            has_header_key: 0,
            kaek: [[[0; 16]; 32]; 3],
            has_kaek: [[0; 32]; 3],
            titlekek: [[0; 16]; 32],
            has_titlekek: [0; 32],
            tk: ptr::null_mut(),
            ntk: 0,
        }
    }

    fn zero_scratch() -> KeyScratch {
        KeyScratch {
            mk: [[0; 16]; 32],
            has_mk: [0; 32],
            src: [[0; 16]; 6],
            has_src: [0; 6],
        }
    }

    fn xts_encrypt(hk: &[u8; 32], sector: u64, buf: &mut [u8]) {
        let k1: [u8; 16] = hk[0..16].try_into().unwrap();
        let k2: [u8; 16] = hk[16..32].try_into().unwrap();
        let a1 = Aes::new(&k1);
        let a2 = Aes::new(&k2);
        let p = buf.as_mut_ptr();
        // SAFETY: `buf` is readable and writable for `buf.len()` bytes; both pointers derive from one mutable provenance.
        unsafe { a1.xts(&a2, sector, 0x200, p, p, buf.len(), true) };
    }

    #[test]
    fn hex_and_hex_prefix_edge_cases() {
        unsafe {
            let mut out = [0u8; 16];
            assert_eq!(nx_hex(c"".as_ptr(), out.as_mut_ptr(), 0), 0);
            assert_eq!(nx_hex(c"a".as_ptr(), out.as_mut_ptr(), 0), -1);
            assert_eq!(
                nx_hex(
                    c"0123456789abcdefABCDEF0011223344".as_ptr(),
                    out.as_mut_ptr(),
                    16
                ),
                0
            );
            assert_eq!(
                out,
                [
                    0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xab, 0xcd, 0xef, 0x00, 0x11,
                    0x22, 0x33, 0x44
                ]
            );
            assert_eq!(
                nx_hex(
                    c"0123456789abcdefABCDEF001122334".as_ptr(),
                    out.as_mut_ptr(),
                    16
                ),
                -1
            );
            assert_eq!(
                nx_hex(
                    c"0123456789abcdefABCDEF00112233445".as_ptr(),
                    out.as_mut_ptr(),
                    16
                ),
                -1
            );
            assert_eq!(nx_hex(c"0g".as_ptr(), out.as_mut_ptr(), 1), -1);
            assert_eq!(nx_hex(ptr::null(), out.as_mut_ptr(), 1), -1);

            let mut id = MaybeUninit::<[u8; 16]>::uninit();
            assert_eq!(
                nx_hex_prefix(
                    c"0123456789abcdef0123456789abcdef.cnmt.nca".as_ptr(),
                    id.as_mut_ptr()
                ),
                0
            );
            assert_eq!(
                id.assume_init(),
                [
                    0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89,
                    0xab, 0xcd, 0xef
                ]
            );
            assert_eq!(
                nx_hex_prefix(c"0123456789abcdef".as_ptr(), id.as_mut_ptr()),
                -1
            );
            assert_eq!(
                nx_hex_prefix(
                    c"0123456789abcdef0123456789abcdeZ.nca".as_ptr(),
                    id.as_mut_ptr()
                ),
                -1
            );
        }
    }

    #[test]
    fn key_line_parsing_derivation_and_equality() {
        let mk0c = [0x11u8; 16];
        let kek_src = [0x22u8; 16];
        let app_src = [0x33u8; 16];
        let key_src = [0x44u8; 16];
        let tk_src = [0x55u8; 16];
        let existing_ocean = [0x99u8; 16];

        let mut nk = zero_keys();
        let mut sc = zero_scratch();
        let hex_line = |name: &str, bytes: &[u8]| -> std::ffi::CString {
            let mut s = format!("  {name} \t= ");
            for b in bytes {
                s.push_str(&format!("{b:02x}"));
            }
            s.push_str("  \r\n");
            std::ffi::CString::new(s).unwrap()
        };

        let hk = [0xaau8; 32];
        let lines = [
            hex_line("header_key", &hk),
            hex_line("master_key_0c", &mk0c),
            hex_line("aes_kek_generation_source", &kek_src),
            hex_line("key_area_key_application_source", &app_src),
            hex_line("aes_key_generation_source", &key_src),
            hex_line("titlekek_source", &tk_src),
            hex_line("key_area_key_ocean_0c", &existing_ocean),
            hex_line("key_area_key_ocean_source", &[0x66u8; 16]),
            std::ffi::CString::new("# comment line without equals").unwrap(),
            std::ffi::CString::new("master_key_20 = 00112233445566778899aabbccddeeff").unwrap(),
        ];
        unsafe {
            for l in &lines {
                nx_nca_parse_prod_key_line(l.as_ptr(), &mut nk, &mut sc);
            }
            nx_nca_derive_keys(&mut nk, &sc);
        }

        assert_eq!(nk.has_header_key, 1);
        assert_eq!(nk.header_key, hk);
        assert_eq!(nk.has_titlekek[0x0c], 1);
        assert_eq!(nk.has_kaek[0][0x0c], 1);
        assert_eq!(nk.has_kaek[1][0x0c], 1);
        // Existing listed key is never overwritten by derivation.
        assert_eq!(nk.kaek[1][0x0c], existing_ocean);
        assert_eq!(nk.has_kaek[2][0x0c], 0);

        // Verify expected derived values against Aes directly.
        let m = Aes::new(&mk0c);
        assert_eq!(nk.titlekek[0x0c], m.decrypt_block(tk_src));
        let kek = m.decrypt_block(kek_src);
        let sk = Aes::new(&kek).decrypt_block(app_src);
        let expected_kaek = Aes::new(&sk).decrypt_block(key_src);
        assert_eq!(nk.kaek[0][0x0c], expected_kaek);

        // Title key line parsing & keys_same.
        let mut tk = MaybeUninit::<TitleKey>::uninit();
        let tl = std::ffi::CString::new(
            "\t0102030405060708090a0b0c0d0e0f10 = f0e0d0c0b0a090807060504030201000\n",
        )
        .unwrap();
        unsafe {
            assert_eq!(nx_nca_parse_title_key_line(tl.as_ptr(), tk.as_mut_ptr()), 1);
            let mut tk_val = tk.assume_init();
            assert_eq!(tk_val.rights[0], 0x01);
            assert_eq!(tk_val.key[0], 0xf0);
            assert_eq!(
                nx_nca_parse_title_key_line(c"bad = 1234".as_ptr(), tk.as_mut_ptr()),
                0
            );

            let mut nk2 = zero_keys();
            let mut sc2 = zero_scratch();
            for l in &lines {
                nx_nca_parse_prod_key_line(l.as_ptr(), &mut nk2, &mut sc2);
            }
            nx_nca_derive_keys(&mut nk2, &sc2);
            nk.tk = &mut tk_val;
            nk.ntk = 1;
            let mut tk_val2 = tk_val;
            nk2.tk = &mut tk_val2;
            nk2.ntk = 1;
            assert_eq!(nx_nca_keys_same(&nk, &nk2), 1);
            tk_val2.key[15] ^= 1;
            nk2.tk = &mut tk_val2;
            assert_eq!(nx_nca_keys_same(&nk, &nk2), 0);
        }
    }

    #[test]
    fn ticket_fs0_and_container_probe() {
        // Common vs personalized tickets across signature types.
        for (sig, body) in [
            (0x10000u32, 0x240usize),
            (0x10004, 0x140),
            (0x10005, 0x80),
            (0x10003, 0x60),
        ] {
            let mut buf = vec![0u8; body + 0x170];
            buf[0..4].copy_from_slice(&sig.to_le_bytes());
            buf[body + 0x40..body + 0x50].copy_from_slice(&[0x42; 16]);
            buf[body + 0x160..body + 0x170].copy_from_slice(&[0x77; 16]);
            let mut tk = MaybeUninit::<TitleKey>::uninit();
            unsafe {
                assert_eq!(
                    nx_nca_parse_ticket(buf.as_ptr(), buf.len(), tk.as_mut_ptr()),
                    1
                );
                let tk = tk.assume_init();
                assert_eq!(tk.key, [0x42; 16]);
                assert_eq!(tk.rights, [0x77; 16]);
                assert_eq!(
                    nx_nca_parse_ticket(buf.as_ptr(), buf.len() - 1, &mut TitleKey::default()),
                    0
                );
                buf[body + 0x141] = 1;
                assert_eq!(
                    nx_nca_parse_ticket(buf.as_ptr(), buf.len(), &mut TitleKey::default()),
                    2
                );
            }
        }

        // PFS0 header + entry parsing.
        let mut h = [0u8; 16];
        h[0..4].copy_from_slice(b"PFS0");
        h[4..8].copy_from_slice(&1u32.to_le_bytes());
        h[8..12].copy_from_slice(&10u32.to_le_bytes());
        let mut fh = MaybeUninit::<Fs0Header>::uninit();
        unsafe {
            assert_eq!(
                nx_nca_parse_fs0_header(&h, 0x100, 0, 100, 1024, fh.as_mut_ptr()),
                0
            );
            let fh = fh.assume_init();
            assert_eq!(fh.table_size, 0x18 + 10);
            assert_eq!(fh.data_off, 0x100 + 0x10 + 0x18 + 10);

            let mut tab = vec![0u8; fh.table_size];
            tab[0..8].copy_from_slice(&0x200u64.to_le_bytes());
            tab[8..16].copy_from_slice(&0x500u64.to_le_bytes());
            tab[16..20].copy_from_slice(&0u32.to_le_bytes());
            tab[0x18..0x18 + 8].copy_from_slice(b"main.nca");
            let mut fe = MaybeUninit::<Fs0Entry>::uninit();
            assert_eq!(
                nx_nca_parse_fs0_entry(
                    tab.as_ptr(),
                    tab.len(),
                    fh.count,
                    fh.str_size,
                    0,
                    0,
                    fh.data_off,
                    fe.as_mut_ptr()
                ),
                0
            );
            let fe = fe.assume_init();
            assert_eq!(&tab[fe.name_off..fe.name_off + fe.name_len], b"main.nca");
            assert_eq!(fe.off, fh.data_off + 0x200);
            assert_eq!(fe.size, 0x500);
        }

        // Container probe: XCI & encrypted NCA.
        let mut buf = [0u8; 0x400];
        buf[0x100..0x104].copy_from_slice(b"HEAD");
        buf[0x130..0x138].copy_from_slice(&0xF000u64.to_le_bytes());
        let mut root = 0u64;
        unsafe {
            assert_eq!(nx_nca_probe_container(&buf, 0, ptr::null(), &mut root), 1);
            assert_eq!(root, 0xF000);
        }

        let hk = [0x3cu8; 32];
        let mut nca = [0u8; 0x400];
        nca[0x200..0x204].copy_from_slice(b"NCA3");
        xts_encrypt(&hk, 0, &mut nca);
        unsafe {
            assert_eq!(
                nx_nca_probe_container(&nca, 0, ptr::null(), ptr::null_mut()),
                -1
            );
            assert_eq!(nx_nca_probe_container(&nca, 1, &hk, ptr::null_mut()), 2);
            let bad_hk = [0x11u8; 32];
            assert_eq!(
                nx_nca_probe_container(&nca, 1, &bad_hk, ptr::null_mut()),
                -2
            );
        }
    }

    #[test]
    fn nca_header_decrypt_key_resolve_and_sections() {
        let hk = [0x5au8; 32];
        let kaek0 = [0x6bu8; 16];
        let want_ctr_key = [0x7cu8; 16];

        for (magic, nca2) in [(b"NCA3", false), (b"NCA2", true)] {
            let mut hdr = [0u8; 0xC00];
            hdr[0x200..0x204].copy_from_slice(magic);
            hdr[0x205] = 1; // meta
            hdr[0x206] = 2; // key_gen -> 1
            hdr[0x207] = 0; // application
            hdr[0x208..0x210].copy_from_slice(&0x20000u64.to_le_bytes());
            hdr[0x210..0x218].copy_from_slice(&0x0100_0000_0000_1000u64.to_le_bytes());
            // Encrypt key 2 in key area with kaek0
            let enc_key2 = Aes::new(&kaek0).encrypt_block(want_ctr_key);
            hdr[0x320..0x330].copy_from_slice(&enc_key2);
            // Section 0: PFS0
            hdr[0x240..0x244].copy_from_slice(&6u32.to_le_bytes());
            hdr[0x244..0x248].copy_from_slice(&20u32.to_le_bytes());
            hdr[0x402] = 1; // PFS0
            hdr[0x403] = 2;
            hdr[0x404] = 3; // CTR
            hdr[0x440..0x448].copy_from_slice(&0x1000u64.to_le_bytes());
            hdr[0x540..0x548].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);

            xts_encrypt(&hk, 0, &mut hdr[0..0x400]);
            if nca2 {
                for s in 0..4 {
                    xts_encrypt(&hk, 0, &mut hdr[0x400 + 0x200 * s..0x400 + 0x200 * (s + 1)]);
                }
            } else {
                xts_encrypt(&hk, 2, &mut hdr[0x400..0xC00]);
            }

            let mut meta = MaybeUninit::<NcaMeta>::uninit();
            let mut sh = MaybeUninit::<SectionHeader>::uninit();
            let mut ks = zero_keys();
            ks.kaek[0][1] = kaek0;
            ks.has_kaek[0][1] = 1;
            let mut key_raw = [0u8; 16];
            let mut key_aes = MaybeUninit::<Aes>::uninit();
            let mut why = [0u8; 160];

            unsafe {
                assert_eq!(
                    nx_nca_decrypt_header(&mut hdr, &hk),
                    if nca2 { 2 } else { 3 }
                );
                nx_nca_parse_header(&hdr, meta.as_mut_ptr());
                let meta = meta.assume_init();
                assert_eq!(meta.key_gen, 1);
                assert_eq!(meta.content_type, 1);
                assert_eq!(meta.title_id, 0x0100_0000_0000_1000);
                assert_eq!(
                    nx_nca_resolve_key(
                        &hdr,
                        &meta,
                        &ks,
                        0,
                        ptr::null(),
                        0,
                        &mut key_raw,
                        key_aes.as_mut_ptr(),
                        &mut why
                    ),
                    1
                );
                assert_eq!(key_raw, want_ctr_key);

                assert_eq!(nx_nca_parse_section(&hdr, 0, sh.as_mut_ptr()), 1);
                let sh = sh.assume_init();
                assert_eq!(sh.off, 6 * 0x200);
                assert_eq!(sh.size, 14 * 0x200);
                assert_eq!(sh.data_off, 0x1000);
                assert_eq!(&sh.ctr[0..8], &[8, 7, 6, 5, 4, 3, 2, 1]);
                assert_eq!(
                    nx_nca_parse_section(&hdr, 1, &mut SectionHeader::default()),
                    0
                );
            }
        }
    }

    #[test]
    fn ctr_romfs_lookup_nacp_and_cnmt() {
        // ctr_for
        let tmpl = [1, 2, 3, 4, 5, 6, 7, 8, 9, 9, 9, 9, 9, 9, 9, 9];
        let mut ctr = [0u8; 16];
        unsafe { nx_nca_ctr_for(&mut ctr, &tmpl, 0x1234_5678_9abc_def0) };
        assert_eq!(&ctr[0..8], &tmpl[0..8]);
        assert_eq!(&ctr[8..16], &(0x1234_5678_9abc_def0u64 >> 4).to_be_bytes());

        // RomFS buffer lookup: /sub/hello.txt
        let mut dm = [0u8; 0x18 + 0x18 + 3];
        dm[4..8].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // root sibling
        dm[8..12].copy_from_slice(&0x18u32.to_le_bytes()); // root child = sub
        dm[12..16].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // root file
        dm[0x18 + 4..0x18 + 8].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // sub sibling
        dm[0x18 + 8..0x18 + 12].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // sub child
        dm[0x18 + 12..0x18 + 16].copy_from_slice(&0u32.to_le_bytes()); // sub file = 0
        dm[0x18 + 20..0x18 + 24].copy_from_slice(&3u32.to_le_bytes());
        dm[0x30..0x33].copy_from_slice(b"sub");

        let mut fm = [0u8; 0x20 + 9];
        fm[4..8].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        fm[8..16].copy_from_slice(&0x400u64.to_le_bytes());
        fm[16..24].copy_from_slice(&0x123u64.to_le_bytes());
        fm[0x1C..0x20].copy_from_slice(&9u32.to_le_bytes());
        fm[0x20..0x29].copy_from_slice(b"hello.txt");

        let mut root_de = MaybeUninit::<RomfsDirEntry>::uninit();
        let mut child_de = MaybeUninit::<RomfsDirEntry>::uninit();
        let mut fe = MaybeUninit::<RomfsFileEntry>::uninit();
        let mut dirs_left = dm.len() as u64 / 0x18;
        let mut files_left = fm.len() as u64 / 0x20;
        unsafe {
            assert_eq!(
                nx_nca_romfs_dir_entry(
                    dm.as_ptr(),
                    dm.len() as u64,
                    0,
                    ptr::null_mut(),
                    root_de.as_mut_ptr(),
                ),
                0
            );
            let root_de = root_de.assume_init();
            assert_eq!(root_de.child, 0x18);
            assert_eq!(
                nx_nca_romfs_dir_entry(
                    dm.as_ptr(),
                    dm.len() as u64,
                    root_de.child,
                    &mut dirs_left,
                    child_de.as_mut_ptr(),
                ),
                0
            );
            let child_de = child_de.assume_init();
            assert_eq!(
                &dm[child_de.name_off as usize..(child_de.name_off + child_de.name_len) as usize],
                b"sub"
            );
            assert_eq!(
                nx_nca_romfs_file_entry(
                    fm.as_ptr(),
                    fm.len() as u64,
                    child_de.file,
                    0x2000,
                    &mut files_left,
                    fe.as_mut_ptr(),
                ),
                0
            );
            let fe = fe.assume_init();
            assert_eq!(fe.off, 0x2400);
            assert_eq!(fe.size, 0x123);
            assert_eq!(
                &fm[fe.name_off as usize..(fe.name_off + fe.name_len) as usize],
                b"hello.txt"
            );
            // u32 overflow on name_off is refused even with large table size
            assert_eq!(
                nx_nca_romfs_dir_entry(
                    dm.as_ptr(),
                    u64::MAX,
                    u32::MAX - 4,
                    ptr::null_mut(),
                    &mut RomfsDirEntry::default(),
                ),
                -1
            );
            assert_eq!(
                nx_nca_romfs_file_entry(
                    fm.as_ptr(),
                    u64::MAX,
                    u32::MAX - 4,
                    0,
                    ptr::null_mut(),
                    &mut RomfsFileEntry::default(),
                ),
                -1
            );
        }

        // NACP first title
        let mut nacp = vec![0u8; 0x600];
        nacp[0x300..0x305].copy_from_slice(b"Title");
        nacp[0x500..0x503].copy_from_slice(b"Pub");
        let mut name = [0u8; 256];
        let mut pub_buf = [0u8; 256];
        unsafe {
            assert_eq!(
                nx_nca_nacp_first_title(nacp.as_ptr(), nacp.len(), &mut name, &mut pub_buf),
                1
            );
            assert_eq!(CStr::from_ptr(name.as_ptr().cast()), c"Title");
            assert_eq!(CStr::from_ptr(pub_buf.as_ptr().cast()), c"Pub");
        }

        // CNMT parsing (update with 2 programs)
        let mut cnmt = [0u8; 0x20 + 0x10 + 0x38 * 2];
        cnmt[0..8].copy_from_slice(&0x0100_0000_0000_0800u64.to_le_bytes());
        cnmt[8..12].copy_from_slice(&0x10000u32.to_le_bytes());
        cnmt[0xC] = 0x81; // update
        cnmt[0xE..0x10].copy_from_slice(&0x10u16.to_le_bytes());
        cnmt[0x10..0x12].copy_from_slice(&2u16.to_le_bytes());
        cnmt[0x20..0x28].copy_from_slice(&0x0100_0000_0000_0000u64.to_le_bytes());
        // Record 0: Program idx 0
        let r0 = 0x30;
        cnmt[r0..r0 + 32].fill(0xaa);
        cnmt[r0 + 0x20..r0 + 0x30].copy_from_slice(&[0x01; 16]);
        cnmt[r0 + 0x30..r0 + 0x36].copy_from_slice(&[0x78, 0x56, 0x34, 0x12, 0x00, 0x00]);
        cnmt[r0 + 0x36] = 1;
        cnmt[r0 + 0x37] = 0;
        // Record 1: Program idx 2
        let r1 = 0x30 + 0x38;
        cnmt[r1..r1 + 32].fill(0xbb);
        cnmt[r1 + 0x20..r1 + 0x30].copy_from_slice(&[0x02; 16]);
        cnmt[r1 + 0x30..r1 + 0x36].copy_from_slice(&[0x01, 0x02, 0x00, 0x00, 0x00, 0x00]);
        cnmt[r1 + 0x36] = 1;
        cnmt[r1 + 0x37] = 2;

        let mut pmax = 0;
        let mut title = MaybeUninit::<Title>::uninit();
        unsafe {
            assert_eq!(
                nx_nca_parse_cnmt(cnmt.as_ptr(), cnmt.len(), 2, &mut pmax, title.as_mut_ptr()),
                0
            );
            let title = title.assume_init();
            assert_eq!(title.kind, 1);
            assert_eq!(title.app_id, 0x0100_0000_0000_0000);
            assert_eq!(title.programs, (1 << 0) | (1 << 2));
            assert_eq!(pmax, 2);
            assert_eq!(
                CStr::from_ptr(title.program.as_ptr().cast()),
                c"02020202020202020202020202020202"
            );
            assert_eq!(title.program_size, 0x0201);
        }
    }
}
