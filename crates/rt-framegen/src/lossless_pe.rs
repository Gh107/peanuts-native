// Peanuts Native — Lossless Scaling PE & SPIR-V Extractor
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Ported from the former engine/gfx/vk_android/lsfg/lsfg_dll.c (Eden / lsfg-vk).

use crate::dll::{inspect_dll, lsfg31, lsfg31_misfit, resource, Lsfg31};
use crate::dxbc;
use core::ffi::{c_char, CStr};
use std::ffi::CString;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

pub const PN_LSFG_SH_MIPMAPS: u32 = 255;
pub const PN_LSFG_SH_GENERATE: u32 = 256;
pub const PN_LSFG_NATIVE_FP16_OFFSET: u32 = 49;
pub const PN_LSFG_NMODULES: usize = 25;

const DOS_MAGIC: u16 = 0x5A4D;
const PE_SIGNATURE: u32 = 0x0000_4550;
const PE32_MAGIC: u16 = 0x010B;
const PE32_PLUS_MAGIC: u16 = 0x020B;
const DOS_LFANEW_OFFSET: usize = 0x3C;
const COFF_HEADER_SIZE: usize = 20;
const SECTION_HEADER_SIZE: usize = 40;
const DATA_DIRECTORY_ENTRY_SIZE: usize = 8;
const DATA_DIRECTORY_OFFSET_PE32: usize = 96;
const DATA_DIRECTORY_OFFSET_PE32_PLUS: usize = 112;
const RESOURCE_DATA_DIRECTORY_INDEX: usize = 2;
const RESOURCE_DIRECTORY_SIZE: usize = 16;
const RESOURCE_NAMED_COUNT_OFFSET: usize = 12;
const RESOURCE_ID_COUNT_OFFSET: usize = 14;
const RESOURCE_ENTRY_SIZE: usize = 8;
const RESOURCE_SUBDIRECTORY_FLAG: u32 = 0x8000_0000;
const RESOURCE_TYPE_RCDATA: u32 = 10;
const SPIRV_MAGIC: u32 = 0x0723_0203;
const MAX_SECTIONS: usize = 96;
const MAX_DIR_ENTRIES: usize = 4096;
const MAX_LANG_ENTRIES: usize = 64;
const MAX_DECORATIONS: usize = 256;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnPeStatus {
    Ok = 0,
    NotInstalled = 1,
    Unreadable = 2,
    NotPe = 3,
    MissingShaders = 4,
    TranslationFailed = 5,
    /// LSFG 3.1 is there, LSFG 4 is not: Steam's branch `lsfg-vk`, or a version before 3.3.
    OnlyLsfg31 = 6,
    /// The programs of LSFG 4 are there, but not the ones this build knows.
    OtherLsfg4 = 7,
    /// The programs of LSFG 3.1 are there, but not the ones this build knows.
    OtherLsfg31 = 8,
}

impl PnPeStatus {
    /// For the player.
    pub fn text(self) -> &'static str {
        // SAFETY: one of the constant texts below, which end in zero.
        let text = unsafe { CStr::from_ptr(pn_fg_pe_status_name(self)) };
        text.to_str().unwrap_or_default()
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnLsfgShaderModule {
    pub id: u32,
    pub nwords: u32,
    pub words: *mut u32,
}

impl Default for PnLsfgShaderModule {
    fn default() -> Self {
        Self {
            id: 0,
            nwords: 0,
            words: core::ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnLsfgShaderArchive {
    pub count: u32,
    pub modules: [PnLsfgShaderModule; PN_LSFG_NMODULES],
}

impl Default for PnLsfgShaderArchive {
    fn default() -> Self {
        Self {
            count: 0,
            modules: [PnLsfgShaderModule::default(); PN_LSFG_NMODULES],
        }
    }
}

pub fn required_shader_ids() -> [u32; PN_LSFG_NMODULES] {
    let mut ids = [0u32; PN_LSFG_NMODULES];
    ids[0] = PN_LSFG_SH_MIPMAPS;
    ids[1] = PN_LSFG_SH_GENERATE;
    let mut k = 2;
    let mut id = 280u32;
    while id <= 302 {
        ids[k] = id;
        k += 1;
        id += 1;
    }
    ids
}

#[derive(Clone, Copy)]
struct PeSection {
    va: u32,
    vsize: u32,
    raw: u32,
    rsize: u32,
}

#[inline]
fn rd16(data: &[u8], off: usize) -> Option<u16> {
    let end = off.checked_add(2)?;
    let slice = data.get(off..end)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

#[inline]
fn rd32(data: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let slice = data.get(off..end)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn rva_to_off(sections: &[PeSection], rva: u32) -> Option<usize> {
    for sec in sections {
        let span = sec.vsize.max(sec.rsize);
        if span == 0 || rva < sec.va {
            continue;
        }
        let rel = rva - sec.va;
        if rel < span {
            return (sec.raw as usize).checked_add(rel as usize);
        }
    }
    None
}

fn read_res_dir(data: &[u8], dir_off: usize, max_entries: usize) -> Option<Vec<(u32, u32)>> {
    let nn = rd16(data, dir_off.checked_add(RESOURCE_NAMED_COUNT_OFFSET)?)? as usize;
    let ni = rd16(data, dir_off.checked_add(RESOURCE_ID_COUNT_OFFSET)?)? as usize;
    let total = nn.saturating_add(ni).min(max_entries);
    let entries_start = dir_off.checked_add(RESOURCE_DIRECTORY_SIZE)?;
    let mut entries = Vec::with_capacity(total);
    for i in 0..total {
        let off = entries_start.checked_add(i.checked_mul(RESOURCE_ENTRY_SIZE)?)?;
        let name_or_id = rd32(data, off)?;
        let offset_to_data = rd32(data, off.checked_add(4)?)?;
        entries.push((name_or_id, offset_to_data));
    }
    Some(entries)
}

pub(crate) fn is_valid_spirv_bytes(bytes: &[u8]) -> bool {
    if bytes.len() < 20 || bytes.len() % 4 != 0 {
        return false;
    }
    let Some(magic) = rd32(bytes, 0) else {
        return false;
    };
    magic == SPIRV_MAGIC
}

pub fn renumber_spirv_bindings(words: &mut [u32]) {
    if words.len() < 5 {
        return;
    }
    #[derive(Clone, Copy)]
    struct Slot {
        set: u32,
        binding: u32,
        lit_idx: usize,
    }
    let mut slots = Vec::new();
    let mut sets = Vec::new();

    let mut o = 5usize;
    while o < words.len() {
        let inst = words[o];
        let len = (inst >> 16) as usize;
        let op = inst & 0xFFFF;
        if len == 0 || o.checked_add(len).is_none_or(|end| end > words.len()) {
            return;
        }
        if op == 54 {
            // OpFunction: no OpDecorate instructions follow.
            break;
        }
        if op == 71 && len >= 4 {
            // OpDecorate <target_id> <decoration> <literal>
            let target = words[o + 1];
            let dec = words[o + 2];
            let val = words[o + 3];
            if dec == 34 && sets.len() < MAX_DECORATIONS {
                sets.push((target, val));
            } else if dec == 33 && slots.len() < MAX_DECORATIONS {
                slots.push(Slot {
                    set: 0,
                    binding: val,
                    lit_idx: o + 3,
                });
            }
        }
        o += len;
    }

    for slot in &mut slots {
        let target_id = words[slot.lit_idx - 2];
        if let Some(&(_, set)) = sets.iter().find(|&&(id, _)| id == target_id) {
            slot.set = set;
        }
    }

    slots.sort_by(|a, b| {
        a.set
            .cmp(&b.set)
            .then_with(|| a.binding.cmp(&b.binding))
            .then_with(|| a.lit_idx.cmp(&b.lit_idx))
    });

    for (new_binding, slot) in slots.iter().enumerate() {
        words[slot.lit_idx] = new_binding as u32;
    }
}

pub(crate) fn collect_rcdata(data: &[u8]) -> Result<Vec<(u32, &[u8])>, PnPeStatus> {
    let dos = rd16(data, 0).ok_or(PnPeStatus::NotPe)?;
    if dos != DOS_MAGIC {
        return Err(PnPeStatus::NotPe);
    }
    let pe = rd32(data, DOS_LFANEW_OFFSET).ok_or(PnPeStatus::NotPe)? as usize;
    let sig = rd32(data, pe).ok_or(PnPeStatus::NotPe)?;
    if sig != PE_SIGNATURE {
        return Err(PnPeStatus::NotPe);
    }

    let coff = pe.checked_add(4).ok_or(PnPeStatus::NotPe)?;
    let nsec = rd16(data, coff.checked_add(2).ok_or(PnPeStatus::NotPe)?)
        .ok_or(PnPeStatus::NotPe)? as usize;
    let osz = rd16(data, coff.checked_add(16).ok_or(PnPeStatus::NotPe)?)
        .ok_or(PnPeStatus::NotPe)? as usize;
    let opt = coff.checked_add(COFF_HEADER_SIZE).ok_or(PnPeStatus::NotPe)?;
    let opt_magic = rd16(data, opt).ok_or(PnPeStatus::NotPe)?;
    let dd_off = match opt_magic {
        PE32_MAGIC => DATA_DIRECTORY_OFFSET_PE32,
        PE32_PLUS_MAGIC => DATA_DIRECTORY_OFFSET_PE32_PLUS,
        _ => return Err(PnPeStatus::NotPe),
    };
    let dd = opt.checked_add(dd_off).ok_or(PnPeStatus::NotPe)?;

    let ns = nsec.min(MAX_SECTIONS);
    let tab = opt.checked_add(osz).ok_or(PnPeStatus::NotPe)?;
    let mut sections = Vec::with_capacity(ns);
    for i in 0..ns {
        let o = tab
            .checked_add(i.checked_mul(SECTION_HEADER_SIZE).ok_or(PnPeStatus::NotPe)?)
            .ok_or(PnPeStatus::NotPe)?;
        let vsize = rd32(data, o.checked_add(8).ok_or(PnPeStatus::NotPe)?).ok_or(PnPeStatus::NotPe)?;
        let va = rd32(data, o.checked_add(12).ok_or(PnPeStatus::NotPe)?).ok_or(PnPeStatus::NotPe)?;
        let rsize = rd32(data, o.checked_add(16).ok_or(PnPeStatus::NotPe)?).ok_or(PnPeStatus::NotPe)?;
        let raw = rd32(data, o.checked_add(20).ok_or(PnPeStatus::NotPe)?).ok_or(PnPeStatus::NotPe)?;
        sections.push(PeSection {
            va,
            vsize,
            raw,
            rsize,
        });
    }

    let res_entry_off = dd
        .checked_add(RESOURCE_DATA_DIRECTORY_INDEX * DATA_DIRECTORY_ENTRY_SIZE)
        .ok_or(PnPeStatus::MissingShaders)?;
    let rrva = rd32(data, res_entry_off).ok_or(PnPeStatus::MissingShaders)?;
    if rrva == 0 {
        return Err(PnPeStatus::MissingShaders);
    }
    let base = rva_to_off(&sections, rrva).ok_or(PnPeStatus::NotPe)?;

    let type_entries =
        read_res_dir(data, base, MAX_DIR_ENTRIES).ok_or(PnPeStatus::MissingShaders)?;
    let mut resources = Vec::new();
    for (type_id, type_val) in type_entries {
        if (type_id & RESOURCE_SUBDIRECTORY_FLAG) != 0
            || type_id != RESOURCE_TYPE_RCDATA
            || (type_val & RESOURCE_SUBDIRECTORY_FLAG) == 0
        {
            continue;
        }
        let name_dir = base
            .checked_add((type_val & !RESOURCE_SUBDIRECTORY_FLAG) as usize)
            .ok_or(PnPeStatus::MissingShaders)?;
        let name_entries =
            read_res_dir(data, name_dir, MAX_DIR_ENTRIES).ok_or(PnPeStatus::MissingShaders)?;
        for (name_id, name_val) in name_entries {
            if (name_id & RESOURCE_SUBDIRECTORY_FLAG) != 0
                || (name_val & RESOURCE_SUBDIRECTORY_FLAG) == 0
            {
                continue;
            }
            let lang_dir = base
                .checked_add((name_val & !RESOURCE_SUBDIRECTORY_FLAG) as usize)
                .ok_or(PnPeStatus::MissingShaders)?;
            let lang_entries =
                read_res_dir(data, lang_dir, MAX_LANG_ENTRIES).ok_or(PnPeStatus::MissingShaders)?;
            for (_lang_id, lang_val) in lang_entries {
                if (lang_val & RESOURCE_SUBDIRECTORY_FLAG) != 0 {
                    continue;
                }
                let Some(leaf) = base.checked_add(lang_val as usize) else {
                    continue;
                };
                let (Some(rva), Some(sz)) = (
                    rd32(data, leaf),
                    leaf.checked_add(4).and_then(|o| rd32(data, o)),
                ) else {
                    continue;
                };
                if sz == 0 {
                    continue;
                }
                let Some(off) = rva_to_off(&sections, rva) else {
                    continue;
                };
                let Some(end) = off.checked_add(sz as usize) else {
                    continue;
                };
                let Some(slice) = data.get(off..end) else {
                    continue;
                };
                resources.push((name_id, slice));
                break;
            }
        }
        // a DLL has one directory for each type: more of them would only be read again and again
        break;
    }
    Ok(resources)
}

pub fn validate_pe_bytes(data: &[u8]) -> PnPeStatus {
    match inspect_dll(data) {
        Ok(found) => match found.lsfg31 {
            Lsfg31::None => PnPeStatus::MissingShaders,
            Lsfg31::OtherVersion => PnPeStatus::OtherLsfg31,
            Lsfg31::Spirv | Lsfg31::Dxbc => PnPeStatus::Ok,
        },
        Err(st) => st,
    }
}

/// Why the first program that could not be taken over was not, for [`pn_fg_pe_status_name`].
static REASON: OnceLock<CString> = OnceLock::new();

/// The chain's layouts are fixed: a program that binds anything else is refused here, not met by the driver.
fn translated31(id: u32, bytes: &[u8]) -> Result<Vec<u32>, String> {
    let program = dxbc::tokens(bytes).ok_or("damaged")?;
    // the chain needs `shaderFloat16` for the branch's own programs already
    let s = dxbc::translate(&program, true).map_err(|e| e.to_string())?;
    match lsfg31_misfit(id, &s) {
        None => Ok(s.words),
        Some(why) => Err(why),
    }
}

/// LSFG 3.1's performance programs as SPIR-V: taken over from Steam's branch `lsfg-vk`, translated from the default one.
/// Both bind in the order constants, samplers, textures, images.
pub fn extract_pe_shaders(data: &[u8]) -> Result<Vec<(u32, Vec<u32>)>, PnPeStatus> {
    let resources = collect_rcdata(data)?;
    let native = match lsfg31(&resources) {
        Lsfg31::None => return Err(PnPeStatus::MissingShaders),
        Lsfg31::OtherVersion => return Err(PnPeStatus::OtherLsfg31),
        found => found == Lsfg31::Spirv,
    };
    let mut modules = Vec::with_capacity(PN_LSFG_NMODULES);
    for id in required_shader_ids() {
        let offset = if native { PN_LSFG_NATIVE_FP16_OFFSET } else { 0 };
        let bytes = resource(&resources, id + offset).ok_or(PnPeStatus::MissingShaders)?;
        let words = if native {
            let mut words: Vec<u32> = bytes
                .chunks_exact(4)
                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            renumber_spirv_bindings(&mut words);
            words
        } else {
            translated31(id, bytes).map_err(|why| {
                let line = format!("program {id} of LSFG 3.1: {why}");
                // the first reason stays: the status says it
                let _ = REASON.set(CString::new(line).unwrap_or_default());
                PnPeStatus::TranslationFailed
            })?
        };
        modules.push((id, words));
    }
    Ok(modules)
}

/// Lossless.dll has 6 MiB: a file ten times that is another one, and is not read.
const MAX_DLL_BYTES: u64 = 64 << 20;

/// The bytes of the DLL at `path`.
pub fn read_dll_file(path: &Path) -> Result<Vec<u8>, PnPeStatus> {
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => PnPeStatus::NotInstalled,
        _ => PnPeStatus::Unreadable,
    };
    let file = std::fs::File::open(path).map_err(failed)?;
    let mut bytes = Vec::new();
    file.take(MAX_DLL_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_DLL_BYTES {
        return Err(PnPeStatus::Unreadable);
    }
    Ok(bytes)
}

fn read_dll_path(path: *const c_char) -> Result<Vec<u8>, PnPeStatus> {
    if path.is_null() {
        return Err(PnPeStatus::NotInstalled);
    }
    // SAFETY: Caller guarantees `path` is a valid NUL-terminated C string.
    let raw = unsafe { CStr::from_ptr(path) }.to_bytes();
    if raw.is_empty() {
        return Err(PnPeStatus::NotInstalled);
    }
    #[cfg(unix)]
    let p = {
        use std::os::unix::ffi::OsStrExt;
        Path::new(std::ffi::OsStr::from_bytes(raw))
    };
    #[cfg(not(unix))]
    let p = {
        let Ok(s) = core::str::from_utf8(raw) else {
            return Err(PnPeStatus::Unreadable);
        };
        Path::new(s)
    };
    read_dll_file(p)
}

/// The programs as C has them; [`pn_fg_free_shader_archive`] gives them back.
pub fn archive_shaders(modules: Vec<(u32, Vec<u32>)>) -> PnLsfgShaderArchive {
    let mut archive = PnLsfgShaderArchive::default();
    for (slot, (id, words)) in archive.modules.iter_mut().zip(modules) {
        let nwords = words.len() as u32;
        let words = Box::into_raw(words.into_boxed_slice()).cast();
        *slot = PnLsfgShaderModule { id, nwords, words };
        archive.count += 1;
    }
    archive
}

unsafe fn extract_into_archive(slice: &[u8], out_archive: *mut PnLsfgShaderArchive) -> PnPeStatus {
    let modules = match extract_pe_shaders(slice) {
        Ok(m) => m,
        Err(st) => return st,
    };
    // SAFETY: Caller guarantees `out_archive` is writable and aligned.
    unsafe { *out_archive = archive_shaders(modules) };
    PnPeStatus::Ok
}

/// Validates a `Lossless.dll` PE32/PE32+ image in memory.
///
/// # Safety
/// `data` must point to at least `len` readable bytes when `len > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_validate_pe_bytes(data: *const u8, len: usize) -> PnPeStatus {
    if data.is_null() || len == 0 {
        return PnPeStatus::Unreadable;
    }
    // SAFETY: Caller guarantees `data` is readable for `len` bytes.
    let slice = unsafe { core::slice::from_raw_parts(data, len) };
    validate_pe_bytes(slice)
}

/// Validates a `Lossless.dll` file at `path` via bounds-checked PE32/PE32+ parsing.
///
/// # Safety
/// `path` must be null or point to a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_validate_lossless_dll(path: *const c_char) -> PnPeStatus {
    match read_dll_path(path) {
        Ok(bytes) => validate_pe_bytes(&bytes),
        Err(st) => st,
    }
}

/// Extracts and binding-renumbers all 25 LSFG performance SPIR-V modules from `Lossless.dll` bytes.
///
/// # Safety
/// `data` must point to `len` readable bytes and `out_archive` must be valid, aligned, and non-null.
/// Call `pn_fg_free_shader_archive` to release heap-allocated SPIR-V buffers on `PnPeStatus::Ok`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_extract_pe_shaders(
    data: *const u8,
    len: usize,
    out_archive: *mut PnLsfgShaderArchive,
) -> PnPeStatus {
    if out_archive.is_null() {
        return PnPeStatus::TranslationFailed;
    }
    // SAFETY: Caller guarantees `out_archive` is writable and aligned.
    unsafe { *out_archive = PnLsfgShaderArchive::default() };
    if data.is_null() || len == 0 {
        return PnPeStatus::Unreadable;
    }
    // SAFETY: Caller guarantees `data` is readable for `len` bytes.
    let slice = unsafe { core::slice::from_raw_parts(data, len) };
    // SAFETY: `out_archive` checked non-null and initialized above.
    unsafe { extract_into_archive(slice, out_archive) }
}

/// Reads `Lossless.dll` from `path`, extracts all 25 performance SPIR-V modules, and renumbers bindings.
///
/// # Safety
/// `path` must be null or point to a valid NUL-terminated C string, and `out_archive` must be valid,
/// aligned, and non-null. Release buffers with `pn_fg_free_lossless_modules`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_load_lossless_dll(
    path: *const c_char,
    out_archive: *mut PnLsfgShaderArchive,
) -> PnPeStatus {
    if out_archive.is_null() {
        return PnPeStatus::TranslationFailed;
    }
    // SAFETY: Caller guarantees `out_archive` is writable and aligned.
    unsafe { *out_archive = PnLsfgShaderArchive::default() };
    let bytes = match read_dll_path(path) {
        Ok(b) => b,
        Err(st) => return st,
    };
    // SAFETY: `out_archive` checked non-null and initialized above.
    unsafe { extract_into_archive(&bytes, out_archive) }
}

/// Frees SPIR-V word buffers allocated by `pn_fg_extract_pe_shaders` or `pn_fg_load_lossless_dll`.
///
/// # Safety
/// `archive` must be null or point to an initialized `PnLsfgShaderArchive`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_free_lossless_modules(archive: *mut PnLsfgShaderArchive) {
    // SAFETY: Same preconditions as `pn_fg_free_shader_archive`.
    unsafe { pn_fg_free_shader_archive(archive) };
}

/// Frees SPIR-V word buffers allocated by `pn_fg_extract_pe_shaders`.
///
/// # Safety
/// `archive` must be null or point to an archive initialized by `pn_fg_extract_pe_shaders`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_free_shader_archive(archive: *mut PnLsfgShaderArchive) {
    if archive.is_null() {
        return;
    }
    // SAFETY: Caller guarantees exclusive mutable access to `archive`.
    let arch = unsafe { &mut *archive };
    let n = (arch.count as usize).min(PN_LSFG_NMODULES);
    for mod_entry in &mut arch.modules[..n] {
        if !mod_entry.words.is_null() && mod_entry.nwords > 0 {
            let slice_ptr =
                core::ptr::slice_from_raw_parts_mut(mod_entry.words, mod_entry.nwords as usize);
            // SAFETY: `words` was created via `Box::into_raw`/`mem::forget(boxed_slice)` with exact `nwords`.
            unsafe { drop(Box::from_raw(slice_ptr)) };
        }
        *mod_entry = PnLsfgShaderModule::default();
    }
    arch.count = 0;
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_fg_pe_status_name(status: PnPeStatus) -> *const c_char {
    let s: &'static [u8] = match status {
        PnPeStatus::Ok => b"ok\0",
        PnPeStatus::NotInstalled => b"no Lossless.dll\0",
        PnPeStatus::Unreadable => b"Lossless.dll cannot be read\0",
        PnPeStatus::NotPe => b"not a Windows DLL (PE image)\0",
        PnPeStatus::MissingShaders => {
            b"the DLL lacks the frame generation shaders (another Lossless Scaling version?)\0"
        }
        PnPeStatus::TranslationFailed => match REASON.get() {
            Some(why) => return why.as_ptr(),
            None => b"a shader could not be taken over\0",
        },
        PnPeStatus::OnlyLsfg31 => {
            b"the DLL holds LSFG 3.1 but not LSFG 4 (wrong Steam branch: select Lossless Scaling's default branch and update it)\0"
        }
        PnPeStatus::OtherLsfg4 => {
            b"the DLL holds a version of LSFG 4 this build does not know yet\0"
        }
        PnPeStatus::OtherLsfg31 => {
            b"the DLL holds a version of LSFG 3.1 this build does not know yet\0"
        }
    };
    s.as_ptr().cast()
}
