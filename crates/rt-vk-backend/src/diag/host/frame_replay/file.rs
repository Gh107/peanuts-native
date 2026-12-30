// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The capture's file, its header and the settings in it.

use super::*;

/// `PnNvnCapChunk`
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct ChunkHead {
    pub(super) tag: u32,
    pub(super) codec: u32,
    pub(super) raw: u64,
    pub(super) stored: u64,
    pub(super) submit: u32,
    pub(super) pad: u32,
}

/// A chunk and its bytes, which stay and are decoded where they lie.
#[derive(Clone, Copy)]
pub(super) struct Chunk {
    pub(super) tag: u32,
    pub(super) submit: u32,
    pub(super) at: *mut u8,
    pub(super) size: usize,
}

/// The text of `key \t value` lines: chain, commit, title, build, frame, `DM_*` settings, format.
pub(super) const HEAD: u32 = tag(b"HEAD");
/// The text of the record layout's fingerprint (`pn_nvn_cap_layout`): a replayer built with another one refuses the capture.
pub(super) const LAYT: u32 = tag(b"LAYT");
/// Text: the replay's state set outside records (texture pool size, origin, depth mode).
pub(super) const STAT: u32 = tag(b"STAT");
/// One memory region: [`RegionHead`] and its bytes.
pub(super) const REGN: u32 = tag(b"REGN");
/// The replay's pool list (`gpb_pool_add`): an encoded address and a size each.
pub(super) const PADD: u32 = tag(b"PADD");
/// Region bytes that changed before a submit: [`ChangeHead`] and the bytes, one after the other.
pub(super) const PDIF: u32 = tag(b"PDIF");
/// Memory pools: [`PoolRow`].
pub(super) const POBJ: u32 = tag(b"POBJ");
/// Texture objects the records name: the index, a zero, and the texture with its pointers encoded.
pub(super) const TOBJ: u32 = tag(b"TOBJ");
/// Programs: [`ProgramRow`].
pub(super) const PROG: u32 = tag(b"PROG");
/// Descriptor pools: [`DescPoolRow`].
pub(super) const DPOL: u32 = tag(b"DPOL");
/// The count of sync objects.
pub(super) const SYNC: u32 = tag(b"SYNC");
/// Texture registry entries, all at submit 0, changed ones later: [`TextureRow`].
pub(super) const TREG: u32 = tag(b"TREG");
/// Sampler registry entries: [`SamplerRow`].
pub(super) const SREG: u32 = tag(b"SREG");
/// How the replay holds each texture the frame reaches: [`KindRow`], whose bit 0 is a live one, bit 1 one the CPU writes.
pub(super) const TKND: u32 = tag(b"TKND");
/// The contents of a texture that has them only on the GPU: [`ContentsHead`], a [`PnVkbCapSub`] per level and slice, their bytes.
pub(super) const TPIX: u32 = tag(b"TPIX");
/// One command segment of a submit: its index, its length, its bytes.
pub(super) const SEGM: u32 = tag(b"SEGM");
/// A submit: how many handles it has, and the segment of each.
pub(super) const SUBM: u32 = tag(b"SUBM");
/// The present: [`PnVkbCapPresent`].
pub(super) const PRES: u32 = tag(b"PRES");
/// After the frame: every region's 4 KiB block hashes as the live run left them: the region, how many, and a [`hash`] each.
pub(super) const PHSH: u32 = tag(b"PHSH");
/// The presented frame's pixels as the live run read them, for a pixel comparison; optional.
pub(super) const LPIX: u32 = tag(b"LPIX");
pub(super) const END: u32 = tag(b"END ");

impl Chunk {
    pub(super) fn bytes(&self) -> &'static [u8] {
        // SAFETY: the chunk's own memory, which stays; what is written into it is a row of its own, read through `row`.
        unsafe { std::slice::from_raw_parts(self.at, self.size) }
    }

    /// The word at a byte offset inside the chunk.
    pub(super) fn word(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.bytes()[at..at + 4].try_into().unwrap())
    }

    /// Where the rows of `T` lie, `skip` bytes before each.
    pub(super) fn rows<T: 'static>(&self, skip: usize) -> impl Iterator<Item = *mut T> + use<T> {
        let (at, step) = (self.at, skip + size_of::<T>());
        // SAFETY: inside the chunk.
        (0..self.size / step).map(move |i| unsafe { at.add(i * step + skip).cast() })
    }

    /// A row that lies somewhere, as it is now.
    pub(super) fn head<T: Copy>(&self) -> T {
        // SAFETY: the callers check the chunk's size; its rows are plain numbers.
        unsafe { self.at.cast::<T>().read_unaligned() }
    }
}

/// The file's chunks: 16 bytes at its start (`NVNCAP`, the version), then a [`ChunkHead`] and its bytes each. Submit 0 is the state
/// at the frame's first submission (pools, objects, registries, texture contents); submit k carries what changed before the k-th
/// submission, and its command segments. An address in them is a region and an offset (0xCA in the top byte, 20 bits of region, 36
/// of offset), a pointer an object's kind and index (0xC0 + the kind in the top byte).
///
/// The file is mapped (private: decoding writes into the chunks); chunks of up to 16 MB are copied out, aligned, the
/// large ones (pool bytes, texture contents) are read in place.
pub(super) fn chunks(path: &Path) -> Vec<Chunk> {
    let name = path.display();
    let Ok(file) = std::fs::File::open(path) else {
        fail!("{name}: cannot read");
    };
    let size = file.metadata().map_or(0, |m| m.len() as usize);
    let map = |size| {
        use std::os::fd::AsRawFd;
        let (access, flags) = (libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE);
        // SAFETY: a new mapping of the whole file, for the life of the process.
        unsafe { libc::mmap(null_mut(), size, access, flags, file.as_raw_fd(), 0) }
    };
    let at = if size >= 16 {
        map(size)
    } else {
        libc::MAP_FAILED
    };
    if at == libc::MAP_FAILED {
        fail!("{name}: cannot map");
    }
    let at = at.cast::<u8>();
    // SAFETY: the mapping and its size; what follows stays inside it.
    unsafe {
        let start = std::slice::from_raw_parts(at, 16);
        if &start[..8] != b"NVNCAP\0\0" || start[8..12] != VERSION.to_le_bytes() {
            fail!("{name}: not a capture of format {VERSION}");
        }
        libc::madvise(at.cast(), size, libc::MADV_SEQUENTIAL);
        let (mut found, mut pos) = (vec![], 16);
        loop {
            if pos + size_of::<ChunkHead>() > size {
                fail!("{name}: truncated at byte {pos} (the capture did not finish)");
            }
            let c = at.add(pos).cast::<ChunkHead>().read_unaligned();
            pos += size_of::<ChunkHead>();
            if c.tag == END {
                return found;
            }
            if c.stored > (size - pos) as u64 {
                fail!("{name}: corrupt chunk at byte {pos}");
            }
            if c.codec != 0 || c.stored != c.raw {
                fail!(
                    "{name}: a compressed chunk (a Mac capture?): this replayer reads Android captures"
                );
            }
            let mut d = at.add(pos);
            let raw = c.raw as usize;
            if raw <= 16 << 20 {
                let copy = vec![0u64; raw.div_ceil(8).max(1)]
                    .leak()
                    .as_mut_ptr()
                    .cast::<u8>();
                copy.copy_from_nonoverlapping(d, raw);
                d = copy;
            }
            found.push(Chunk {
                tag: c.tag,
                submit: c.submit,
                at: d,
                size: raw,
            });
            pos += raw;
        }
    }
}

/// A value of the header's `key \t value` lines.
pub(super) fn value<'a>(head: &'a [u8], key: &str) -> Option<&'a [u8]> {
    head.split(|c| *c == b'\n')
        .find_map(|l| l.strip_prefix(key.as_bytes())?.strip_prefix(b"\t"))
}

pub(super) fn shown(head: &[u8], key: &str, or: &str) -> String {
    value(head, key).map_or(or.into(), |v| String::from_utf8_lossy(v).into_owned())
}

/// As C's `atoi`.
pub(super) fn number(s: &[u8]) -> c_int {
    strtol(s, &mut 0)
}

/// The live run's `DM_*` settings, so the replay takes the same paths; a setting given to the replayer wins. The app's own folders,
/// input and watchdogs stay out.
pub(super) fn apply_env(head: &[u8]) {
    const SKIP: [&[u8]; 18] = [
        b"DM_NVN_SHOT",
        b"DM_NVN_TSV",
        b"DM_KEYS",
        b"DM_CTL",
        b"DM_WINDOW",
        b"DM_TEMP",
        b"DM_SAVE",
        b"DM_ROOT",
        b"DM_ROMFS",
        b"DM_AOC_DIR",
        b"DM_WATCH",
        b"DM_VK_PCACHE",
        b"DM_VK_SHLIB",
        b"DM_BUILD_COMMIT",
        b"DM_REC",
        b"DM_OVERLAY",
        b"DM_VK_FG",
        b"DM_LSFG",
    ];
    for line in head.split(|c| *c == b'\n') {
        let Some(set) = line.strip_prefix(b"env\t") else {
            continue;
        };
        let Some(eq) = set.iter().position(|c| *c == b'=') else {
            continue;
        };
        let (key, value) = (&set[..eq], &set[eq + 1..]);
        let left_out =
            SKIP.iter().any(|s| key.starts_with(s)) || key.starts_with(b"DM_VK_PSO_ASYNC");
        if !left_out {
            set_unset(OsStr::from_bytes(key), OsStr::from_bytes(value));
        }
    }
}

/// Sets a variable that is not set.
pub(super) fn set_unset(key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) {
    if std::env::var_os(&key).is_none() {
        set(key, value);
    }
}

pub(super) fn set(key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) {
    // SAFETY: before the replay's threads start; nothing else reads the environment meanwhile.
    unsafe { std::env::set_var(key, value) };
}
