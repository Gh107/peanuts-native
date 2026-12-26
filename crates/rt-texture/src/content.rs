// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Where a new image's content comes from, decided once, at the texture's first use.
//!
//! On the Switch a texture is its storage: the GPU reads what the pool holds, whoever wrote it. The replay keeps images in
//! memory of their own, so what the CPU put into the storage is copied in ([`PnTexContent`]). What the GPU itself writes (a
//! render target, a copy's destination, a shader image) starts as zeros.
//!
//! The rules are asked in one order ([`Asked::first_rule`]) and the first that applies decides, so a rule for one game's
//! textures is one entry of the list, with the games it was found on. What costs something to know (whether the storage holds
//! data at all, which images lie over it) is asked once and only when a rule needs it ([`Storage`]).

use crate::texfollow::{pn_tex_tf_first_shape, pn_tex_tf_follow, pn_tex_tf_key, pn_tex_tf_takes};
use crate::writeback::{
    NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS, NVN_MEMORY_POOL_FLAGS_VIRTUAL,
    NVN_TEXTURE_FLAGS_COMPRESSIBLE, NVN_TEXTURE_FLAGS_IMAGE, NVN_TEXTURE_FLAGS_LINEAR,
    NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET, NVN_TEXTURE_FLAGS_SPARSE, pn_tex_sampled_content,
};

const CPU_UNCACHED: u32 = 2;
const TARGET_BUFFER: i32 = 10;
/// The CPU cannot write the texture's pages there, or they are not the storage's.
const CPU_CANNOT_WRITE: u32 = NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS | NVN_MEMORY_POOL_FLAGS_VIRTUAL;
const GPU_WRITTEN_KINDS: u32 = NVN_TEXTURE_FLAGS_IMAGE | NVN_TEXTURE_FLAGS_COMPRESSIBLE;
const LINEAR: u32 = NVN_TEXTURE_FLAGS_LINEAR | NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET;

/// What a new image holds at first.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PnTexContent {
    /// The GPU's: zeros until it writes.
    #[default]
    Zero = 0,
    /// The storage's, once: the CPU cannot write it again, or did not say it would.
    Fill = 1,
    /// The storage's, now and again whenever the CPU writes its pages (write-protected after each upload).
    Track = 2,
    /// The mapped pages of a sparse pool's texture, and again when its mappings or those pages change.
    Sparse = 3,
}

/// A texture at its first use, and the pool it is in.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnTexFirstUse {
    pub serial: u64,
    pub target: i32,
    pub format: i32,
    pub flags: u32,
    pub samples: i32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub levels: u32,
    /// `PnFormatPlan`'s kind.
    pub kind: u8,
    /// Its blocks are block-compressed, also where they are decoded on the CPU.
    pub compressed: bool,
    pub has_storage: bool,
    /// It has a packaged layout: the game loaded it from a file.
    pub has_layout: bool,
    pub has_pool: bool,
    /// The pool is finalized: its memory may be unmapped.
    pub pool_gone: bool,
    pub pool_sparse: bool,
    pub pool_flags: u32,
    /// The CPU wrote it (`WriteTexels`, packaged data, a flush); by the follow rule's flush mark alone.
    pub cpu_written: bool,
    pub by_flush_mark: bool,
    /// The first use samples it; or copies from it.
    pub sampled: bool,
    pub copied_from: bool,
}

/// The switches and the game's profile.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnTexFirstRules {
    /// A Switch 2 game.
    pub nvn2: bool,
    /// `DM_VK_TEX_TRACK`.
    pub track: bool,
    /// `DM_VK_SPARSE_PLAIN_TRACK`, and `DM_VK_SPARSE_PLAIN_ALL` or the profile's `sparse_plain_all`.
    pub sparse_plain_track: bool,
    pub sparse_plain_all: bool,
    /// `DM_VK_TEX_FOLLOW`, and the profile's `tex_dirty_upload` and `tex_flush_upload`.
    pub follow_mode: i32,
    pub key_dirty: bool,
    pub key_flush: bool,
    /// `DM_VK_ZEROLOG`: how many zero images over data are logged.
    pub zero_log: i32,
}

/// The answer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTexFirst {
    pub content: PnTexContent,
    /// Texture follow (`texfollow`): the rule alone tracks it, and by its first-use path; whether the storage was all zero
    /// then; and whether the profile's own key would have.
    pub follows: bool,
    pub follows_first: bool,
    pub empty: bool,
    pub by_key: bool,
}

/// What a rule asks about the storage.
pub trait Storage {
    /// It holds something other than zeros, as the GPU will see it. Pages the guest has not mapped are zeros.
    fn has_data(&self) -> bool;
    /// An image the GPU wrote starts at it; or lies anywhere over it.
    fn image_at(&self) -> bool;
    fn image_over(&self) -> bool;
    /// The CPU flushed a range of it.
    fn flushed(&self) -> bool;
    /// Writes to all of it can be seen.
    fn tracked(&self) -> bool;
    /// A movie is decoded into it.
    fn video(&self) -> bool;
}

/// What else came of the decision, for the counters and the log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Notes {
    pub rule: Option<Rule>,
    /// The follow rule left it alone: an image the GPU wrote lies over its storage.
    pub image_over: bool,
    /// The profile's `tex_dirty_upload` took it.
    pub by_dirty_key: bool,
    /// Its storage can be read: not in a virtual pool, whose range may be reserved, inaccessible memory.
    pub readable: bool,
}

/// Why the content is the storage's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// The CPU wrote it: a packaged layout (BNTX assets: the game loads the file into the pool and sets the layout; only
    /// compressed formats used to be uploaded, so every uncompressed asset texture, font sheets among them, read zeros:
    /// Donkey Kong Bananza's menus had their panels but no text), or `WriteTexels` and packaged data.
    CpuWrote,
    /// Rows the CPU can write: linear textures (SMBW's glyph cache, rasterized into an R8 linear texture by the CPU) and a
    /// buffer texture's elements.
    Rows,
    Video,
    /// Block-compressed with data in its storage: the GPU cannot render into it.
    Blocks,
    /// A SPARSE texture outside a sparse pool is plain storage that the CPU fills: Unreal Engine 4 streams its levels into
    /// CPU_UNCACHED pools (flags 0xe2) and samples the texture before they arrive, in storage that held another object's
    /// bytes or zeros. Taken once, the image kept those: DRAGON BALL Z: KAKAROT's 256x256 BC1 inputs read back as float data
    /// while their storage held the right blocks, and Raditz, Gohan and the foliage came out as noise or black (GitHub issue
    /// #298). Uncompressed ones as well for every game since 0.1.11 (Borderlands 3's BGRA8 landscape heightmaps and
    /// weightmaps and OCTOPATH TRAVELER's terrain heightmaps stayed zero or stale: stretched terrain walls, #1047), unless
    /// the profile or `DM_VK_SPARSE_PLAIN_ALL=0` keeps the rule to block-compressed formats.
    SparsePlain,
    /// Its first use is a sample and it holds what the CPU stored, though nobody flushed it (`pn_tex_sampled_content`).
    ///
    /// The Switch 2's memory is coherent: its driver's flushes are bare returns. An empty storage is taken there too: a later
    /// texture object of the same shape over a reused slot shares this image and never has a first use of its own, so the
    /// CPU's later fill must reach it through the tracking. Mario Kart World stores its terrain tiles (260x260 R16 height, RG8
    /// material, RGBA8 and R11G11B10F colour, 68x68 RGBA16; MINIMAL_LAYOUT, one CPU_CACHED | GPU_CACHED pool, flags 0x24) into
    /// reused slots before `nvnTextureInitialize` and never flushes them: as zero images its ground beside the roads came out
    /// flat and untextured. The rule and the finding follow kartnative (pahorema/kartnative, MIT: "Switch 2: uncompressed
    /// storage the CPU wrote before a texture's first sample").
    ///
    /// The first Switch's memory is not coherent, so there only data in the storage shows the CPU's work (measured 2026-11-20
    /// on FINAL FANTASY XII THE ZODIAC AGE: a 128x128 RGBA8 target ring in a CPU_CACHED | GPU_CACHED | COMPRESSIBLE pool, flags
    /// 0xa4, no packaged layout, no `WriteTexels`: as a zero image every target circle and line drew transparent). A reused
    /// slot's leftovers must not be uploaded: the game overwrites such a texture on the GPU, which ends the tracking.
    Sampled {
        data: bool,
    },
    /// The pool is one the CPU cannot access or does not cache, or the CPU flushed the range before the first use.
    Filled,
    /// Followed from its first use ([`Asked::dirty_first`], [`Asked::follow_first`]).
    FirstUse,
}

/// A texture a sparse pool holds and the CPU fills (streamed ones): its content is what is mapped behind it, read through the
/// page table. A render target or shader image there is the GPU's.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_sparse_filled(target: i32, flags: u32, samples: i32, kind: u8) -> bool {
    target != TARGET_BUFFER && samples <= 1 && kind < 3 && flags & (LINEAR | GPU_WRITTEN_KINDS) == 0
}

/// Whether a SPARSE texture in a plain pool is tracked: block-compressed ones, and with `all` the others too.
fn sparse_plain(r: &PnTexFirstRules, compressed: bool) -> bool {
    r.sparse_plain_track && (compressed || r.sparse_plain_all)
}

struct Asked<'a> {
    u: &'a PnTexFirstUse,
    r: &'a PnTexFirstRules,
    s: &'a dyn Storage,
    video: bool,
    /// Taken from its first sample or copy on, whatever the storage holds, because the CPU may still be filling it. The
    /// profile's `tex_dirty_upload`: Tears of the Kingdom faulted about 102,000 times on pages the CPU was still filling before
    /// any first use while every registered texture was write-protected; protected at the first use that reads the storage
    /// instead it is about 4,000, with 0.4 GB less memory and the same frame rate.
    dirty_first: bool,
    /// The same for every game whose profile key is not in force (`DM_VK_TEX_FOLLOW`), unless an image the GPU wrote lies
    /// anywhere over the storage.
    follow_first: bool,
}

impl Asked<'_> {
    /// The rules in their order: the first that applies, and what it makes of the texture.
    fn first_rule(&self) -> Option<Rule> {
        let (u, s) = (self.u, self.s);
        let has = |flags: u32| u.flags & flags != 0;
        let first_use = self.dirty_first || self.follow_first;
        if (u.cpu_written && !u.by_flush_mark) || u.has_layout {
            return Some(Rule::CpuWrote);
        }
        if u.has_pool && (has(LINEAR) || u.target == TARGET_BUFFER) {
            return Some(Rule::Rows);
        }
        if self.video {
            return Some(Rule::Video);
        }
        if u.compressed && !has(GPU_WRITTEN_KINDS | NVN_TEXTURE_FLAGS_SPARSE) {
            if s.has_data() {
                return Some(Rule::Blocks);
            }
            if first_use {
                return Some(Rule::FirstUse);
            }
        }
        if has(NVN_TEXTURE_FLAGS_SPARSE)
            && sparse_plain(self.r, u.compressed)
            && !has(GPU_WRITTEN_KINDS)
            && u.has_pool
            && (u.sampled || u.copied_from)
            && u.pool_flags & CPU_CANNOT_WRITE == 0
            && !s.image_at()
        {
            return Some(Rule::SparsePlain);
        }
        if self.sampled_content() {
            return Some(Rule::Sampled { data: s.has_data() });
        }
        // taking a CPU_UNCACHED or flushed texture into tracking here as well cost Tears of the Kingdom 1.8 million faults and
        // 11,000 uploads on a walk in the Depths (AYN Thor)
        if !has(NVN_TEXTURE_FLAGS_COMPRESSIBLE)
            && u.has_pool
            && (u.pool_flags & (NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS | CPU_UNCACHED) != 0
                || s.flushed())
            && s.has_data()
        {
            return Some(Rule::Filled);
        }
        first_use.then_some(Rule::FirstUse)
    }

    fn sampled_content(&self) -> bool {
        let (u, s) = (self.u, self.s);
        let nvn2 = self.r.nvn2;
        u.has_pool
            && pn_tex_sampled_content(
                nvn2.into(),
                u.flags,
                u.pool_flags,
                u.has_layout.into(),
                u.compressed.into(),
                u.kind.into(),
                u.sampled.into(),
                1,
            ) != 0
            && (nvn2 || s.has_data())
            && !s.image_at()
    }
}

/// What the image of `u` holds at first.
pub fn decide(u: &PnTexFirstUse, r: &PnTexFirstRules, s: &dyn Storage) -> (PnTexFirst, Notes) {
    let mut out = PnTexFirst::default();
    let mut notes = Notes::default();
    if !u.has_storage || u.samples > 1 || u.kind >= 3 || (u.has_pool && u.pool_gone) {
        return (out, notes);
    }
    if u.has_pool && u.pool_sparse {
        // its address is reserved, inaccessible memory where nothing is mapped: nothing below may read it
        if pn_tex_sparse_filled(u.target, u.flags, u.samples, u.kind) {
            out.content = PnTexContent::Sparse;
        }
        return (out, notes);
    }
    notes.readable = u.pool_flags & NVN_MEMORY_POOL_FLAGS_VIRTUAL == 0;
    let shape = pn_tex_tf_first_shape(
        u.flags,
        u.pool_flags,
        u.has_pool.into(),
        u.has_layout.into(),
        u.sampled.into(),
        u.copied_from.into(),
    ) != 0;
    let key = i32::from(r.key_dirty);
    let follows = shape && pn_tex_tf_follow(r.follow_mode, key) != 0;
    notes.image_over = follows && (s.image_at() || s.image_over());
    let asked = Asked {
        u,
        r,
        s,
        video: s.video(),
        dirty_first: shape && pn_tex_tf_key(r.follow_mode, key) != 0 && !s.image_at(),
        follow_first: follows && !notes.image_over,
    };
    let rule = asked.first_rule();
    notes.rule = rule;
    let first_use = rule == Some(Rule::FirstUse);
    let rule_first = first_use && asked.follow_first;
    notes.by_dirty_key = first_use && !asked.follow_first;
    let tracked = !matches!(rule, None | Some(Rule::Filled));
    // the follow rule's flush mark tracks it whatever the others say; the image is the rule's alone only where they would not
    // track it, and only then does the rule decide its write-back (`pn_tex_tf_wb_tracked`)
    let rule_mark = u.cpu_written && u.by_flush_mark && !tracked;
    let track = tracked || rule_mark;
    // nothing the CPU writes later can be followed: a pool it cannot access, a virtual one (its pages are not the storage's),
    // storage outside every tracked pool, or tracking off
    let blind =
        || !asked.video && (!r.track || u.pool_flags & CPU_CANNOT_WRITE != 0 || !s.tracked());
    out.content = match rule {
        _ if track && !blind() => PnTexContent::Track,
        None if !track => PnTexContent::Zero,
        _ => PnTexContent::Fill,
    };
    if out.content == PnTexContent::Track {
        out.follows = pn_tex_tf_takes(
            1,
            (tracked && !rule_first).into(),
            rule_first.into(),
            rule_mark.into(),
        ) != 0;
        out.follows_first = rule_first;
        out.by_key = out.follows && ((rule_first && r.key_dirty) || (rule_mark && r.key_flush));
    }
    out.empty = rule_first && !s.has_data();
    (out, notes)
}

/// Whether first use needs to upload any bytes from this mapped range.
///
/// # Safety
/// For nonzero lengths, the range must be readable for `len` bytes. Guest storage
/// may be unaligned. The caller handles holes before passing a page here.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_mem_any(mut data: *const u8, mut len: u64) -> bool {
    // Use raw reads so scanning guest memory does not borrow the whole allocation.
    while len >= 8 {
        // SAFETY: the remaining range contains a complete word.
        if unsafe { data.cast::<u64>().read_unaligned() } != 0 {
            return true;
        }
        data = data.wrapping_add(8);
        len -= 8;
    }
    while len > 0 {
        // SAFETY: at least one byte remains.
        if unsafe { data.read() } != 0 {
            return true;
        }
        data = data.wrapping_add(1);
        len -= 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_stops_at_the_end_of_unaligned_ranges() {
        // SAFETY: an empty range needs no backing storage.
        assert!(!unsafe { pn_tex_mem_any(std::ptr::null(), 0) });
        let mut bytes = [0u8; 32];
        for start in 0..8 {
            for len in 0..=17 {
                for hit in 0..bytes.len() {
                    bytes[hit] = 0x80;
                    // SAFETY: start + len is at most 24.
                    let found = unsafe { pn_tex_mem_any(bytes[start..].as_ptr(), len as u64) };
                    assert_eq!(found, (start..start + len).contains(&hit));
                    bytes[hit] = 0;
                }
            }
        }
    }

    #[derive(Clone, Copy, Default)]
    struct Pool {
        data: bool,
        image: bool,
    }
    impl Storage for Pool {
        fn has_data(&self) -> bool {
            self.data
        }
        fn image_at(&self) -> bool {
            self.image
        }
        fn image_over(&self) -> bool {
            self.image
        }
        fn flushed(&self) -> bool {
            false
        }
        fn tracked(&self) -> bool {
            true
        }
        fn video(&self) -> bool {
            false
        }
    }

    const EMPTY: Pool = Pool {
        data: false,
        image: false,
    };
    const DATA: Pool = Pool {
        data: true,
        ..EMPTY
    };

    fn rules() -> PnTexFirstRules {
        PnTexFirstRules {
            track: true,
            sparse_plain_track: true,
            sparse_plain_all: true,
            follow_mode: 1,
            ..Default::default()
        }
    }
    fn sampled(flags: u32, compressed: bool) -> PnTexFirstUse {
        PnTexFirstUse {
            flags,
            compressed,
            has_storage: true,
            has_pool: true,
            pool_flags: 0x24,
            sampled: true,
            ..Default::default()
        }
    }

    #[test]
    fn sparse_textures_in_plain_pools() {
        let ask = |compressed, r: &PnTexFirstRules, s| {
            decide(&sampled(NVN_TEXTURE_FLAGS_SPARSE, compressed), r, &s)
                .0
                .content
        };
        let (all, track) = (rules(), PnTexContent::Track);
        assert_eq!(
            ask(false, &all, EMPTY),
            track,
            "uncompressed too, by default (#1047)"
        );
        assert_eq!(ask(true, &all, EMPTY), track);
        let blocks = PnTexFirstRules {
            sparse_plain_all: false,
            ..all
        };
        assert_eq!(ask(false, &blocks, EMPTY), PnTexContent::Zero);
        assert_eq!(ask(true, &blocks, EMPTY), track, "Kakarot (#298)");
        let off = PnTexFirstRules {
            sparse_plain_track: false,
            ..all
        };
        assert_eq!(ask(true, &off, EMPTY), PnTexContent::Zero);
        assert_eq!(ask(false, &off, EMPTY), PnTexContent::Zero);
        let drawn = Pool {
            image: true,
            ..DATA
        };
        assert_eq!(ask(true, &all, drawn), PnTexContent::Zero, "the GPU's");
    }

    #[test]
    fn a_first_sample_takes_what_the_cpu_stored() {
        let r = PnTexFirstRules {
            follow_mode: 0,
            ..rules()
        };
        let u = sampled(0, false);
        assert_eq!(decide(&u, &r, &EMPTY).0.content, PnTexContent::Zero);
        let (first, notes) = decide(&u, &r, &DATA);
        assert_eq!(first.content, PnTexContent::Track);
        assert_eq!(notes.rule, Some(Rule::Sampled { data: true }));
        let second = PnTexFirstRules { nvn2: true, ..r };
        assert_eq!(decide(&u, &second, &EMPTY).0.content, PnTexContent::Track);
    }

    #[test]
    fn the_follow_rule_takes_an_empty_texture_from_its_first_use() {
        let u = sampled(0, false);
        let (first, notes) = decide(&u, &rules(), &EMPTY);
        assert_eq!(first.content, PnTexContent::Track);
        assert!(first.follows && first.follows_first && first.empty && !first.by_key);
        assert!(!notes.by_dirty_key);
        let key = PnTexFirstRules {
            key_dirty: true,
            ..rules()
        };
        let (first, notes) = decide(&u, &key, &EMPTY);
        assert!(
            !first.follows && notes.by_dirty_key,
            "the profile's own path"
        );
        let drawn = Pool {
            image: true,
            ..EMPTY
        };
        let (first, notes) = decide(&u, &rules(), &drawn);
        assert!(first.content == PnTexContent::Zero && notes.image_over);
    }
}
