// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Programs: a stage's shader key, the keys `nvnProgramSetShaders` made, and the copy of a program a `BindProgram` record
//! names (`engine/gfx/nvn/nvn_program.c`, `nvn_record.c`).
//!
//! **Keys.** They are kept by the program's serial, which `SetShaders` gives and a copy of the `NVNprogram` carries, not by
//! the object's address: a game may copy its program objects after `SetShaders` and draw with the copies (Ori and the Will
//! of the Wisps, Unity 2018.4), and a copy found no keys by address. It then made them from a control section the game had
//! reused, which NVN keeps valid only during `SetShaders`: 32 vertex shaders got keys no split has, a black picture. A
//! record names the object `SetShaders` ran on, its owner; a `Finalize` or a new `SetShaders` of another object, a copy,
//! leaves the record to the owner, which may still draw with it.
//!
//! **Copies.** NVN reads a program object only when it is bound: the game may finalize it, free it and reuse its memory as
//! soon as the bind is recorded, while the replay runs up to a frame behind. Assassin's Creed Brotherhood finalized programs
//! during play and its heap reused their memory before the replay got there, which crashed hashing a nonsense stage list. So
//! a record names a copy the host keeps. It never changes and never moves, because prerecorded commands are called hours
//! later, and binds of an unchanged program share one. The copy is not in the record: its 168 bytes overflowed the 512-byte
//! command buffers of Unreal Engine 4.18.

use crate::generation::{Generation, Section};
use rt_ir::objects::{PnNvnProgram, PnNvnProgramCopy, PnNvnShaderData};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::ffi::c_void;
use std::hash::{BuildHasherDefault, Hasher};
use std::mem::{MaybeUninit, size_of};
use std::ptr;
use std::sync::{Mutex, MutexGuard, PoisonError};

type StageKey = [u8; 8];

/// The magics of an initialized program object and of a record's copy, for C.
pub const PN_NVN_PROG_MAGIC: u32 = 0x474f_5250;
pub const PN_NVN_PROG_COPY_MAGIC: u32 = 0x5347_5250;
const _: () = assert!(
    PN_NVN_PROG_MAGIC == PnNvnProgram::MAGIC && PN_NVN_PROG_COPY_MAGIC == PnNvnProgram::COPY_MAGIC
);

/// Serials count up from 1: one multiplication spreads them.
#[derive(Default)]
struct SerialHasher(u64);

impl Hasher for SerialHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, _: &[u8]) {
        unreachable!("a serial is a u64")
    }

    fn write_u64(&mut self, serial: u64) {
        self.0 = serial.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(32);
    }
}

/// What the host keeps of one serial.
struct Record {
    key: [StageKey; 6],
    /// Bit i: `key[i]` was made.
    ok: u8,
    /// The address of the object `SetShaders` ran on; 0 for keys a frame capture set.
    owner: usize,
    /// The copy of the last bind.
    copy: Option<Kept>,
}

/// A copy in the [`Arena`].
#[derive(Clone, Copy)]
struct Kept(&'static PnNvnProgramCopy);

// SAFETY: a copy is never written again once it is made, and its pointers are only compared or passed on.
unsafe impl Send for Kept {}

const CHUNK: usize = 1024;
/// 64 MiB of copies.
const MAX_CHUNKS: usize = (64 << 20) / (size_of::<[PnNvnProgramCopy; CHUNK]>() + 16);

/// Copies that live as long as the process, in chunks that never move.
struct Arena {
    free: Option<&'static mut [MaybeUninit<PnNvnProgramCopy>]>,
    chunks: usize,
}

// SAFETY: the free slots hold no copy yet.
unsafe impl Send for Arena {}

impl Arena {
    /// None once the arena is full, or there is no memory for more.
    fn keep(&mut self, copy: PnNvnProgramCopy) -> Option<Kept> {
        let free = match self.free.take() {
            Some(free) if !free.is_empty() => free,
            _ if self.chunks == MAX_CHUNKS => return None,
            _ => {
                let mut chunk = Vec::new();
                chunk.try_reserve_exact(CHUNK).ok()?;
                chunk.resize_with(CHUNK, MaybeUninit::uninit);
                self.chunks += 1;
                chunk.leak()
            }
        };
        let (slot, rest) = free.split_first_mut()?;
        self.free = Some(rest);
        Some(Kept(slot.write(copy)))
    }
}

struct Programs {
    records: HashMap<u64, Record, BuildHasherDefault<SerialHasher>>,
    arena: Arena,
    /// The copy of a program that has had no `SetShaders`.
    empty: Option<Kept>,
}

static PROGRAMS: Mutex<Programs> = Mutex::new(Programs::new());

fn programs() -> MutexGuard<'static, Programs> {
    PROGRAMS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn copy_of(p: &PnNvnProgram, key: [StageKey; 6], ok: u8) -> PnNvnProgramCopy {
    let magic = PnNvnProgram::COPY_MAGIC;
    PnNvnProgramCopy {
        p: PnNvnProgram { magic, ..*p },
        key,
        ok,
    }
}

/// Whether a bind of `p` can name `copy`. The keys are the serial's, so only which of them were made can differ; the
/// stages can, when the game changed them in a copy of the object.
fn holds(copy: &PnNvnProgramCopy, p: &PnNvnProgram, ok: u8) -> bool {
    let n = p.nstage as usize;
    copy.p.serial == p.serial
        && copy.p.nstage == p.nstage
        && copy.ok == ok
        && n <= p.sd.len()
        && copy.p.sd[..n] == p.sd[..n]
}

impl Programs {
    const fn new() -> Self {
        Self {
            records: HashMap::with_hasher(BuildHasherDefault::new()),
            arena: Arena {
                free: None,
                chunks: 0,
            },
            empty: None,
        }
    }

    /// The keys of `serial`; `owner` 0 leaves the owner as it is.
    fn set(&mut self, serial: u64, owner: usize, key: [StageKey; 6], ok: u8) {
        let was = self.records.get(&serial).map_or(0, |r| r.owner);
        let owner = if owner == 0 { was } else { owner };
        let copy = None;
        self.records.insert(
            serial,
            Record {
                key,
                ok,
                owner,
                copy,
            },
        );
    }

    fn key(&self, serial: u64, stage: u32) -> Option<StageKey> {
        let r = self.records.get(&serial)?;
        (r.ok >> stage & 1 != 0).then(|| r.key[stage as usize])
    }

    /// A stage's key, made at its first draw.
    fn made(&mut self, serial: u64, stage: u32, key: StageKey) {
        let r = self.records.entry(serial).or_insert(Record {
            key: [[0; 8]; 6],
            ok: 0,
            owner: 0,
            copy: None,
        });
        r.key[stage as usize] = key;
        r.ok |= 1 << stage;
    }

    /// Whether the object at `at` may drop its serial's record: the owner may, and so may anyone when it has none. Also
    /// when there is no record.
    fn owns(&self, serial: u64, at: usize) -> bool {
        let owner = self.records.get(&serial).map_or(0, |r| r.owner);
        owner == 0 || owner == at
    }

    fn forget(&mut self, serial: u64, at: usize) {
        if self.owns(serial, at) {
            self.records.remove(&serial);
        }
    }

    fn bind(&mut self, p: &PnNvnProgram) -> Option<Kept> {
        let mut last = None;
        let (mut key, mut ok) = ([[0; 8]; 6], 0);
        if p.serial != 0 {
            if let Some(r) = self.records.get_mut(&p.serial) {
                (key, ok) = (r.key, r.ok);
                last = Some(&mut r.copy);
            }
        } else if p.nstage == 0 {
            last = Some(&mut self.empty);
        }
        if let Some(Some(kept)) = last.as_deref()
            && holds(kept.0, p, ok)
        {
            return Some(*kept);
        }
        let kept = self.arena.keep(copy_of(p, key, ok))?;
        if let Some(last) = last {
            *last = Some(kept);
        }
        Some(kept)
    }
}

/// The keys `nvnProgramSetShaders` made for the program at `p`, which has its new serial: bit i of `ok` for `key[i]`. With
/// `owned` false (a frame capture's keys) the record's owner stays as it is.
///
/// # Safety
/// `p` must point to a program object, `key` to six keys.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_set(
    p: *const PnNvnProgram,
    owned: bool,
    key: *const [u8; 8],
    ok: u8,
) {
    // SAFETY: the caller's contract.
    let (serial, key) = unsafe { ((*p).serial, *key.cast::<[StageKey; 6]>()) };
    programs().set(serial, if owned { p.addr() } else { 0 }, key, ok);
}

/// The key of a stage: from a record's copy of the program, else from the table. False: no such stage, or its key was not
/// made ([`pn_nvn_prog_key_made`] takes one made later).
///
/// # Safety
/// `p` must point to a program object or to a copy's program; `key` must have room for 8 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_key(p: *const PnNvnProgram, stage: u32, key: *mut u8) -> bool {
    // SAFETY: the caller's contract.
    let (magic, nstage, serial) = unsafe { ((*p).magic, (*p).nstage, (*p).serial) };
    if stage >= nstage.min(6) {
        return false;
    }
    let mut found = None;
    if magic == PnNvnProgram::COPY_MAGIC {
        // SAFETY: only the program in a `PnNvnProgramCopy` has this magic.
        let copy = unsafe { &*p.cast::<PnNvnProgramCopy>() };
        found = (copy.ok >> stage & 1 != 0).then(|| copy.key[stage as usize]);
    }
    let Some(found) = found.or_else(|| programs().key(serial, stage)) else {
        return false;
    };
    // SAFETY: the caller's contract.
    unsafe { key.cast::<StageKey>().write_unaligned(found) };
    true
}

/// Whether the table has the stage's key.
///
/// # Safety
/// As for [`pn_nvn_prog_key`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_key_ready(p: *const PnNvnProgram, stage: u32) -> bool {
    // SAFETY: the caller's contract.
    let (nstage, serial) = unsafe { ((*p).nstage, (*p).serial) };
    stage < nstage.min(6) && programs().key(serial, stage).is_some()
}

/// A stage's key made after `SetShaders`: its code was not in a memory pool then.
///
/// # Safety
/// `p` as for [`pn_nvn_prog_key`]; `stage` below 6; `key` must point to 8 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_key_made(p: *const PnNvnProgram, stage: u32, key: *const u8) {
    // SAFETY: the caller's contract.
    let (serial, key) = unsafe { ((*p).serial, key.cast::<StageKey>().read_unaligned()) };
    programs().made(serial, stage, key);
}

/// Whether the program object at `p` may drop its serial's keys: false for a copy of the object `SetShaders` ran on.
///
/// # Safety
/// `p` must point to a program object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_owns(p: *const PnNvnProgram) -> bool {
    // SAFETY: the caller's contract.
    let serial = unsafe { (*p).serial };
    programs().owns(serial, p.addr())
}

/// Drops the keys of the program's serial if the object at `p` may (a `Finalize`, or before a new `SetShaders`).
///
/// # Safety
/// `p` must point to a program object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_drop(p: *const PnNvnProgram) {
    // SAFETY: the caller's contract.
    let serial = unsafe { (*p).serial };
    programs().forget(serial, p.addr());
}

/// The copy a `BindProgram` record of the initialized program at `p` names. Null when the host keeps no more: the record
/// then carries one itself ([`pn_nvn_prog_copy`]).
///
/// # Safety
/// `p` must point to a program object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_bind(p: *const PnNvnProgram) -> *const PnNvnProgramCopy {
    // SAFETY: the caller's contract.
    let p = unsafe { *p };
    programs().bind(&p).map_or(ptr::null(), |kept| kept.0)
}

/// Writes the copy of the initialized program at `p`, with its keys, to `copy`.
///
/// # Safety
/// `p` must point to a program object; `copy` must be writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_copy(p: *const PnNvnProgram, copy: *mut PnNvnProgramCopy) {
    // SAFETY: the caller's contract.
    let p = unsafe { *p };
    let (key, ok) = match programs().records.get(&p.serial) {
        Some(r) => (r.key, r.ok),
        None => ([[0; 8]; 6], 0),
    };
    // SAFETY: as above. Zeroed first: the game's command memory gets no padding bytes of ours.
    unsafe {
        copy.write_bytes(0, 1);
        *copy = copy_of(&p, key, ok);
    }
}

/// The most bytes of a control section in a key.
const CTL_KEY: usize = 0x880;

/// # Safety
/// `at + 4` bytes must be readable at `control`.
unsafe fn word(control: *const u8, at: usize) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { control.add(at).cast::<u32>().read_unaligned() }
}

/// How a control section is read, its bytes in the shader key, and its code area's length.
///
/// # Safety
/// `control` must point to a control section.
unsafe fn read_section(control: *const c_void) -> (&'static Section, u32, u32) {
    let c = control.cast::<u8>();
    // SAFETY: the caller's contract: a section holds what its generation reads of it.
    unsafe {
        let s = &Generation::of_section([word(c, 0), word(c, 4)]).section;
        let own = s
            .own_length
            .as_ref()
            .map(|(at, short)| (word(c, *at), short));
        let key = own.filter(|(own, short)| short.contains(own));
        (s, key.map_or(s.key, |(own, _)| own), word(c, s.code_length))
    }
}

/// A control section's bytes in the shader key, and its code area's length.
///
/// # Safety
/// `control` must point to a control section; `nctl` and `ncode` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_ctl_lens(control: *const c_void, nctl: *mut u32, ncode: *mut u32) {
    // SAFETY: the caller's contract.
    unsafe { (_, *nctl, *ncode) = read_section(control) };
}

/// The bytes of a control section a dump keeps.
///
/// # Safety
/// `control` must point to a control section.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_ctl_size(control: *const c_void) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { read_section(control) }.0.whole
}

/// The bytes of a stage's code area in its key; 0: the stage has none.
///
/// # Safety
/// `sd` must point to a stage whose control section is null or readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_stage_code(sd: *const PnNvnShaderData) -> u32 {
    // SAFETY: the caller's contract.
    let sd = unsafe { *sd };
    if sd.control.is_null() || sd.data == 0 {
        return 0;
    }
    // SAFETY: as above.
    let (_, _, ncode) = unsafe { read_section(sd.control) };
    if ncode < 1 << 24 { ncode } else { 0 }
}

/// A stage's shader key: the first 8 bytes of the SHA-256 of its control section ([`pn_nvn_ctl_lens`]) and the `ncode` bytes
/// of its code area ([`pn_nvn_stage_code`]).
///
/// `skip_len` bytes of the section from `skip_off` are hashed as zeros (profile key `shader_key_skip`, `shader_split.py`
/// `key_ctl`), unless the section's generation names bytes of its own: Batman: Arkham Knight's engine hands a program the
/// section of an earlier shader that differs only in GLSLC's compile information, so the bytes there name another shader.
///
/// # Safety
/// `sd` must point to a stage with a readable control section and `ncode` readable bytes of code; `key` must have room for
/// 8 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_stage_key(
    sd: *const PnNvnShaderData,
    ncode: u32,
    skip_off: usize,
    skip_len: usize,
    key: *mut u8,
) {
    // SAFETY: the caller's contract.
    let sd = unsafe { *sd };
    // SAFETY: as above.
    let (read, nctl, _) = unsafe { read_section(sd.control) };
    let section = &mut [0; CTL_KEY][..nctl as usize];
    // SAFETY: as above, and the section is readable for what goes into the key.
    unsafe { ptr::copy_nonoverlapping(sd.control.cast(), section.as_mut_ptr(), section.len()) };
    let zeros = read.zeros.clone();
    let zeros = zeros.or_else(|| Some(skip_off..skip_off.checked_add(skip_len)?));
    if let Some(zeros) = zeros.and_then(|zeros| section.get_mut(zeros)) {
        zeros.fill(0);
    }
    let mut hash = Sha256::new_with_prefix(section);
    if ncode != 0 {
        let code = ptr::with_exposed_provenance::<u8>(sd.data as usize);
        // SAFETY: as above.
        hash.update(unsafe { std::slice::from_raw_parts(code, ncode as usize) });
    }
    // SAFETY: as above.
    unsafe { ptr::copy_nonoverlapping(hash.finalize().as_ptr(), key, 8) };
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECTION: *const c_void = ptr::without_provenance(0x1000);
    const OTHER_SECTION: *const c_void = ptr::without_provenance(0x2000);

    fn program(serial: u64, nstage: u32) -> PnNvnProgram {
        let sd = PnNvnShaderData {
            data: 0x40_4555_4e00,
            control: SECTION,
        };
        PnNvnProgram {
            magic: PnNvnProgram::MAGIC,
            nstage,
            sd: [sd; 6],
            serial,
        }
    }

    fn keys(of: u8) -> [StageKey; 6] {
        std::array::from_fn(|stage| [of + stage as u8; 8])
    }

    /// The table's rules, with two addresses for an object and its copy.
    const OWNER: usize = 0x100;
    const COPY: usize = 0x200;

    #[test]
    fn a_copy_finds_the_keys_and_leaves_them_to_the_owner() {
        let mut t = Programs::new();
        t.set(1, OWNER, keys(10), 0b11);
        assert_eq!(t.key(1, 1), Some([11; 8]), "the Ori black picture");
        assert_eq!(t.key(1, 2), None, "not made");
        assert!(!t.owns(1, COPY) && t.owns(1, OWNER));
        t.forget(1, COPY);
        assert_eq!(t.key(1, 0), Some([10; 8]), "finalizing a copy");
        // A new SetShaders on the copy gives it a serial of its own.
        t.set(2, COPY, keys(20), 1);
        t.forget(1, OWNER);
        assert_eq!((t.key(1, 0), t.key(2, 0)), (None, Some([20; 8])));
        assert!(t.owns(1, COPY), "no record: nothing to leave to an owner");
    }

    #[test]
    fn anyone_may_drop_keys_without_an_owner() {
        let mut t = Programs::new();
        t.set(7, 0, keys(1), 1);
        t.forget(7, COPY);
        assert_eq!(t.key(7, 0), None);
        t.set(8, OWNER, keys(1), 1);
        t.set(8, 0, keys(2), 1);
        assert_eq!(t.key(8, 0), Some([2; 8]));
        assert!(!t.owns(8, COPY), "a capture's keys leave the owner");
    }

    #[test]
    fn binds_of_an_unchanged_program_share_a_copy() {
        let mut t = Programs::new();
        t.set(7, OWNER, keys(10), 0b11);
        let mut p = program(7, 2);
        let first = t.bind(&p).unwrap().0;
        assert_eq!(first.p.magic, PnNvnProgram::COPY_MAGIC);
        assert_eq!((first.p.serial, first.p.nstage, first.ok), (7, 2, 0b11));
        assert_eq!(first.key, keys(10));
        assert!(ptr::eq(first, t.bind(&p).unwrap().0));
        // What the game leaves in the stages it does not use is not the program's.
        p.sd[4].data = 0;
        assert!(ptr::eq(first, t.bind(&p).unwrap().0));
        // A key made later, or other stages in a copy of the object: another copy, and the first stays as it was.
        t.made(7, 2, [9; 8]);
        let with_key = t.bind(&p).unwrap().0;
        assert_eq!((with_key.ok, with_key.key[2]), (0b111, [9; 8]));
        p.sd[1].control = OTHER_SECTION;
        let other_stage = t.bind(&p).unwrap().0;
        assert_eq!(other_stage.p.sd[1].control, OTHER_SECTION);
        assert_eq!((first.ok, first.p.sd[1].control), (0b11, SECTION));
        assert!(!ptr::eq(first, with_key) && !ptr::eq(with_key, other_stage));
        // The keys set again: a new copy even with the same ones.
        t.set(7, OWNER, keys(10), 0b111);
        assert!(!ptr::eq(other_stage, t.bind(&p).unwrap().0));
    }

    #[test]
    fn a_program_without_a_record_is_copied_at_each_bind() {
        let mut t = Programs::new();
        let copy = t.bind(&program(9, 1)).unwrap().0;
        assert_eq!((copy.ok, copy.p.serial), (0, 9));
        assert!(!ptr::eq(copy, t.bind(&program(9, 1)).unwrap().0));
        // Except the one that has had no SetShaders.
        let empty = t.bind(&program(0, 0)).unwrap().0;
        assert!(ptr::eq(empty, t.bind(&program(0, 0)).unwrap().0));
    }

    #[test]
    fn copies_stay_where_they_are_until_the_arena_is_full() {
        let mut t = Programs::new();
        let first = t.bind(&program(1, 1)).unwrap().0;
        for serial in 2..=CHUNK as u64 + 10 {
            assert_eq!(t.bind(&program(serial, 1)).unwrap().0.p.serial, serial);
        }
        assert_eq!((t.arena.chunks, first.p.serial), (2, 1));
        t.arena.chunks = MAX_CHUNKS;
        t.arena.free = None;
        assert!(t.bind(&program(5000, 1)).is_none());
        assert_eq!(MAX_CHUNKS, 390, "64 MiB");
    }

    #[test]
    fn a_control_section_says_how_much_of_it_is_the_key() {
        let mut section = vec![0u32; CTL_KEY / 4];
        let lens = |section: &[u32]| {
            let (mut nctl, mut ncode) = (0, 0);
            // SAFETY: a whole section.
            unsafe { pn_nvn_ctl_lens(section.as_ptr().cast(), &mut nctl, &mut ncode) };
            (nctl, ncode)
        };
        section[0x704 / 4] = 0x300;
        section[0x44 / 4] = 0x500;
        for (own, key) in [(0, 0x880), (0x75f, 0x880), (0x760, 0x760), (0x850, 0x850)] {
            section[0x20 / 4] = own;
            assert_eq!(lens(&section), (key, 0x300), "own length {own:#x}");
        }
        section[0x20 / 4] = 0x880;
        assert_eq!(lens(&section), (0x880, 0x300));
        (section[0], section[1]) = (0x9876_1234, 0xc9);
        assert_eq!(lens(&section), (0x48, 0x500));
        section[1] = 0xc8;
        assert_eq!(lens(&section), (0x880, 0x300));
    }
}
