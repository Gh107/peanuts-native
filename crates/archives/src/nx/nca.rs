// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// An NCA of a container: its header (AES-128-XTS), its key (a ticket's title key, or the key area), its four sections, and a section's bytes read
// at any offset, decrypted as they are read (AES-128-CTR from the section's counter template and the byte's position in the NCA), with the layers
// above that: a sparse section's table (zeros where the update holds the bytes), a patch (BKTR) section over its base game's RomFS, and a compressed
// section's LZ4 blocks.
//
// Threads: once a section is set up (open, set_base, prepare, set_check) any number of threads may read it at once.

#[path = "nca/dnca.rs"]
mod dnca;

use super::container::{Container, Entry};
use super::crypto::Aes128Key;
use super::crypto::{ctr_apply, ctr_for, ecb_decrypt, xts_decrypt};
use super::keys::{KAEK_NAMES, Keys};
use super::lz4_raw;
pub use super::maps_raw::Reloc;
use super::maps_raw::{self, Bad, CompEntry, Subsec, find_by_start};
use super::read_at::{ReadAt, u32le, u64le};
use super::sha256_raw::Sha256;
use super::{Hex, NxError, Result};
use std::io::IoSliceMut;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

pub const FS_ROMFS: u8 = 0;
pub const FS_PFS0: u8 = 1;
/// A section's encryption (fs header 0x04): none, XTS, CTR, a patch of another title's RomFS (BKTR)
pub const CRYPT_NONE: u8 = 1;
pub const CRYPT_XTS: u8 = 2;
pub const CRYPT_CTR: u8 = 3;
pub const CRYPT_BKTR: u8 = 4;

/// A look at a section's raw bytes as they are read (crate::import::verify: against the hash layers the NCA carries)
pub trait Check: Send + Sync {
    /// `buf` is what a read of section `sec` at `off` gave. From any thread
    fn read(&self, n: &Nca, sec: usize, off: u64, buf: &[u8]) -> Result<()>;
    /// The checked blocks: where the first begins, and their size
    fn blocks(&self) -> (u64, u32);
}

#[derive(Clone)]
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
    check: Option<Arc<dyn Check>>,
}

#[derive(Clone)]
pub struct Sparse {
    pub r: Vec<Reloc>,
    pub phys_base: u64,
}

#[derive(Clone)]
struct Bktr {
    r: Vec<Reloc>,
    s: Vec<Subsec>,
    /// The patched image's size
    total: u64,
}

struct Comp {
    e: Vec<CompEntry>,
    total: u64,
    /// Its blocks' name in the cache, never given twice
    id: u64,
}

impl Drop for Comp {
    fn drop(&mut self) {
        for s in &BLOCKS {
            let mut s = locked(s);
            let mut i = 0;
            while i < s.items.len() {
                if s.items[i].comp == self.id {
                    s.drop_at(i);
                } else {
                    i += 1;
                }
            }
        }
    }
}

/// Decoded LZ4 blocks, one store for the process: 16 MiB did as well as 64 MiB on a replay of Echoes of Wisdom, and 4 MiB nearly as well. A block lies in the
/// shard its number picks, so two threads meet on a lock only when they want blocks of one shard at the same moment. The least recently used go first. Two
/// threads that miss one block at once both decode it
static BLOCKS: [Mutex<Shard>; SHARDS] = [const { Mutex::new(Shard::NEW) }; SHARDS];
static NEXT_COMP: AtomicU64 = AtomicU64::new(0);
const SHARDS: usize = 8;
const SHARD_ITEMS: usize = 128;
const SHARD_BYTES: usize = (16 << 20) / SHARDS;

struct Shard {
    items: Vec<CachedBlock>,
    held: usize,
    clock: u64,
}

struct CachedBlock {
    comp: u64,
    index: usize,
    data: Arc<Vec<u8>>,
    used: u64,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn shard(comp: u64, index: usize) -> MutexGuard<'static, Shard> {
    locked(&BLOCKS[(comp as usize).wrapping_add(index) % SHARDS])
}

impl Shard {
    const NEW: Shard = Shard {
        items: Vec::new(),
        held: 0,
        clock: 0,
    };

    fn drop_at(&mut self, i: usize) {
        self.held -= Vec::len(&self.items.swap_remove(i).data);
    }

    fn get(&mut self, comp: u64, index: usize) -> Option<Arc<Vec<u8>>> {
        self.clock += 1;
        let x = self
            .items
            .iter_mut()
            .find(|x| x.comp == comp && x.index == index)?;
        x.used = self.clock;
        Some(x.data.clone())
    }

    /// A block larger than the shard's share is kept alone: many small files can lie in it, and each would decode it again
    fn put(&mut self, comp: u64, index: usize, data: Arc<Vec<u8>>) {
        if self.get(comp, index).is_some() {
            return;
        }
        while !self.items.is_empty()
            && (self.items.len() == SHARD_ITEMS || self.held + Vec::len(&data) > SHARD_BYTES)
        {
            let old = (0..self.items.len()).min_by_key(|&i| self.items[i].used);
            self.drop_at(old.unwrap_or(0));
        }
        self.held += Vec::len(&data);
        self.items.push(CachedBlock {
            comp,
            index,
            data,
            used: self.clock,
        });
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
    /// The body's key as it is and set up
    key: Option<([u8; 16], Aes128Key)>,
    /// why there is no key, when there is none
    pub key_why: String,
    pub sections: [Option<Section>; 4],
    /// a patch section's base: (its section, the base game's NCA, the base's RomFS section)
    base: Option<(usize, Arc<Nca>, usize)>,
}

fn xts_keys(hk: &[u8; 32]) -> (Aes128Key, Aes128Key) {
    (
        Aes128Key::new(hk[..16].try_into().unwrap()),
        Aes128Key::new(hk[16..].try_into().unwrap()),
    )
}

/// An NCA is named by the first half of its SHA-256 as hex
pub fn named_like(name: &str, sha: &[u8; 32]) -> bool {
    let hex: String = sha[..16].iter().map(|b| format!("{b:02x}")).collect();
    name.get(..32).is_some_and(|n| n.eq_ignore_ascii_case(&hex))
}

/// Whether the `size` bytes at `off` hash to what the name says
fn named_by_sha(f: &dyn ReadAt, off: u64, size: u64, name: &str) -> bool {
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
    named_like(name, &h.finish())
}

/// Whether the first 0x400 bytes of an NCA decrypt to an NCA's header with this header key
pub fn header_reads(mut h: [u8; 0x400], header_key: &[u8; 32]) -> bool {
    let (k1, k2) = xts_keys(header_key);
    xts_decrypt(&k1, &k2, 0, 0x200, &mut h);
    matches!(&h[0x200..0x204], b"NCA3" | b"NCA2")
}

impl Nca {
    /// The NCA of container entry `e`
    pub fn open(c: &Container, e: &Entry, keys: &Keys) -> Result<Self> {
        Self::open_in(c, e, keys, None)
    }

    /// The same for an NCA whose bytes `store` gives in place of the entry's (a compressed one: crate::import::ncz)
    pub fn open_in(
        c: &Container,
        e: &Entry,
        keys: &Keys,
        store: Option<Arc<dyn ReadAt>>,
    ) -> Result<Self> {
        let id: String = e.name.chars().take(64).collect();
        let Some(hk) = keys.header_key else {
            return Err(NxError("keys not loaded (nximport_keys)".into()));
        };
        let (file, base_off, entry_size) = match store {
            Some(s) => (s.clone(), 0, s.len()),
            None => (c.file.clone(), e.off, e.size),
        };
        // A container shorter than the NCAs its table lists was cut off when it was copied (issues #488, #674)
        let file_size = file.len();
        let avail = file_size.saturating_sub(base_off);
        let past = entry_size > avail;
        let cut_off = || {
            NxError(format!(
                "{}: {} lies outside its file ({} + {} > {} bytes): the file is cut off",
                c.leaf(),
                id,
                base_off,
                entry_size,
                file_size
            ))
        };
        if entry_size < 0xC00 {
            return Err(NxError(format!("{id}: too small for an NCA")));
        }
        if past && avail < 0xC00 {
            return Err(cut_off());
        }
        let mut hdr = Box::new([0u8; 0xC00]);
        file.read_at(base_off, &mut hdr[..])?;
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
        let mut size = entry_size;
        if past {
            // an entry larger than the NCA in it (#1408, NARUTO X BORUTO's DLC Pack 5): the NCA's own size when it fits and its bytes hash to its name
            let hs = u64le(&hdr[..], 0x208);
            if hs < 0xC00 || hs > avail || !named_by_sha(&*file, base_off, hs, &e.name) {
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
                    key = Some((k, Aes128Key::new(&k)));
                }
            }
        } else if let Some(ka) = keys.kaek[kaek][kg] {
            let mut area: [u8; 0x40] = hdr[0x300..0x340].try_into().unwrap();
            ecb_decrypt(&Aes128Key::new(&ka), &mut area);
            let k: [u8; 16] = area[0x20..0x30].try_into().unwrap(); // key 2: the CTR key
            key = Some((k, Aes128Key::new(&k)));
        } else {
            key_why = format!(
                "prod.keys has no key_area_key_{}_{kg:02x}",
                KAEK_NAMES[kaek]
            );
        }
        let mut n = Self {
            id,
            file,
            base_off,
            size,
            hdr,
            content_type,
            title_id,
            key_gen: kg,
            has_rights,
            key,
            key_why,
            sections: Default::default(),
            base: None,
        };
        for i in 0..4 {
            n.open_section(i)?;
        }
        Ok(n)
    }

    /// Section `i` from the header, when there is one, with its sparse table
    fn open_section(&mut self, i: usize) -> Result<()> {
        let te = &self.hdr[0x240 + 0x10 * i..];
        let (ms, me) = (u32le(te, 0) as u64, u32le(te, 4) as u64);
        if me == 0 {
            return Ok(());
        }
        let fh = self.fh(i);
        let sparse = fh[0x148..0x178].iter().any(|&b| b != 0);
        let compressed = fh[0x178..0x1A0].iter().any(|&b| b != 0);
        let bad_comp = compressed && (&fh[0x188..0x18C] != b"BKTR" || u32le(fh, 0x18C) != 1);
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
        self.sections[i] = Some(Section {
            fs_type,
            hash_type: fh[3],
            crypt_type: fh[4],
            off: ms * 0x200,
            size: me.wrapping_sub(ms).wrapping_mul(0x200),
            ctr,
            data_off,
            sparse: None,
            compressed,
            comp: None,
            bktr: None,
            check: None,
        });
        if sparse {
            let table = self.sparse_load(i)?;
            if let Some(s) = self.sections[i].as_mut() {
                s.sparse = Some(table);
            }
        }
        // A section lies inside its NCA. A sparse section's range is virtual, larger than the NCA: its table and data are checked where they are read
        if me < ms || (!sparse && me * 0x200 > self.size) {
            return Err(NxError(format!(
                "{}: section {i} ({}..{}) lies outside the NCA ({} bytes)",
                self.id,
                Hex(ms * 0x200),
                Hex(me * 0x200),
                Hex(self.size)
            )));
        }
        if bad_comp {
            return Err(NxError(format!(
                "{}: section {i}: bad compression table header",
                self.id
            )));
        }
        Ok(())
    }

    /// Section `sec`'s fs header
    pub fn fh(&self, sec: usize) -> &[u8] {
        &self.hdr[0x400 + 0x200 * sec..0x600 + 0x200 * sec]
    }

    fn key(&self) -> Result<&([u8; 16], Aes128Key)> {
        self.key
            .as_ref()
            .ok_or_else(|| NxError(format!("{}: {}", self.id, self.key_why)))
    }

    /// The body's key, for a store that has its own copy of it
    #[allow(dead_code)] // the importer's
    pub fn body_key(&self) -> Option<&[u8; 16]> {
        self.key.as_ref().map(|k| &k.0)
    }

    pub fn sec(&self, sec: usize) -> Result<&Section> {
        self.sections
            .get(sec)
            .and_then(Option::as_ref)
            .ok_or_else(|| NxError(format!("{}: no section {sec}", self.id)))
    }

    /// A relocation or sparse table's entries (maps_raw.rs)
    fn relocs(tb: &[u8]) -> std::result::Result<Vec<Reloc>, Bad> {
        let mut r = vec![Reloc::default(); maps_raw::count(tb, 0x3FF0 / 0x14)?];
        maps_raw::relocs(tb, &mut r);
        Ok(r)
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
            self.raw_read(at, &mut tb)?;
        } else {
            let mut tmpl = s.ctr;
            tmpl[4..8].copy_from_slice(&(generation << 16).to_be_bytes());
            self.ctr_read(self.key()?, &tmpl, at, at, &mut tb)?;
        }
        let r = Self::relocs(&tb).map_err(|bad| {
            NxError(match bad {
                Bad::Set(i) => format!("{}: section {sec}: bad sparse entry set {i}", self.id),
                _ => format!(
                    "{}: section {sec}: bad sparse table ({} entry sets; wrong key or counter?)",
                    self.id,
                    u32le(&tb, 4)
                ),
            })
        })?;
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

    /// The same for update `version` over its game's base. A base whose program NCA has no RomFS section (Batman: Arkham Knight's 7 MB base, only ExeFS and a
    /// logo) gives the patch no base: its relocations must then all point into the update's own data. One that points into the base is refused here, before a
    /// check of the hash levels would read it and call the update damaged
    pub fn set_update_base(
        &mut self,
        sec: usize,
        base: Option<(Arc<Nca>, usize)>,
        version: u32,
    ) -> Result<()> {
        let alone = base.is_none();
        self.set_base(sec, base)?;
        let b = self.sec(sec)?.bktr.as_ref();
        if alone && b.is_some_and(|b| b.r.iter().any(|x| x.patch == 0 && x.end > x.virt)) {
            return Err(NxError(format!(
                "the update v{version} reads parts of the base game's RomFS, and the base has no RomFS: the base is not the one this update was made for"
            )));
        }
        Ok(())
    }

    /// Makes `base`, an NCA and its section, the base game's RomFS that patch section `sec` (BKTR) relocates into: its relocation and subsection tables
    pub fn set_base(&mut self, sec: usize, base: Option<(Arc<Nca>, usize)>) -> Result<()> {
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
        // a code-only update can map the entire RomFS to the base, with no patch data or subsection entries
        let base_only = roff == 0 && ssize == 0 && u32le(fh, 0x138) == 0;
        let lim = 0x4000..=(256u64 << 20);
        if !lim.contains(&rsize)
            || !(base_only || lim.contains(&ssize))
            || roff.checked_add(rsize) != Some(soff)
            || soff.checked_add(ssize).is_none_or(|e| e > s.size)
        {
            return Err(NxError(format!("{}: BKTR tables out of bounds", self.id)));
        }
        let mut rb = vec![0u8; rsize as usize];
        self.plain_read(sec, roff, &mut rb)?;
        let r = Self::relocs(&rb).map_err(|bad| {
            let what = if bad == Bad::Root { "block" } else { "bucket" };
            NxError(format!("{}: bad relocation {what}", self.id))
        })?;
        let total = u64le(&rb, 8);
        let s = if base_only {
            if r.is_empty() {
                return Err(NxError(format!("{}: empty relocation block", self.id)));
            }
            if r.iter().any(|x| x.patch != 0) {
                return Err(NxError(format!(
                    "{}: patch data without a subsection table",
                    self.id
                )));
            }
            Vec::new()
        } else {
            self.subsecs(sec, (roff, soff, ssize), ctr_low, s.size)?
        };
        self.sections[sec].as_mut().unwrap().bktr = Some(Bktr { r, s, total });
        self.base = base.map(|(n, base_sec)| (sec, n, base_sec));
        Ok(())
    }

    /// A patch section's subsection table (`ssize` bytes at `soff`, after the relocation table at `roff`)
    fn subsecs(
        &self,
        sec: usize,
        (roff, soff, ssize): (u64, u64, u64),
        ctr_low: u32,
        size: u64,
    ) -> Result<Vec<Subsec>> {
        let mut sb = vec![0u8; ssize as usize];
        self.plain_read(sec, soff, &mut sb)?;
        let n = maps_raw::count(&sb, 0x3FF);
        if n == Err(Bad::Root) {
            return Err(NxError(format!("{}: bad subsection block", self.id)));
        }
        let data_end = u64le(&sb, 8);
        if data_end != roff && data_end != soff {
            return Err(NxError(format!(
                "{}: the subsection block's size does not match the tables",
                self.id
            )));
        }
        let n = n.map_err(|_| NxError(format!("{}: bad subsection bucket", self.id)))?;
        let mut subs = vec![Subsec::default(); n + 1];
        maps_raw::subsecs(&sb, &mut subs, data_end, ctr_low, size);
        Ok(subs)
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
        let mut e = vec![CompEntry::default(); cnt as usize];
        maps_raw::comps(&tb, &mut e, toff).map_err(|bad| {
            NxError(match bad {
                Bad::Entry(i) => {
                    let x = &e[i];
                    format!(
                        "{}: section {sec}: bad compression entry {i} (virtual {}..{}, physical {}+{}, type {})",
                        self.id, Hex(x.virt), Hex(x.end), Hex(x.phys), Hex(x.psize.into()), x.kind
                    )
                }
                Bad::Set(i) => format!("{}: section {sec}: bad compression entry set {i}", self.id),
                Bad::Root => format!("{}: section {sec}: bad compression table", self.id),
            })
        })?;
        let id = NEXT_COMP.fetch_add(1, Ordering::Relaxed);
        self.sections[sec].as_mut().unwrap().comp = Some(Arc::new(Comp { e, total, id }));
        Ok(())
    }

    /// From now on every raw read of the section goes through `check`
    #[allow(dead_code)] // the importer's
    pub fn set_check(&mut self, sec: usize, check: Arc<dyn Check>) {
        if let Some(s) = self.sections.get_mut(sec).and_then(Option::as_mut) {
            s.check = Some(check);
        }
    }

    /// The section as its hash layers see it, decrypted and not decompressed: how many bytes. None: a patch that has no base yet
    #[allow(dead_code)] // the importer's
    pub fn raw_size(&self, sec: usize) -> Result<Option<u64>> {
        let s = self.sec(sec)?;
        Ok(if s.crypt_type == CRYPT_BKTR || s.bktr.is_some() {
            s.bktr.as_ref().map(|b| b.total)
        } else {
            Some(s.size)
        })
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
            (_, Some(b)) => b.total,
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
    /// Checked against the hash layer when the section has a check. A patch reads its base's bytes through the base's own read_raw, so a damaged base is named
    /// as the base, not as the update that reads it
    pub fn read_raw(&self, sec: usize, off: u64, buf: &mut [u8]) -> Result<()> {
        self.read_unchecked(sec, off, buf)?;
        match &self.sec(sec)?.check {
            Some(k) => k.read(self, sec, off, buf),
            None => Ok(()),
        }
    }

    /// read_raw without the section's own check (the check's reads)
    pub fn read_unchecked(&self, sec: usize, off: u64, buf: &mut [u8]) -> Result<()> {
        let section = self.sec(sec)?;
        if section.crypt_type == CRYPT_BKTR || section.bktr.is_some() {
            self.bktr_read(sec, off, buf)
        } else {
            self.plain_read(sec, off, buf)
        }
    }

    /// Cutting a read of [.., want) of a section (want <= limit) in pieces for several threads: an end at or after `want` that does not split what is decoded
    /// whole, an LZ4 block or a compressed NCA's, when there is one before `limit`; else `want`. `off`: where the piece begins
    #[allow(dead_code)] // the importer's
    pub fn piece_end(&self, sec: usize, off: u64, want: u64, limit: u64) -> u64 {
        let Ok(s) = self.sec(sec) else {
            return want;
        };
        if want >= limit {
            return want;
        }
        if !s.compressed && s.sparse.is_none() && s.crypt_type != CRYPT_BKTR {
            let Some(end) = self.file.unit_end(s.off + want) else {
                return want;
            };
            let mut end = end.saturating_sub(s.off);
            if let Some((at, block)) = s.check.as_ref().map(|k| k.blocks()) {
                if end > off + u64::from(block) && end >= at {
                    end -= (end - at) & (u64::from(block) - 1); // whole hash blocks: one across two pieces is read twice
                }
            }
            return end.min(limit);
        }
        let Some(c) = s.comp.as_ref().filter(|_| want > s.data_off) else {
            return want;
        };
        let v = want - s.data_off;
        match find_by_start(&c.e, v, |x| x.virt) {
            Some(e) if v < e.end && e.kind == 3 && v != e.virt => {
                s.data_off.saturating_add(e.end).min(limit)
            }
            _ => want,
        }
    }

    /// Where bytes [off, off + size) of a patch section lie in its base's section, when they are one unbroken run of the base's bytes
    #[allow(dead_code)] // the importer's
    pub fn base_offset(&self, sec: usize, off: u64, size: u64) -> Option<u64> {
        let s = self.sec(sec).ok()?;
        let b = s.bktr.as_ref().filter(|_| size != 0)?;
        let (_, base, base_sec) = self.base.as_ref().filter(|x| x.0 == sec)?;
        if s.compressed || base.sec(*base_sec).ok()?.compressed {
            return None; // the relocations map compressed bytes, not the files'
        }
        maps_raw::to_base(&b.r, off, size)
    }

    /// Whether `base` is the NCA this one's patch section reads from
    #[allow(dead_code)] // the importer's
    pub fn patches(&self, base: &Arc<Nca>) -> bool {
        self.base.as_ref().is_some_and(|b| Arc::ptr_eq(&b.1, base))
    }

    /// Where the NCA's byte `at` lies in its file, which a damaged table may put anywhere
    fn place(&self, at: u64) -> Result<u64> {
        self.base_off
            .checked_add(at)
            .ok_or_else(|| NxError(format!("{}: offset {at:#x} is outside the file", self.id)))
    }

    fn raw_read(&self, at: u64, buf: &mut [u8]) -> Result<()> {
        Ok(self.file.read_at(self.place(at)?, buf)?)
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
            CRYPT_NONE => self.raw_read(abs, buf),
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
                    CRYPT_NONE => self.raw_read(abs, part)?,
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
        let no_base = || {
            NxError(format!(
                "{}: patch section {sec} has no base (the base game's NSP/XCI is needed)",
                self.id
            ))
        };
        let b = s.bktr.as_ref().ok_or_else(no_base)?;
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
                let base = self.base.as_ref().filter(|x| x.0 == sec);
                let (_, base, base_sec) = base.ok_or_else(|| {
                    NxError(format!("{}: patch section {sec} has no base", self.id))
                })?;
                base.read_raw(*base_sec, phys, part)?; // the base's raw bytes: its compression is the patched image's to undo
            } else if s.crypt_type == CRYPT_NONE {
                self.plain_read(sec, phys, part)?;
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
        let mut src = Vec::new(); // one for every block of this read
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
                    let mut decode = |to: &mut [u8]| {
                        src.resize(e.psize as usize, 0);
                        self.read_raw(sec, s.data_off + e.phys, &mut src)?;
                        if !decode_lz4(&src, to) {
                            return Err(NxError(format!(
                                "{}: section {sec}: LZ4 block at {} does not decompress to {vs} bytes",
                                self.id, e.phys
                            )));
                        }
                        Ok(())
                    };
                    if k == vs {
                        decode(part)?; // all of it is asked for: straight into the caller's buffer
                    } else {
                        let hit = shard(c.id, i).get(c.id, i);
                        let blk = match hit {
                            Some(b) => b,
                            None => {
                                let mut out = vec![0u8; vs];
                                decode(&mut out)?;
                                let b = Arc::new(out);
                                shard(c.id, i).put(c.id, i, b.clone());
                                b
                            }
                        };
                        part.copy_from_slice(&blk[at..at + k]);
                    }
                }
            }
            buf = rest;
            voff += k as u64;
        }
        Ok(())
    }

    /// The NCA's bytes at `abs` decrypted with counter template `tmpl` and the counter of position `cabs` (a sparse section's data lies elsewhere in
    /// the body than the position its counter counts; the two differ by a multiple of 16) into buf. The 16-byte blocks that cover the range are one read:
    /// a block the range begins inside, the whole blocks straight into buf, a block it ends inside
    fn ctr_read(
        &self,
        key: &([u8; 16], Aes128Key),
        tmpl: &[u8; 16],
        abs: u64,
        cabs: u64,
        buf: &mut [u8],
    ) -> Result<()> {
        if (abs ^ cabs) & 15 != 0 {
            return Err(NxError(format!(
                "{}: data at {} with the counter of {}: not 16-byte aligned to each other",
                self.id,
                Hex(abs),
                Hex(cabs)
            )));
        }
        if buf.is_empty() {
            return Ok(());
        }
        if abs == cabs && self.file.read_plain(&key.0, tmpl, self.place(abs)?, buf)? {
            return Ok(()); // held decrypted, with this very key and counter
        }
        let skip = (abs & 15) as usize;
        let head = if skip > 0 {
            (16 - skip).min(buf.len())
        } else {
            0
        };
        let (first, rest) = buf.split_at_mut(head);
        let (mid, last) = rest.split_at_mut(rest.len() & !15);
        let (mut hb, mut tb) = ([0u8; 16], [0u8; 16]);
        let mut pieces = [
            IoSliceMut::new(&mut hb),
            IoSliceMut::new(mid),
            IoSliceMut::new(&mut tb),
        ];
        let from = usize::from(head == 0);
        let to = if last.is_empty() { 2 } else { 3 };
        let at = self.place(abs - skip as u64)?;
        self.file.read_pieces(at, &mut pieces[from..to])?;
        let (mid_at, last_at) = (cabs + head as u64, cabs + (head + mid.len()) as u64);
        if head > 0 {
            ctr_apply(&key.1, ctr_for(tmpl, cabs - skip as u64), &mut hb);
            first.copy_from_slice(&hb[skip..skip + head]);
        }
        ctr_apply(&key.1, ctr_for(tmpl, mid_at), mid);
        if !last.is_empty() {
            ctr_apply(&key.1, ctr_for(tmpl, last_at), &mut tb);
            last.copy_from_slice(&tb[..last.len()]);
        }
        Ok(())
    }

    /// The files of a PFS0 section: (name, offset in the section, size), sorted by name
    pub fn pfs0_files(&self, sec: usize) -> Result<Vec<(String, u64, u64)>> {
        let text = |b: Vec<u8>| String::from_utf8_lossy(&b).into_owned();
        let all = self.pfs0_entries(sec)?.into_iter();
        let mut out: Vec<_> = all.map(|(n, off, size)| (text(n), off, size)).collect();
        out.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        Ok(out)
    }

    /// The same as the section has them
    pub fn pfs0_entries(&self, sec: usize) -> Result<Vec<(Vec<u8>, u64, u64)>> {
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
                n.to_vec(),
                data.checked_add(u64le(e, 0))
                    .ok_or_else(|| NxError(format!("{}: PFS0 entry out of range", self.id)))?,
                u64le(e, 8),
            ));
        }
        Ok(out)
    }
}

/// An LZ4 block into `out`: whether it fills it
fn decode_lz4(src: &[u8], out: &mut [u8]) -> bool {
    let (p, n) = (out.as_mut_ptr().cast::<MaybeUninit<u8>>(), out.len());
    // SAFETY: the slice's own bytes; the decoder only writes initialized ones into it
    let to = unsafe { std::slice::from_raw_parts_mut(p, n) };
    lz4_raw::decode(src, to) == Ok(n)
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

    /// One plain section, whose fs header `fill` completes: what the open and `prepare` say
    fn damaged(fill: impl Fn(&mut [u8])) -> String {
        use super::super::crypto::xts_encrypt;
        let n = testdump::nca(
            0,
            1,
            [0; 16],
            &[Sec {
                fs_type: 0xFF,
                crypt_type: CRYPT_NONE,
                data_off: 0,
                bytes: vec![0; 0x20000 - 0xC00],
            }],
        );
        let (k1, k2) = xts_keys(&testdump::HEADER_KEY);
        let mut n = n;
        xts_decrypt(&k1, &k2, 0, 0x200, &mut n[..0xC00]);
        fill(&mut n[0x400..0x600]);
        xts_encrypt(&k1, &k2, 0, 0x200, &mut n[..0xC00]);
        let opened = open(testdump::nsp(&[("t.nca", &n)]), "t.nca", &testdump::keys());
        let said = opened.and_then(|mut n| n.prepare(0));
        said.err().map_or("it opened".into(), |e| e.0)
    }

    #[test]
    fn sums_of_a_damaged_header_that_wrap_are_refused() {
        let size = 0x20000u64;
        // the table's place from the body's, and the body's place; both sums end inside the NCA once they wrap
        for (base, at, says) in [
            (
                0xC00,
                0u64.wrapping_sub(0x4C00),
                "sparse table out of bounds",
            ),
            (0u64.wrapping_sub(0x4000), 0, "sparse table out of bounds"),
            (0xC00, size - 0xC00 - 0x7FFF, "sparse table out of bounds"), // one byte past the end
            (
                0xC00,
                size - 0xC00 - 0x8000,
                "bad sparse table (0 entry sets",
            ), // up to the end: read
        ] {
            let got = damaged(|fh| {
                fh[0x148..0x150].copy_from_slice(&at.to_le_bytes());
                fh[0x150..0x158].copy_from_slice(&0x8000u64.to_le_bytes());
                fh[0x158..0x15C].copy_from_slice(b"BKTR");
                (fh[0x15C], fh[0x160]) = (1, 1);
                fh[0x168..0x170].copy_from_slice(&base.to_le_bytes());
            });
            assert!(got.contains(says), "{got}");
        }
        // counts whose entry sets, rounded up, wrapped to 0: 128 GiB were asked for
        for (count, says) in [
            (u32::MAX, "4294967295 compression entries (not supported)"),
            (
                u32::MAX - 680,
                "4294966615 compression entries (not supported)",
            ),
            (1, "compression table root has 0 entry sets, expected 1"),
        ] {
            let got = damaged(|fh| {
                fh[0x180..0x188].copy_from_slice(&0x8000u64.to_le_bytes());
                fh[0x188..0x18C].copy_from_slice(b"BKTR");
                fh[0x18C] = 1;
                fh[0x190..0x194].copy_from_slice(&count.to_le_bytes());
            });
            assert!(got.contains(says), "{got}");
        }
    }

    #[test]
    fn an_lz4_block_fills_its_room() {
        let block = [0x21, b'a', b'b', 2, 0]; // two letters, and a match that overlaps itself
        let mut out = [0; 7];
        assert!(decode_lz4(&block, &mut out) && &out == b"abababa");
        assert!(!decode_lz4(&block, &mut [0; 6]) && !decode_lz4(&block, &mut [0; 8]));
        assert!(!decode_lz4(&[0xf0, 255], &mut out) && !decode_lz4(&[0, 0, 0], &mut out));
    }

    /// The blocks of a closed section leave the store, whose size holds whatever it is given
    #[test]
    fn the_block_store_keeps_its_size() {
        let mut s = Shard::NEW;
        for i in 0..1000 {
            s.put(7, i, Arc::new(vec![0; 40 << 10]));
            assert!(s.held <= SHARD_BYTES && s.get(7, i).is_some());
        }
        assert!(s.get(7, 0).is_none() && s.items.len() == SHARD_BYTES / (40 << 10));
        s.put(7, 5000, Arc::new(vec![0; 3 * SHARD_BYTES]));
        assert_eq!((s.items.len(), s.held), (1, 3 * SHARD_BYTES));
        for i in 0..1000 {
            s.put(8, i, Arc::new(vec![0; 16]));
        }
        assert_eq!((s.items.len(), s.held), (SHARD_ITEMS, 16 * SHARD_ITEMS));

        let c = |id| Comp {
            e: vec![],
            total: 0,
            id,
        };
        let (a, b) = (c(u64::MAX), c(u64::MAX - 1));
        for i in 0..20 {
            for c in [&a, &b] {
                shard(c.id, i).put(c.id, i, Arc::new(vec![1; 100]));
            }
        }
        drop(a);
        assert!((0..20).all(|i| shard(u64::MAX, i).get(u64::MAX, i).is_none()));
        assert!(shard(b.id, 3).get(b.id, 3).is_some());
    }

    /// Sparse section 0 of an NCA: `data`'s halves with zeros between; the first half's entry says it lies at `first` (0: where it does)
    fn sparse_nca(data: &[u8], first: u64, crypt_type: u8) -> Vec<u8> {
        // virtual 0..0x200 from body 0, 0x200..0x400 zeros (the update's), 0x400..0x600 from body 0x200: each decrypted with its virtual position's
        // counter; the table after the data, with the section's counter whose generation half is the sparse generation << 16
        use super::super::crypto::xts_encrypt;
        let (pbase, toff, generation) = (0xC00u64, 0x400u64, 7u16);
        let tmpl_hi = 0x0102_0304_0506_0708u64;
        let mut tmpl = [0u8; 16];
        tmpl[..8].copy_from_slice(&tmpl_hi.to_be_bytes());
        let key = Aes128Key::new(&testdump::BODY_KEY);
        let mut body = data.to_vec();
        ctr_apply(&key, ctr_for(&tmpl, 0xC00), &mut body[..0x200]); // virtual 0 at section offset 0xC00
        ctr_apply(&key, ctr_for(&tmpl, 0xC00 + 0x400), &mut body[0x200..]); // virtual 0x400
        let mut table = vec![0u8; 0x8000];
        table[4..8].copy_from_slice(&1u32.to_le_bytes());
        table[8..16].copy_from_slice(&0x600u64.to_le_bytes());
        let set = &mut table[0x4000..];
        set[4..8].copy_from_slice(&3u32.to_le_bytes());
        set[8..16].copy_from_slice(&0x600u64.to_le_bytes());
        for (j, (virt, phys, patch)) in [(0u64, first, 0u32), (0x200, 0, 1), (0x400, 0x200, 0)]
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
        if crypt_type == CRYPT_CTR {
            ctr_apply(&key, ctr_for(&gtmpl, pbase + toff), &mut table);
        }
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
        hdr[fh + 4] = crypt_type;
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
        hdr
    }

    #[test]
    fn a_sparse_section() {
        let data: Vec<u8> = (0..0x400u32).map(|i| (i * 13 + 1) as u8).collect();
        let hdr = sparse_nca(&data, 0, CRYPT_CTR);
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

    /// An entry 16 bytes before 2^64: past it once the NCA's place in its file is added. A whole block, the end of one, the start of one, and plain bytes
    #[test]
    fn a_sparse_entry_that_wraps() {
        let first = u64::MAX - 0xF - 0xC00;
        for (crypt_type, off, len) in [
            (CRYPT_CTR, 0, 16),
            (CRYPT_CTR, 3, 13),
            (CRYPT_CTR, 0, 5),
            (CRYPT_NONE, 0, 16),
        ] {
            let nca = sparse_nca(&[0; 0x400], first, crypt_type);
            let nca = open(
                testdump::nsp(&[("s.nca", &nca)]),
                "s.nca",
                &testdump::keys(),
            )
            .unwrap();
            let e = nca.read(0, off, &mut vec![0; len]).unwrap_err();
            assert!(
                e.0.contains("0xfffffffffffffff0 is outside the file"),
                "{e}"
            );
        }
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
