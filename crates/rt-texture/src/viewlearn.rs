// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Learned view formats (`vka_tex.c`): pairs of an image format and another format of the same
//! texel size that a texture of that format and size was seen viewed in. Every image made from then
//! on with that format and size takes the other format in its format list (`MUTABLE_FORMAT`), so a
//! texture over the same memory, or a view in that format, shares the image. Pairs learned from a
//! shader-image view are kept for every size (`w == h == 0`). The pairs are kept in
//! `$DM_TEMP/vk_view_formats.txt` (one `a b w h` line each), so the next run makes the image right
//! from its first use.
//!
//! The table holds [`PN_TEX_VL_CAP`] pairs, at most [`PN_TEX_VL_PER_IMAGE`] for one image format
//! and size (an image's format list holds that many). It held 64 and learned nothing more once
//! full: Mario Kart 8 Deluxe on the AYN Thor filled it in its first race (its render targets come
//! in many sizes). Now a pair learned into a full table takes the place of the one used longest
//! ago (learned, read, or handed to an image), and the file keeps the pairs most recently used
//! first, so a game's current pairs survive the next run's reading too.
//!
//! A pair is taken (learned, or read from the file) only when both formats are uncompressed colour
//! formats of one texel size (`format::texel_bytes`): a format list may hold only formats
//! compatible with the image's, and a bad pair in the file (an older build's, a hand edit) would
//! break that rule on every image of its format in every run.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::format::texel_bytes;

/// Pairs the table holds.
pub const PN_TEX_VL_CAP: u32 = 512;
/// Learned formats one image format and size take at most, and so an image's format list
/// ([`crate::view_formats`]).
///
/// Four were too few: EA SPORTS FC 27's 1440x816 RGBA8 target had R32_UINT, R32_SFLOAT, B10G11R11
/// and R16G16_SFLOAT before A2B10G10R10, which its compute pass binds as a shader image, so the
/// remade image never listed it and the stores went nowhere.
pub const PN_TEX_VL_PER_IMAGE: u32 = 8;

/// One pair: image format `a`, the other format `b`, the size (0 x 0: every size), whether it is
/// for this run only (not written), and when it was last used (the table's clock).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair {
    pub a: i32,
    pub b: i32,
    pub w: u32,
    pub h: u32,
    pub run: bool,
    pub used: u64,
}

/// Whether `a` and `b` may share an image: two uncompressed colour formats of one texel size.
pub fn pair_ok(a: i32, b: i32) -> bool {
    let n = texel_bytes(a);
    n != 0 && a != b && n == texel_bytes(b)
}

/// What `learn` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Learned {
    Known,
    /// Already available to this run, newly needed across runs.
    Promoted,
    New {
        evicted: bool,
    },
    ImageFull,
}

/// The table and the file behind it.
#[derive(Clone, Debug)]
pub struct ViewLearn {
    pub pairs: Vec<Pair>,
    pub path: Option<PathBuf>,
    save_blocked: bool,
    clock: u64,
    cap: usize,
}

impl Default for ViewLearn {
    fn default() -> Self {
        Self::new(0)
    }
}

impl ViewLearn {
    /// An empty table of `cap` pairs (0: [`PN_TEX_VL_CAP`]).
    pub fn new(cap: usize) -> Self {
        Self {
            cap: if cap == 0 {
                PN_TEX_VL_CAP as usize
            } else {
                cap
            },
            pairs: Vec::new(),
            clock: 0,
            path: None,
            save_blocked: false,
        }
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn same_image(&self, a: i32, w: u32, h: u32) -> usize {
        self.pairs
            .iter()
            .filter(|p| p.a == a && p.w == w && p.h == h)
            .count()
    }

    /// The pairs of a file's text, read in order (the first lines are the most recently used): the
    /// number kept and the number of lines dropped (not a pair of one texel size, duplicates,
    /// past the most for one format and size, past the table's size).
    pub fn read(&mut self, text: &str) -> (usize, usize) {
        let mut dropped = 0;
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let n = lines.len() as u64;
        for (k, ln) in lines.into_iter().enumerate() {
            let v: Vec<&str> = ln.split_whitespace().collect();
            let parsed = (v.len() == 4)
                .then(|| {
                    Some((
                        v[0].parse::<u32>().ok()? as i32,
                        v[1].parse::<u32>().ok()? as i32,
                        v[2].parse::<u32>().ok()?,
                        v[3].parse::<u32>().ok()?,
                    ))
                })
                .flatten();
            let Some((a, b, w, h)) = parsed else {
                dropped += 1;
                continue;
            };
            let dup = self
                .pairs
                .iter()
                .any(|p| p.a == a && p.b == b && p.w == w && p.h == h);
            if (w == 0) != (h == 0)
                || !pair_ok(a, b)
                || dup
                || self.same_image(a, w, h) >= PN_TEX_VL_PER_IMAGE as usize
                || self.pairs.len() >= self.cap
            {
                dropped += 1;
                continue;
            }
            // the file's order is the use order: its first line was used last
            self.pairs.push(Pair {
                a,
                b,
                w,
                h,
                run: false,
                used: n - k as u64,
            });
        }
        self.clock = self.clock.max(n);
        (self.pairs.len(), dropped)
    }

    /// The file's text: the pairs kept across runs, the most recently used first.
    pub fn text(&self) -> String {
        let mut keep: Vec<&Pair> = self.pairs.iter().filter(|p| !p.run).collect();
        keep.sort_by_key(|p| core::cmp::Reverse(p.used));
        keep.iter()
            .map(|p| format!("{} {} {} {}\n", p.a as u32, p.b as u32, p.w, p.h))
            .collect()
    }

    /// The other formats an image of format `a` and size `w` x `h` takes (`img`: it has image
    /// intent, so it also takes the pairs kept for every size), at most `max`, each once; they
    /// count as used.
    pub fn formats(&mut self, a: i32, w: u32, h: u32, img: bool, max: usize) -> Vec<i32> {
        let now = self.tick();
        let mut out = Vec::new();
        for p in self.pairs.iter_mut() {
            if out.len() >= max {
                break;
            }
            if p.a == a && ((p.w == w && p.h == h) || (img && p.w == 0 && p.h == 0)) {
                p.used = now;
                if !out.contains(&p.b) {
                    out.push(p.b);
                }
            }
        }
        out
    }

    /// Learns `b` as a view of images of format `a` and size `w` x `h` (`run`: for this run only).
    pub fn learn(&mut self, a: i32, b: i32, w: u32, h: u32, run: bool) -> Learned {
        if !pair_ok(a, b) {
            return Learned::Known;
        }
        let now = self.tick();
        if let Some(p) = self
            .pairs
            .iter_mut()
            .find(|p| p.a == a && p.b == b && p.w == w && p.h == h)
        {
            p.used = now;
            if p.run && !run {
                p.run = false;
                return Learned::Promoted;
            }
            return Learned::Known;
        }
        if self.same_image(a, w, h) >= PN_TEX_VL_PER_IMAGE as usize {
            return Learned::ImageFull;
        }
        let pair = Pair {
            a,
            b,
            w,
            h,
            run,
            used: now,
        };
        if self.pairs.len() < self.cap {
            self.pairs.push(pair);
            return Learned::New { evicted: false };
        }
        let oldest = (0..self.pairs.len())
            .min_by_key(|&i| self.pairs[i].used)
            .unwrap_or(0);
        self.pairs[oldest] = pair;
        Learned::New { evicted: true }
    }

    /// Reads the pairs kept in `path` (None: none are kept across runs), which the file is from now on: how many, how many
    /// lines were dropped, and false when the file could not be written again without those.
    pub fn open(&mut self, path: Option<PathBuf>) -> std::io::Result<(usize, usize, bool)> {
        *self = Self::new(self.cap);
        let Some(path) = path else {
            return Ok((0, 0, true));
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                std::fs::rename(&path, path.with_extension("bad"))?;
                self.path = Some(path);
                return Err(e);
            }
            Err(e) => {
                self.save_blocked = true;
                return Err(e);
            }
        };
        self.path = Some(path);
        let (n, dropped) = self.read(&text);
        Ok((n, dropped, dropped == 0 || self.save()))
    }

    /// Writes the file (a temporary file renamed over it, so a run that ends while writing leaves
    /// the old one); `true` when there is no file to write or it was written.
    pub fn save(&self) -> bool {
        let Some(path) = &self.path else {
            return !self.save_blocked;
        };
        write_whole(path, &self.text()).is_ok()
    }
}

fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let r = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        drop(f);
        // no fsync: the rename alone keeps the old file whole when a run ends while writing, and
        // a sync on each new pair would stall the replay thread for milliseconds under the
        // texture locks
        std::fs::rename(&tmp, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}
