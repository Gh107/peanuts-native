// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The prewarm list: the pipelines a run made, by their keys, which the next start makes ahead.
//!
//! It lies beside the pipeline cache (`vk_pipelines.keys`). Every record is kept in memory for the run, those of the file
//! first, then the ones the profile's seed list adds, then the new ones; the file gets the newest `DM_VK_PREWARM_KEEP`.

use super::hashes::Hashes;
use super::record::*;
use crate::cache_files::{retain_newest, write_whole};
use std::mem::{offset_of, size_of};

const MAGIC: &[u8; 8] = b"NXVKPW2\0";

#[derive(Default)]
pub struct List {
    bytes: Vec<u8>,
    pub count: u32,
    known: Hashes,
    /// Not in the file yet.
    pub dirty: bool,
}

/// What a file added to the list.
pub struct Taken {
    pub new: u32,
    pub unusable: u32,
}

impl List {
    /// Adds a record unless it is there.
    pub fn add(&mut self, r: Record, key: &[u8]) -> bool {
        if !self.known.add(r.hash(key)) {
            return false;
        }
        self.bytes.extend_from_slice(Record { bad: 0, ..r }.bytes());
        self.bytes.extend_from_slice(key);
        self.bytes.resize(self.bytes.len().next_multiple_of(8), 0);
        self.count += 1;
        true
    }

    pub fn take(&mut self, file: &[u8]) -> Result<Taken, &'static str> {
        let mut t = Taken {
            new: 0,
            unusable: 0,
        };
        for (r, key) in records(file, open(file)?) {
            if r.usable(key) {
                t.new += u32::from(self.add(r, key));
            } else {
                t.unusable += 1;
            }
        }
        Ok(t)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The record at `at` names a shader that is gone: the next save drops it.
    pub fn drop_at(&mut self, at: usize) {
        if let Some(bad) = self.bytes.get_mut(at + offset_of!(Record, bad)) {
            *bad = 1;
            self.dirty = true;
        }
    }

    /// The file's bytes with the newest `keep` records (0: all), and how many they are.
    pub fn file(&self, keep: u32) -> Option<(Vec<u8>, u32)> {
        let mut out = Vec::new();
        out.try_reserve_exact(24 + self.bytes.len()).ok()?;
        out.extend_from_slice(&[0; 24]);
        let (len, n) = retain_newest(
            &self.bytes,
            &mut out.spare_capacity_mut()[..self.bytes.len()],
            keep,
        )?;
        // SAFETY: `len` bytes after the header were written.
        unsafe { out.set_len(24 + len) };
        out[..8].copy_from_slice(MAGIC);
        for (at, v) in [(8, KEY as u32), (12, n), (16, layout())] {
            out[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        Some((out, n))
    }
}

/// Every record of a list in memory with where it starts.
pub fn all(bytes: &[u8]) -> impl Iterator<Item = (usize, Record, &[u8])> {
    let mut rest = bytes;
    std::iter::from_fn(move || {
        let at = bytes.len() - rest.len();
        let (r, key, after) = Record::read(rest)?;
        rest = after;
        Some((at, r, key))
    })
}

/// The list as it was read at the start: the prewarm threads read it without a lock.
pub struct Loaded {
    pub bytes: Vec<u8>,
    pub count: u32,
}

/// Mesh pipelines first (one thread makes them), then compute, then graphics, each kind in the order it was first used: at
/// most `most` places, and how many of them are mesh pipelines.
pub fn in_order(loaded: &Loaded, most: usize) -> (Vec<usize>, u32) {
    let mut places = Vec::new();
    let mut mesh = 0;
    for kind in [PN_PREWARM_MESH, PN_PREWARM_COMPUTE, PN_PREWARM_GRAPHICS] {
        let of =
            |r: &Record| r.kind == kind || kind == PN_PREWARM_GRAPHICS && r.kind > PN_PREWARM_MESH;
        let left = most - places.len();
        places.extend(
            all(&loaded.bytes)
                .filter(|(_, r, _)| of(r))
                .take(left)
                .map(|a| a.0),
        );
        if kind == PN_PREWARM_MESH {
            mesh = places.len() as u32;
        }
    }
    (places, mesh)
}

/// Why a pipeline had to be made while the game ran though there is a list: the nearest of its records with the same
/// shaders, by the parts of the key in which it differs. No such record: an area or effect no earlier run reached.
pub fn nearest(loaded: &Loaded, kind: u8, shaders: &[u64; 5], key: &[u8]) -> Option<(u32, String)> {
    macro_rules! parts {
        ($($name:literal $from:ident $to:ident,)*) => {
            [$(($name, offset_of!(PnVkbKey, $from), offset_of!(PnVkbKey, $to)),)*
                ("blend", offset_of!(PnVkbKey, att), offset_of!(Key, vertex)),
                ("static vertex input", offset_of!(Key, vertex), size_of::<Key>())]
        };
    }
    static PARTS: [(&str, usize, usize); 18] = parts! {
        "colour formats" cfmt dfmt,
        "depth format" dfmt sfmt,
        "stencil format" sfmt ncolor,
        "colour count" ncolor samples,
        "samples" samples topo,
        "topology" topo poly_mode,
        "polygon mode" poly_mode depth_clamp,
        "depth clamp" depth_clamp a2c,
        "alpha to coverage" a2c logic_en,
        "logic op" logic_en gl_depth,
        "GL depth" gl_depth fs_variant,
        "fragment variant" fs_variant alpha_func,
        "alpha func" alpha_func gs_fx,
        "geometry claim" gs_fx vin_u,
        "vertex input retype" vin_u tex_u,
        "texture retype" tex_u att,
    };
    let (mut same, mut best) = (0, None::<Vec<&str>>);
    for (_, r, theirs) in all(&loaded.bytes) {
        if r.kind != kind || r.shaders != *shaders {
            continue;
        }
        same += 1;
        let theirs = Key::of(theirs);
        let differs = |(_, from, to): &&(&str, usize, usize)| {
            let to = key.len().min(*to);
            *from < to && theirs.bytes()[*from..to] != key[*from..to]
        };
        let parts: Vec<&str> = PARTS.iter().filter(differs).map(|p| p.0).collect();
        if best.as_ref().is_none_or(|b| parts.len() < b.len()) {
            best = Some(parts);
        }
    }
    let mut parts = best?.join(", ");
    parts.truncate(255); // what the line has room for
    Some((same, parts))
}

/// Writes `file` to `path`, unless it cannot be made.
pub fn save(path: &str, file: Option<(Vec<u8>, u32)>) -> Option<u32> {
    let (file, n) = file?;
    write_whole(path, &file).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compute(shader: u64) -> Record {
        Record {
            kind: PN_PREWARM_COMPUTE,
            shaders: [shader, 0, 0, 0, 0],
            ..Record::default()
        }
    }

    #[test]
    fn a_list_comes_back_from_its_file() {
        let mut l = List::default();
        assert!(l.add(compute(3), &[]) && !l.add(compute(3), &[]) && l.add(compute(4), &[]));
        let masks = Record {
            len: 16,
            ..compute(3)
        };
        assert!(l.add(masks, &[7; 16]));
        l.drop_at(48); // the second one's shader is gone
        let (file, n) = l.file(0).unwrap();
        assert_eq!((n, file.len()), (2, 24 + 48 + 64));
        let mut back = List::default();
        let t = back.take(&file).unwrap();
        assert_eq!((t.new, t.unusable, back.count), (2, 0, 2));
        assert_eq!(l.file(1).unwrap().0[24..], file[24 + 48..]); // the newest stay
        // a cut last record is not read; another key layout or format is not used
        assert_eq!(
            List::default().take(&file[..file.len() - 9]).unwrap().new,
            1
        );
        let mut other = file.clone();
        other[16] ^= 1;
        assert!(List::default().take(&other).is_err());
        assert!(List::default().take(b"NOTALIST, whatever it is").is_err());
        assert!(List::default().take(&file[..4]).is_err());
    }
}
