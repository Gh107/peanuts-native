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

use crate::format::nvn_vk;
use crate::views::pn_tex_target_view;
use std::collections::{BTreeMap, VecDeque};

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

/// No slot: the end of an image's list.
const NONE: u32 = u32::MAX;
/// In place of a slot's image: it is gone, and the view it held with it.
const GONE: u64 = u64::MAX;

#[derive(Clone, Copy, Debug)]
struct Slot {
    view: u64,
    /// Whose view it is, 0 = nobody's that goes.
    image: u64,
    /// The other slots that hold views of this image.
    next: u32,
    prev: u32,
}

/// What each slot of one of the pool's tables holds. A slot is written only when the view it would get differs from the one
/// it holds. The slots of an image are known, for its views go with it: [`Slots::lose`] says that they went, and until
/// such a slot is written it holds no view it could be compared with, for the next image may well get a view of the same handle.
#[derive(Debug, Default)]
pub struct Slots {
    held: Vec<Slot>,
    /// The first slot of each image that has one.
    first: BTreeMap<u64, u32>,
    lost: Vec<u32>,
    /// Lost slots nothing could be written into, until [`Slots::again`].
    aside: Vec<u32>,
    /// Slots written, and of them those that held another view (rewritten under parts that may read it).
    pub writes: u64,
    pub changes: u64,
    /// Slots of an image that went which hold zeros in its place, or did until an image took them.
    pub zeroed: u64,
}

impl Slots {
    pub const fn new() -> Self {
        Slots {
            held: Vec::new(),
            first: BTreeMap::new(),
            lost: Vec::new(),
            aside: Vec::new(),
            writes: 0,
            changes: 0,
            zeroed: 0,
        }
    }

    /// Whether a slot holds a view of `image`.
    pub fn names(&self, image: u64) -> bool {
        self.first.contains_key(&image)
    }

    /// Whether slot `id` holds a view of `image`.
    pub fn holds(&self, id: u32, image: u64) -> bool {
        image != 0 && self.held.get(id as usize).is_some_and(|s| s.image == image)
    }

    /// Whether slot `id` holds a view that is gone ([`Self::lose`]).
    pub fn lost(&self, id: u32) -> bool {
        self.held.get(id as usize).is_some_and(|s| s.image == GONE)
    }

    /// The live image whose view slot `id` holds, or `None` when empty or gone.
    pub fn live_image(&self, id: u32) -> Option<u64> {
        self.held
            .get(id as usize)
            .map(|s| s.image)
            .filter(|&im| im != 0 && im != GONE)
    }

    /// Slot `id` is to hold `view` of `image` (0: of none that goes): the view it held (0: none known) when it is to be
    /// written, None when it holds that view already or there is none to hold.
    pub fn put(&mut self, id: u32, view: u64, image: u64) -> Option<u64> {
        if view == 0 {
            return None;
        }
        let i = id as usize;
        if i >= self.held.len() {
            let none = Slot {
                view: 0,
                image: 0,
                next: NONE,
                prev: NONE,
            };
            self.held
                .resize((i + 1).next_power_of_two().max(1024), none);
        }
        let old = self.held[i];
        if (old.view, old.image) == (view, image) {
            return None;
        }
        if old.image != 0 && old.image != GONE {
            match old.prev {
                NONE if old.next == NONE => {
                    self.first.remove(&old.image);
                }
                NONE => {
                    self.first.insert(old.image, old.next);
                }
                prev => self.held[prev as usize].next = old.next,
            }
            if old.next != NONE {
                self.held[old.next as usize].prev = old.prev;
            }
        }
        let next = match image {
            0 => NONE,
            _ => self.first.insert(image, id).unwrap_or(NONE),
        };
        if next != NONE {
            self.held[next as usize].prev = id;
        }
        self.held[i] = Slot {
            view,
            image,
            next,
            prev: NONE,
        };
        self.writes += 1;
        self.changes += u64::from(old.view != 0);
        self.zeroed += u64::from(old.image == GONE && image == 0);
        Some(old.view)
    }

    /// The views of `image` go: `each` slot that holds one is to be written before the next draw.
    pub fn lose(&mut self, image: u64, mut each: impl FnMut(u32)) {
        let mut id = self.first.remove(&image).unwrap_or(NONE);
        while id != NONE {
            let slot = &mut self.held[id as usize];
            slot.image = GONE;
            self.lost.push(id);
            each(id);
            id = slot.next;
        }
    }

    /// A slot that lost its view and was not written since, once.
    pub fn next_lost(&mut self) -> Option<u32> {
        while let Some(id) = self.lost.pop() {
            if self.held[id as usize].image == GONE {
                return Some(id);
            }
        }
        None
    }

    /// Nothing could be written into `id`: it is put aside, for the others may have more luck.
    pub fn still_lost(&mut self, id: u32) {
        self.aside.push(id);
    }

    /// The slots put aside are to be written, too: the next submission tries again.
    pub fn again(&mut self) {
        self.lost.append(&mut self.aside);
    }
}

/// The texture IDs whose slots are written again at the next submission, each once, in the order they came.
#[derive(Debug, Default)]
pub struct Again {
    ids: VecDeque<u32>,
    waits: Vec<bool>,
}

impl Again {
    pub const fn new() -> Self {
        Again {
            ids: VecDeque::new(),
            waits: Vec::new(),
        }
    }

    pub fn add(&mut self, id: u32) {
        let i = id as usize;
        if i >= self.waits.len() {
            self.waits.resize((i + 1).next_power_of_two(), false);
        }
        if !std::mem::replace(&mut self.waits[i], true) {
            self.ids.push_back(id);
        }
    }

    pub fn take(&mut self) -> Option<u32> {
        let id = self.ids.pop_front()?;
        self.waits[id as usize] = false;
        Some(id)
    }
}

/// What a slot whose image is gone holds until another image takes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rest {
    pub storage: bool,
    pub multisampled: bool,
    /// `VkImageViewType`.
    pub view: i32,
    /// 0 floats, 1 unsigned and 2 signed integers.
    pub class: u8,
}

impl Rest {
    /// For a registration of `target` and `format` (NVN's) with so many layers.
    pub fn of(storage: bool, target: i32, format: i32, layers: u32) -> Self {
        Rest {
            storage,
            multisampled: !storage && matches!(target, 5 | 6),
            view: match pn_tex_target_view(target, layers) {
                // a storage image has no cube views to speak of: its shaders see the faces as layers
                3 | 6 if storage => 5,
                view => view,
            },
            class: nvn_vk(format).1,
        }
    }

    pub fn layers(self) -> u32 {
        if matches!(self.view, 3 | 6) { 6 } else { 1 }
    }
}

/// Feedback for 64 consecutive IDs. Keep the three flags together so a
/// lookup touches one group even when the pool is sparsely populated.
#[derive(Clone, Copy, Debug, Default)]
struct Marks {
    wanted: u64,
    null: u64,
    made: u64,
}

/// The bitmap of one submission on its way to the host.
#[derive(Clone, Copy, Debug, Default)]
struct Copied {
    fence: u64,
    /// Exclusive ID bound at submission time. Zero marks a free place.
    ids: u32,
}

/// The IDs shaders read through the pool.
#[derive(Debug, Default)]
pub struct Reads {
    marks: Vec<Marks>,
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
            ring: [Copied { fence: 0, ids: 0 }; READS_RING],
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
        self.marks = vec![Marks::default(); POOL_IDS.div_ceil(64) as usize];
    }

    fn mark(&mut self, id: u32) -> Option<(&mut Marks, u64)> {
        Some((self.marks.get_mut((id / 64) as usize)?, 1 << (id % 64)))
    }

    /// The submission `fence` read the pool, which has `ids` texture IDs: the place of the ring its bitmap goes to, and how
    /// many bytes of it. None: every place waits for the host, the bits stay for the next submission's copy.
    pub fn place(&mut self, fence: u64, ids: u32) -> Option<(usize, u32)> {
        let ids = ids.min(POOL_IDS);
        let free = self.ring.iter().position(|c| c.ids == 0);
        let Some(k) = free.filter(|_| ids != 0) else {
            self.put_off += 1;
            return None;
        };
        self.ring[k] = Copied { fence, ids };
        Some((k, ids.div_ceil(32) * 4))
    }

    /// The bytes that place `k` holds of a submission the GPU is done with, if it does.
    pub fn arrived(&self, k: usize, done: u64) -> Option<u32> {
        let c = self.ring[k];
        (c.ids != 0 && c.fence <= done).then_some(c.ids.div_ceil(32) * 4)
    }

    /// Bits above the last registered ID in the final word do not belong to this submission.
    /// The registry can grow before the copy arrives, even past the end of that word.
    pub fn submitted_ids(&self, k: usize) -> u32 {
        self.ring[k].ids
    }

    /// Walk a completed bitmap only up to the smaller of the submitted and
    /// current tables. Tail submissions may copy the whole bitmap even for a
    /// small pool. ID zero is reserved and padding is never a texture ID.
    pub fn reported_ids<'a>(
        &self,
        k: usize,
        slots: u32,
        words: &'a [u32],
    ) -> impl Iterator<Item = u32> + use<'a> {
        let limit = slots.min(self.submitted_ids(k));
        words
            .iter()
            .take(limit.div_ceil(32) as usize)
            .enumerate()
            .flat_map(move |(i, &word)| {
                let base = i as u32 * 32;
                let bits = (limit - base).min(32);
                let mut left = word & (u32::MAX >> (32 - bits));
                if base == 0 {
                    left &= !1;
                }
                std::iter::from_fn(move || {
                    if left == 0 {
                        return None;
                    }
                    let id = base + left.trailing_zeros();
                    left &= left - 1;
                    Some(id)
                })
            })
    }

    /// Place `k` was looked through.
    pub fn free(&mut self, k: usize) {
        self.ring[k].ids = 0;
        self.taken += 1;
    }

    /// The texture `id` was read: whether its slot is to be written again. `has_image`: it has one now.
    pub fn note(&mut self, id: u32, has_image: bool) -> bool {
        self.read += 1;
        let Some((mark, bit)) = self.mark(id) else {
            return false;
        };
        if has_image && mark.null & bit == 0 {
            return false;
        }
        let first = mark.wanted & bit == 0;
        mark.wanted |= bit;
        self.wanted += u64::from(first);
        true
    }

    /// Whether the image of `id` is to be made for a read, as its slot is written now.
    pub fn take_wanted(&mut self, id: u32) -> bool {
        let Some((mark, bit)) = self.mark(id) else {
            return false;
        };
        let wanted = mark.wanted & bit != 0;
        mark.wanted &= !bit;
        wanted
    }

    /// The slot of `id` holds the null view (`null`) or one of its image.
    pub fn slot_holds(&mut self, id: u32, null: bool) {
        if let Some((mark, bit)) = self.mark(id) {
            if null {
                mark.null |= bit;
            } else {
                mark.null &= !bit;
            }
        }
    }

    /// An image of `bytes` was made for a read of `id`.
    pub fn made(&mut self, id: u32, bytes: u64) {
        if let Some((mark, bit)) = self.mark(id) {
            let again = mark.made & bit != 0;
            mark.made |= bit;
            self.made += 1;
            self.made_bytes += bytes;
            self.again += u64::from(again);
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
