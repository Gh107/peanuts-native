// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Smoother next start: the pipelines a game's runs used, per game and driver, in two files beside the prewarm list.
//!
//! `<list>.<driver>.hot` holds record hashes (bit 0 set) and the runs since each was last used. A save writes this run's
//! first, then the runs before's it did not use, each a run older, the youngest first; one unused for [`AGE_MOST`] runs is
//! dropped, and at most [`MOST`] are kept. A record a game update, another shader library or another driver no longer has
//! matches nothing and ages out.
//!
//! `<list>.<driver>.tf` holds the transform feedback capture pipelines, which the list never takes: their vertex shader is
//! a capture variant whose modules carry the layout the game's program declares while it runs. An entry is the pipeline's
//! record with that layout; it stays while the first file keeps its hash.

use super::hashes::Hashes;
use super::record::{Key, PN_PREWARM_GRAPHICS, Record, layout};
use crate::learned::PnLearnedPipeline;
use crate::tf::PnTfLayout;
use std::mem::size_of;

/// Entries of the first file, runs one stays unused, and capture pipelines at most.
pub const MOST: usize = 4096;
pub const AGE_MOST: u8 = 24;
pub const CAPTURES: usize = 64;

const USED: &[u8; 8] = b"PNSWHOT1";
const CAPTURED: &[u8; 8] = b"PNSWTF01";
const ENTRY: usize = size_of::<PnLearnedPipeline>();

/// Why a file is not used.
type Unused = &'static str;

fn u32_at(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]])
}

/// The entries of a file of `size` bytes each, after its 24 bytes of header.
fn entries<'a>(
    d: &'a [u8],
    magic: &[u8; 8],
    size: usize,
    most: usize,
    other: Unused,
) -> Result<&'a [u8], Unused> {
    if d.len() < 24 {
        return Err("short");
    }
    if d[..8] != magic[..] {
        return Err("not a file of this form");
    }
    if u32_at(d, 12) != layout() {
        return Err(other);
    }
    let n = u32_at(d, 8) as usize;
    if n > most {
        return Err("longer than it may be");
    }
    if d.len() != 24 + n * size {
        return Err("short");
    }
    Ok(&d[24..])
}

/// The pipelines earlier runs used, and the shader library they were saved with.
pub fn used(d: &[u8]) -> Result<(Vec<PnLearnedPipeline>, u64), Unused> {
    let other = "of another list layout (its hashes name no record of this one)";
    let all = entries(d, USED, ENTRY, MOST, other)?;
    let read = |e: &[u8]| {
        let (hash, rest) = e.split_first_chunk::<8>()?;
        let hash = u64::from_le_bytes(*hash);
        let (age, pad) = rest.split_first()?;
        (hash & 1 != 0).then_some(PnLearnedPipeline {
            hash,
            age: *age,
            pad: pad.try_into().ok()?,
        })
    };
    let all: Option<Vec<_>> = all.chunks_exact(ENTRY).map(read).collect();
    let library = u64::from(u32_at(d, 16)) | u64::from(u32_at(d, 20)) << 32;
    Ok((all.ok_or("damaged")?, library))
}

/// What a save keeps: the run's own, then the runs before's.
pub fn merged(run: &Hashes, before: &[PnLearnedPipeline]) -> Vec<PnLearnedPipeline> {
    let mine = run.iter().map(|hash| PnLearnedPipeline {
        hash,
        ..Default::default()
    });
    let older = (0..AGE_MOST).flat_map(|age| {
        let of = move |e: &&PnLearnedPipeline| e.age == age && !run.has(e.hash | 1);
        before
            .iter()
            .filter(of)
            .map(move |e| PnLearnedPipeline { age: age + 1, ..*e })
    });
    mine.chain(older).take(MOST).collect()
}

fn head(magic: &[u8; 8], count: usize) -> Vec<u8> {
    let mut out = magic.to_vec();
    out.extend((count as u32).to_le_bytes());
    out.extend(layout().to_le_bytes());
    out
}

pub fn used_file(entries: &[PnLearnedPipeline], library: u64) -> Vec<u8> {
    let mut out = head(USED, entries.len());
    out.extend(library.to_le_bytes());
    for e in entries {
        out.extend(e.hash.to_le_bytes());
        out.push(e.age);
        out.extend(e.pad);
    }
    out
}

/// A capture pipeline: its record (the first shader is the variant's base vertex shader), key and capture layout.
/// cbindgen:ignore
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Capture {
    pub hash: u64,
    pub record: Record,
    pub key: Key,
    pub layout: PnTfLayout,
    pub pad: [u8; 4],
}

const CAPTURE: usize = size_of::<Capture>();
const _: () = assert!(CAPTURE == 8 + 48 + 992 + size_of::<PnTfLayout>() + 4 && CAPTURE % 8 == 0);

impl Capture {
    pub fn new(record: Record, key: &[u8], layout: PnTfLayout) -> Self {
        Self {
            hash: Self::hash(&record, key),
            record,
            key: Key::of(key),
            layout,
            pad: [0; 4],
        }
    }

    /// No record of the list has it, and it is an entry of the first file too.
    fn hash(record: &Record, key: &[u8]) -> u64 {
        const SALT: u64 = 0x4654_5753_504e_4950;
        (record.hash(key) ^ SALT) | 1
    }

    /// Whether the prewarm may take it: a usable vertex pipeline under its own hash, and a layout as a control section
    /// gives one. (What the device can capture is checked when its variant is made.)
    pub fn usable(&self) -> bool {
        let (r, len) = (&self.record, self.record.len as usize);
        let Some((key, rest)) = self.key.bytes().split_at_checked(len) else {
            return false;
        };
        r.kind == PN_PREWARM_GRAPHICS
            && r.bad == 0
            && r.usable(key)
            && self.hash == Self::hash(r, key)
            && rest.iter().all(|b| *b == 0)
            && self.layout.valid()
    }
}

/// The capture pipelines of a file the prewarm may take, and whether it held others.
pub fn captures(d: &[u8]) -> Result<(Vec<Capture>, bool), Unused> {
    const OTHER: Unused = "of another list layout (its records name no pipeline of this host)";
    // (a file of another entry size is another host's, whatever its layout says)
    if d.len() >= 24 && d[..8] == CAPTURED[..] && u32_at(d, 16) as usize != CAPTURE {
        return Err(OTHER);
    }
    let all = entries(d, CAPTURED, CAPTURE, CAPTURES, OTHER)?;
    let read = |e: &[u8]| {
        // SAFETY: a whole entry of plain integers, any bytes are a value.
        unsafe { e.as_ptr().cast::<Capture>().read_unaligned() }
    };
    let good: Vec<_> = all
        .chunks_exact(CAPTURE)
        .map(read)
        .filter(Capture::usable)
        .collect();
    let skipped = good.len() * CAPTURE != all.len();
    Ok((good, skipped))
}

/// The run's, then the runs before's, each once, while `kept` holds its hash.
pub fn kept_captures(
    run: &[Capture],
    before: &[Capture],
    kept: &[PnLearnedPipeline],
) -> Vec<Capture> {
    let mut hashes = Hashes::default();
    for e in kept {
        hashes.add(e.hash | 1);
    }
    let mut out: Vec<Capture> = Vec::new();
    for c in run.iter().chain(before) {
        if out.len() < CAPTURES && hashes.has(c.hash) && !out.iter().any(|o| o.hash == c.hash) {
            out.push(*c);
        }
    }
    out
}

pub fn captures_file(all: &[Capture]) -> Vec<u8> {
    let mut out = head(CAPTURED, all.len());
    out.extend((CAPTURE as u32).to_le_bytes());
    out.extend([0; 4]);
    for c in all {
        // SAFETY: plain integers without padding (the sizes above).
        out.extend(unsafe { &*std::ptr::from_ref(c).cast::<[u8; CAPTURE]>() });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::record::DYNAMIC_KEY;
    use super::*;

    fn entry(hash: u64, age: u8) -> PnLearnedPipeline {
        PnLearnedPipeline {
            hash,
            age,
            ..Default::default()
        }
    }

    #[test]
    fn a_file_of_used_pipelines() {
        let all = [entry(0x101, 0), entry(0x203, 2), entry(0x305, 7)];
        let file = used_file(&all, 0x1234_5678_9abc);
        let (back, library) = used(&file).unwrap();
        assert_eq!(library, 0x1234_5678_9abc);
        assert!(
            back.iter()
                .zip(&all)
                .all(|(a, b)| (a.hash, a.age) == (b.hash, b.age))
        );
        assert!(used(&used_file(&[], 1)).unwrap().0.is_empty());
        for (at, why) in [
            (0, "form"),
            (12, "layout"),
            (24, "damaged"),
            (8, "short"),
            (10, "longer"),
        ] {
            let mut bad = file.clone();
            bad[at] ^= 1;
            assert!(used(&bad).unwrap_err().contains(why), "{at}");
        }
        assert!(used(&file[..10]).is_err() && used(&file[..file.len() - 1]).is_err());
        assert!(used(&[file, vec![0; 16]].concat()).is_err());
    }

    #[test]
    fn a_save_ages_what_the_run_did_not_use() {
        let mut run = Hashes::default();
        run.add(0xA1);
        run.add(0x203); // used again
        let before = [
            entry(0x203, 3),
            entry(0x305, AGE_MOST - 1),
            entry(0x407, AGE_MOST),
            entry(0x509, 0),
        ];
        let kept: Vec<_> = merged(&run, &before)
            .iter()
            .map(|e| (e.hash, e.age))
            .collect();
        assert_eq!(kept[2..], [(0x509, 1), (0x305, AGE_MOST)]);
        assert!(kept[..2].contains(&(0xA1, 0)) && kept[..2].contains(&(0x203, 0)));
        assert_eq!(merged(&Hashes::default(), &before).len(), 3);
        // a run of as many new ones as a file holds leaves none of the runs before
        let mut full = Hashes::default();
        (1..=MOST as u64).for_each(|i| _ = full.add(i << 8 | 1));
        let kept = merged(&full, &before);
        assert!(kept.len() == MOST && kept.iter().all(|e| e.age == 0));
    }

    /// One buffer of two outputs: Location 0 with 4 components, Location 3 with 2.
    fn capture(vs: u64, fs: u64) -> Capture {
        let mut key = Key::of(&[]);
        (key.state.ncolor, key.state.samples, key.state.topo) = (1, 1, 3);
        let mut l = PnTfLayout::default();
        (l.stride[0], l.n[0]) = (24, 2);
        (l.loc[0][1], l.comp[0][0], l.comp[0][1]) = (3, 4, 2);
        let record = Record {
            len: DYNAMIC_KEY as u32,
            shaders: [vs, fs, 0, 0, 0],
            ..Record::default()
        };
        Capture::new(record, &key.bytes()[..DYNAMIC_KEY], l)
    }

    #[test]
    fn what_a_capture_pipeline_may_be() {
        let good = capture(0x1111, 0x2222);
        assert!(good.usable() && good.hash & 1 == 1);
        assert_ne!(
            good.hash,
            good.record.hash(&good.key.bytes()[..DYNAMIC_KEY]) | 1
        );
        let changes: [fn(&mut Capture); 10] = [
            |c| c.hash ^= 2,
            |c| c.record.instance[0] = 1,
            |c| c.record.kind = 1,
            |c| c.key.state.ncolor = 200,
            |c| c.key.vertex.vb[32].pad[2] = 1, // past the key's bytes
            |c| c.layout.stride[0] = 28,        // not what its outputs make
            |c| (c.layout.comp[0][1], c.layout.stride[0]) = (5, 36),
            |c| c.layout.loc[0][1] = 32,
            |c| c.layout.n[1] = 1,      // outputs without a stride
            |c| c.layout.loc[0][2] = 9, // a byte past its outputs: the first use compares bytes
        ];
        for (i, change) in changes.iter().enumerate() {
            let mut c = good;
            change(&mut c);
            if i > 0 {
                c.hash = Capture::hash(&c.record, &c.key.bytes()[..DYNAMIC_KEY]);
            }
            assert!(!c.usable(), "{i}");
        }
    }

    #[test]
    fn a_file_of_capture_pipelines() {
        let all = [capture(1, 2), capture(3, 2), capture(5, 6)];
        let hashes = |c: &[Capture]| c.iter().map(|c| c.hash).collect::<Vec<_>>();
        let file = captures_file(&all);
        let (back, skipped) = captures(&file).unwrap();
        assert_eq!((hashes(&back), skipped), (hashes(&all), false));
        assert!(back[0].layout == all[0].layout);
        let mut damaged = all;
        damaged[1].layout.stride[0] = 4;
        let (back, skipped) = captures(&captures_file(&damaged)).unwrap();
        assert_eq!(
            (hashes(&back), skipped),
            (vec![all[0].hash, all[2].hash], true)
        );
        for at in [0, 12, 16] {
            let mut bad = file.clone();
            bad[at] ^= 1;
            assert!(captures(&bad).is_err(), "{at}");
        }
        assert!(captures(&file[..file.len() - 1]).is_err() && captures(&[]).is_err());
        let many: Vec<_> = (0..=CAPTURES as u64)
            .map(|i| capture(0x100 + i, 2))
            .collect();
        assert!(captures(&captures_file(&many)).is_err());
        assert_eq!(
            captures(&captures_file(&many[1..])).unwrap().0.len(),
            CAPTURES
        );
        assert!(captures(&captures_file(&[])).unwrap().0.is_empty());
    }

    #[test]
    fn captures_age_out_with_their_hashes() {
        let [a, b, c] = [capture(1, 2), capture(3, 2), capture(5, 6)];
        let kept = |hashes: &[u64]| {
            let hashes: Vec<_> = hashes.iter().map(|h| entry(*h, 0)).collect();
            let kept = kept_captures(&[b, a], &[a, c], &hashes);
            kept.iter().map(|c| c.hash).collect::<Vec<_>>()
        };
        assert_eq!(kept(&[a.hash, b.hash, 0x77]), [b.hash, a.hash]);
        assert_eq!(kept(&[a.hash, b.hash, c.hash]), [b.hash, a.hash, c.hash]);
        assert!(kept(&[]).is_empty());
    }
}
