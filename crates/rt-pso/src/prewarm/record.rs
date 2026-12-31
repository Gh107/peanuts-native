// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A pipeline's key as bytes, and the record of the prewarm list that names it with its shaders.
//!
//! A list is a header (magic `NXVKPW2`, the key's size, the record count, [`layout`]) and the records: 48 bytes each, then
//! the key's bytes padded to 8. It names shaders by library key and holds state, not driver code, so one list serves every
//! driver. A host that does not know a kind skips its records and drops them at its next save. The offline tools read the
//! same format (packer/vk_prewarm.py, [`crate::pipeline_keys`]).

use crate::pipeline_keys::{PnPwCursor, header};
use std::mem::{offset_of, size_of};

/// The first part of `vka_gkey` (engine/gfx/vk_android/vka_gkey.h), written in place at a draw: what does not come from the
/// vertex input.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbKey {
    pub cfmt: [u32; 8],
    pub dfmt: u32,
    pub sfmt: u32,
    pub ncolor: u8,
    pub samples: u8,
    pub topo: u8,
    pub poly_mode: u8,
    pub depth_clamp: u8,
    pub a2c: u8,
    pub logic_en: u8,
    pub logic_op: u8,
    pub gl_depth: u8,
    pub fs_variant: u8,
    pub alpha_func: u8,
    pub gs_fx: u8,
    pub vin_u: u32,
    pub vin_s: u32,
    pub patch_cp: u8,
    pub pad_tess: [u8; 3],
    pub tex_u: [u64; 5],
    pub tex_s: [u64; 5],
    pub att: [PnVkbKeyBlend; 8],
}

/// One colour target's blend state and write mask in a [`PnVkbKey`], as `VkBlendFactor` and `VkBlendOp`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbKeyBlend {
    pub en: u8,
    pub src: u8,
    pub dst: u8,
    pub op: u8,
    pub srca: u8,
    pub dsta: u8,
    pub opa: u8,
    pub mask: u8,
}

/// The vertex input in a `vka_gkey`, behind its [`PnVkbKey`]: only without vertex input dynamic
/// state, and stored in the prewarm list as these bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PnVkbKeyVertex {
    pub vin_static: u32,
    /// By location.
    pub va: [PnVkbKeyAttribute; 32],
    /// By slot.
    pub vb: [PnVkbKeyBinding; 33],
}

impl Default for PnVkbKeyVertex {
    fn default() -> Self {
        PnVkbKeyVertex {
            vin_static: 0,
            va: Default::default(),
            vb: [Default::default(); 33],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PnVkbKeyAttribute {
    pub fmt: u32,
    pub offset: u32,
    pub binding: u8,
    pub used: u8,
    pub pad: [u8; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PnVkbKeyBinding {
    pub stride: u32,
    pub divisor: u32,
    pub used: u8,
    pub pad: [u8; 3],
}

/// `vka_gkey`: zero-filled, then compared bytewise.
/// cbindgen:ignore
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Key {
    pub state: PnVkbKey,
    pub vertex: PnVkbKeyVertex,
}

/// `sizeof(vka_gkey)`, and its part a key with vertex input dynamic state has.
pub const KEY: usize = size_of::<Key>();
pub const DYNAMIC_KEY: usize = offset_of!(Key, vertex.va);

const _: () = assert!(KEY == 992 && DYNAMIC_KEY == 212 && size_of::<PnVkbKey>() == 208);

impl Key {
    /// The key whose first bytes are `bytes`, the rest 0.
    pub fn of(bytes: &[u8]) -> Self {
        let mut all = [0u8; KEY];
        let n = bytes.len().min(KEY);
        all[..n].copy_from_slice(&bytes[..n]);
        // SAFETY: plain integers of the size, any bytes are a value.
        unsafe { std::mem::transmute(all) }
    }

    /// The same state for a driver without vertex input dynamic state, which has the input in the pipeline.
    pub fn with_input(state: PnVkbKey, vertex: PnVkbKeyVertex) -> Self {
        let vertex = PnVkbKeyVertex {
            vin_static: 1,
            ..vertex
        };
        Self { state, vertex }
    }

    pub fn bytes(&self) -> &[u8; KEY] {
        // SAFETY: plain integers without padding.
        unsafe { &*std::ptr::from_ref(self).cast() }
    }
}

/// What a record makes: a vertex pipeline (keys: vertex, fragment, geometry, tess control, tess evaluation), a compute
/// pipeline (its shader), a mesh pipeline (mesh, fragment, task or 0).
pub const PN_PREWARM_GRAPHICS: u8 = 0;
pub const PN_PREWARM_COMPUTE: u8 = 1;
pub const PN_PREWARM_MESH: u8 = 2;

/// The hash of the replay's keys, eight bytes a step (`vka_pw_fnv`).
pub fn hash(bytes: &[u8], mut h: u64) -> u64 {
    let words = bytes.chunks_exact(8);
    let rest = words.remainder();
    for w in words {
        let w = w.iter().rev().fold(0, |v, b| v << 8 | u64::from(*b));
        h = (h ^ w).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^= h >> 29;
    }
    for b in rest {
        h = (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
    }
    h ^ h >> 32
}

const SEED: u64 = 1_469_598_103_934_665_603;

/// The key's field offsets as one number, which a file carries: a size that stays the same hides a reordering.
pub fn layout() -> u32 {
    let of = [
        offset_of!(PnVkbKey, dfmt),
        offset_of!(PnVkbKey, ncolor),
        offset_of!(PnVkbKey, samples),
        offset_of!(PnVkbKey, topo),
        offset_of!(PnVkbKey, poly_mode),
        offset_of!(PnVkbKey, fs_variant),
        offset_of!(PnVkbKey, alpha_func),
        offset_of!(PnVkbKey, gs_fx),
        offset_of!(PnVkbKey, vin_u),
        offset_of!(PnVkbKey, tex_u),
        offset_of!(PnVkbKey, att),
        offset_of!(Key, vertex),
        offset_of!(Key, vertex.va),
        offset_of!(Key, vertex.vb),
        KEY,
        3, // the format's own version
    ];
    let bytes: Vec<u8> = of.iter().flat_map(|o| (*o as u32).to_le_bytes()).collect();
    hash(&bytes, SEED) as u32
}

/// A record without its key's bytes. `bad` is set in memory only: its shaders are gone, the next save drops it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub kind: u8,
    pub bad: u8,
    /// 0 (the instanced draws, removed 2026-12-22, named their uniform blocks here).
    pub instance: [u8; 2],
    pub len: u32,
    pub shaders: [u64; 5],
}

const _: () = assert!(size_of::<Record>() == 48 && offset_of!(Record, len) == 4);

impl Record {
    pub fn bytes(&self) -> &[u8; 48] {
        // SAFETY: plain integers without padding.
        unsafe { &*std::ptr::from_ref(self).cast() }
    }

    /// The record at the start of `d` with its key's bytes, and what follows it. `None`: at the end, or it is cut.
    pub fn read(d: &[u8]) -> Option<(Self, &[u8], &[u8])> {
        let (head, rest) = d.split_first_chunk::<48>()?;
        // SAFETY: plain integers of the size, any bytes are a value.
        let r: Self = unsafe { std::mem::transmute(*head) };
        let len = r.len as usize;
        let after = rest.get(len.checked_next_multiple_of(8)?..)?;
        Some((r, &rest[..len], after))
    }

    /// The identity of a record: its kind, shaders and key.
    pub fn hash(&self, key: &[u8]) -> u64 {
        let named = Self { bad: 0, ..*self };
        hash(key, hash(named.bytes(), SEED))
    }

    /// Whether a record of a file can be used: one of another build, or damaged, must not reach the pipelines (a colour
    /// count of 200 indexes past the eight formats).
    pub fn usable(&self, key: &[u8]) -> bool {
        let len = self.len as usize;
        if self.kind > PN_PREWARM_MESH
            || self.shaders[0] == 0
            || len > KEY
            || self.instance != [0; 2]
        {
            return false;
        }
        if self.kind == PN_PREWARM_COMPUTE {
            // the retyped images' masks: two, or five with float images
            return matches!(len, 0 | 16 | 40);
        }
        let [_, fragment, _, control, evaluation] = self.shaders;
        if self.kind == PN_PREWARM_MESH && (fragment == 0 || control != 0 || evaluation != 0) {
            return false;
        }
        len >= DYNAMIC_KEY && Key::of(key).possible()
    }
}

impl Key {
    /// Vulkan's enumerators in range, flags 0 or 1, control points with a patch list only.
    fn possible(&self) -> bool {
        const PATCH_LIST: u8 = 10;
        const POINT: u8 = 2;
        const LOGIC_SET: u8 = 15;
        const ONE_MINUS_SRC1_ALPHA: u8 = 18;
        const BLEND_MAX: u8 = 4;
        const FS_RETYPE: u8 = 4;
        let (k, v) = (&self.state, &self.vertex);
        let flags = [k.depth_clamp, k.a2c, k.logic_en, k.gl_depth, k.gs_fx];
        let blend = |b: &PnVkbKeyBlend| {
            let factors = [b.src, b.dst, b.srca, b.dsta];
            b.en <= 1
                && factors.iter().all(|f| *f <= ONE_MINUS_SRC1_ALPHA)
                && b.op.max(b.opa) <= BLEND_MAX
        };
        k.ncolor <= 8
            && k.fs_variant <= FS_RETYPE
            && matches!(k.samples, 1 | 2 | 4 | 8)
            && k.topo <= PATCH_LIST
            && k.poly_mode <= POINT
            && k.alpha_func <= 8
            && k.logic_op <= LOGIC_SET
            && flags.iter().all(|f| *f <= 1)
            && v.vin_static <= 1
            && k.patch_cp <= 32
            && (k.patch_cp != 0) == (k.topo == PATCH_LIST)
            && k.pad_tess == [0; 3]
            && k.att.iter().all(blend)
            && (v.vin_static == 0
                || v.va
                    .iter()
                    .all(|a| a.used == 0 || a.used == 1 && a.binding <= 32)
                    && v.vb.iter().all(|s| s.used <= 1))
    }
}

/// The records of a file, or why it is not read.
pub fn open(d: &[u8]) -> Result<PnPwCursor, &'static str> {
    if d.len() < 16 {
        return Err("too short");
    }
    let (cursor, stamp) = header(d).map_err(|_| "another format")?;
    if cursor.key_size as usize != KEY || stamp.is_some_and(|s| s != layout()) {
        return Err("another key layout (an older or newer host)");
    }
    Ok(cursor)
}

/// Each complete record of a file, whether it is usable or not.
pub fn records(d: &[u8], mut cursor: PnPwCursor) -> impl Iterator<Item = (Record, &[u8])> {
    std::iter::from_fn(move || {
        let (r, key, _) = Record::read(cursor.next_record(d).ok()??)?;
        Some((r, key))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain opaque triangle's key with vertex input dynamic state.
    fn triangle() -> Key {
        let mut k = Key::of(&[]);
        (k.state.cfmt[0], k.state.dfmt) = (37, 126);
        (k.state.ncolor, k.state.samples, k.state.topo) = (1, 1, 3);
        k.state.att[0].mask = 0xf;
        k
    }

    fn record(kind: u8, len: usize, shaders: [u64; 5]) -> Record {
        Record {
            kind,
            len: len as u32,
            shaders,
            ..Record::default()
        }
    }

    #[test]
    fn what_a_file_may_hold() {
        let k = triangle();
        let ok = |r: Record, k: &Key| r.usable(&k.bytes()[..(r.len as usize).min(KEY)]);
        let g = record(PN_PREWARM_GRAPHICS, DYNAMIC_KEY, [0x11, 0x22, 0, 0, 0]);
        let m = record(PN_PREWARM_MESH, DYNAMIC_KEY, [0x44, 0x55, 0x66, 0, 0]);
        assert!(ok(g, &k) && ok(m, &k));
        for (len, good) in [(0, true), (8, false), (16, true), (24, false), (40, true)] {
            assert_eq!(
                ok(record(PN_PREWARM_COMPUTE, len, [0x33, 0, 0, 0, 0]), &k),
                good,
                "{len}"
            );
        }
        assert!(ok(
            record(PN_PREWARM_MESH, DYNAMIC_KEY, [0x44, 0x55, 0, 0, 0]),
            &k
        ));
        for bad in [
            record(PN_PREWARM_MESH, DYNAMIC_KEY, [0x44, 0, 0x66, 0, 0]),
            record(PN_PREWARM_MESH, DYNAMIC_KEY, [0x44, 0x55, 0x66, 7, 0]),
            record(3, DYNAMIC_KEY, [0x11, 0x22, 0, 0, 0]),
            record(PN_PREWARM_GRAPHICS, 8, [0x11, 0x22, 0, 0, 0]),
            record(PN_PREWARM_GRAPHICS, DYNAMIC_KEY, [0, 0x22, 0, 0, 0]),
            Record {
                instance: [0, 1],
                ..g
            },
        ] {
            assert!(!ok(bad, &k), "{bad:?}");
        }
        let changes: [fn(&mut Key); 6] = [
            |k| k.state.ncolor = 200,
            |k| k.state.samples = 3,
            |k| k.state.att[2].op = 9,
            |k| k.state.topo = 10,
            |k| k.state.pad_tess[1] = 1,
            |k| k.vertex.vin_static = 2,
        ];
        for change in changes {
            let mut k = k;
            change(&mut k);
            assert!(!ok(g, &k));
        }
    }

    #[test]
    fn the_identity_is_the_kind_the_shaders_and_the_state() {
        let k = triangle();
        let key = &k.bytes()[..DYNAMIC_KEY];
        let g = record(PN_PREWARM_GRAPHICS, DYNAMIC_KEY, [0x11, 0x22, 0, 0, 0]);
        assert_eq!(g.hash(key), Record { bad: 1, ..g }.hash(key));
        assert_ne!(
            g.hash(key),
            Record {
                kind: PN_PREWARM_MESH,
                ..g
            }
            .hash(key)
        );
        let mut other = k;
        other.state.topo = 4;
        assert_ne!(g.hash(key), g.hash(&other.bytes()[..DYNAMIC_KEY]));
    }

    /// Every profile's seed list is of this host's layout, all its records usable and none twice: a change of the key that
    /// leaves one behind fails here (make it again with packer/vk_prewarm.py from runs of the new host), not at a first start.
    #[test]
    fn the_profiles_lists_are_of_this_layout() {
        let games = concat!(env!("CARGO_MANIFEST_DIR"), "/../../games");
        for game in std::fs::read_dir(games).unwrap().flatten() {
            let path = game.path().join("vk_prewarm.bin");
            let Ok(d) = std::fs::read(&path) else {
                continue;
            };
            let cursor = open(&d).unwrap_or_else(|why| panic!("{}: {why}", path.display()));
            let all: Vec<_> = records(&d, cursor).collect();
            assert_eq!(all.len(), cursor.remaining as usize, "{}", path.display());
            assert!(
                all.iter().all(|(r, k)| r.bad == 0 && r.usable(k)),
                "{}",
                path.display()
            );
            let once: std::collections::HashSet<u64> = all.iter().map(|(r, k)| r.hash(k)).collect();
            assert_eq!(once.len(), all.len(), "{}", path.display());
        }
    }
}
