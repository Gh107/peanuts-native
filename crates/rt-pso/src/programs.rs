// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The programs whose shader parts are compiled before a draw needs them: the profile's, and those the game set or drew
//! with in earlier runs (`<prewarm list>.programs2`), with the files they come from and the stamp that says how far the
//! parts' cache holds them.
//!
//! A shader part is compiled from the shaders and their layout and a little of the draw's state (the rest is in the
//! vertex input and output parts, which compile nothing). A program here is therefore its stage keys and that state, all
//! zero with one sample where only the program is known.

use crate::prewarm::hashes::Hashes;
use crate::ppcover::ppcover_drop_cover;
use crate::prewarm::record::{Key, PnVkbKey, hash};

/// A program has this many stages at most.
pub const STAGES: usize = 6;
/// The bytes of a program's record; of an older file's, which has no retyped textures.
pub const RECORD: usize = 144;
const OLD_RECORD: usize = 64;
/// "PNTPGRP3", then a record's size. An older host reads the file as 64-byte records, whose damaged ones name no program.
const MAGIC: u64 = 0x3350_5247_5054_4e50;
const HEADER: usize = 16;
/// "PNTPGRP2"
const STAMP_MAGIC: u64 = 0x3250_5247_5054_4e50;
/// In a stamp: [`Stamp::learned_main`] was written, which older hosts left 0.
const MAIN_SET: u32 = 1 << 31;
const SEED: u64 = 1_469_598_103_934_665_603;

/// `VKA_FS_RETYPE`: retyped by the targets' formats, which no record holds.
const RETYPED: u8 = 4;

/// One program, as its record has it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Program {
    /// The stages' keys, the first byte the highest.
    pub stages: [[u8; 8]; STAGES],
    /// How many there are, 0: none (a damaged record).
    pub count: u8,
    pub fs_variant: u8,
    pub alpha_func: u8,
    pub a2c: u8,
    pub samples: u8,
    pub depth_clamp: u8,
    pub poly_mode: u8,
    pub patch_cp: u8,
    pub vin_u: u32,
    pub vin_s: u32,
    pub tex_u: [u64; 5],
    pub tex_s: [u64; 5],
}

const _: () = assert!(size_of::<Program>() == RECORD);

impl Program {
    /// The program of these stages, drawn with the usual state.
    pub fn of(stages: impl IntoIterator<Item = [u8; 8]>) -> Self {
        let mut p = Self {
            samples: 1,
            ..Self::default()
        };
        for (to, s) in p.stages.iter_mut().zip(stages) {
            *to = s;
            p.count += 1;
        }
        p
    }

    /// The program of a draw with the state its parts are told apart by; None: of a kind no record holds.
    pub fn of_draw(stages: &[u64], k: &PnVkbKey) -> Option<Self> {
        if k.fs_variant >= RETYPED || k.gs_fx != 0 || stages.len() > STAGES {
            return None;
        }
        Some(Self {
            fs_variant: k.fs_variant,
            alpha_func: k.alpha_func,
            a2c: k.a2c,
            samples: k.samples.max(1),
            depth_clamp: k.depth_clamp,
            poly_mode: k.poly_mode,
            patch_cp: k.patch_cp,
            vin_u: k.vin_u,
            vin_s: k.vin_s,
            tex_u: k.tex_u,
            tex_s: k.tex_s,
            ..Self::of(stages.iter().map(|s| s.to_be_bytes()))
        })
    }

    /// The state its parts are made with, in the depth mode `gl` (near is -w); None: of a kind no record holds.
    pub fn key(&self, gl: bool, static_input: bool) -> Option<Key> {
        /// `VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST`
        const TRIANGLES: u8 = 3;
        if self.fs_variant >= RETYPED {
            return None;
        }
        let mut k = Key::of(&[]);
        k.state = PnVkbKey {
            samples: self.samples.max(1),
            topo: TRIANGLES,
            gl_depth: gl.into(),
            fs_variant: self.fs_variant,
            alpha_func: self.alpha_func,
            a2c: self.a2c,
            depth_clamp: self.depth_clamp,
            poly_mode: self.poly_mode,
            patch_cp: self.patch_cp,
            vin_u: self.vin_u,
            vin_s: self.vin_s,
            tex_u: self.tex_u,
            tex_s: self.tex_s,
            ..k.state
        };
        k.vertex.vin_static = static_input.into();
        Some(k)
    }

    fn bytes(&self) -> &[u8; RECORD] {
        // SAFETY: plain integers without padding, of this size.
        unsafe { &*std::ptr::from_ref(self).cast() }
    }

    fn read(record: &[u8]) -> Self {
        let mut all = [0; RECORD];
        all[..record.len()].copy_from_slice(record);
        // SAFETY: as above, any bytes are a value.
        let p: Self = unsafe { std::mem::transmute(all) };
        let count = if usize::from(p.count) > STAGES {
            0
        } else {
            p.count
        };
        Self { count, ..p }
    }

    /// What it is known by: free of the stages' order, and of the state when that is the usual one.
    pub fn hash(&self) -> u64 {
        const STATE: usize = 8 * STAGES + 1;
        let b = self.bytes();
        let stages = &self.stages[..usize::from(self.count).min(STAGES)];
        let mut h = stages.iter().fold(0u64, |h, s| {
            h.wrapping_add(hash(s, SEED).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        });
        let state = &b[STATE..OLD_RECORD];
        let samples = STATE + 3;
        let usual = |(i, x): (usize, &u8)| *x == 0 || (STATE + i == samples && *x == 1);
        if !state.iter().enumerate().all(usual) {
            h ^= hash(state, SEED);
        }
        h = h.max(1);
        let textures = &b[OLD_RECORD..];
        if textures.iter().any(|x| *x != 0) {
            h ^= hash(textures, SEED);
        }
        h.max(1)
    }
}

/// The programs of a file, and whether it is an older one of 64-byte records.
pub fn read(file: &[u8]) -> (Vec<Program>, bool) {
    let word = |at: usize| {
        let w = file.get(at..at + 8)?;
        Some(u64::from_ne_bytes(w.try_into().ok()?))
    };
    let list = |b: &[u8], n| b.chunks_exact(n).map(Program::read).collect();
    if word(0) != Some(MAGIC) {
        return (list(file, OLD_RECORD), file.len() >= OLD_RECORD);
    }
    let whole = word(8) == Some(RECORD as u64) && (file.len() - HEADER) % RECORD == 0;
    let records = if whole { &file[HEADER..] } else { &[] };
    (list(records, RECORD), false)
}

/// The file of `programs`.
pub fn write(programs: &[Program]) -> Vec<u8> {
    let mut b = Vec::with_capacity(HEADER + programs.len() * RECORD);
    b.extend(MAGIC.to_ne_bytes());
    b.extend((RECORD as u64).to_ne_bytes());
    programs.iter().for_each(|p| b.extend(p.bytes()));
    b
}

/// What the profile gives: its lists as one, by whose hash a stamp knows them.
#[derive(Default)]
pub struct Profile {
    pub programs: Vec<Program>,
    pub id: u64,
    /// The pairs in its table and those left out, with the cover shaders they were paired with; the real play's programs.
    pub pairs: usize,
    pub dropped: usize,
    pub covers: usize,
    pub played: usize,
}

impl Profile {
    /// `pairs`: a vertex and a pixel shader's key a row. `programs`: a file of [`read`]; `played`: older records, the
    /// programs real play drew with, whose pixel shaders the pairs often only have a cover for.
    ///
    /// `covers`: with the pairs that only stand for the inputs of others (`ppcover.rs`), the default: their vertex shaders'
    /// parts are reused by the real programs. Hyrule Warriors: Age of Calamity without a seed on the AYN Thor: 681 draws
    /// skipped, the longest wait 91 ms; without them 42,240 and 6.0 s. (Yoshi's Crafted World, which has a seed, lost
    /// nothing without them, but they cost its start 29 s.)
    pub fn new(mut pairs: Vec<u8>, covers: bool, programs: &[u8], played: &[u8]) -> Self {
        const ROW: usize = 16;
        let all = pairs.len() / ROW;
        let (kept, cover_shaders) = if covers {
            (all, 0)
        } else {
            ppcover_drop_cover(&mut pairs[..all * ROW])
        };
        let pairs = &pairs[..kept * ROW];
        let key = |r: &[u8]| std::array::from_fn(|i| r[i]);
        let of_row = |r: &[u8]| Program::of([key(&r[..8]), key(&r[8..])]);
        let mut p = Self {
            pairs: all,
            dropped: all - kept,
            covers: cover_shaders,
            played: played.len() / OLD_RECORD,
            ..Self::default()
        };
        let mut add = |list: Vec<Program>, file: &[u8]| {
            if !list.is_empty() {
                p.id = hash(file, if p.id != 0 { p.id } else { SEED });
                p.programs.extend(list);
            }
        };
        add(pairs.chunks_exact(ROW).map(of_row).collect(), pairs);
        add(read(programs).0, programs);
        let played = &played[..played.len() / OLD_RECORD * OLD_RECORD];
        let records = played.chunks_exact(OLD_RECORD).map(Program::read);
        add(records.collect(), played);
        p
    }
}

/// The programs this device learned, and the hashes of all that are known.
#[derive(Default)]
pub struct Learned {
    pub programs: Vec<Program>,
    known: Hashes,
    /// As many are in the file; it is an older one, to be written again.
    saved: usize,
    older: bool,
}

impl Learned {
    /// `file`: of [`write`] or an older one.
    pub fn new(profile: &[Program], file: &[u8]) -> Self {
        let (programs, older) = read(file);
        let mut known = Hashes::default();
        for p in profile.iter().chain(&programs) {
            known.add(p.hash());
        }
        Self {
            saved: programs.len(),
            programs,
            known,
            older,
        }
    }

    /// Whether `p` is new, and listed now.
    pub fn add(&mut self, p: Program) -> bool {
        let new = self.known.add(p.hash());
        if new {
            self.programs.push(p);
        }
        new
    }

    pub fn knows(&self, p: &Program) -> bool {
        self.known.has(p.hash())
    }

    /// The file and how many it lists, when it holds others now.
    pub fn unsaved(&self) -> Option<(Vec<u8>, usize)> {
        let n = self.programs.len();
        (n != self.saved || (self.older && n > 0)).then(|| (write(&self.programs), n))
    }

    /// Its file lists `n` now.
    pub fn saved(&mut self, n: usize) {
        (self.saved, self.older) = (n, false);
    }
}

/// How far the lists are compiled into the parts' cache, for which shader library and lists (`<parts>.done`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    magic: u64,
    pub library: u64,
    pub profile: u64,
    pub profile_done: u32,
    pub learned_done: u32,
    /// The depth mode of the parts: near is 0.
    pub depth_zero: u32,
    /// Those of `learned_done` that the main file holds, the rest are in the delta; and [`MAIN_SET`].
    main: u32,
}

const STAMP: usize = size_of::<Stamp>();
const _: () = assert!(STAMP == 40);

impl Stamp {
    pub fn new(library: u64, profile: u64, done: (u32, u32), main: u32, depth_zero: bool) -> Self {
        Self {
            magic: STAMP_MAGIC,
            library,
            profile,
            profile_done: done.0,
            learned_done: done.1,
            depth_zero: depth_zero.into(),
            main: main | MAIN_SET,
        }
    }

    pub fn read(file: &[u8]) -> Option<Self> {
        let all: [u8; STAMP] = file.try_into().ok()?;
        // SAFETY: plain integers without padding, of this size.
        let s: Self = unsafe { std::mem::transmute(all) };
        (s.magic == STAMP_MAGIC).then_some(s)
    }

    pub fn bytes(&self) -> &[u8; STAMP] {
        // SAFETY: as above.
        unsafe { &*std::ptr::from_ref(self).cast() }
    }

    /// The learned programs the main file holds: all in an older host's.
    pub fn learned_main(&self) -> u32 {
        if self.main & MAIN_SET != 0 {
            (self.main & !MAIN_SET).min(self.learned_done)
        } else {
            self.learned_done
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(k: u64) -> Program {
        Program::of([k.to_be_bytes(), (k + 1).to_be_bytes()])
    }

    #[test]
    fn a_file_is_read_as_it_was_written() {
        let mut list: Vec<Program> = (1..4).map(program).collect();
        list[1].tex_s[4] = 7;
        list[2].patch_cp = 3;
        let file = write(&list);
        assert_eq!(file.len(), 16 + 3 * 144);
        assert_eq!(read(&file), (list.clone(), false));
        assert_eq!(read(&file[..file.len() - 1]), (vec![], false), "cut");
        assert_eq!(read(b""), (vec![], false));
        // an older host's: the first 64 bytes of each
        let old: Vec<u8> = file[16..].chunks(144).flat_map(|r| r[..64].to_vec()).collect();
        list[1].tex_s[4] = 0;
        assert_eq!(read(&old), (list.clone(), true));
        let mut damaged = old;
        damaged[48] = 7;
        assert_eq!(read(&damaged).0[0].count, 0, "more stages than there are");
    }

    #[test]
    fn a_program_is_known_by_its_stages_and_an_unusual_state() {
        let p = program(5);
        let other = Program {
            stages: [p.stages[1], p.stages[0], [0; 8], [0; 8], [0; 8], [0; 8]],
            ..p
        };
        assert_eq!(p.hash(), other.hash(), "in any order");
        let none = Program { samples: 0, ..p };
        assert_eq!(p.hash(), none.hash(), "one sample, said or not");
        let with = |f: fn(&mut Program)| {
            let mut q = p;
            f(&mut q);
            q.hash()
        };
        let all = [
            with(|_| ()),
            with(|p| p.samples = 4),
            with(|p| p.a2c = 1),
            with(|p| p.patch_cp = 1),
            with(|p| p.vin_s = 1),
            with(|p| p.tex_u[4] = 1),
        ];
        for (i, a) in all.iter().enumerate() {
            assert!(!all[i + 1..].contains(a));
        }
    }

    #[test]
    fn the_learned_ones_are_new_once_and_saved_when_they_change() {
        let profile = [program(1)];
        let mut l = Learned::new(&profile, &write(&[program(2)]));
        assert!(l.unsaved().is_none());
        assert!(!l.add(program(1)) && !l.add(program(2)) && l.add(program(3)));
        assert!(l.knows(&program(3)) && !l.knows(&program(4)));
        let (file, n) = l.unsaved().unwrap();
        assert_eq!(read(&file).0, [program(2), program(3)]);
        l.saved(n);
        assert!(l.unsaved().is_none());
        let old: Vec<u8> = file[16..80].to_vec();
        assert!(Learned::new(&[], &old).unsaved().is_some(), "written anew");
    }

    #[test]
    fn a_stamp_says_what_the_main_file_holds() {
        let s = Stamp::new(1, 2, (3, 9), 4, true);
        assert_eq!(Stamp::read(s.bytes()), Some(s));
        assert_eq!(s.learned_main(), 4);
        assert_eq!(Stamp { main: 0, ..s }.learned_main(), 9, "an older host's");
        assert_eq!(Stamp { main: MAIN_SET | 99, ..s }.learned_main(), 9);
        assert_eq!(Stamp::read(&s.bytes()[..39]), None);
        assert_eq!(Stamp::read(&[0; 40]), None);
    }

    #[test]
    fn the_profiles_lists_are_one() {
        let row = |v: u64, f: u64| [v.to_be_bytes(), f.to_be_bytes()].concat();
        let pairs = [row(1, 2), row(3, 4)].concat();
        let played = &write(&[program(7)])[16..80];
        let p = Profile::new(pairs.clone(), true, &write(&[program(5)]), played);
        let stages: Vec<u64> = p.programs.iter().map(|p| u64::from_be_bytes(p.stages[0])).collect();
        assert_eq!(stages, [1, 3, 5, 7]);
        assert_eq!((p.pairs, p.dropped, p.played), (2, 0, 1));
        assert_ne!(p.id, Profile::new(pairs, true, &[], &[]).id);
        assert_eq!(Profile::new(vec![], true, &[], &[]).id, 0);
    }
}
