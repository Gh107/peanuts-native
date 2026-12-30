// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! ASTC blocks kept by the BCn blocks they were made from (`DM_VK_ASTC_KEEP_MB`). A game that streams its textures writes
//! the same ones into its pool again and again: Xenoblade Chronicles 2 read 34 MB of files in the frames in which 1.5 GB of
//! textures were encoded. A run of block rows is looked up by a hash of its blocks, so a texture finds them at another
//! address and as a level of a larger one as well.
//!
//! What was used last stays: a use brings a run into the young half, and when that is full it becomes the old one, whose runs
//! are gone. Nothing is kept while memory is short, and in the background.

use super::super::lifetime::lock_free_pressed;
use super::super::{Tex, lock};
use rt_texture::astc_blocks::encode_rows;
use rt_texture::edge_hash::edge_hash;
use rt_texture::hot_tbuf::hash_bytes_4lane;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// The bytes of ASTC blocks a run has at least.
const LEAST: usize = 1 << 10;
/// A block that takes less time than this is made as fast as it is found.
const SLOW: Duration = Duration::from_nanos(64);
/// How many of the runs that are gone are remembered, to tell from a run's log whether more room would help.
const GONE: usize = 1 << 17;

/// The format, the size in texels, and two hashes of the blocks.
type Key = (i32, [usize; 2], [u64; 2]);
type Half = HashMap<Key, Arc<[u8]>>;

#[derive(Default)]
struct Kept {
    young: Half,
    old: Half,
    /// Of the young half.
    bytes: usize,
    gone: HashSet<u64>,
    asked: u64,
    found: u64,
    /// Asked for and not there, but there before.
    late: u64,
}

static KEPT: LazyLock<Mutex<Kept>> = LazyLock::new(Default::default);
/// What may be kept, in bytes; 0: nothing.
static ROOM: AtomicUsize = AtomicUsize::new(0);

impl Kept {
    /// `run` into the young half, which has `room` bytes. What had to go for it.
    fn put(&mut self, key: Key, run: Arc<[u8]>, room: usize) -> Half {
        let mut out = Half::new();
        if self.bytes + run.len() > room {
            out = std::mem::replace(&mut self.old, std::mem::take(&mut self.young));
            self.bytes = 0;
            if self.gone.len() + out.len() > GONE {
                self.gone.clear();
            }
            self.gone.extend(out.keys().map(|k| k.2[0]));
        }
        self.bytes += run.len();
        self.young.insert(key, run);
        out
    }

    fn get(&mut self, key: &Key, room: usize) -> Option<Arc<[u8]>> {
        self.asked += 1;
        if let Some(run) = self.young.get(key) {
            self.found += 1;
            return Some(run.clone());
        }
        let Some(run) = self.old.remove(key) else {
            self.late += u64::from(self.gone.contains(&key.2[0]));
            return None;
        };
        self.found += 1;
        self.put(*key, run.clone(), room);
        Some(run)
    }
}

/// [`encode_rows`] of blocks without gaps, or what it made of the same ones before.
pub(super) fn encode_or_find(
    format: i32,
    size: [usize; 2],
    blocks: &[u8],
    pitch: usize,
    to: &mut [u8],
) -> bool {
    let room = ROOM.load(Relaxed) / 2;
    // BC1 and BC4 are taken over nearly as they are
    let fast = matches!(format, 0x41 | 0x42 | 0x45 | 0x46 | 0x49);
    if fast || to.len() < LEAST || room == 0 {
        return encode_rows(format, size, blocks, pitch, to);
    }
    let key = (format, size, [edge_hash(blocks), hash_bytes_4lane(blocks)]);
    let there = lock(&KEPT).get(&key, room);
    if let Some(run) = there.filter(|run| run.len() == to.len()) {
        to.copy_from_slice(&run);
        return true;
    }
    let start = Instant::now();
    if !encode_rows(format, size, blocks, pitch, to) {
        return false;
    }
    if start.elapsed() >= SLOW * (to.len() / 16) as u32 {
        let run = Arc::from(&*to);
        let out = lock(&KEPT).put(key, run, room);
        drop(out); // without the lock
    }
    true
}

/// Nothing is kept from before; what comes is kept again.
pub(in crate::texture) fn forget_encoded() {
    let all = std::mem::take(&mut *lock(&KEPT));
    drop(all);
}

impl Tex {
    /// Before an upload: how much may be kept now, and now and then a line on what it was good for.
    pub(super) fn room_to_keep(&self) {
        let asked = self.live().map_or(-1, |l| l.astc_keep_mb.load(Relaxed));
        let mb = match usize::try_from(asked) {
            Ok(mb) => mb,
            Err(_) => by_memory(rt_memory::stats::pn_mem_total_mb_cached()),
        };
        let room = if lock_free_pressed() { 0 } else { mb << 20 };
        if ROOM.swap(room, Relaxed) != 0 && room == 0 {
            forget_encoded();
        }
        static NEXT: Mutex<u64> = Mutex::new(1 << 10);
        let mut next = lock(&NEXT);
        let k = lock(&KEPT);
        if k.asked < *next {
            return;
        }
        *next = k.asked * 2;
        let line = format!(
            "BCn->ASTC: {} of {} runs of blocks were encoded before and found again, {} more were no longer kept ({} runs kept, at most {mb} MiB; DM_VK_ASTC_KEEP_MB)",
            k.found,
            k.asked,
            k.late,
            k.young.len() + k.old.len(),
        );
        drop(k);
        self.log(line);
    }
}

/// The MiB kept on a device with `total` MiB of memory: a thirty-second of it.
fn by_memory(total: u64) -> usize {
    (total / 32).min(384) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(n: usize) -> Arc<[u8]> {
        vec![0; n].into()
    }

    #[test]
    fn what_was_used_last_stays() {
        let key = |k: u64| (0x4D, [64, 64], [k, k]);
        let mut kept = Kept::default();
        for k in 0..4 {
            assert!(kept.put(key(k), run(100), 400).is_empty());
        }
        // full: the four are the old half now, and a use brings one back
        assert!(kept.put(key(4), run(100), 400).is_empty());
        assert_eq!((kept.young.len(), kept.old.len()), (1, 4));
        assert!(kept.get(&key(0), 400).is_some());
        assert_eq!((kept.young.len(), kept.old.len()), (2, 3));
        kept.put(key(5), run(100), 400);
        kept.put(key(6), run(100), 400);
        let out = kept.put(key(7), run(100), 400);
        assert_eq!(out.len(), 3, "those nobody used");
        assert!(kept.get(&key(0), 400).is_some() && kept.get(&key(1), 400).is_none());
        assert_eq!((kept.asked, kept.found, kept.late), (3, 2, 1));
        assert!(
            kept.get(&(0x44, [64, 64], [0, 0]), 400).is_none(),
            "another format"
        );
        assert!(
            kept.get(&(0x4D, [64, 60], [0, 0]), 400).is_none(),
            "another size"
        );
    }

    #[test]
    fn blocks_found_again_are_the_blocks_encoded() {
        let mut x = 7u64;
        let mut blocks = vec![0u8; 256 * 16];
        for b in &mut blocks {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            *b = (x >> 56) as u8;
        }
        for format in [0x44, 0x4B, 0x4D, 0x42] {
            let pitch = if format == 0x42 { 128 } else { 256 };
            let of = &blocks[..16 * pitch];
            let mut want = vec![0; 256 * 16];
            assert!(encode_rows(format, [64, 62], of, pitch, &mut want));
            ROOM.store(1 << 20, Relaxed);
            for _ in 0..2 {
                let mut got = vec![0; 256 * 16];
                assert!(encode_or_find(format, [64, 62], of, pitch, &mut got));
                assert!(got == want, "{format:#x}");
            }
        }
        assert!(lock(&KEPT).found >= 3);
        let mut to = vec![0; 256 * 16];
        assert!(!encode_or_find(0x50, [64, 64], &blocks, 256, &mut to));
        forget_encoded();
        assert_eq!(lock(&KEPT).young.len(), 0);
    }

    #[test]
    fn a_small_phone_keeps_little() {
        assert_eq!(
            [0, 3500, 7500, 11_300, 15_500].map(by_memory),
            [0, 109, 234, 353, 384]
        );
    }
}
