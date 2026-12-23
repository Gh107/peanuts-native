// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The game's texture pool as shaders read it by ID: how long the tables are ([`table_sizes`]), what each slot holds
//! ([`Slots`]), and which IDs the GPU read ([`Reads`]).
//!
//! A shader whose texture handle the translator could not trace to a slot reads the pool at an ID the host never sees: agl
//! and gsys lit materials read their lightmaps from handles in material records in a storage buffer. A slot names only an
//! image already made, and no draw binds those textures, so they were never made (Ocarina of Time's black walls in Link's
//! house). Making an image for every registered texture instead (`DM_VK_EAGER_TEX=1`) made 6,000 images, 3 to 4.5 GiB, and
//! Android's low-memory killer closed the game (issue #97).
//!
//! So the GPU reports the IDs it reads, in a bitmap that each submission with such a read copies into a place of a ring and
//! clears. An ID read while its slot held the null view is written again with its image made; an ID read while its slot
//! named its image marks that image used, so the image cache treats a pool read as a use. An image no longer read goes as
//! any other: its slot gets the null view, and a later read makes it again (one frame of the null view). A texture first
//! read through the pool reads 0 for the frame that reports it.

/// cbindgen:ignore
/// Texture IDs a table or the bitmap can hold.
pub const POOL_IDS: u32 = 1 << 20;
/// cbindgen:ignore
/// The bitmap, in bytes.
pub const READS_BYTES: u32 = POOL_IDS / 8;
/// cbindgen:ignore
/// Submissions whose bitmap can wait for the host.
pub const READS_RING: usize = 8;

/// How many of a kind of descriptor a set that is updated after it is bound holds, and one stage of it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnPoolLimit {
    pub set: u32,
    pub stage: u32,
}

/// The lengths of the tables of sampled images, samplers and storage images. `beside`: the descriptors of each kind that
/// the direct set, which every pipeline layout holds as well, may need of the same limits. `samplers`: the most wanted
/// (`DM_VK_SAMP_SLOTS`).
///
/// 4096 samplers were one pool's worth; a game that binds more than one sampler pool gets each later pool its own base
/// above the first, so the table holds every pool's span (Fire Emblem: Three Houses, a scene pool of 3,856 and an
/// interface pool of 4,096, overflowed 4,096 at ID 4352; Dark Souls Remastered, 12 pools of 2,304, IDs to 27,647,
/// overflowed 16,384 at pool 8, and every sampler above it sampled through the default clamp sampler).
pub fn table_sizes(limits: [PnPoolLimit; 3], beside: u32, samplers: u32) -> [u32; 3] {
    let [images, samps, storage] = limits.map(|l| {
        let most = l.set.min(l.stage);
        if most > 2 * beside {
            most - beside
        } else {
            most / 2
        }
    });
    [
        images.min(POOL_IDS),
        samps.min(samplers),
        storage.min(1 << 16),
    ]
}

/// Whether vertex-pipeline modules report their pool reads, on a device with (`vstores`) or without
/// `vertexPipelineStoresAndAtomics` (Mali-G1 with the system driver), under `force_no_vstores`
/// (`DM_VK_FORCE_NO_VSTORES`, to test that case on others). Without, a texture only they read through the pool is not made.
pub fn vertex_reports(vstores: bool, force_no_vstores: bool) -> bool {
    vstores && !force_no_vstores
}

/// What each slot of one of the pool's tables holds. A slot is written only when the view it would get differs from the one
/// it holds, judged by the view handle and its image's serial: a view handle may be reused once its image is gone, a serial
/// never is.
#[derive(Debug, Default)]
pub struct Slots {
    held: Vec<(u64, u64)>,
    /// Slots written, and of them those that held another view (rewritten under parts that may read it).
    pub writes: u64,
    pub changes: u64,
}

impl Slots {
    pub const fn new() -> Self {
        Slots {
            held: Vec::new(),
            writes: 0,
            changes: 0,
        }
    }

    /// Slot `id` is to hold `view` of the image `serial`: the view it held (0: none known) when it is to be written, None
    /// when it holds that view already or there is none to hold.
    pub fn put(&mut self, id: u32, view: u64, serial: u64) -> Option<u64> {
        if view == 0 {
            return None;
        }
        let id = id as usize;
        if id >= self.held.len() {
            self.held
                .resize((id + 1).next_power_of_two().max(1024), (0, 0));
        }
        let old = std::mem::replace(&mut self.held[id], (view, serial));
        if old == (view, serial) {
            return None;
        }
        self.writes += 1;
        self.changes += u64::from(old.0 != 0);
        Some(old.0)
    }
}

/// An ID's slot is to be written again with its image made.
const WANTED: u8 = 1;
/// Its slot was last written with the null view.
const NULL: u8 = 2;
/// A read made its image before.
const MADE: u8 = 4;

/// The bitmap of one submission on its way to the host.
#[derive(Clone, Copy, Debug, Default)]
struct Copied {
    fence: u64,
    /// 0: this place is free.
    bytes: u32,
}

/// The IDs shaders read through the pool.
#[derive(Debug, Default)]
pub struct Reads {
    /// Per texture ID.
    marks: Vec<u8>,
    ring: [Copied; READS_RING],
    taken: u64,
    put_off: u64,
    read: u64,
    wanted: u64,
    made: u64,
    made_bytes: u64,
    again: u64,
    told: u64,
}

impl Reads {
    pub const fn new() -> Self {
        Reads {
            marks: Vec::new(),
            ring: [Copied { fence: 0, bytes: 0 }; READS_RING],
            taken: 0,
            put_off: 0,
            read: 0,
            wanted: 0,
            made: 0,
            made_bytes: 0,
            again: 0,
            told: 0,
        }
    }

    /// The reads are reported from now on.
    pub fn start(&mut self) {
        self.marks = vec![0; POOL_IDS as usize];
    }

    /// The submission `fence` read the pool, which has `ids` texture IDs: the place of the ring its bitmap goes to, and how
    /// many bytes of it. None: every place waits for the host, the bits stay for the next submission's copy.
    pub fn place(&mut self, fence: u64, ids: u32) -> Option<(usize, u32)> {
        let bytes = (ids.div_ceil(32) * 4).min(READS_BYTES);
        let free = self.ring.iter().position(|c| c.bytes == 0);
        let Some(k) = free.filter(|_| bytes != 0) else {
            self.put_off += 1;
            return None;
        };
        self.ring[k] = Copied { fence, bytes };
        Some((k, bytes))
    }

    /// The bytes that place `k` holds of a submission the GPU is done with, if it does.
    pub fn arrived(&self, k: usize, done: u64) -> Option<u32> {
        let c = self.ring[k];
        (c.bytes != 0 && c.fence <= done).then_some(c.bytes)
    }

    /// Place `k` was looked through.
    pub fn free(&mut self, k: usize) {
        self.ring[k].bytes = 0;
        self.taken += 1;
    }

    /// The texture `id` was read: whether its slot is to be written again. `has_image`: it has one now.
    pub fn note(&mut self, id: u32, has_image: bool) -> bool {
        self.read += 1;
        let mark = &mut self.marks[id as usize];
        if has_image && *mark & NULL == 0 {
            return false;
        }
        self.wanted += u64::from(*mark & WANTED == 0);
        *mark |= WANTED;
        true
    }

    /// Whether the image of `id` is to be made for a read, as its slot is written now.
    pub fn take_wanted(&mut self, id: u32) -> bool {
        let Some(mark) = self.marks.get_mut(id as usize) else {
            return false;
        };
        let wanted = *mark & WANTED != 0;
        *mark &= !WANTED;
        wanted
    }

    /// The slot of `id` holds the null view (`null`) or one of its image.
    pub fn slot_holds(&mut self, id: u32, null: bool) {
        if let Some(mark) = self.marks.get_mut(id as usize) {
            *mark = if null { *mark | NULL } else { *mark & !NULL };
        }
    }

    /// An image of `bytes` was made for a read of `id`.
    pub fn made(&mut self, id: u32, bytes: u64) {
        if let Some(mark) = self.marks.get_mut(id as usize) {
            self.made += 1;
            self.made_bytes += bytes;
            self.again += u64::from(*mark & MADE != 0);
            *mark |= MADE;
        }
    }

    /// The log's line: after the first bitmap and then after every 1,800.
    pub fn report(&mut self) -> Option<String> {
        if self.taken == 0 || (self.told != 0 && self.taken < self.told + 1800) {
            return None;
        }
        self.told = self.taken;
        Some(format!(
            "texture pool reads: {} readbacks ({} put off, every slot waiting), {} IDs read in them, {} slots made for a read ({} images made, {:.1} MiB, {} of them for an ID made before: evicted and read again)",
            self.taken,
            self.put_off,
            self.read,
            self.wanted,
            self.made,
            self.made_bytes as f64 / 1_048_576.0,
            self.again
        ))
    }
}
