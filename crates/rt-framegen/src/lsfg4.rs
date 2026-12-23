// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The passes of LSFG 4: which program reads and writes which images, and which passes may run beside each other. No
//! Vulkan here. What each program does with its bindings follows LSFG4-VK by AreChen (GPL-3.0-only, `app/NOTICE.md`).
//!
//! A game frame is taken in once ([`Plan::prepare`]: a pyramid of smaller pictures and four images of features per
//! level), a pair of frames is compared once ([`Plan::compare`]: motion and weights, from the coarsest level to the finest, in
//! both directions), and each generated frame is one more pass ([`Plan::generate`]).

use crate::dxbc::ComputeShader;
use crate::pyramid_spv::{PYRAMID_GROUP, PYRAMID_SHARED, PYRAMID_SPV};

/// What a pass reads where its program has a binding and there is nothing to read: zeros.
pub const NOTHING: u32 = u32::MAX;
/// The image a generated frame goes to.
pub const OUTPUT: u32 = u32::MAX - 1;

/// The first program, the only one with groups of more than 256 threads: it has 1024.
pub const PYRAMID: u32 = 401;
const PYRAMID_TAIL: u32 = 402;
const MERGE: u32 = 403;
const GENERATE: u32 = 404;
const SMOOTH: u32 = 432;
/// The pyramid's levels the first program makes; a group makes 64 x 64 texels of the finest.
const FIRST_LEVELS: usize = 7;
const TILE: u32 = 64;
const MAX_LEVELS: usize = 10;
/// The finest levels, whose motion is refined a second time.
const FINE_LEVELS: usize = 3;
const SMALLEST: u32 = 128;
const LARGEST: u32 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Rgba8,
    Rg16f,
    R16f,
    R8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Image {
    pub size: [u32; 2],
    pub format: Format,
}

/// Where the GPU's time goes, for the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    Pyramid,
    Features,
    Motion,
    Merge,
    Generate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pass {
    pub program: u32,
    /// The image at texture register 0, 1, ...
    pub reads: Vec<u32>,
    /// The image at storage register 0, 1, ...
    pub writes: Vec<u32>,
    /// The size the program's groups have to cover.
    pub cover: [u32; 2],
    /// It waits for every pass before it.
    pub barrier: bool,
    pub part: Part,
}

/// The images and the passes for frames of one size. Two banks of features take turns: a frame goes to bank `count & 1`.
#[derive(Clone, Debug)]
pub struct Plan {
    pub images: Vec<Image>,
    /// The game frames: the image a frame is copied into, for each bank.
    pub frames: [u32; 2],
    /// What the comparison of the pair before leaves for the next: zero where there is none.
    pub past: u32,
    pub prepare: [Vec<Pass>; 2],
    /// Between the frame in the other bank and the one in this.
    pub compare: [Vec<Pass>; 2],
    pub generate: [Pass; 2],
}

/// The constant block of the programs; `phase` is the place of the generated frame between the two.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Constants {
    origin: [u32; 2],
    alpha: u32,
    hdr: u32,
    inverse_scale: f32,
    phase: f32,
    unused: [u32; 2],
}

impl Constants {
    pub fn new(flow_percent: u32, phase: f32) -> Self {
        Self {
            inverse_scale: 100.0 / flow_percent as f32,
            phase,
            ..Default::default()
        }
    }
}

/// The images of one level.
struct Level {
    picture: u32,
    features: [[u32; 4]; 2],
    motion: [u32; 2],
    fine: [u32; 2],
    weights: [[u32; 2]; 2],
    /// Half and a quarter of the level's size, for what its features are made of.
    half: [u32; 6],
    quarter: [u32; 8],
}

#[derive(Default)]
struct Images(Vec<Image>);

impl Images {
    fn one(&mut self, size: [u32; 2], format: Format) -> u32 {
        self.0.push(Image { size, format });
        self.0.len() as u32 - 1
    }

    fn some<const N: usize>(&mut self, size: [u32; 2], format: Format) -> [u32; N] {
        [(); N].map(|()| self.one(size, format))
    }
}

fn halved(size: [u32; 2], times: u32) -> [u32; 2] {
    (0..times).fold(size, |s, _| s.map(|n| n.div_ceil(2)))
}

/// Passes in an order that works when each waits for the one before.
struct Passes<'a> {
    images: &'a [Image],
    all: Vec<Pass>,
}

impl Passes<'_> {
    fn add(&mut self, part: Part, program: u32, reads: &[&[u32]], writes: &[u32]) {
        self.all.push(Pass {
            program,
            reads: reads.concat(),
            writes: writes.to_vec(),
            // an image for writes nobody needs is one texel large
            cover: writes
                .iter()
                .map(|&i| self.images[i as usize].size)
                .max()
                .unwrap_or_default(),
            barrier: false,
            part,
        });
    }

    /// The passes with as few barriers as their images allow: each as early as what it reads and writes is ready, and the
    /// ones of a kind of moment beside each other.
    fn scheduled(self) -> Vec<Pass> {
        // for each image, the moments after which it is written and read for the last time
        let mut written = vec![0; self.images.len()];
        let mut read = vec![0; self.images.len()];
        let mut timed: Vec<(u32, Pass)> = Vec::with_capacity(self.all.len());
        for pass in self.all {
            let of = |all: &[u32], ids: &[u32]| {
                let known = ids.iter().filter(|&&i| i != NOTHING);
                known.map(|&i| all[i as usize]).max().unwrap_or(0)
            };
            let ready = of(&written, &pass.reads)
                .max(of(&written, &pass.writes))
                .max(of(&read, &pass.writes));
            for &i in pass.reads.iter().filter(|&&i| i != NOTHING) {
                read[i as usize] = read[i as usize].max(ready + 1);
            }
            for &i in &pass.writes {
                written[i as usize] = ready + 1;
            }
            timed.push((ready, pass));
        }
        timed.sort_by_key(|t| t.0);
        let mut last = None;
        timed
            .into_iter()
            .map(|(moment, mut pass)| {
                pass.barrier = last.replace(moment) != Some(moment);
                pass
            })
            .collect()
    }
}

impl Plan {
    /// For frames of `size`, with the motion looked for at `flow_percent` (25 to 100) of it. None: too small or too large.
    pub fn new(size: [u32; 2], flow_percent: u32) -> Option<Plan> {
        let flow = size.map(|n| (n * flow_percent + 50) / 100);
        let short = flow[0].min(flow[1]);
        if !(25..=100).contains(&flow_percent)
            || short < SMALLEST
            || size.iter().any(|&n| n > LARGEST)
        {
            return None;
        }
        // the coarsest level keeps two texels or more on its shorter side
        let count = (3..MAX_LEVELS)
            .find(|&n| short <= 1 << (n + 2))
            .unwrap_or(MAX_LEVELS);

        let mut images = Images::default();
        let frames = images.some(size, Format::Rgba8);
        let heads: [[u32; 2]; 2] = [(); 2].map(|()| images.some(halved(flow, 1), Format::Rgba8));
        let mask = [
            images.one(halved(flow, 1), Format::R8),
            images.one(halved(flow, 1), Format::R16f),
        ];
        let mask_half: [u32; 2] = images.some(halved(flow, 1), Format::Rgba8);
        let mask_quarter: [u32; 4] = images.some(halved(flow, 2), Format::Rgba8);
        let merged: [u32; 2] = images.some(halved(flow, 2), Format::R16f);
        let mut picture = flow;
        let mut levels = Vec::new();
        for n in 0..count {
            let (half, quarter) = (halved(picture, 1), halved(picture, 2));
            levels.push(Level {
                picture: images.one(picture, Format::Rgba8),
                features: [(); 2].map(|()| images.some(quarter, Format::Rgba8)),
                motion: images.some(quarter, Format::Rg16f),
                fine: if n < FINE_LEVELS {
                    images.some(quarter, Format::Rg16f)
                } else {
                    [NOTHING; 2]
                },
                weights: [(); 2].map(|()| images.some(quarter, Format::R16f)),
                half: images.some(half, Format::Rgba8),
                quarter: images.some(quarter, Format::Rgba8),
            });
            picture = half;
        }
        // the three searches in the two directions run beside each other: each has its own images to work in
        let work: Vec<[[Work; 2]; 3]> = (0..count as u32)
            .map(|n| {
                let quarter = halved(flow, n + 2);
                [(); 3].map(|()| [(); 2].map(|()| Work::new(&mut images, quarter)))
            })
            .collect();

        // a program writes to every one of its bindings, needed or not. Each pass has an image of its own for that: two
        // passes beside each other must not write to the same one
        let mut lost = || images.one([1, 1], Format::Rgba8);
        let (lost_copy, lost_tail) = (lost(), lost());
        let lost_smooth: Vec<[u32; 2]> = levels.iter().map(|_| [lost(), lost()]).collect();

        let images = images.0;
        let prepare = [0, 1].map(|bank| {
            let mut p = Passes {
                images: &images,
                all: Vec::new(),
            };
            // it would write the frame once more, which is here already
            let mut first = vec![lost_copy];
            first.extend((0..FIRST_LEVELS).map(|n| levels.get(n).map_or(lost_copy, |l| l.picture)));
            p.add(Part::Pyramid, PYRAMID, &[&[frames[bank]]], &first);
            if count > FIRST_LEVELS {
                let rest = (FIRST_LEVELS..MAX_LEVELS)
                    .map(|n| levels.get(n).map_or(lost_tail, |l| l.picture))
                    .collect::<Vec<u32>>();
                let from = levels[FIRST_LEVELS - 1].picture;
                p.add(Part::Pyramid, PYRAMID_TAIL, &[&[from]], &rest);
                // its threads run over the picture it reads
                p.all[1].cover = halved(flow, FIRST_LEVELS as u32 - 1);
            }
            for (n, l) in levels.iter().enumerate() {
                let (a, b) = (&l.half[..2], &l.half[2..4]);
                let (c, d) = l.quarter.split_at(4);
                // the finest level's are kept for the mask
                let head = if n == 0 { &heads[bank] } else { &l.half[4..] };
                p.add(Part::Features, 416, &[&[l.picture]], a);
                p.add(Part::Features, 417, &[a], b);
                p.add(Part::Features, 418, &[a, b], head);
                p.add(Part::Features, 419, &[head], c);
                p.add(Part::Features, 420, &[head, c], d);
                p.add(Part::Features, 421, &[d], &l.features[bank]);
            }
            p.scheduled()
        });

        let compare = [0, 1].map(|bank| {
            let mut p = Passes {
                images: &images,
                all: Vec::new(),
            };
            let (now, before) = (bank, 1 - bank);
            let (a, b) = mask_quarter.split_at(2);
            p.add(
                Part::Motion,
                427,
                &[&heads[before], &heads[now]],
                &mask_half,
            );
            p.add(Part::Motion, 428, &[&mask_half, &mask[1..]], b);
            p.add(Part::Motion, 429, &[b], a);
            p.add(Part::Motion, 430, &[a], b);
            p.add(Part::Motion, 431, &[b], &mask);
            for n in (0..count).rev() {
                let (l, coarse) = (&levels[n], levels.get(n + 1));
                for way in 0..2 {
                    let features = [l.features[before ^ way], l.features[now ^ way]].concat();
                    let one = |id: Option<u32>| id.filter(|&i| i != NOTHING).into_iter().collect();
                    let prior: Vec<u32> = one(coarse.map(|c| c.motion[way]));
                    let w = &work[n][0][way];
                    let (c, d) = w.eighth.split_at(4);
                    p.add(Part::Motion, 405, &[&features, &prior], &w.quarter[..3]);
                    p.add(Part::Motion, 406, &[&w.quarter[..3]], c);
                    p.add(Part::Motion, 407, &[c], d);
                    p.add(Part::Motion, 408, &[d], c);
                    p.add(Part::Motion, 409, &[c], d);
                    p.add(Part::Motion, SMOOTH, &[d], &w.quarter);
                    p.add(Part::Motion, 410, &[&w.quarter, &prior], &[l.motion[way]]);

                    let mut found = vec![l.motion[way]];
                    if n < FINE_LEVELS {
                        let prior: Vec<u32> = one(coarse.map(|c| c.fine[way]));
                        let w = &work[n][1][way];
                        let (c, d) = w.eighth.split_at(4);
                        p.add(Part::Motion, 411, &[&features, &prior], &w.quarter);
                        p.add(Part::Motion, 412, &[&w.quarter], c);
                        p.add(Part::Motion, 413, &[c], d);
                        p.add(Part::Motion, 414, &[d], c);
                        p.add(Part::Motion, SMOOTH, &[c], &w.quarter);
                        p.add(Part::Motion, 415, &[&w.quarter, &prior], &[l.fine[way]]);
                        found.push(l.fine[way]);
                    }

                    let w = &work[n][2][way];
                    let (a, c, d) = (&w.quarter[..2], &w.eighth[..2], &w.eighth[2..4]);
                    let prior: Vec<u32> =
                        coarse.map_or(Vec::new(), |c| c.weights.map(|w| w[way]).to_vec());
                    p.add(Part::Motion, 422, &[&features, &found], a);
                    p.add(Part::Motion, 423, &[a], c);
                    p.add(Part::Motion, 424, &[c], d);
                    p.add(Part::Motion, 425, &[d], c);
                    let lost = lost_smooth[n][way];
                    p.add(Part::Motion, SMOOTH, &[c], &[a[0], a[1], lost, lost]);
                    let to = l.weights.map(|w| w[way]);
                    p.add(Part::Motion, 426, &[a, &prior], &to);
                }
            }
            let l = &levels[0];
            p.add(Part::Merge, MERGE, &[&l.fine, &l.weights[1]], &merged);
            p.scheduled()
        });

        let l = &levels[0];
        let generate = [0, 1].map(|bank| Pass {
            program: GENERATE,
            reads: [
                &[frames[1 - bank], frames[bank]][..],
                &l.motion,
                &l.fine,
                &l.weights[0],
                &l.weights[1],
                &merged,
                &mask[..1],
            ]
            .concat(),
            writes: vec![OUTPUT],
            cover: size,
            barrier: true,
            part: Part::Generate,
        });
        Some(Plan {
            images,
            frames,
            past: mask[1],
            prepare,
            compare,
            generate,
        })
    }
}

/// What one search in one direction works in, for a level.
struct Work {
    quarter: [u32; 4],
    eighth: [u32; 8],
}

impl Work {
    fn new(images: &mut Images, quarter: [u32; 2]) -> Self {
        Self {
            quarter: images.some(quarter, Format::Rgba8),
            eighth: images.some(halved(quarter, 1), Format::Rgba8),
        }
    }
}

/// How many groups of `group` threads cover the pass.
pub fn groups(pass: &Pass, group: [u32; 3]) -> [u32; 2] {
    let per = if pass.program == PYRAMID {
        [TILE; 2]
    } else {
        [group[0], group[1]]
    };
    [0, 1].map(|i| pass.cover[i].div_ceil(per[i]))
}

/// Which part of the time between two game frames the GPU may spend on the generated ones.
const SHARE: f64 = 0.2;
/// Over its share by this much before a step is taken back: times waver.
const TOLERANCE: f64 = 1.15;
/// A game slower by this much after a step up pays for it itself (its GPU was full), whatever the share.
const SLOWER: f64 = 1.05;
const FLOWS: [u32; 5] = [25, 35, 50, 75, 100];
/// The part of a pair's cost that does not grow with the area, as area: of the whole picture's, measured on an Adreno 740
/// at 1280x720 and 1920x1080 (0.06 to 0.1).
const FIXED: f64 = 0.06;
/// Game frames that one [`Measured`] is made of.
pub const MEASURED_FRAMES: usize = 64;
/// Milliseconds until a step that took too long is tried again, twice as long after each failure, up to four minutes.
const FORGET_MS: f64 = 30_000.0;
const FORGET_AT_MOST_MS: f64 = 240_000.0;

/// What the GPU took: milliseconds for a pair of frames and for each generated frame, and how many of these a pair has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measured {
    pub pair_ms: f64,
    pub each_ms: f64,
    pub generated: f64,
}

/// The motion's resolution chosen by what it costs on this device, in this game: the highest that fits its share and does
/// not slow the game down.
#[derive(Clone, Copy, Debug)]
pub struct AutoFlow {
    step: usize,
    /// The game's frame time before the last step up, until the first measurement after it. 0: there is none to judge.
    before_ms: f64,
    /// The lowest step that was found to take too long, the milliseconds since, and how long that counts.
    too_much: usize,
    since_ms: f64,
    forget_ms: f64,
    /// Whether [`Self::over`] has said it.
    told: bool,
}

impl Default for AutoFlow {
    fn default() -> Self {
        Self {
            // the lowest: only a step up is judged by the game's own pace, so a game that fills the GPU starts with the least
            step: 0,
            before_ms: 0.0,
            too_much: FLOWS.len(),
            since_ms: 0.0,
            forget_ms: FORGET_MS,
            told: false,
        }
    }
}

impl AutoFlow {
    pub fn percent(&self) -> u32 {
        FLOWS[self.step]
    }

    /// The pictures have another size: what was too much may fit now.
    pub fn resized(&mut self) {
        (self.too_much, self.forget_ms) = (FLOWS.len(), FORGET_MS);
        (self.before_ms, self.told) = (0.0, false);
    }

    /// The milliseconds there are for it, when a measurement made at the lowest step is over them: said once.
    pub fn over(&mut self, m: Measured, now_ms: f64) -> Option<f64> {
        let share = now_ms * SHARE;
        let over = self.step == 0 && m.pair_ms + m.each_ms * m.generated > share * TOLERANCE;
        (over && !std::mem::replace(&mut self.told, true)).then_some(share)
    }

    /// Takes a measurement made at [`Self::percent`] while the game took `now_ms` for a frame. Whether the choice changed.
    pub fn measured(&mut self, m: Measured, now_ms: f64) -> bool {
        let generated = m.each_ms * m.generated;
        let share = now_ms * SHARE;
        let before = std::mem::take(&mut self.before_ms);
        let slowed = before > 0.0 && now_ms > before * SLOWER;
        if slowed || m.pair_ms + generated > share * TOLERANCE {
            if self.step > 0 {
                // the same step again: it is not worth a try so soon
                if self.step == self.too_much {
                    self.forget_ms = (self.forget_ms * 2.0).min(FORGET_AT_MOST_MS);
                }
                (self.too_much, self.since_ms) = (self.step, 0.0);
            }
            let lower = self.step.saturating_sub(1);
            return std::mem::replace(&mut self.step, lower) != lower;
        }
        self.since_ms += now_ms * MEASURED_FRAMES as f64;
        let next = self.step + 1;
        let forbidden = next >= self.too_much && self.since_ms < self.forget_ms;
        if next == FLOWS.len() || forbidden {
            return false;
        }
        let cost = |step: usize| (f64::from(FLOWS[step]) / 100.0).powi(2) + FIXED;
        let fits = m.pair_ms * cost(next) / cost(self.step) + generated <= share;
        if fits {
            (self.step, self.before_ms) = (next, now_ms);
        }
        fits
    }
}

/// `flow_percent`, or as much more as pictures of `size` need for the smallest pyramid.
pub fn flow_for(size: [u32; 2], flow_percent: u32) -> u32 {
    let short = size[0].min(size[1]).max(1);
    flow_percent.max((SMALLEST * 100).div_ceil(short)).min(100)
}

/// The first program for a GPU whose groups hold fewer threads than the original's: `shaders/pyramid.comp`, adapted from
/// LSFG4-VK, with the original's bindings and, on the same GPU, its picture bit for bit.
pub fn with_small_groups(original: ComputeShader) -> ComputeShader {
    ComputeShader {
        words: PYRAMID_SPV.to_vec(),
        group: PYRAMID_GROUP,
        shared: PYRAMID_SHARED,
        ..original
    }
}
