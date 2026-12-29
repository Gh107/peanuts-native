// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A checked shader library's records as Rust reads them (engine/gfx/nvn/dmsh_abi_vk.h), and a module's words out of it.

use super::host::Decode;
use crate::shader_library::{View, pn_shlib_decode, pn_shlib_module};
use std::ffi::{CStr, c_char, c_void};

/// DMSH_VK_STAGE_*
pub const VS: u8 = 0;
pub const TCS: u8 = 1;
pub const TES: u8 = 2;
pub const GS: u8 = 3;
pub const FS: u8 = 4;
pub const CS: u8 = 5;
pub const TS: u8 = 6;
pub const MS: u8 = 7;
/// Their names in the log.
pub const STAGES: [&str; 8] = [
    "vertex",
    "tess control",
    "tess evaluation",
    "geometry",
    "fragment",
    "compute",
    "task",
    "mesh",
];
/// Bindings a stage has in set 0 (DMSH_VK_STAGE_BINDINGS).
pub const STAGE_BINDINGS: u32 = 64;
pub const SET_DRAW: u8 = 0;
pub const SET_POOL: u32 = 1;
pub const POOL_TEX_BINDING: u32 = 0;
pub const POOL_SAMP_BINDING: u32 = 1;

/// DMSH_VK_MOD_*, and VKA_MOD_CENTROID_INPUT, which no library holds.
pub const BASE: i32 = 0;
pub const UINT_MIXED: i32 = 2;
pub const DUAL: i32 = 3;
pub const SHUFFLE_LDS: i32 = 4;
pub const CENTROID_INPUT: i32 = 5;

/// DMSH_VK_F_*
pub const F_NV_PASSTHROUGH: u16 = 16;
pub const F_NV_VIEWPORT: u16 = 32;
pub const F_INTERLOCK: u16 = 64;
pub const F_SUBGROUP: u16 = 4;
pub const F_MESH_PRIM: u16 = 8192;

/// DMSH_VK_KIND_*
pub const CBUF: u8 = 1;
pub const DRVCB: u8 = 3;
pub const SBUF: u8 = 5;
pub const SBUF_UBO: u8 = 6;
pub const UBO_PTR: u8 = 7;
pub const IMG: u8 = 10;
pub const SAMP: u8 = 11;
pub const SAMP_TEX: u8 = 12;
pub const SAMP_ID: u8 = 13;
pub const TEX_UBO: u8 = 14;
pub const SAMP_UBO: u8 = 15;
pub const GMEM_LOG: u8 = 21;
pub const TEX_DYN: u8 = 23;
pub const SAMP_DYN: u8 = 24;
pub const IMG_UBO: u8 = 25;
pub const UNKNOWN: u8 = 255;

/// DMSH_VK_BF_*
pub const RW: u8 = 1;
pub const NOSLOT: u8 = 8;
pub const SAMP_RAW: u8 = 16;

/// VkDescriptorType
pub const COMBINED_IMAGE_SAMPLER: u8 = 1;
pub const STORAGE_IMAGE: u8 = 3;

/// `dmsh_vk_entry`.
/// cbindgen:ignore
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Entry {
    pub key: u64,
    pub vin_types: u64,
    pub stage: u8,
    pub mod_count: u8,
    pub flags: u16,
    pub module: u32,
    pub bind: u32,
    pub bind_count: u16,
    pub fout_types: u16,
    pub local: [u16; 3],
    pub fout_mask: u8,
    pub uint_mask: u8,
    pub shared: u32,
    pub c1_off: u32,
    pub c1_len: u32,
    pub vin_mask: u32,
    pub c1_off_hi: u32,
    pub reserved: u32,
}

/// `dmsh_vk_bind`.
/// cbindgen:ignore
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bind {
    pub kind: u8,
    pub desc: u8,
    pub binding: u16,
    pub set: u8,
    pub flags: u8,
    pub count: u16,
    pub reg: i16,
    pub off: u16,
    pub skind: u8,
    pub dim: u8,
    pub sreg: i16,
    pub soff: u16,
    pub step: u16,
    pub bytes: u32,
}

/// `dmsh_vk_module`: offset, size, stored size, variant, codec.
/// cbindgen:ignore
pub type Record = [u8; 16];

const _: () = {
    assert!(size_of::<Entry>() == 64 && size_of::<Bind>() == 24);
    assert!(
        std::mem::offset_of!(Entry, bind_count) == 28 && std::mem::offset_of!(Entry, shared) == 40
    );
    assert!(std::mem::offset_of!(Bind, skind) == 12 && std::mem::offset_of!(Bind, bytes) == 20);
};

/// An entry of a checked library: its tables lie where the entry says.
#[derive(Clone, Copy)]
pub struct Shader<'a> {
    pub lib: &'a View,
    /// The library's own entry, or the copy an [`Images`](super::images) plan made of it.
    pub entry: &'a Entry,
    /// What logs call it: the library key, or a derived shader's own.
    pub key: u64,
    /// The bindings its base module's texel atomics were moved out of ([`crate::tbuf_atomic`]).
    pub atomics: u64,
}

impl<'a> Shader<'a> {
    /// The binding records of `entry`, which must be the library's own.
    pub fn records(lib: &'a View, entry: &Entry) -> &'a [Bind] {
        // SAFETY: the check at open placed `bind..bind + bind_count` inside the table.
        unsafe {
            std::slice::from_raw_parts(
                lib.bindings.cast::<Bind>().add(entry.bind as usize),
                entry.bind_count.into(),
            )
        }
    }

    /// The module record of `variant`, if the library has one.
    pub fn module<'v>(lib: &'v View, entry: &Entry, variant: i32) -> Option<&'v Record> {
        // SAFETY: the check at open placed the entry's module range inside the table.
        let m = unsafe {
            pn_shlib_module(
                lib.modules.add(entry.module as usize * 16),
                entry.mod_count,
                variant,
            )
        };
        // SAFETY: null or a record of the table.
        unsafe { m.cast::<Record>().as_ref() }
    }

    pub fn has(&self, variant: i32) -> bool {
        Self::module(self.lib, self.entry, variant).is_some()
    }
}

/// The SPIR-V bytes of `entry`'s base module, `None` without a library.
///
/// # Safety
/// `lib` is null or the checked library `entry` is in.
pub unsafe fn base_size(lib: *const c_void, entry: &Entry) -> Option<u32> {
    // SAFETY: per contract.
    let lib = unsafe { lib.cast::<View>().as_ref() }?;
    let m = Shader::module(lib, entry, BASE)?;
    Some(u32::from_le_bytes([m[4], m[5], m[6], m[7]]))
}

/// The words of module record `m` of `lib`, or a kit's replacement of them.
pub fn decode(lib: &View, m: &Record, unpack: Decode) -> Result<Vec<u32>, String> {
    decode_for(lib, m, unpack, 0, false, 0)
}

/// Decodes a module record with device subgroup capability gating for `SED1` profile shader edits.
pub fn decode_for(
    lib: &View,
    m: &Record,
    unpack: Decode,
    subgroup_ops: u32,
    one_lane: bool,
    shader_key: u64,
) -> Result<Vec<u32>, String> {
    let size = u32::from_le_bytes([m[4], m[5], m[6], m[7]]) as usize; // a multiple of 4, at least 20
    let mut words = Vec::new();
    words
        .try_reserve_exact(size / 4)
        .map_err(|_| format!("{size} bytes for a module"))?;
    words.resize(size / 4, 0u32);
    let mut why = [0 as c_char; 96];
    // SAFETY: `words` has the declared size, the record and the blob belong together.
    if !unsafe {
        pn_shlib_decode(
            m.as_ptr(),
            lib.blob,
            words.as_mut_ptr(),
            unpack,
            why.as_mut_ptr(),
            why.len(),
        )
    } {
        // SAFETY: terminated by pn_shlib_decode.
        return Err(unsafe { CStr::from_ptr(why.as_ptr()) }
            .to_string_lossy()
            .into_owned());
    }
    // SAFETY: plain words as their bytes.
    let bytes = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), size) };
    if let Some(new) = rt_gpu_hal::compat::spirv_replacement(bytes) {
        words = new
            .chunks_exact(4)
            .map(|b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
    } else if let Some(new) =
        crate::shader_edits::apply_bytes_for(bytes, subgroup_ops, one_lane, shader_key)
    {
        words = new;
    }
    Ok(words)
}
