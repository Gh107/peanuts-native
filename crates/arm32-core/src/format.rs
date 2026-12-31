// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! AOT artifact format v1 (`PNA32XL\0`, arm32.md §6) and deterministic indirect-branch hash table builder
//! (arm32.md §5.1).
//!
//! Prepare (`arm32-xlate`) writes artifacts; the runtime (`rt-arm32`) parses and validates them with
//! [`ArtifactView::parse`], [`ArtifactView::verify_modules`] and [`ArtifactView::verify_options`], then builds the in-memory hash table via
//! [`build_hash_table`].

use core::fmt;

use sha2::{Digest, Sha256};

/// Magic bytes at offset `0x000` of an artifact file.
pub const ARTIFACT_MAGIC: [u8; 8] = *b"PNA32XL\0";
/// Artifact container format version (`format_version`).
pub const ARTIFACT_FORMAT: u32 = 1;
/// Size of the fixed artifact header in bytes.
pub const HEADER_SIZE: u32 = 0x80;
/// Runtime/translator ABI version (arm32.md §2, §3, §5).
pub const XLATE_ABI: u32 = 1;
/// Translator output revision; bump on any change to emitted code or layout.
pub const XLATE_REVISION: u32 = 10;
/// Alignment of the `CODE` section in bytes (16 KiB-page safe).
pub const CODE_ALIGN: u32 = 0x4000;
/// Required alignment of non-`CODE` sections in bytes.
pub const SECTION_ALIGN: usize = 16;
/// Header flag bit indicating the artifact contains T32 code.
pub const FLAG_HAS_T32: u32 = 1;
/// Size of the SHA-256 trailer in bytes.
pub const TRAILER_SIZE: usize = 32;
/// Size of one section table entry in bytes.
pub const SECTION_ENTRY_SIZE: usize = 24;
/// Number of sections in artifact v1.
pub const SECTION_COUNT: usize = 8;

/// Multiplicative hash constant for the indirect-branch table (arm32.md §5.1).
pub const HASH_MUL: u32 = 0x9E37_79B1;
/// Maximum probe window length (and overflow slot count) for the hash table.
pub const HASH_PROBES: usize = 8;
/// Minimum power-of-two base slot count `N` for the hash table.
pub const HASH_MIN_SLOTS: usize = 1024;
/// Empty-slot sentinel key.
pub const EMPTY_KEY: u64 = u64::MAX;

/// Computes the SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().into()
}

/// The `options_digest` of a translation (arm32.md §6.1): SHA-256 of `b"PNA32OPT"`, then as `u32`s the encoding
/// version (1), `max_block_insns` and the number of HLE bindings, then each binding, sorted by name: the name's length
/// as a `u32`, its bytes and the binding's id. A binding counts by its name and its id; its key comes from the
/// modules, which `input_digest` covers. Repeated identical bindings count once.
pub fn options_digest(max_block_insns: u32, hle: &[(&str, u32)]) -> [u8; 32] {
    let mut bindings = hle.to_vec();
    bindings.sort_unstable();
    bindings.dedup();
    let mut h = Sha256::new();
    h.update(b"PNA32OPT");
    for v in [1, max_block_insns, bindings.len() as u32] {
        h.update(v.to_le_bytes());
    }
    for (name, id) in bindings {
        h.update((name.len() as u32).to_le_bytes());
        h.update(name.as_bytes());
        h.update(id.to_le_bytes());
    }
    h.finalize().into()
}

/// Artifact section kinds, in ascending order (arm32.md §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum SectionKind {
    Modules = 1,
    Layout = 2,
    Code = 3,
    Entries = 4,
    Revmap = 5,
    Fallback = 6,
    Hle = 7,
    Strings = 8,
}

impl SectionKind {
    pub const ALL: [SectionKind; SECTION_COUNT] = [
        SectionKind::Modules,
        SectionKind::Layout,
        SectionKind::Code,
        SectionKind::Entries,
        SectionKind::Revmap,
        SectionKind::Fallback,
        SectionKind::Hle,
        SectionKind::Strings,
    ];

    pub const fn entry_size(self) -> u32 {
        match self {
            SectionKind::Modules => 64,
            SectionKind::Layout => 16,
            SectionKind::Code => 1,
            SectionKind::Entries => 8,
            SectionKind::Revmap => 12,
            SectionKind::Fallback => 8,
            SectionKind::Hle => 12,
            SectionKind::Strings => 1,
        }
    }

    pub const fn from_u32(v: u32) -> Option<SectionKind> {
        match v {
            1 => Some(SectionKind::Modules),
            2 => Some(SectionKind::Layout),
            3 => Some(SectionKind::Code),
            4 => Some(SectionKind::Entries),
            5 => Some(SectionKind::Revmap),
            6 => Some(SectionKind::Fallback),
            7 => Some(SectionKind::Hle),
            8 => Some(SectionKind::Strings),
            _ => None,
        }
    }
}

/// Artifact header (`0x80` bytes, little-endian, arm32.md §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub magic: [u8; 8],
    pub format_version: u32,
    pub header_size: u32,
    pub xlate_abi: u32,
    pub xlate_revision: u32,
    pub flags: u32,
    pub module_count: u32,
    pub input_digest: [u8; 32],
    pub options_digest: [u8; 32],
    pub section_count: u32,
    pub code_align: u32,
    pub total_size: u64,
}

impl Header {
    pub fn to_bytes(self) -> [u8; HEADER_SIZE as usize] {
        let mut b = [0u8; HEADER_SIZE as usize];
        b[0x00..0x08].copy_from_slice(&self.magic);
        put_u32(&mut b, 0x08, self.format_version);
        put_u32(&mut b, 0x0C, self.header_size);
        put_u32(&mut b, 0x10, self.xlate_abi);
        put_u32(&mut b, 0x14, self.xlate_revision);
        put_u32(&mut b, 0x18, self.flags);
        put_u32(&mut b, 0x1C, self.module_count);
        b[0x20..0x40].copy_from_slice(&self.input_digest);
        b[0x40..0x60].copy_from_slice(&self.options_digest);
        put_u32(&mut b, 0x60, self.section_count);
        put_u32(&mut b, 0x64, self.code_align);
        put_u64(&mut b, 0x68, self.total_size);
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<Header> {
        if b.len() < HEADER_SIZE as usize {
            return None;
        }
        let mut magic = [0u8; 8];
        magic.copy_from_slice(&b[0x00..0x08]);
        let mut input_digest = [0u8; 32];
        input_digest.copy_from_slice(&b[0x20..0x40]);
        let mut options_digest = [0u8; 32];
        options_digest.copy_from_slice(&b[0x40..0x60]);
        if b[0x70..0x80].iter().any(|&x| x != 0) {
            return None;
        }
        Some(Header {
            magic,
            format_version: get_u32(b, 0x08),
            header_size: get_u32(b, 0x0C),
            xlate_abi: get_u32(b, 0x10),
            xlate_revision: get_u32(b, 0x14),
            flags: get_u32(b, 0x18),
            module_count: get_u32(b, 0x1C),
            input_digest,
            options_digest,
            section_count: get_u32(b, 0x60),
            code_align: get_u32(b, 0x64),
            total_size: get_u64(b, 0x68),
        })
    }
}

/// One 24-byte section table entry (arm32.md §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionEntry {
    pub kind: u32,
    pub entry_size: u32,
    pub offset: u64,
    pub size: u64,
}

impl SectionEntry {
    pub fn to_bytes(self) -> [u8; SECTION_ENTRY_SIZE] {
        let mut b = [0u8; SECTION_ENTRY_SIZE];
        put_u32(&mut b, 0x00, self.kind);
        put_u32(&mut b, 0x04, self.entry_size);
        put_u64(&mut b, 0x08, self.offset);
        put_u64(&mut b, 0x10, self.size);
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<SectionEntry> {
        if b.len() < SECTION_ENTRY_SIZE {
            return None;
        }
        Some(SectionEntry {
            kind: get_u32(b, 0x00),
            entry_size: get_u32(b, 0x04),
            offset: get_u64(b, 0x08),
            size: get_u64(b, 0x10),
        })
    }
}

/// One 64-byte `MODULES` record (arm32.md §6.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModuleRecord {
    pub file_sha256: [u8; 32],
    pub guest_base: u32,
    pub image_size: u32,
    pub text_off: u32,
    pub text_size: u32,
    pub flags: u32,
    pub name_off: u32,
}

impl ModuleRecord {
    pub fn to_bytes(self) -> [u8; 64] {
        let mut b = [0u8; 64];
        b[0x00..0x20].copy_from_slice(&self.file_sha256);
        put_u32(&mut b, 0x20, self.guest_base);
        put_u32(&mut b, 0x24, self.image_size);
        put_u32(&mut b, 0x28, self.text_off);
        put_u32(&mut b, 0x2C, self.text_size);
        put_u32(&mut b, 0x30, self.flags);
        put_u32(&mut b, 0x34, self.name_off);
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<ModuleRecord> {
        if b.len() < 64 {
            return None;
        }
        let mut file_sha256 = [0u8; 32];
        file_sha256.copy_from_slice(&b[0x00..0x20]);
        Some(ModuleRecord {
            file_sha256,
            guest_base: get_u32(b, 0x20),
            image_size: get_u32(b, 0x24),
            text_off: get_u32(b, 0x28),
            text_size: get_u32(b, 0x2C),
            flags: get_u32(b, 0x30),
            name_off: get_u32(b, 0x34),
        })
    }
}

/// Guest address-space region kinds (arm32.md §6.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum RegionKind {
    Module = 1,
    Heap = 2,
    Alias = 3,
    Stack = 4,
    Tls = 5,
    Aux = 6,
    HleToken = 7,
    HostBlob = 8,
    VulkanPlaced = 9,
    NroSlack = 10,
    Guard = 11,
}

impl RegionKind {
    pub const fn from_u32(v: u32) -> Option<RegionKind> {
        match v {
            1 => Some(RegionKind::Module),
            2 => Some(RegionKind::Heap),
            3 => Some(RegionKind::Alias),
            4 => Some(RegionKind::Stack),
            5 => Some(RegionKind::Tls),
            6 => Some(RegionKind::Aux),
            7 => Some(RegionKind::HleToken),
            8 => Some(RegionKind::HostBlob),
            9 => Some(RegionKind::VulkanPlaced),
            10 => Some(RegionKind::NroSlack),
            11 => Some(RegionKind::Guard),
            _ => None,
        }
    }
}

/// One 16-byte `LAYOUT` record (arm32.md §6.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutRecord {
    pub kind: u32,
    pub base: u32,
    pub size: u32,
    pub perms: u32,
}

impl LayoutRecord {
    pub fn to_bytes(self) -> [u8; 16] {
        let mut b = [0u8; 16];
        put_u32(&mut b, 0x00, self.kind);
        put_u32(&mut b, 0x04, self.base);
        put_u32(&mut b, 0x08, self.size);
        put_u32(&mut b, 0x0C, self.perms);
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<LayoutRecord> {
        if b.len() < 16 {
            return None;
        }
        Some(LayoutRecord {
            kind: get_u32(b, 0x00),
            base: get_u32(b, 0x04),
            size: get_u32(b, 0x08),
            perms: get_u32(b, 0x0C),
        })
    }
}

/// One 8-byte `ENTRIES` record (arm32.md §6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryRecord {
    pub key: u32,
    pub code_off: u32,
}

impl EntryRecord {
    pub fn to_bytes(self) -> [u8; 8] {
        let mut b = [0u8; 8];
        put_u32(&mut b, 0x00, self.key);
        put_u32(&mut b, 0x04, self.code_off);
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<EntryRecord> {
        if b.len() < 8 {
            return None;
        }
        Some(EntryRecord {
            key: get_u32(b, 0x00),
            code_off: get_u32(b, 0x04),
        })
    }
}

/// Kind tag inside a [`RevmapRecord`] (arm32.md §6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum RevmapKind {
    /// First host instruction of a guest instruction.
    Insn = 0,
    /// Stub or veneer (`exit_common`, poll/exit stubs, veneers).
    Stub = 1,
}

/// One 12-byte `REVMAP` record (arm32.md §6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RevmapRecord {
    pub code_off: u32,
    pub key: u32,
    pub it_state: u8,
    pub kind: u8,
}

impl RevmapRecord {
    pub fn to_bytes(self) -> [u8; 12] {
        let mut b = [0u8; 12];
        put_u32(&mut b, 0x00, self.code_off);
        put_u32(&mut b, 0x04, self.key);
        b[0x08] = self.it_state;
        b[0x09] = self.kind;
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<RevmapRecord> {
        if b.len() < 12 {
            return None;
        }
        Some(RevmapRecord {
            code_off: get_u32(b, 0x00),
            key: get_u32(b, 0x04),
            it_state: b[0x08],
            kind: b[0x09],
        })
    }
}

/// One 8-byte `FALLBACK` record (arm32.md §6.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FallbackRecord {
    pub key: u32,
    pub reason: u32,
}

impl FallbackRecord {
    pub fn to_bytes(self) -> [u8; 8] {
        let mut b = [0u8; 8];
        put_u32(&mut b, 0x00, self.key);
        put_u32(&mut b, 0x04, self.reason);
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<FallbackRecord> {
        if b.len() < 8 {
            return None;
        }
        Some(FallbackRecord {
            key: get_u32(b, 0x00),
            reason: get_u32(b, 0x04),
        })
    }
}

/// One 12-byte `HLE` record (arm32.md §6.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HleRecord {
    pub key: u32,
    pub id: u32,
    pub name_off: u32,
}

impl HleRecord {
    pub fn to_bytes(self) -> [u8; 12] {
        let mut b = [0u8; 12];
        put_u32(&mut b, 0x00, self.key);
        put_u32(&mut b, 0x04, self.id);
        put_u32(&mut b, 0x08, self.name_off);
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<HleRecord> {
        if b.len() < 12 {
            return None;
        }
        Some(HleRecord {
            key: get_u32(b, 0x00),
            id: get_u32(b, 0x04),
            name_off: get_u32(b, 0x08),
        })
    }
}

/// One 16-byte indirect-branch hash table slot (arm32.md §5.1).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HashSlot {
    pub key: u64,
    pub host: u64,
}

const _: () = assert!(core::mem::size_of::<HashSlot>() == 16);

/// Why [`build_hash_table`] could not build a table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HashTableError {
    /// Two entries share a key (arm32.md §6.3 requires unique keys); no table size could place them.
    DuplicateKey(u32),
    /// The table needed more memory than could be allocated.
    Alloc,
}

impl fmt::Display for HashTableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HashTableError::DuplicateKey(k) => write!(f, "duplicate hash table key {k:#010x}"),
            HashTableError::Alloc => write!(f, "hash table allocation failed"),
        }
    }
}

impl std::error::Error for HashTableError {}

/// Builds the indirect-branch hash table deterministically from `entries` (arm32.md §5.1).
///
/// Returns `(table, hash_shift)` where `table.len() == N + HASH_PROBES` and `hash_shift == 32 - log2(N)`.
/// Entries are inserted in ascending `key` order regardless of input slice order. Keys must be unique. With
/// unique keys growth ends by `N = 2^32` at the latest, where the hash is a bijection; the allocation is fallible.
pub fn build_hash_table(
    entries: &[EntryRecord],
    code_base: u64,
) -> Result<(Vec<HashSlot>, u32), HashTableError> {
    let mut sorted: Vec<EntryRecord> = entries.to_vec();
    sorted.sort_by_key(|e| e.key);
    if let Some(w) = sorted.windows(2).find(|w| w[0].key == w[1].key) {
        return Err(HashTableError::DuplicateKey(w[0].key));
    }
    let mut n = sorted
        .len()
        .saturating_mul(2)
        .max(HASH_MIN_SLOTS)
        .next_power_of_two();
    loop {
        if n > 1usize << 32 {
            return Err(HashTableError::Alloc);
        }
        let shift = 32 - n.trailing_zeros();
        let len = n.checked_add(HASH_PROBES).ok_or(HashTableError::Alloc)?;
        let mut table: Vec<HashSlot> = Vec::new();
        table
            .try_reserve_exact(len)
            .map_err(|_| HashTableError::Alloc)?;
        table.resize(
            len,
            HashSlot {
                key: EMPTY_KEY,
                host: 0,
            },
        );
        let mut ok = true;
        for e in &sorted {
            let h = (e.key.wrapping_mul(HASH_MUL) >> shift) as usize;
            let mut placed = false;
            for slot in &mut table[h..h + HASH_PROBES] {
                if slot.key == EMPTY_KEY {
                    slot.key = u64::from(e.key);
                    slot.host = code_base.wrapping_add(u64::from(e.code_off));
                    placed = true;
                    break;
                }
            }
            if !placed {
                ok = false;
                break;
            }
        }
        if ok {
            return Ok((table, shift));
        }
        n = n.checked_mul(2).ok_or(HashTableError::Alloc)?;
    }
}

/// Whether `key` is a valid entry key (arm32.md §5.1): A32 keys have bits 1:0 = 00, T32 keys have bit 0 = 1.
const fn valid_key(key: u32) -> bool {
    key & 3 != 2
}

/// Whether a whole 4-byte A64 instruction starts at `off` inside `code_len` bytes of CODE.
fn insn_in(off: u32, code_len: usize) -> bool {
    off % 4 == 0
        && (off as usize)
            .checked_add(4)
            .is_some_and(|end| end <= code_len)
}

/// Errors reported by [`ArtifactView::parse`], [`ArtifactView::verify_modules`] and
/// [`ArtifactView::verify_options`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormatError {
    Truncated,
    BadMagic,
    FormatVersion(u32),
    HeaderSize(u32),
    XlateAbi(u32),
    XlateRevision(u32),
    CodeAlign(u32),
    TotalSize {
        expected: u64,
        actual: u64,
    },
    BadTrailerDigest,
    BadSectionTable,
    BadInputDigest,
    BadModuleCount {
        expected: u32,
        actual: usize,
    },
    ModuleMismatch {
        index: usize,
    },
    /// The artifact was translated with other options than the runtime's (arm32.md §6.2).
    OptionsMismatch,
    BadEntries,
    BadRevmap,
    BadLayout,
    BadFallback,
    BadHle,
    /// A reserved header flag or a reserved field of a record is not zero.
    Reserved,
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormatError::Truncated => write!(f, "artifact truncated"),
            FormatError::BadMagic => write!(f, "bad artifact magic"),
            FormatError::FormatVersion(v) => write!(f, "unsupported format_version {v}"),
            FormatError::HeaderSize(v) => write!(f, "bad header_size {v:#x}"),
            FormatError::XlateAbi(v) => write!(f, "mismatched xlate_abi {v}"),
            FormatError::XlateRevision(v) => write!(f, "mismatched xlate_revision {v}"),
            FormatError::CodeAlign(v) => write!(f, "bad code_align {v:#x}"),
            FormatError::TotalSize { expected, actual } => {
                write!(f, "total_size {expected} != file size {actual}")
            }
            FormatError::BadTrailerDigest => write!(f, "artifact trailer SHA-256 mismatch"),
            FormatError::BadSectionTable => write!(f, "invalid section table"),
            FormatError::BadInputDigest => write!(f, "input_digest does not match MODULES section"),
            FormatError::BadModuleCount { expected, actual } => {
                write!(f, "module count {expected} != {actual}")
            }
            FormatError::ModuleMismatch { index } => {
                write!(f, "module {index} SHA-256 mismatch")
            }
            FormatError::OptionsMismatch => {
                write!(f, "options_digest differs from the runtime's options")
            }
            FormatError::BadEntries => write!(f, "invalid ENTRIES section"),
            FormatError::BadRevmap => write!(f, "invalid REVMAP section"),
            FormatError::BadLayout => write!(f, "invalid LAYOUT section"),
            FormatError::BadFallback => write!(f, "invalid FALLBACK section"),
            FormatError::BadHle => write!(f, "invalid HLE section"),
            FormatError::Reserved => write!(f, "reserved field not zero"),
        }
    }
}

impl std::error::Error for FormatError {}

/// A validated zero-copy view over an artifact byte buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactView<'a> {
    pub header: Header,
    modules_raw: &'a [u8],
    layout_raw: &'a [u8],
    pub code: &'a [u8],
    entries_raw: &'a [u8],
    revmap_raw: &'a [u8],
    fallback_raw: &'a [u8],
    hle_raw: &'a [u8],
    pub strings: &'a [u8],
}

impl<'a> ArtifactView<'a> {
    /// Parses and validates an artifact buffer against the compiled-in format, ABI and revision constants.
    pub fn parse(bytes: &'a [u8]) -> Result<ArtifactView<'a>, FormatError> {
        let min_len = HEADER_SIZE as usize + SECTION_COUNT * SECTION_ENTRY_SIZE + TRAILER_SIZE;
        if bytes.len() < min_len {
            return Err(FormatError::Truncated);
        }
        let header = Header::from_bytes(bytes).ok_or(FormatError::Truncated)?;
        if header.magic != ARTIFACT_MAGIC {
            return Err(FormatError::BadMagic);
        }
        if header.format_version != ARTIFACT_FORMAT {
            return Err(FormatError::FormatVersion(header.format_version));
        }
        if header.header_size != HEADER_SIZE {
            return Err(FormatError::HeaderSize(header.header_size));
        }
        if header.xlate_abi != XLATE_ABI {
            return Err(FormatError::XlateAbi(header.xlate_abi));
        }
        if header.xlate_revision != XLATE_REVISION {
            return Err(FormatError::XlateRevision(header.xlate_revision));
        }
        if header.code_align != CODE_ALIGN {
            return Err(FormatError::CodeAlign(header.code_align));
        }
        if header.total_size != bytes.len() as u64 {
            return Err(FormatError::TotalSize {
                expected: header.total_size,
                actual: bytes.len() as u64,
            });
        }
        let body_end = bytes.len() - TRAILER_SIZE;
        let digest = sha256(&bytes[..body_end]);
        if digest != bytes[body_end..] {
            return Err(FormatError::BadTrailerDigest);
        }
        if header.section_count as usize != SECTION_COUNT {
            return Err(FormatError::BadSectionTable);
        }

        let table_start = HEADER_SIZE as usize;
        let table_end = table_start + SECTION_COUNT * SECTION_ENTRY_SIZE;
        let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(SECTION_COUNT);
        let mut slices: [&'a [u8]; SECTION_COUNT] = [&[]; SECTION_COUNT];
        for (i, expected_kind) in SectionKind::ALL.iter().enumerate() {
            let off = table_start + i * SECTION_ENTRY_SIZE;
            let entry =
                SectionEntry::from_bytes(&bytes[off..]).ok_or(FormatError::BadSectionTable)?;
            if entry.kind != *expected_kind as u32 || entry.entry_size != expected_kind.entry_size()
            {
                return Err(FormatError::BadSectionTable);
            }
            let align = if *expected_kind == SectionKind::Code {
                CODE_ALIGN as usize
            } else {
                SECTION_ALIGN
            };
            let start = usize::try_from(entry.offset).map_err(|_| FormatError::BadSectionTable)?;
            let size = usize::try_from(entry.size).map_err(|_| FormatError::BadSectionTable)?;
            let end = start
                .checked_add(size)
                .ok_or(FormatError::BadSectionTable)?;
            if start < table_end || end > body_end || start % align != 0 {
                return Err(FormatError::BadSectionTable);
            }
            if size % entry.entry_size as usize != 0 {
                return Err(FormatError::BadSectionTable);
            }
            for &(prev_s, prev_e) in &ranges {
                if start < prev_e && prev_s < end {
                    return Err(FormatError::BadSectionTable);
                }
            }
            ranges.push((start, end));
            slices[i] = &bytes[start..end];
        }

        let view = ArtifactView {
            header,
            modules_raw: slices[0],
            layout_raw: slices[1],
            code: slices[2],
            entries_raw: slices[3],
            revmap_raw: slices[4],
            fallback_raw: slices[5],
            hle_raw: slices[6],
            strings: slices[7],
        };

        if header.flags & !FLAG_HAS_T32 != 0 {
            return Err(FormatError::Reserved);
        }
        // CODE holds whole A64 instructions.
        if !view.code.is_empty() && (view.code.len() < 16 || view.code.len() % 4 != 0) {
            return Err(FormatError::BadSectionTable);
        }
        if !view.code.is_empty() && view.code[8..16] != [0; 8] {
            return Err(FormatError::Reserved);
        }
        if view
            .modules_raw
            .chunks_exact(64)
            .any(|m| m[0x38..0x40].iter().any(|&x| x != 0))
        {
            return Err(FormatError::Reserved);
        }
        if view.modules_raw.len() / 64 != header.module_count as usize {
            return Err(FormatError::BadModuleCount {
                expected: header.module_count,
                actual: view.modules_raw.len() / 64,
            });
        }
        if sha256(view.modules_raw) != header.input_digest {
            return Err(FormatError::BadInputDigest);
        }

        // Validate ENTRIES: strictly ascending valid keys, each at a whole instruction inside CODE.
        let code_len = view.code.len();
        let mut prev_key: Option<u32> = None;
        for chunk in view.entries_raw.chunks_exact(8) {
            let e = EntryRecord::from_bytes(chunk).ok_or(FormatError::BadEntries)?;
            if matches!(prev_key, Some(pk) if e.key <= pk)
                || !valid_key(e.key)
                || !insn_in(e.code_off, code_len)
            {
                return Err(FormatError::BadEntries);
            }
            prev_key = Some(e.key);
        }

        // Validate REVMAP: strictly ascending by code_off at whole instructions, known kinds, valid keys, zero
        // padding. Populated CODE starts with the exit_common stub's record at offset 0 (arm32.md §6.3).
        if code_len > 0 && view.revmap_raw.is_empty() {
            return Err(FormatError::BadRevmap);
        }
        let mut prev_off: Option<u32> = None;
        for chunk in view.revmap_raw.chunks_exact(12) {
            let r = RevmapRecord::from_bytes(chunk).ok_or(FormatError::BadRevmap)?;
            match prev_off {
                None if r.code_off != 0 || r.kind != RevmapKind::Stub as u8 => {
                    return Err(FormatError::BadRevmap);
                }
                Some(po) if r.code_off <= po => return Err(FormatError::BadRevmap),
                _ => {}
            }
            let known = r.kind == RevmapKind::Insn as u8 || r.kind == RevmapKind::Stub as u8;
            if !known
                || !valid_key(r.key)
                || !insn_in(r.code_off, code_len)
                || chunk[10..12] != [0, 0]
            {
                return Err(FormatError::BadRevmap);
            }
            prev_off = Some(r.code_off);
        }

        // Validate FALLBACK and HLE: strictly ascending valid keys (arm32.md §6.5, §6.6).
        let ascending_keys = |raw: &[u8], size: usize| {
            let mut prev: Option<u32> = None;
            raw.chunks_exact(size).all(|c| {
                let k = get_u32(c, 0);
                let ok = valid_key(k) && !matches!(prev, Some(p) if k <= p);
                prev = Some(k);
                ok
            })
        };
        if !ascending_keys(view.fallback_raw, 8) {
            return Err(FormatError::BadFallback);
        }
        if !ascending_keys(view.hle_raw, 12) {
            return Err(FormatError::BadHle);
        }

        // Validate LAYOUT: sorted by base, 64 KiB aligned, non-overlapping, within 4 GiB.
        let mut prev_end: u64 = 0;
        let mut prev_base: Option<u32> = None;
        for chunk in view.layout_raw.chunks_exact(16) {
            let l = LayoutRecord::from_bytes(chunk).ok_or(FormatError::BadLayout)?;
            if l.base & 0xFFFF != 0 || l.size & 0xFFFF != 0 {
                return Err(FormatError::BadLayout);
            }
            let end = u64::from(l.base) + u64::from(l.size);
            if end > (1u64 << 32) {
                return Err(FormatError::BadLayout);
            }
            if matches!(prev_base, Some(pb) if l.base < pb) {
                return Err(FormatError::BadLayout);
            }
            if u64::from(l.base) < prev_end {
                return Err(FormatError::BadLayout);
            }
            prev_base = Some(l.base);
            prev_end = end;
        }

        Ok(view)
    }

    /// Checks that the loaded modules match the artifact's count, order and SHA-256 digests (arm32.md §6.2).
    pub fn verify_modules(&self, expected_sha256: &[[u8; 32]]) -> Result<(), FormatError> {
        if expected_sha256.len() != self.header.module_count as usize {
            return Err(FormatError::BadModuleCount {
                expected: self.header.module_count,
                actual: expected_sha256.len(),
            });
        }
        for (i, want) in expected_sha256.iter().enumerate() {
            let rec = self
                .module(i)
                .ok_or(FormatError::ModuleMismatch { index: i })?;
            if &rec.file_sha256 != want {
                return Err(FormatError::ModuleMismatch { index: i });
            }
        }
        Ok(())
    }

    /// Checks that the artifact was translated with the runtime's own options, `expected` being [`options_digest`] of
    /// them (arm32.md §6.2).
    pub fn verify_options(&self, expected: &[u8; 32]) -> Result<(), FormatError> {
        if &self.header.options_digest == expected {
            Ok(())
        } else {
            Err(FormatError::OptionsMismatch)
        }
    }

    pub fn module_count(&self) -> usize {
        self.modules_raw.len() / 64
    }

    pub fn module(&self, index: usize) -> Option<ModuleRecord> {
        if index >= self.module_count() {
            return None;
        }
        ModuleRecord::from_bytes(&self.modules_raw[index * 64..][..64])
    }

    pub fn modules(&self) -> Vec<ModuleRecord> {
        (0..self.module_count())
            .filter_map(|i| self.module(i))
            .collect()
    }

    pub fn layouts(&self) -> Vec<LayoutRecord> {
        self.layout_raw
            .chunks_exact(16)
            .filter_map(LayoutRecord::from_bytes)
            .collect()
    }

    pub fn entries(&self) -> Vec<EntryRecord> {
        self.entries_raw
            .chunks_exact(8)
            .filter_map(EntryRecord::from_bytes)
            .collect()
    }

    pub fn revmap_len(&self) -> usize {
        self.revmap_raw.len() / 12
    }

    pub fn revmap_at(&self, index: usize) -> Option<RevmapRecord> {
        if index >= self.revmap_len() {
            return None;
        }
        RevmapRecord::from_bytes(&self.revmap_raw[index * 12..][..12])
    }

    /// Returns the `REVMAP` entry with the largest `code_off <= code_off` (arm32.md §6.3).
    /// Assumes nothing about the order of guest `key` values.
    pub fn lookup_revmap(&self, code_off: u32) -> Option<RevmapRecord> {
        let n = self.revmap_len();
        if n == 0 {
            return None;
        }
        let mut lo = 0usize;
        let mut hi = n;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let rec = self.revmap_at(mid)?;
            if rec.code_off <= code_off {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == 0 {
            None
        } else {
            self.revmap_at(lo - 1)
        }
    }

    pub fn fallbacks(&self) -> Vec<FallbackRecord> {
        self.fallback_raw
            .chunks_exact(8)
            .filter_map(FallbackRecord::from_bytes)
            .collect()
    }

    pub fn hles(&self) -> Vec<HleRecord> {
        self.hle_raw
            .chunks_exact(12)
            .filter_map(HleRecord::from_bytes)
            .collect()
    }
}

fn put_u32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_u64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

fn get_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn get_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}
