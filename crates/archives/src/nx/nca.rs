// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// An NCA of a container: its header (AES-128-XTS), its key (a ticket's title key, or the key area), its four sections, and a section's bytes read
// at any offset, decrypted as they are read (AES-128-CTR from the section's counter template and the byte's position in the NCA), as nx_nca.c
// nx_nca_open_store and ctr_read_at; with the layers above that: a sparse section's table (zeros where the update holds the bytes), a patch (BKTR)
// section over its base game's RomFS, and a compressed section's LZ4 blocks (nx_nca.c sparse_load, nx_nca_set_base, comp_load and their reads).

use super::container::{Container, Entry};
use super::crypto::Aes128Key;
use super::crypto::{ctr_apply, ctr_for, ecb_decrypt, xts_decrypt};
use super::keys::{KAEK_NAMES, Keys};
use super::read_at::{ReadAt, u32le, u64le};
use super::{NxError, Result};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

pub const FS_ROMFS: u8 = 0;
pub const FS_PFS0: u8 = 1;
/// A section's encryption (fs header 0x04): none, XTS, CTR, a patch of another title's RomFS (BKTR)
pub const CRYPT_NONE: u8 = 1;
pub const CRYPT_XTS: u8 = 2;
pub const CRYPT_CTR: u8 = 3;
pub const CRYPT_BKTR: u8 = 4;

#[derive(Clone, Debug)]
pub struct Section {
    pub fs_type: u8,
    pub hash_type: u8,
    pub crypt_type: u8,
    /// in the NCA
    pub off: u64,
    pub size: u64,
    /// the counter template (bytes 0..8; 8..16 come from the position)
    pub ctr: [u8; 16],
    /// the PFS0 header's or the RomFS header's offset in the section
    pub data_off: u64,
    /// the sparse table, when the fs header has a SparseInfo (0x148)
    pub sparse: Option<Sparse>,
    /// the fs header has a CompressionInfo (0x178); its table, once prepared
    pub compressed: bool,
    comp: Option<Arc<Comp>>,
    bktr: Option<Bktr>,
}

/// A range of virtual offsets [virt, end) read from phys of a storage (patch: 0 the base or the body, 1 the patch or zeros)
#[derive(Clone, Debug)]
pub struct Reloc {
    pub virt: u64,
    pub phys: u64,
    pub end: u64,
    pub patch: u32,
}

#[derive(Clone, Debug)]
pub struct Sparse {
    pub r: Vec<Reloc>,
    pub phys_base: u64,
}

#[derive(Clone, Debug)]
struct Subsec {
    off: u64,
    end: u64,
    ctr_val: u32,
}

#[derive(Clone, Debug)]
struct Bktr {
    r: Vec<Reloc>,
    s: Vec<Subsec>,
}

#[derive(Clone, Debug)]
struct CompEntry {
    virt: u64,
    end: u64,
    phys: u64,
    psize: u32,
    /// 0 stored, 1 zeros, 3 LZ4
    kind: u8,
}

#[derive(Debug)]
struct Comp {
    e: Vec<CompEntry>,
    total: u64,
}

/// The entry of `v`: the last whose start is at or before it
fn find_by_start<T>(v: &[T], at: u64, start: impl Fn(&T) -> u64) -> Option<&T> {
    let i = v.partition_point(|x| start(x) <= at);
    if i == 0 { None } else { Some(&v[i - 1]) }
}

/// Decoded LZ4 blocks of this NCA, the least recently used dropped first beyond 16 MiB (nx_nca.c NX_SHCACHE_BYTES)
#[derive(Default)]
struct BlockCache {
    items: Vec<(usize, usize, Arc<Vec<u8>>, u64)>,
    held: usize,
    clock: u64,
}

const BLOCK_CACHE_BYTES: usize = 16 << 20;

impl BlockCache {
    fn get(&mut self, sec: usize, idx: usize) -> Option<Arc<Vec<u8>>> {
        self.clock += 1;
        let c = self.clock;
        self.items
            .iter_mut()
            .find(|x| x.0 == sec && x.1 == idx)
            .map(|x| {
                x.3 = c;
                x.2.clone()
            })
    }
    fn put(&mut self, sec: usize, idx: usize, b: Arc<Vec<u8>>) {
        if Vec::len(&b) > BLOCK_CACHE_BYTES / 4
            || self.items.iter().any(|x| x.0 == sec && x.1 == idx)
        {
            return;
        }
        while self.held + Vec::len(&b) > BLOCK_CACHE_BYTES && !self.items.is_empty() {
            let old = (0..self.items.len())
                .min_by_key(|&i| self.items[i].3)
                .unwrap();
            self.held -= Vec::len(&self.items.swap_remove(old).2);
        }
        self.clock += 1;
        self.held += Vec::len(&b);
        self.items.push((sec, idx, b, self.clock));
    }
}

pub struct Nca {
    pub id: String,
    file: Arc<dyn ReadAt>,
    base_off: u64,
    pub size: u64,
    pub hdr: Box<[u8; 0xC00]>,
    pub content_type: u8,
    pub title_id: u64,
    pub key_gen: usize,
    pub has_rights: bool,
    key: Option<Aes128Key>,
    /// why there is no key, when there is none
    pub key_why: String,
    pub sections: [Option<Section>; 4],
    /// a patch section's base: (its section, the base game's NCA, the base's RomFS section)
    base: Option<(usize, Box<Nca>, usize)>,
    cache: Mutex<BlockCache>,
}

fn xts_keys(hk: &[u8; 32]) -> (Aes128Key, Aes128Key) {
    (
        Aes128Key::new(hk[..16].try_into().unwrap()),
        Aes128Key::new(hk[16..].try_into().unwrap()),
    )
}

/// An NCA is named by the first half of its SHA-256 as hex: the `size` bytes at `off` hash to the name's 32 hex digits
fn named_by_sha(f: &dyn ReadAt, off: u64, size: u64, name: &str) -> bool {
    let Some(id) = name.get(..32).filter(|h| h.is_ascii()).and_then(|h| {
        (0..16)
            .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).ok())
            .collect::<Option<Vec<u8>>>()
    }) else {
        return false;
    };
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut o = 0;
    while o < size {
        let k = (size - o).min(buf.len() as u64) as usize;
        if f.read_at(off + o, &mut buf[..k]).is_err() {
            return false;
        }
        h.update(&buf[..k]);
        o += k as u64;
    }
    h.finalize()[..16] == id[..]
}

impl Nca {
    /// The NCA of container entry `e`
    pub fn open(c: &Container, e: &Entry, keys: &Keys) -> Result<Self> {
        let id: String = e.name.chars().take(64).collect();
        let Some(hk) = keys.header_key else {
            return Err(NxError("keys not loaded (nximport_keys)".into()));
        };
        let file_size = c.file.len();
        let avail = file_size.saturating_sub(e.off);
        let past = e.size > avail;
        let cut_off = || {
            NxError(format!(
                "{}: {} lies outside its file ({} + {} > {} bytes): the file is cut off",
                c.leaf(),
                id,
                e.off,
                e.size,
                file_size
            ))
        };
        if e.size < 0xC00 {
            return Err(NxError(format!("{id}: too small for an NCA")));
        }
        if past && avail < 0xC00 {
            return Err(cut_off());
        }
        let mut hdr = Box::new([0u8; 0xC00]);
        c.file.read_at(e.off, &mut hdr[..])?;
        let (k1, k2) = xts_keys(&hk);
        xts_decrypt(&k1, &k2, 0, 0x200, &mut hdr[..0x400]);
        match &hdr[0x200..0x204] {
            b"NCA3" => xts_decrypt(&k1, &k2, 2, 0x200, &mut hdr[0x400..]),
            b"NCA2" => {
                for i in 0..4 {
                    xts_decrypt(
                        &k1,
                        &k2,
                        0,
                        0x200,
                        &mut hdr[0x400 + 0x200 * i..0x600 + 0x200 * i],
                    );
                }
            }
            _ if past => return Err(cut_off()),
            _ => return Err(NxError(format!("{id}: not an NCA (wrong header key?)"))),
        }
        let mut size = e.size;
        if past {
            // an entry larger than the NCA in it (NARUTO X BORUTO's DLC Pack 5): the NCA's own size when it fits and its bytes hash to its name
            let hs = u64le(&hdr[..], 0x208);
            if hs < 0xC00 || hs > avail || !named_by_sha(&*c.file, e.off, hs, &e.name) {
                return Err(cut_off());
            }
            size = hs;
        }
        let content_type = hdr[0x205];
        let title_id = u64le(&hdr[..], 0x210);
        let kg = (hdr[0x206].max(hdr[0x220]) as usize).saturating_sub(1);
        let kaek = hdr[0x207] as usize;
        let rights: [u8; 16] = hdr[0x230..0x240].try_into().unwrap();
        let has_rights = rights != [0u8; 16];
        let (mut key, mut key_why) = (None, String::new());
        if kg >= 32 || kaek > 2 {
            key_why = format!("key generation {kg} / key area index {kaek} out of range");
        } else if has_rights {
            let tk = c
                .tickets
                .iter()
                .chain(keys.title_keys.iter())
                .find(|t| t.rights == rights);
            match (tk, keys.titlekek[kg]) {
                (None, _) => {
                    key_why = if c.personal > 0 {
                        "no ticket it can be read with: the file's is personalized (its title key is wrapped for one console)"
                    } else {
                        "no ticket for its rights id (not in the file, nor in title.keys)"
                    }
                    .into()
                }
                (_, None) => key_why = format!("prod.keys has no titlekek_{kg:02x}"),
                (Some(t), Some(kek)) => {
                    let mut k = t.key;
                    Aes128Key::new(&kek).decrypt_block_in_place(&mut k);
                    key = Some(Aes128Key::new(&k));
                }
            }
        } else if let Some(ka) = keys.kaek[kaek][kg] {
            let mut area: [u8; 0x40] = hdr[0x300..0x340].try_into().unwrap();
            ecb_decrypt(&Aes128Key::new(&ka), &mut area);
            key = Some(Aes128Key::new(area[0x20..0x30].try_into().unwrap())); // key 2: the CTR key
        } else {
            key_why = format!(
                "prod.keys has no key_area_key_{}_{kg:02x}",
                KAEK_NAMES[kaek]
            );
        }
        let mut sections: [Option<Section>; 4] = Default::default();
        for (i, slot) in sections.iter_mut().enumerate() {
            let te = &hdr[0x240 + 0x10 * i..];
            let fh = &hdr[0x400 + 0x200 * i..0x600 + 0x200 * i];
            let (ms, me) = (u32le(te, 0) as u64, u32le(te, 4) as u64);
            if me == 0 {
                continue;
            }
            let sparse = fh[0x148..0x178].iter().any(|&b| b != 0); // its table is loaded below
            if me < ms || (!sparse && me * 0x200 > size) {
                return Err(NxError(format!(
                    "{id}: section {i} ({:#x}..{:#x}) lies outside the NCA ({size:#x} bytes)",
                    ms * 0x200,
                    me * 0x200
                )));
            }
            let compressed = fh[0x178..0x1A0].iter().any(|&b| b != 0);
            if compressed && (&fh[0x188..0x18C] != b"BKTR" || u32le(fh, 0x18C) != 1) {
                return Err(NxError(format!(
                    "{id}: section {i}: bad compression table header"
                )));
            }
            let mut ctr = [0u8; 16];
            for j in 0..8 {
                ctr[j] = fh[0x140 + 7 - j];
            }
            let fs_type = fh[2];
            let data_off = match fs_type {
                FS_PFS0 => u64le(fh, 0x40),
                FS_ROMFS => u64le(fh, 0x8 + 0x10 + 0x18 * 5), // IVFC level 6 (the data) logical offset: the superblock at 8, its levels of 0x18 from 0x10
                _ => 0,
            };
            *slot = Some(Section {
                fs_type,
                hash_type: fh[3],
                crypt_type: fh[4],
                off: ms * 0x200,
                size: (me - ms) * 0x200,
                ctr,
                data_off,
                sparse: sparse.then(|| Sparse {
                    r: vec![],
                    phys_base: 0,
                }),
                compressed,
                comp: None,
                bktr: None,
            });
        }
        let mut n = Self {
            id,
            file: c.file.clone(),
            base_off: e.off,
            size,
            hdr,
            content_type,
            title_id,
            key_gen: kg,
            has_rights,
            key,
            key_why,
            sections,
            base: None,
            cache: Mutex::new(BlockCache::default()),
        };
        for i in 0..4 {
            if n.sections[i].as_ref().is_some_and(|s| s.sparse.is_some()) {
                let sp = n.sparse_load(i)?;
                n.sections[i].as_mut().unwrap().sparse = Some(sp);
            }
        }
        Ok(n)
    }

    fn fh(&self, sec: usize) -> &[u8] {
        &self.hdr[0x400 + 0x200 * sec..0x600 + 0x200 * sec]
    }

    fn key(&self) -> Result<&Aes128Key> {
        self.key
            .as_ref()
            .ok_or_else(|| NxError(format!("{}: {}", self.id, self.key_why)))
    }

    fn sec(&self, sec: usize) -> Result<&Section> {
        self.sections
            .get(sec)
            .and_then(Option::as_ref)
            .ok_or_else(|| NxError(format!("{}: no section {sec}", self.id)))
    }

    /// The bucket tree of a BKTR table (a 0x4000 header node: set count @4, end @8; then sets of 0x4000: count @4, end @8, entries @0x10 of `es`
    /// bytes): its entries' (first u64, second u64, u32 at +16) with each one's end, sorted by start
    fn relocs(&self, tb: &[u8], max_per_set: u32, what: &str) -> Result<(Vec<Reloc>, u64)> {
        let nb = u32le(tb, 4);
        let total = u64le(tb, 8);
        if nb == 0 || 0x4000 * (nb as u64 + 1) > tb.len() as u64 {
            return Err(NxError(format!("{}: bad {what}", self.id)));
        }
        let mut r = Vec::new();
        for i in 0..nb as usize {
            let bk = &tb[0x4000 * (i + 1)..0x4000 * (i + 2)];
            let (ne, vend) = (u32le(bk, 4), u64le(bk, 8));
            if ne > max_per_set {
                return Err(NxError(format!("{}: bad {what} entry set {i}", self.id)));
            }
            for j in 0..ne as usize {
                let e = &bk[0x10 + 0x14 * j..];
                let end = if j + 1 < ne as usize {
                    u64le(bk, 0x10 + 0x14 * (j + 1))
                } else {
                    vend
                };
                r.push(Reloc {
                    virt: u64le(e, 0),
                    phys: u64le(e, 8),
                    patch: u32le(e, 16),
                    end,
                });
            }
        }
        r.sort_by_key(|x| x.virt);
        for i in 0..r.len().saturating_sub(1) {
            if r[i].end > r[i + 1].virt {
                r[i].end = r[i + 1].virt;
            }
        }
        if let Some(l) = r.last_mut() {
            l.end = total;
        }
        Ok((r, total))
    }

    /// A sparse section's table (SparseInfo @0x148: table offset and size from physical_offset, BucketTree header @0x158, physical_offset @0x168,
    /// generation @0x170), AES-CTR with the section's counter whose generation half is the sparse generation << 16, at its own body position
    fn sparse_load(&self, sec: usize) -> Result<Sparse> {
        let fh = self.fh(sec);
        let (toff, tsize, pbase, cnt) = (
            u64le(fh, 0x148),
            u64le(fh, 0x150),
            u64le(fh, 0x168),
            u32le(fh, 0x160),
        );
        let generation = u16::from_le_bytes([fh[0x170], fh[0x171]]) as u32;
        if &fh[0x158..0x15C] != b"BKTR" || u32le(fh, 0x15C) != 1 {
            return Err(NxError(format!(
                "{}: section {sec}: bad sparse table header",
                self.id
            )));
        }
        let s = self.sec(sec)?;
        if cnt == 0 {
            return Ok(Sparse {
                r: vec![],
                phys_base: pbase,
            });
        }
        if self.key.is_none() && s.crypt_type != CRYPT_NONE {
            return Err(NxError(format!("{}: {}", self.id, self.key_why)));
        }
        let at = pbase
            .checked_add(toff)
            .filter(|a| a.checked_add(tsize).is_some_and(|e| e <= self.size));
        let Some(at) = at.filter(|_| (0x8000..=256 << 20).contains(&tsize)) else {
            return Err(NxError(format!(
                "{}: section {sec}: sparse table out of bounds",
                self.id
            )));
        };
        let mut tb = vec![0u8; tsize as usize];
        if s.crypt_type == CRYPT_NONE {
            self.file.read_at(self.base_off + at, &mut tb)?;
        } else {
            let mut tmpl = s.ctr;
            tmpl[4..8].copy_from_slice(&(generation << 16).to_be_bytes());
            self.ctr_read(self.key()?, &tmpl, at, at, &mut tb)?;
        }
        let (r, _) = self.relocs(&tb, 0x3FF0 / 0x14, "sparse table (wrong key or counter?)")?;
        if r.len() != cnt as usize {
            return Err(NxError(format!(
                "{}: section {sec}: the sparse table has {} entries, its header {cnt}",
                self.id,
                r.len()
            )));
        }
        if let Some((i, x)) = r.iter().enumerate().find(|(_, x)| x.patch > 1) {
            return Err(NxError(format!(
                "{}: section {sec}: sparse entry {i} has storage index {}",
                self.id, x.patch
            )));
        }
        Ok(Sparse {
            r,
            phys_base: pbase,
        })
    }

    /// Makes `base`'s section `base_sec` the base game's RomFS that patch section `sec` (BKTR) relocates into: its relocation and subsection tables
    pub fn set_base(&mut self, sec: usize, base: Nca, base_sec: usize) -> Result<()> {
        let s = self.sec(sec)?.clone();
        if s.crypt_type != CRYPT_BKTR {
            return Err(NxError(format!(
                "{}: section {sec} is not a patch (BKTR) section",
                self.id
            )));
        }
        let fh = self.fh(sec);
        let (roff, rsize, soff, ssize) = (
            u64le(fh, 0x100),
            u64le(fh, 0x108),
            u64le(fh, 0x120),
            u64le(fh, 0x128),
        );
        let ctr_low = u32le(fh, 0x140);
        if &fh[0x110..0x114] != b"BKTR" || &fh[0x130..0x134] != b"BKTR" {
            return Err(NxError(format!(
                "{}: section {sec} has no BKTR headers",
                self.id
            )));
        }
        let lim = 0x4000..=(256u64 << 20);
        if !lim.contains(&rsize)
            || !lim.contains(&ssize)
            || roff.checked_add(rsize) != Some(soff)
            || soff.checked_add(ssize).is_none_or(|e| e > s.size)
        {
            return Err(NxError(format!("{}: BKTR tables out of bounds", self.id)));
        }
        let (mut rb, mut sb) = (vec![0u8; rsize as usize], vec![0u8; ssize as usize]);
        self.plain_read(sec, roff, &mut rb)?;
        self.plain_read(sec, soff, &mut sb)?;
        let (r, _) = self.relocs(&rb, 0x3FF0 / 0x14, "relocation block")?;
        // the subsection block: the same shape, entries of 0x10 (offset @0, ctr_val @0xC); after the patch data, the tables use the section's own counter
        let nb = u32le(&sb, 4);
        if nb == 0 || 0x4000 * (nb as u64 + 1) > ssize {
            return Err(NxError(format!("{}: bad subsection block", self.id)));
        }
        let data_end = u64le(&sb, 8);
        if data_end != roff && data_end != soff {
            return Err(NxError(format!(
                "{}: the subsection block's size does not match the tables",
                self.id
            )));
        }
        let mut subs = Vec::new();
        for i in 0..nb as usize {
            let bk = &sb[0x4000 * (i + 1)..0x4000 * (i + 2)];
            let ne = u32le(bk, 4) as usize;
            if ne > 0x3FF {
                return Err(NxError(format!("{}: bad subsection bucket", self.id)));
            }
            for j in 0..ne {
                subs.push(Subsec {
                    off: u64le(bk, 0x10 + 0x10 * j),
                    ctr_val: u32le(bk, 0x10 + 0x10 * j + 0xC),
                    end: 0,
                });
            }
        }
        subs.push(Subsec {
            off: data_end,
            ctr_val: ctr_low,
            end: s.size,
        });
        subs.sort_by_key(|x| x.off);
        for i in 0..subs.len() - 1 {
            subs[i].end = subs[i + 1].off;
        }
        self.sections[sec].as_mut().unwrap().bktr = Some(Bktr { r, s: subs });
        self.base = Some((sec, Box::new(base), base_sec));
        Ok(())
    }

    /// Loads a compressed section's table (CompressionInfo @0x178: table offset and size from the data level, BucketTree header @0x188); a section
    /// that is not compressed needs nothing. A patch section's table lies in the patched bytes: after set_base
    pub fn prepare(&mut self, sec: usize) -> Result<()> {
        let s = self.sec(sec)?;
        if !s.compressed || s.comp.is_some() {
            return Ok(());
        }
        let ci = &self.fh(sec)[0x178..0x1A0];
        let (toff, tsize, cnt) = (u64le(ci, 0), u64le(ci, 8), u32le(ci, 0x18));
        let per = (0x4000 - 0x10) / 0x18u32;
        let sets = cnt.div_ceil(per);
        if cnt == 0 || sets > (0x4000 - 0x10) / 8 {
            return Err(NxError(format!(
                "{}: section {sec}: {cnt} compression entries (not supported)",
                self.id
            )));
        }
        let need = 0x4000 * (1 + sets as u64);
        if tsize < need || tsize > 256 << 20 || toff.checked_add(tsize).is_none() {
            return Err(NxError(format!(
                "{}: section {sec}: compression table out of bounds",
                self.id
            )));
        }
        let mut tb = vec![0u8; need as usize];
        self.read_raw(
            sec,
            s.data_off.checked_add(toff).ok_or_else(|| {
                NxError(format!(
                    "{}: section {sec}: compression table out of bounds",
                    self.id
                ))
            })?,
            &mut tb,
        )?;
        if u32le(&tb, 4) != sets {
            return Err(NxError(format!(
                "{}: section {sec}: compression table root has {} entry sets, expected {sets}",
                self.id,
                u32le(&tb, 4)
            )));
        }
        let total = u64le(&tb, 8);
        let mut e = Vec::with_capacity(cnt as usize);
        for i in 0..sets as usize {
            let bk = &tb[0x4000 * (i + 1)..0x4000 * (i + 2)];
            let ne = u32le(bk, 4);
            let want = if (i as u32) + 1 < sets {
                per
            } else {
                cnt - per * i as u32
            };
            if ne != want {
                return Err(NxError(format!(
                    "{}: section {sec}: bad compression entry set {i}",
                    self.id
                )));
            }
            for j in 0..ne as usize {
                let x = &bk[0x10 + 0x18 * j..];
                e.push(CompEntry {
                    virt: u64le(x, 0),
                    phys: u64le(x, 8),
                    kind: x[0x10],
                    psize: u32le(x, 0x14),
                    end: 0,
                });
            }
        }
        e.sort_by_key(|x| x.virt);
        for i in 0..e.len() {
            e[i].end = if i + 1 < e.len() {
                e[i + 1].virt
            } else {
                total
            };
            let x = &e[i];
            let vs = x.end.wrapping_sub(x.virt);
            // a stored entry is read in place, any size; an LZ4 block is decompressed whole, so it is bounded, and its bytes lie before the table and
            // are no more than LZ4 can make of vs bytes (LZ4_compressBound)
            let mut bad = x.end <= x.virt || (i == 0 && x.virt != 0);
            match x.kind {
                0 => bad |= x.phys > toff || vs > toff - x.phys,
                3 => {
                    bad |= vs > 64 << 20
                        || x.phys > toff
                        || x.psize as u64 > toff - x.phys
                        || x.psize as u64 > vs + vs / 255 + 16
                }
                1 => {}
                _ => bad = true,
            }
            if bad {
                return Err(NxError(format!(
                    "{}: section {sec}: bad compression entry {i} (virtual {:#x}..{:#x}, physical {:#x}+{:#x}, type {})",
                    self.id, x.virt, x.end, x.phys, x.psize, x.kind
                )));
            }
        }
        self.sections[sec].as_mut().unwrap().comp = Some(Arc::new(Comp { e, total }));
        Ok(())
    }

    pub fn key_ok(&self) -> bool {
        self.key.is_some()
    }

    /// The first present section of that type (an ExeFS is the lowest PFS0)
    pub fn find_section(&self, fs_type: u8) -> Option<usize> {
        self.sections.iter().position(|s| {
            s.as_ref().is_some_and(|s| {
                s.fs_type == fs_type && s.sparse.as_ref().is_none_or(|sp| !sp.r.is_empty())
            })
        })
    }

    /// Where the bytes `read` gives end: a patched image's or a decompressed section's end, which `size`, what the NCA stores, can lie far before
    pub fn read_end(&self, sec: usize) -> Result<u64> {
        let s = self.sec(sec)?;
        Ok(match (&s.comp, &s.bktr) {
            (Some(c), _) => s.data_off.saturating_add(c.total),
            (_, Some(b)) => b.r.last().map_or(0, |r| r.end),
            _ => s.size,
        })
    }

    /// The section's bytes at `off`: decrypted, relocated for a patch section, and for a compressed section its data level decompressed (the hash
    /// layers before data_off stay as they are, so offsets from data_off hold for every section)
    pub fn read(&self, sec: usize, off: u64, buf: &mut [u8]) -> Result<()> {
        let s = self.sec(sec)?;
        if !s.compressed {
            return self.read_raw(sec, off, buf);
        }
        let comp = s.comp.clone().ok_or_else(|| {
            NxError(format!(
                "{}: section {sec}: its compression table is not loaded (prepare)",
                self.id
            ))
        })?;
        let mut done = 0;
        if off < s.data_off {
            let k = buf.len().min((s.data_off - off) as usize);
            self.read_raw(sec, off, &mut buf[..k])?;
            done = k;
        }
        if done < buf.len() {
            self.comp_read(sec, &comp, off + done as u64 - s.data_off, &mut buf[done..])?;
        }
        Ok(())
    }

    /// The section's bytes as its hash layer covers them: decrypted and relocated, not decompressed
    pub fn read_raw(&self, sec: usize, off: u64, buf: &mut [u8]) -> Result<()> {
        if self.sec(sec)?.crypt_type == CRYPT_BKTR {
            self.bktr_read(sec, off, buf)
        } else {
            self.plain_read(sec, off, buf)
        }
    }

    /// A section's own bytes (a patch section's too, its tables: with its own counter)
    fn plain_read(&self, sec: usize, off: u64, buf: &mut [u8]) -> Result<()> {
        let s = self.sec(sec)?;
        if off.checked_add(buf.len() as u64).is_none_or(|e| e > s.size) {
            return Err(NxError(format!(
                "{}: read past section {sec} ({off} + {} > {})",
                self.id,
                buf.len(),
                s.size
            )));
        }
        if let Some(sp) = &s.sparse {
            return self.sparse_read(sec, s, sp, off, buf);
        }
        let abs = s.off + off; // the position in the NCA, which the counter counts
        match s.crypt_type {
            CRYPT_NONE => Ok(self.file.read_at(self.base_off + abs, buf)?),
            CRYPT_CTR | CRYPT_BKTR => self.ctr_read(self.key()?, &s.ctr, abs, abs, buf),
            t => Err(NxError(format!(
                "{}: section {sec} uses encryption type {t} (not supported)",
                self.id
            ))),
        }
    }

    /// A sparse section: each entry's range from the body (with its virtual position's counter) or zeros; no entries: all zeros
    fn sparse_read(
        &self,
        sec: usize,
        s: &Section,
        sp: &Sparse,
        mut off: u64,
        mut buf: &mut [u8],
    ) -> Result<()> {
        if sp.r.is_empty() {
            buf.fill(0);
            return Ok(());
        }
        while !buf.is_empty() {
            let r = find_by_start(&sp.r, off, |x| x.virt)
                .filter(|r| off < r.end)
                .ok_or_else(|| {
                    NxError(format!(
                        "{}: offset {off} is outside section {sec}'s sparse table",
                        self.id
                    ))
                })?;
            let k = buf.len().min((r.end - off) as usize);
            let (part, rest) = buf.split_at_mut(k);
            if r.patch != 0 {
                part.fill(0); // storage 1: the update supplies these bytes
            } else {
                let abs = sp
                    .phys_base
                    .checked_add(r.phys)
                    .and_then(|a| a.checked_add(off - r.virt))
                    .ok_or_else(|| {
                        NxError(format!(
                            "{}: section {sec}: sparse entry out of range",
                            self.id
                        ))
                    })?;
                match s.crypt_type {
                    CRYPT_NONE => self.file.read_at(self.base_off + abs, part)?,
                    CRYPT_CTR => self.ctr_read(self.key()?, &s.ctr, abs, s.off + off, part)?,
                    t => {
                        return Err(NxError(format!(
                            "{}: sparse section {sec} uses encryption type {t} (not supported)",
                            self.id
                        )));
                    }
                }
            }
            buf = rest;
            off += k as u64;
        }
        Ok(())
    }

    /// A patch section: each relocation's range from the base's raw section bytes or from the patch's own data (its subsection's counter)
    fn bktr_read(&self, sec: usize, mut off: u64, mut buf: &mut [u8]) -> Result<()> {
        let s = self.sec(sec)?;
        let (Some(b), Some((_, base, base_sec))) =
            (&s.bktr, self.base.as_ref().filter(|x| x.0 == sec))
        else {
            return Err(NxError(format!(
                "{}: patch section {sec} has no base (the base game's NSP/XCI is needed)",
                self.id
            )));
        };
        while !buf.is_empty() {
            let r = find_by_start(&b.r, off, |x| x.virt)
                .filter(|r| off < r.end)
                .ok_or_else(|| {
                    NxError(format!(
                        "{}: offset {off} is outside the patch's relocation table",
                        self.id
                    ))
                })?;
            let k = buf.len().min((r.end - off) as usize);
            let phys = r
                .phys
                .checked_add(off - r.virt)
                .ok_or_else(|| NxError(format!("{}: relocation out of range", self.id)))?;
            let (part, rest) = buf.split_at_mut(k);
            if r.patch == 0 {
                base.read_raw(*base_sec, phys, part)?; // the base's raw bytes: its compression is the patched image's to undo
            } else {
                let key = self.key()?;
                let mut done = 0;
                while done < k {
                    let p = phys + done as u64; // within the relocation: phys + k was checked against the subsection's end below
                    let ss = find_by_start(&b.s, p, |x| x.off)
                        .filter(|ss| p < ss.end)
                        .ok_or_else(|| {
                            NxError(format!("{}: offset outside the subsection table", self.id))
                        })?;
                    let m = (k - done).min((ss.end - p) as usize);
                    let mut tmpl = s.ctr;
                    tmpl[4..8].copy_from_slice(&ss.ctr_val.to_be_bytes());
                    let abs = s.off.checked_add(p).ok_or_else(|| {
                        NxError(format!("{}: offset outside the subsection table", self.id))
                    })?;
                    self.ctr_read(key, &tmpl, abs, abs, &mut part[done..done + m])?;
                    done += m;
                }
            }
            buf = rest;
            off += k as u64;
        }
        Ok(())
    }

    /// A compressed section's data level from `voff`: zeros, stored bytes in place, or LZ4 blocks decompressed whole (kept for the next read)
    fn comp_read(&self, sec: usize, c: &Comp, mut voff: u64, mut buf: &mut [u8]) -> Result<()> {
        let s = self.sec(sec)?;
        if voff
            .checked_add(buf.len() as u64)
            .is_none_or(|e| e > c.total)
        {
            return Err(NxError(format!(
                "{}: read past the decompressed section {sec} ({voff} + {} > {})",
                self.id,
                buf.len(),
                c.total
            )));
        }
        while !buf.is_empty() {
            let i = c.e.partition_point(|x| x.virt <= voff);
            let e = (i > 0)
                .then(|| &c.e[i - 1])
                .filter(|e| voff < e.end)
                .ok_or_else(|| {
                    NxError(format!(
                        "{}: offset {voff} is outside the compression table",
                        self.id
                    ))
                })?;
            let k = buf.len().min((e.end - voff) as usize);
            let (part, rest) = buf.split_at_mut(k);
            match e.kind {
                1 => part.fill(0),
                0 => self.read_raw(sec, s.data_off + e.phys + (voff - e.virt), part)?,
                _ => {
                    let vs = (e.end - e.virt) as usize;
                    let at = (voff - e.virt) as usize;
                    let hit = self
                        .cache
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .get(sec, i - 1);
                    let blk = match hit {
                        Some(b) => b,
                        None => {
                            let mut src = vec![0u8; e.psize as usize];
                            self.read_raw(sec, s.data_off + e.phys, &mut src)?;
                            let out = crate::lz4_block::decompress_lz4_block(&src, vs, vs).map_err(|_| {
                                NxError(format!("{}: section {sec}: LZ4 block at {} does not decompress to {vs} bytes", self.id, e.phys))
                            })?;
                            let b = Arc::new(out);
                            if k < vs {
                                self.cache.lock().unwrap_or_else(|p| p.into_inner()).put(
                                    sec,
                                    i - 1,
                                    b.clone(),
                                );
                            }
                            b
                        }
                    };
                    part.copy_from_slice(&blk[at..at + k]);
                }
            }
            buf = rest;
            voff += k as u64;
        }
        Ok(())
    }

    /// The NCA's bytes at `abs` decrypted with counter template `tmpl` and the counter of position `cabs` (a sparse section's data lies elsewhere in
    /// the body than the position its counter counts; the two differ by a multiple of 16) into buf, in place (nx_nca.c ctr_read_at): a 16-byte block
    /// the range begins inside, the whole blocks straight into buf, a block it ends inside
    fn ctr_read(
        &self,
        key: &Aes128Key,
        tmpl: &[u8; 16],
        abs: u64,
        cabs: u64,
        buf: &mut [u8],
    ) -> Result<()> {
        if (abs ^ cabs) & 15 != 0 {
            return Err(NxError(format!(
                "{}: data at {abs:#x} with the counter of {cabs:#x}: not 16-byte aligned to each other",
                self.id
            )));
        }
        let skip = (abs & 15) as usize;
        let head = if skip > 0 {
            (16 - skip).min(buf.len())
        } else {
            0
        };
        if head > 0 {
            let mut b = [0u8; 16];
            self.file
                .read_at(self.base_off + abs - skip as u64, &mut b)?;
            ctr_apply(key, ctr_for(tmpl, cabs - skip as u64), &mut b);
            buf[..head].copy_from_slice(&b[skip..skip + head]);
        }
        let mid = (buf.len() - head) & !15;
        let (at, cat) = (abs + head as u64, cabs + head as u64);
        if mid > 0 {
            let m = &mut buf[head..head + mid];
            self.file.read_at(self.base_off + at, m)?;
            ctr_apply(key, ctr_for(tmpl, cat), m);
        }
        let tail = buf.len() - head - mid;
        if tail > 0 {
            let (at, cat) = (at + mid as u64, cat + mid as u64);
            let mut b = [0u8; 16];
            self.file.read_at(self.base_off + at, &mut b)?;
            ctr_apply(key, ctr_for(tmpl, cat), &mut b);
            buf[head + mid..].copy_from_slice(&b[..tail]);
        }
        Ok(())
    }

    /// The files of a PFS0 section: (name, offset in the section, size), sorted by name
    pub fn pfs0_files(&self, sec: usize) -> Result<Vec<(String, u64, u64)>> {
        let s = self.sections[sec]
            .as_ref()
            .filter(|s| s.fs_type == FS_PFS0)
            .ok_or_else(|| NxError(format!("{}: section {sec} is not a PFS0", self.id)))?;
        let mut h = [0u8; 0x10];
        self.read(sec, s.data_off, &mut h)?;
        if &h[..4] != b"PFS0" {
            return Err(NxError(format!(
                "{}: section {sec} has no PFS0 header (wrong key?)",
                self.id
            )));
        }
        let (cnt, ss) = (u32le(&h, 4) as usize, u32le(&h, 8) as usize);
        if cnt > 10_000 || ss > 16 << 20 {
            return Err(NxError(format!("{}: bad PFS0 header", self.id)));
        }
        let mut tab = vec![0u8; 0x18 * cnt + ss];
        self.read(sec, s.data_off + 0x10, &mut tab)?;
        let data = s.data_off + 0x10 + tab.len() as u64;
        let strings = &tab[0x18 * cnt..];
        let mut out = Vec::with_capacity(cnt);
        for i in 0..cnt {
            let e = &tab[0x18 * i..];
            let no = u32le(e, 0x10) as usize;
            if no >= ss {
                return Err(NxError(format!("{}: PFS0 name out of range", self.id)));
            }
            let n = &strings[no..];
            let n = &n[..n.iter().position(|&b| b == 0).unwrap_or(n.len())];
            out.push((
                String::from_utf8_lossy(n).into_owned(),
                data.checked_add(u64le(e, 0))
                    .ok_or_else(|| NxError(format!("{}: PFS0 entry out of range", self.id)))?,
                u64le(e, 8),
            ));
        }
        out.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testdump::{self, Sec};
    use super::*;

    fn open(nsp: Vec<u8>, name: &str, keys: &Keys) -> Result<Nca> {
        let c = Container::from_reader("t.nsp".into(), Arc::new(nsp), keys)?;
        let e = c.find(name).unwrap().clone();
        Nca::open(&c, &e, keys)
    }

    #[test]
    fn key_area_ctr_and_plain_sections() {
        let data: Vec<u8> = (0..5000u32).map(|i| (i * 7) as u8).collect();
        let n = testdump::nca(
            1,
            0x0100_AAAA_0000_B000,
            [0; 16],
            &[
                Sec {
                    fs_type: FS_PFS0,
                    crypt_type: CRYPT_CTR,
                    data_off: 0,
                    bytes: data.clone(),
                },
                Sec {
                    fs_type: FS_ROMFS,
                    crypt_type: CRYPT_NONE,
                    data_off: 0x10,
                    bytes: b"plain bytes".to_vec(),
                },
            ],
        );
        let nca = open(testdump::nsp(&[("a.nca", &n)]), "a.nca", &testdump::keys()).unwrap();
        assert!(nca.key_ok());
        assert_eq!(
            (nca.content_type, nca.title_id, nca.key_gen, nca.has_rights),
            (1, 0x0100_AAAA_0000_B000, 0, false)
        );
        assert_eq!(nca.find_section(FS_ROMFS), Some(1));
        assert_eq!(nca.sections[1].as_ref().unwrap().data_off, 0x10);
        for (off, len) in [
            (0u64, 16usize),
            (3, 29),
            (17, 1),
            (4000, 1000),
            (0, 5000),
            (4999, 1),
        ] {
            let mut b = vec![0u8; len];
            nca.read(0, off, &mut b).unwrap();
            assert_eq!(
                b,
                data[off as usize..off as usize + len],
                "CTR at {off} for {len}"
            );
        }
        let mut b = [0u8; 11];
        nca.read(1, 0, &mut b).unwrap();
        assert_eq!(&b, b"plain bytes");
        assert!(
            nca.read(1, 0x200 - 4, &mut b).is_err(),
            "past the section's end"
        );
    }

    #[test]
    fn a_ticket_and_the_reasons_without_a_key() {
        let rights = [0xAB; 16];
        let n = testdump::nca(
            0,
            1,
            rights,
            &[Sec {
                fs_type: FS_ROMFS,
                crypt_type: CRYPT_CTR,
                data_off: 0,
                bytes: b"secret".to_vec(),
            }],
        );
        let t = testdump::ticket(rights);
        let nca = open(
            testdump::nsp(&[("a.nca", &n), ("a.tik", &t)]),
            "a.nca",
            &testdump::keys(),
        )
        .unwrap();
        let mut b = [0u8; 6];
        nca.read(0, 0, &mut b).unwrap();
        assert_eq!(&b, b"secret", "the title key of the NSP's own ticket");
        let no_tik = open(testdump::nsp(&[("a.nca", &n)]), "a.nca", &testdump::keys()).unwrap();
        assert!(!no_tik.key_ok());
        assert_eq!(
            no_tik.key_why,
            "no ticket for its rights id (not in the file, nor in title.keys)"
        );
        assert!(no_tik.read(0, 0, &mut b).is_err());
        let mut personal = testdump::ticket(rights);
        personal[0x140 + 0x141] = 1;
        let files = testdump::nsp(&[("a.nca", &n), ("a.tik", &personal)]);
        let personal = open(files, "a.nca", &testdump::keys()).unwrap();
        assert!(personal.key_why.contains("the file's is personalized"));
        let mut k = testdump::keys();
        k.title_keys.push(super::super::keys::TitleKey {
            rights,
            key: {
                let mut x = testdump::BODY_KEY;
                Aes128Key::new(&testdump::TITLEKEK).encrypt_block_in_place(&mut x);
                x
            },
        });
        assert!(
            open(testdump::nsp(&[("a.nca", &n)]), "a.nca", &k)
                .unwrap()
                .key_ok(),
            "title.keys"
        );
        k.titlekek[0] = None;
        assert_eq!(
            open(testdump::nsp(&[("a.nca", &n)]), "a.nca", &k)
                .unwrap()
                .key_why,
            "prod.keys has no titlekek_00"
        );
        let mut k = testdump::keys();
        k.kaek[0][0] = None;
        let plain = testdump::nca(
            0,
            1,
            [0; 16],
            &[Sec {
                fs_type: FS_ROMFS,
                crypt_type: CRYPT_CTR,
                data_off: 0,
                bytes: vec![1],
            }],
        );
        assert_eq!(
            open(testdump::nsp(&[("a.nca", &plain)]), "a.nca", &k)
                .unwrap()
                .key_why,
            "prod.keys has no key_area_key_application_00"
        );
    }

    #[test]
    fn wrong_header_key_and_a_cut_off_file() {
        let n = testdump::nca(
            0,
            1,
            [0; 16],
            &[Sec {
                fs_type: FS_ROMFS,
                crypt_type: CRYPT_NONE,
                data_off: 0,
                bytes: vec![1; 0x400],
            }],
        );
        let mut k = testdump::keys();
        k.header_key = Some([0; 32]);
        assert_eq!(
            open(testdump::nsp(&[("a.nca", &n)]), "a.nca", &k)
                .err()
                .unwrap()
                .0,
            "a.nca: not an NCA (wrong header key?)"
        );
        let mut nsp = testdump::nsp(&[("a.nca", &n)]);
        let cut = nsp.len() - 0x300;
        nsp.truncate(cut);
        let e = open(nsp, "a.nca", &testdump::keys()).err().unwrap().0;
        assert!(
            e.starts_with("t.nsp: a.nca lies outside its file")
                && e.ends_with("the file is cut off"),
            "{e}"
        );
    }

    #[test]
    fn a_sparse_section() {
        // virtual 0..0x200 from body 0, 0x200..0x400 zeros (the update's), 0x400..0x600 from body 0x200: each decrypted with its virtual position's
        // counter; the table after the data, with the section's counter whose generation half is the sparse generation << 16
        use super::super::crypto::xts_encrypt;
        let (pbase, toff, generation) = (0xC00u64, 0x400u64, 7u16);
        let tmpl_hi = 0x0102_0304_0506_0708u64;
        let mut tmpl = [0u8; 16];
        tmpl[..8].copy_from_slice(&tmpl_hi.to_be_bytes());
        let key = Aes128Key::new(&testdump::BODY_KEY);
        let data: Vec<u8> = (0..0x400u32).map(|i| (i * 13 + 1) as u8).collect();
        let mut body = data.clone();
        ctr_apply(&key, ctr_for(&tmpl, 0xC00), &mut body[..0x200]); // virtual 0 at section offset 0xC00
        ctr_apply(&key, ctr_for(&tmpl, 0xC00 + 0x400), &mut body[0x200..]); // virtual 0x400
        let mut table = vec![0u8; 0x8000];
        table[4..8].copy_from_slice(&1u32.to_le_bytes());
        table[8..16].copy_from_slice(&0x600u64.to_le_bytes());
        let set = &mut table[0x4000..];
        set[4..8].copy_from_slice(&3u32.to_le_bytes());
        set[8..16].copy_from_slice(&0x600u64.to_le_bytes());
        for (j, (virt, phys, patch)) in [(0u64, 0u64, 0u32), (0x200, 0, 1), (0x400, 0x200, 0)]
            .iter()
            .enumerate()
        {
            let e = &mut set[0x10 + 0x14 * j..];
            e[0..8].copy_from_slice(&virt.to_le_bytes());
            e[8..16].copy_from_slice(&phys.to_le_bytes());
            e[16..20].copy_from_slice(&patch.to_le_bytes());
        }
        let mut gtmpl = tmpl;
        gtmpl[4..8].copy_from_slice(&((generation as u32) << 16).to_be_bytes());
        ctr_apply(&key, ctr_for(&gtmpl, pbase + toff), &mut table);
        let mut hdr = vec![0u8; 0xC00];
        hdr[0x200..0x204].copy_from_slice(b"NCA3");
        let total = pbase + toff + table.len() as u64;
        hdr[0x208..0x210].copy_from_slice(&total.to_le_bytes());
        let mut area = [0u8; 0x40];
        area[0x20..0x30].copy_from_slice(&testdump::BODY_KEY);
        let ka = Aes128Key::new(&testdump::KAEK);
        for b in area.chunks_exact_mut(16) {
            ka.encrypt_block_in_place(b.try_into().unwrap());
        }
        hdr[0x300..0x340].copy_from_slice(&area);
        hdr[0x240..0x244].copy_from_slice(&6u32.to_le_bytes()); // section 0: virtual 0xC00..0x1200
        hdr[0x244..0x248].copy_from_slice(&9u32.to_le_bytes());
        let fh = 0x400;
        hdr[fh + 2] = FS_ROMFS;
        hdr[fh + 4] = CRYPT_CTR;
        hdr[fh + 0x140..fh + 0x148].copy_from_slice(&tmpl_hi.to_le_bytes());
        hdr[fh + 0x148..fh + 0x150].copy_from_slice(&toff.to_le_bytes());
        hdr[fh + 0x150..fh + 0x158].copy_from_slice(&(table.len() as u64).to_le_bytes());
        hdr[fh + 0x158..fh + 0x15C].copy_from_slice(b"BKTR");
        hdr[fh + 0x15C..fh + 0x160].copy_from_slice(&1u32.to_le_bytes());
        hdr[fh + 0x160..fh + 0x164].copy_from_slice(&3u32.to_le_bytes());
        hdr[fh + 0x168..fh + 0x170].copy_from_slice(&pbase.to_le_bytes());
        hdr[fh + 0x170..fh + 0x172].copy_from_slice(&generation.to_le_bytes());
        let hk = testdump::HEADER_KEY;
        xts_encrypt(
            &Aes128Key::new(hk[..16].try_into().unwrap()),
            &Aes128Key::new(hk[16..].try_into().unwrap()),
            0,
            0x200,
            &mut hdr,
        );
        hdr.extend(body);
        hdr.extend(table);
        let nca = open(
            testdump::nsp(&[("s.nca", &hdr)]),
            "s.nca",
            &testdump::keys(),
        )
        .unwrap();
        assert_eq!(nca.find_section(FS_ROMFS), Some(0));
        let mut b = vec![0u8; 0x600];
        nca.read(0, 0, &mut b).unwrap();
        assert_eq!(&b[..0x200], &data[..0x200]);
        assert!(
            b[0x200..0x400].iter().all(|&x| x == 0),
            "the update's range reads as zeros"
        );
        assert_eq!(&b[0x400..], &data[0x200..]);
        let mut part = [0u8; 40];
        nca.read(0, 0x3F0, &mut part).unwrap();
        assert!(part[..16].iter().all(|&x| x == 0));
        assert_eq!(
            &part[16..],
            &data[0x200..0x218],
            "a read across two entries, the second one relocated"
        );
    }

    #[test]
    fn pfs0_files_sorted() {
        let inner = super::super::container::pfs0(&[("b.cnmt", b"BB"), ("a.bin", b"A")], false);
        let n = testdump::nca(
            1,
            1,
            [0; 16],
            &[Sec {
                fs_type: FS_PFS0,
                crypt_type: CRYPT_CTR,
                data_off: 0,
                bytes: inner,
            }],
        );
        let nca = open(
            testdump::nsp(&[("m.cnmt.nca", &n)]),
            "m.cnmt.nca",
            &testdump::keys(),
        )
        .unwrap();
        let files = nca.pfs0_files(0).unwrap();
        assert_eq!(
            files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(),
            ["a.bin", "b.cnmt"]
        );
        let mut b = [0u8; 2];
        nca.read(0, files[1].1, &mut b).unwrap();
        assert_eq!(&b, b"BB");
    }
}
