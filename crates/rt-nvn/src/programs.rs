// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Programs: a stage's shader key, the keys `nvnProgramSetShaders` made, and the copy of a program a `BindProgram` record
//! names (`engine/gfx/nvn/nvn_program.c`).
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
use std::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Release},
};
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
/// Bumped on every `set`, `made`, or `forget` to invalidate thread-local `bind()` caches.
static PROGRAMS_GEN: AtomicU64 = AtomicU64::new(1);
const PROG_TLS_SLOTS: usize = 256;

thread_local! {
    static PROG_TLS: [std::cell::Cell<Option<(u64, Kept)>>; PROG_TLS_SLOTS] =
        const { [const { std::cell::Cell::new(None) }; PROG_TLS_SLOTS] };
}

#[inline]
fn prog_tls_slot(serial: u64) -> usize {
    let h = serial.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    ((h ^ (h >> 32)) as usize) & (PROG_TLS_SLOTS - 1)
}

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
        PROGRAMS_GEN.fetch_add(1, Release);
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
        PROGRAMS_GEN.fetch_add(1, Release);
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
            PROGRAMS_GEN.fetch_add(1, Release);
        }
    }

    fn bind(&mut self, p: &PnNvnProgram) -> Option<Kept> {
        self.bind_with_epoch(p).0
    }

    fn bind_with_epoch(&mut self, p: &PnNvnProgram) -> (Option<Kept>, Option<u64>) {
        let mut last = None;
        let (mut key, mut ok) = ([[0; 8]; 6], 0);
        let mut has_record = false;
        if p.serial != 0 {
            if let Some(r) = self.records.get_mut(&p.serial) {
                (key, ok) = (r.key, r.ok);
                last = Some(&mut r.copy);
                has_record = true;
            }
        } else if p.nstage == 0 {
            last = Some(&mut self.empty);
        }
        if let Some(Some(kept)) = last.as_deref()
            && holds(kept.0, p, ok)
        {
            let epoch = has_record.then(|| PROGRAMS_GEN.load(Acquire));
            return (Some(*kept), epoch);
        }
        let Some(kept) = self.arena.keep(copy_of(p, key, ok)) else {
            return (None, None);
        };
        if let Some(last) = last {
            *last = Some(kept);
            if has_record {
                let epoch = PROGRAMS_GEN.fetch_add(1, Release) + 1;
                return (Some(kept), Some(epoch));
            }
        }
        (Some(kept), None)
    }
}

/// Builder state for NVN2 programs (`nvnProgramBuilder*` and `nvnProgramInitializeFromBuilder`).
///
/// Matches the C `prog_builder_t` ABI (`{ dev, sd, n }`, 24 bytes with 4 bytes of trailing padding on 64-bit targets).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnProgramBuilder {
    pub dev: *mut c_void,
    pub sd: *const PnNvnShaderData,
    pub n: i32,
}

/// Initializes an NVN2 program builder to all zeros, including any trailing padding.
///
/// # Safety
/// `b` must be null or point to a writable [`PnNvnProgramBuilder`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_builder_defaults(b: *mut PnNvnProgramBuilder) {
    if b.is_null() {
        return;
    }
    // SAFETY: checked non-null; caller guarantees writable storage for one builder.
    unsafe { b.write_bytes(0, 1) };
}

/// Sets the device pointer stored in an NVN2 program builder.
///
/// # Safety
/// `b` must be null or point to a writable [`PnNvnProgramBuilder`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_builder_set_device(
    b: *mut PnNvnProgramBuilder,
    dev: *mut c_void,
) {
    if b.is_null() {
        return;
    }
    // SAFETY: checked non-null; caller guarantees writable storage for one builder.
    unsafe { (*b).dev = dev };
}

/// Sets the stage count and shader array pointer stored in an NVN2 program builder.
///
/// As with other NVN builders, the caller keeps the array alive until `nvnProgramInitializeFromBuilder`.
///
/// # Safety
/// `b` must be null or point to a writable [`PnNvnProgramBuilder`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_builder_set_shaders(
    b: *mut PnNvnProgramBuilder,
    n: i32,
    sd: *const PnNvnShaderData,
) {
    if b.is_null() {
        return;
    }
    // SAFETY: checked non-null; caller guarantees writable storage for one builder.
    unsafe {
        (*b).n = n;
        (*b).sd = sd;
    }
}

/// Initializes `p` from an NVN2 program builder `b`, calling `set_shaders` when stage data must be attached.
///
/// Returns `false` without mutating `p` if `p` or `b` is null, if `n < 0`, or if `n > 0 && sd.is_null()`.
/// When `n == 0`, initializes `p` and returns `true` without invoking `set_shaders`.
/// When `n > 0 && !sd.is_null()`, initializes `p` and calls `set_shaders(p, n, sd)` (allowing the caller's
/// stage-count check and diagnostic to reject `n > 6`).
///
/// # Safety
/// `p` must be null or point to a writable [`PnNvnProgram`]; `b` must be null or point to a readable [`PnNvnProgramBuilder`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_builder_init(
    p: *mut PnNvnProgram,
    b: *const PnNvnProgramBuilder,
    set_shaders: Option<
        unsafe extern "C" fn(*mut PnNvnProgram, i32, *const PnNvnShaderData) -> bool,
    >,
) -> bool {
    if p.is_null() || b.is_null() {
        return false;
    }
    // SAFETY: checked non-null; caller guarantees readable builder storage.
    let o = unsafe { *b };
    if o.n < 0 || (o.n > 0 && o.sd.is_null()) {
        return false;
    }
    // SAFETY: checked non-null; caller guarantees writable program object.
    unsafe {
        p.write_bytes(0, 1);
        (*p).magic = PN_NVN_PROG_MAGIC;
    }
    if o.n == 0 {
        return true;
    }
    let Some(cb) = set_shaders else {
        return false;
    };
    // SAFETY: `p` is initialized and `o.sd` is non-null.
    unsafe { cb(p, o.n, o.sd) }
}

/// Validates and extracts an NVN2 program builder's fields for `nvnProgramInitializeFromBuilder`.
///
/// Returns `false` if `b` is null, `n < 0 || n > 6`, or `n > 0 && sd.is_null()`.
/// On success, writes the extracted fields to each non-null output pointer.
///
/// # Safety
/// `b` must be null or point to a readable [`PnNvnProgramBuilder`]; each output pointer must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_builder_extract(
    b: *const PnNvnProgramBuilder,
    dev: *mut *mut c_void,
    n: *mut i32,
    sd: *mut *const PnNvnShaderData,
) -> bool {
    if b.is_null() {
        return false;
    }
    // SAFETY: checked non-null; caller guarantees readable builder storage.
    let o = unsafe { *b };
    if !(0..=6).contains(&o.n) || (o.n > 0 && o.sd.is_null()) {
        return false;
    }
    if !dev.is_null() {
        // SAFETY: checked non-null; caller guarantees writable output.
        unsafe { *dev = o.dev };
    }
    if !n.is_null() {
        // SAFETY: checked non-null; caller guarantees writable output.
        unsafe { *n = o.n };
    }
    if !sd.is_null() {
        // SAFETY: checked non-null; caller guarantees writable output.
        unsafe { *sd = o.sd };
    }
    true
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
    if p.serial != 0 {
        let epoch = PROGRAMS_GEN.load(Acquire);
        let idx = prog_tls_slot(p.serial);
        if let Some((g, kept)) = PROG_TLS.with(|c| c[idx].get())
            && g == epoch
            && holds(kept.0, &p, kept.0.ok)
        {
            return kept.0;
        }
        let (found, cache_gen) = programs().bind_with_epoch(&p);
        if let Some(kept) = found {
            if let Some(cache_epoch) = cache_gen {
                PROG_TLS.with(|c| c[idx].set(Some((cache_epoch, kept))));
            }
            return kept.0;
        }
        return ptr::null();
    }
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

/// One extended NVN 55 stage. The extension changes the array stride, not the shader key.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnNvnShaderDataExt {
    pub data: u64,
    pub control: *const c_void,
    pub ext: u64,
}

/// Convert the extended stages to the plain stage array that SetShaders consumes.
///
/// # Safety
/// For 1 to 6 stages, `stages` must point to that many readable entries. `set` must accept
/// `program` and consume the plain array synchronously without retaining its address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_set_extended(
    program: *mut PnNvnProgram,
    n: i32,
    stages: *const PnNvnShaderDataExt,
    set: unsafe extern "C" fn(*mut PnNvnProgram, i32, *const PnNvnShaderData) -> bool,
) -> bool {
    if !(0..=6).contains(&n) {
        rt_config::log::log(format_args!("[RED] ProgramSetShadersExt stage count {n}"));
        return false;
    }
    let mut plain = [PnNvnShaderData {
        data: 0,
        control: ptr::null(),
    }; 6];
    for (i, target) in plain[..n as usize].iter_mut().enumerate() {
        // SAFETY: i is within the caller's n entries. For zero stages the pointer is never used.
        let stage = unsafe { stages.add(i).read() };
        *target = PnNvnShaderData {
            data: stage.data,
            control: stage.control,
        };
        if stage.ext != 0 {
            crate::record::log_first!(
                1,
                "[nvn] ProgramSetShadersExt extension field nonzero ({:#x}): unused by the host",
                stage.ext
            );
        }
    }
    // SAFETY: the array lives until the callback returns.
    unsafe { set(program, n, plain.as_ptr()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_stages_keep_their_order_and_control_sections() {
        assert_eq!(size_of::<PnNvnShaderDataExt>(), 0x18);
        unsafe extern "C" fn set(
            p: *mut PnNvnProgram,
            n: i32,
            plain: *const PnNvnShaderData,
        ) -> bool {
            // SAFETY: the test gives us a program and the adapter supplies n plain stages.
            unsafe {
                (*p).nstage = n as u32;
                ptr::copy_nonoverlapping(plain, (&raw mut (*p).sd).cast(), n as usize);
            }
            n != 0
        }
        let mut p = program(1, 3);
        let stages: [_; 6] = std::array::from_fn(|i| PnNvnShaderDataExt {
            data: 0x1000 + i as u64,
            control: if i % 2 == 0 { SECTION } else { OTHER_SECTION },
            ext: i as u64,
        });
        // SAFETY: invalid counts and zero must not access the input. The last call supplies six stages.
        unsafe {
            for n in [-1, 7] {
                assert!(!pn_nvn_prog_set_extended(&mut p, n, ptr::null(), set));
                assert_eq!(p.nstage, 3);
            }
            assert!(!pn_nvn_prog_set_extended(&mut p, 0, ptr::null(), set));
            assert_eq!(p.nstage, 0);
            assert!(pn_nvn_prog_set_extended(&mut p, 6, stages.as_ptr(), set));
        }
        assert_eq!(p.nstage, 6);
        for (stage, plain) in stages.iter().zip(p.sd) {
            assert_eq!((plain.data, plain.control), (stage.data, stage.control));
        }
    }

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

    #[test]
    fn prog_builder_defaults_zeroes_all_fields_and_padding() {
        assert_eq!(size_of::<PnNvnProgramBuilder>(), 24);
        assert_eq!(std::mem::offset_of!(PnNvnProgramBuilder, dev), 0);
        assert_eq!(std::mem::offset_of!(PnNvnProgramBuilder, sd), 8);
        assert_eq!(std::mem::offset_of!(PnNvnProgramBuilder, n), 16);

        let mut aligned = MaybeUninit::<PnNvnProgramBuilder>::uninit();
        // SAFETY: valid aligned writable storage.
        unsafe {
            aligned.as_mut_ptr().write_bytes(0xAA, 1);
            pn_nvn_prog_builder_defaults(aligned.as_mut_ptr());
            let bytes = std::slice::from_raw_parts(
                aligned.as_ptr().cast::<u8>(),
                size_of::<PnNvnProgramBuilder>(),
            );
            assert!(bytes.iter().all(|&byte| byte == 0));
            let val = aligned.assume_init();
            assert!(val.dev.is_null() && val.sd.is_null() && val.n == 0);
        }
    }

    #[test]
    fn prog_builder_null_guards_are_safe() {
        let mut dev: *mut c_void = ptr::without_provenance_mut(0x111);
        let mut n: i32 = 99;
        let mut sd: *const PnNvnShaderData = ptr::without_provenance(0x222);
        // SAFETY: null pointers are explicitly guarded by all builder entrypoints.
        unsafe {
            pn_nvn_prog_builder_defaults(ptr::null_mut());
            pn_nvn_prog_builder_set_device(ptr::null_mut(), dev);
            pn_nvn_prog_builder_set_shaders(ptr::null_mut(), 2, sd);
            assert!(!pn_nvn_prog_builder_extract(
                ptr::null(),
                &mut dev,
                &mut n,
                &mut sd
            ));
        }
        assert_eq!(dev.addr(), 0x111);
        assert_eq!(n, 99);
        assert_eq!(sd.addr(), 0x222);

        // Null output pointers on a valid builder succeed without crashing.
        let mut b = MaybeUninit::<PnNvnProgramBuilder>::uninit();
        // SAFETY: valid builder storage and null outputs.
        unsafe {
            pn_nvn_prog_builder_defaults(b.as_mut_ptr());
            assert!(pn_nvn_prog_builder_extract(
                b.as_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut()
            ));
        }
    }

    #[test]
    fn prog_builder_empty_n_zero_extracts_cleanly() {
        let dev: *mut c_void = ptr::without_provenance_mut(0xCAFE);
        let mut b = MaybeUninit::<PnNvnProgramBuilder>::uninit();
        let (mut out_dev, mut out_n, mut out_sd) = (
            ptr::null_mut(),
            -1,
            ptr::without_provenance::<PnNvnShaderData>(0x1234),
        );
        // SAFETY: valid builder and output pointers.
        unsafe {
            pn_nvn_prog_builder_defaults(b.as_mut_ptr());
            pn_nvn_prog_builder_set_device(b.as_mut_ptr(), dev);
            pn_nvn_prog_builder_set_shaders(b.as_mut_ptr(), 0, ptr::null());
            assert!(pn_nvn_prog_builder_extract(
                b.as_ptr(),
                &mut out_dev,
                &mut out_n,
                &mut out_sd
            ));
        }
        assert_eq!(out_dev, dev);
        assert_eq!(out_n, 0);
        assert!(out_sd.is_null());
    }

    #[test]
    fn prog_builder_rejects_negative_overflow_and_null_shader_array() {
        let stages = [PnNvnShaderData {
            data: 0x1000,
            control: SECTION,
        }; 2];
        let mut b = MaybeUninit::<PnNvnProgramBuilder>::uninit();
        for (bad_n, bad_sd) in [
            (-1, stages.as_ptr()),
            (i32::MIN, stages.as_ptr()),
            (7, stages.as_ptr()),
            (i32::MAX, stages.as_ptr()),
            (1, ptr::null()),
            (6, ptr::null()),
        ] {
            let mut out_n = 42;
            // SAFETY: valid builder and output pointer.
            unsafe {
                pn_nvn_prog_builder_defaults(b.as_mut_ptr());
                pn_nvn_prog_builder_set_shaders(b.as_mut_ptr(), bad_n, bad_sd);
                assert!(
                    !pn_nvn_prog_builder_extract(
                        b.as_ptr(),
                        ptr::null_mut(),
                        &mut out_n,
                        ptr::null_mut()
                    ),
                    "expected rejection for n={bad_n}, sd_null={}",
                    bad_sd.is_null()
                );
            }
            assert_eq!(out_n, 42, "failed extract must not mutate outputs");
        }
    }

    #[test]
    fn prog_builder_propagates_shader_stages_and_device() {
        let dev: *mut c_void = ptr::without_provenance_mut(0xBEEF);
        let stages = [
            PnNvnShaderData {
                data: 0x40_0000,
                control: SECTION,
            },
            PnNvnShaderData {
                data: 0x50_0000,
                control: OTHER_SECTION,
            },
        ];
        let mut b = MaybeUninit::<PnNvnProgramBuilder>::uninit();
        let (mut out_dev, mut out_n, mut out_sd) = (ptr::null_mut(), 0, ptr::null());
        // SAFETY: valid builder, stage array, and output pointers.
        unsafe {
            pn_nvn_prog_builder_defaults(b.as_mut_ptr());
            pn_nvn_prog_builder_set_device(b.as_mut_ptr(), dev);
            pn_nvn_prog_builder_set_shaders(b.as_mut_ptr(), stages.len() as i32, stages.as_ptr());
            assert!(pn_nvn_prog_builder_extract(
                b.as_ptr(),
                &mut out_dev,
                &mut out_n,
                &mut out_sd
            ));
            assert_eq!(out_dev, dev);
            assert_eq!(out_n, 2);
            assert_eq!(out_sd, stages.as_ptr());
            let got = std::slice::from_raw_parts(out_sd, out_n as usize);
            assert_eq!(got[0], stages[0]);
            assert_eq!(got[1], stages[1]);
        }
    }

    #[test]
    fn prog_builder_init_handles_null_empty_invalid_and_stages() {
        use std::cell::Cell;
        thread_local! {
            static CALLS: Cell<usize> = const { Cell::new(0) };
            static LAST_N: Cell<i32> = const { Cell::new(-1) };
        }
        unsafe extern "C" fn fake_set(
            p: *mut PnNvnProgram,
            n: i32,
            sd: *const PnNvnShaderData,
        ) -> bool {
            CALLS.with(|c| c.set(c.get() + 1));
            LAST_N.with(|v| v.set(n));
            if !(0..=6).contains(&n) || sd.is_null() {
                return false;
            }
            // SAFETY: test provides a valid program and `n` stages.
            unsafe {
                (*p).nstage = n as u32;
                ptr::copy_nonoverlapping(sd, ptr::addr_of_mut!((*p).sd).cast(), n as usize);
            }
            true
        }

        let stages = [
            PnNvnShaderData {
                data: 0x40_0000,
                control: SECTION,
            },
            PnNvnShaderData {
                data: 0x50_0000,
                control: OTHER_SECTION,
            },
        ];
        let mut p = program(99, 5);
        let mut b = MaybeUninit::<PnNvnProgramBuilder>::uninit();

        // Null program or builder returns false without calling callback.
        CALLS.with(|c| c.set(0));
        // SAFETY: null pointers are explicitly guarded.
        unsafe {
            pn_nvn_prog_builder_defaults(b.as_mut_ptr());
            assert!(!pn_nvn_prog_builder_init(
                ptr::null_mut(),
                b.as_ptr(),
                Some(fake_set)
            ));
            assert!(!pn_nvn_prog_builder_init(
                &mut p,
                ptr::null(),
                Some(fake_set)
            ));
        }
        assert_eq!(CALLS.with(Cell::get), 0);
        assert_eq!(p.serial, 99);

        // Negative count or non-zero count with null sd returns false without mutating `p`.
        for (bad_n, bad_sd) in [(-1, stages.as_ptr()), (2, ptr::null())] {
            // SAFETY: valid builder storage.
            unsafe {
                pn_nvn_prog_builder_defaults(b.as_mut_ptr());
                pn_nvn_prog_builder_set_shaders(b.as_mut_ptr(), bad_n, bad_sd);
                assert!(!pn_nvn_prog_builder_init(
                    &mut p,
                    b.as_ptr(),
                    Some(fake_set)
                ));
            }
            assert_eq!(CALLS.with(Cell::get), 0);
            assert_eq!(p.serial, 99);
        }

        // Empty `n == 0` initializes `p` and skips callback.
        // SAFETY: valid program and builder.
        unsafe {
            pn_nvn_prog_builder_defaults(b.as_mut_ptr());
            assert!(pn_nvn_prog_builder_init(&mut p, b.as_ptr(), Some(fake_set)));
        }
        assert_eq!(CALLS.with(Cell::get), 0);
        assert_eq!((p.magic, p.nstage, p.serial), (PN_NVN_PROG_MAGIC, 0, 0));

        // Missing callback for non-empty builder returns false.
        // SAFETY: valid program and builder.
        unsafe {
            pn_nvn_prog_builder_set_shaders(b.as_mut_ptr(), 2, stages.as_ptr());
            assert!(!pn_nvn_prog_builder_init(&mut p, b.as_ptr(), None));
        }

        // Overflow `n == 7` with non-null array forwards to callback (preserving `old_c` diagnostic).
        // SAFETY: valid program and builder; callback rejects `n > 6` before reading `sd`.
        unsafe {
            pn_nvn_prog_builder_set_shaders(b.as_mut_ptr(), 7, stages.as_ptr());
            assert!(!pn_nvn_prog_builder_init(
                &mut p,
                b.as_ptr(),
                Some(fake_set)
            ));
        }
        assert_eq!((CALLS.with(Cell::get), LAST_N.with(Cell::get)), (1, 7));

        // Valid `n == 2` initializes `p` and propagates stage entries.
        // SAFETY: valid program, builder, and 2-stage array.
        unsafe {
            pn_nvn_prog_builder_set_shaders(b.as_mut_ptr(), 2, stages.as_ptr());
            assert!(pn_nvn_prog_builder_init(&mut p, b.as_ptr(), Some(fake_set)));
        }
        assert_eq!((CALLS.with(Cell::get), LAST_N.with(Cell::get)), (2, 2));
        assert_eq!((p.magic, p.nstage, p.serial), (PN_NVN_PROG_MAGIC, 2, 0));
        assert_eq!(&p.sd[..2], &stages);
    }

    #[test]
    fn prog_bind_tls_cache_invalidates_on_set_made_forget() {
        let serial = 0xfeed_0001u64;
        let mut p = program(serial, 1);
        let mut k0 = [[0u8; 8]; 6];
        k0[0] = [1; 8];
        programs().set(serial, 0x100, k0, 1);
        // SAFETY: local `p`.
        let c1 = unsafe { pn_nvn_prog_bind(&p) };
        // SAFETY: returned copy lives in static arena.
        assert_eq!(unsafe { (*c1).key[0] }, [1; 8]);
        let c2 = unsafe { pn_nvn_prog_bind(&p) };
        assert_eq!(c1, c2);
        programs().made(serial, 1, [2; 8]);
        let c3 = unsafe { pn_nvn_prog_bind(&p) };
        assert_eq!(unsafe { (*c3).key[1] }, [2; 8]);
        assert_eq!(unsafe { (*c3).ok }, 3);
        programs().forget(serial, 0x100);
        p.nstage = 1;
        let c4 = unsafe { pn_nvn_prog_bind(&p) };
        let c5 = unsafe { pn_nvn_prog_bind(&p) };
        assert_eq!(unsafe { (*c4).ok }, 0);
        assert_ne!(c4, ptr::null());
        assert_ne!(c5, ptr::null());
        assert_ne!(c4, c5);
    }
}
