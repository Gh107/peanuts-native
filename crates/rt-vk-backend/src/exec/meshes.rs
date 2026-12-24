// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a pass's mesh draws need before it opens: the replay looks ahead from the first draw of a pass, along the list it is in
//! and the lists that called it, up to the next record that ends the look.
//!
//! Where the device has mesh shaders, an indirect mesh draw's record, which NVN's GPU writes as {count, first}, is copied as
//! Vulkan's {count, 1, 1} into scratch memory. A first other than 0 is not applied. See rendering.md, Indirect mesh draws drew
//! nothing.
//!
//! Where it has none, the mesh draws ahead are run through compute as one batch (`vka_memu_draw.inc`): the walk goes over the
//! same records with the same state once for each phase. It crosses game barriers, for what has no effect but the arena and
//! samples nothing; a barrier the pass does not take drops the entries behind it. See rendering.md, Mesh draws through compute.
//!
//! A mesh draw the look did not cover ends the pass, and the look begins again there.

use super::copies::{Address, Copying, Scale, copying};
use rt_ir::*;
use rt_rendergraph::PN_RG_END_MESH;
use rt_rendergraph::replay::pn_rg_mesh_stop;
use std::ffi::{CStr, c_int, c_void};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

const HERE: &CStr = c"meshes.rs";
/// `NVN_PRIM_MESH`.
pub const PN_VKB_PRIM_MESH: i32 = 0x100;
/// Return points of a look: the replay follows calls 16 deep.
const RETURNS: usize = 17;
/// Records a look goes over at most.
const STEPS: u32 = 200_000;
/// Indirect records found in one look, and copied between two writes, at most.
const FOUND: usize = 256;
const COPIED: usize = 1024;
/// Draws in one batch, at most.
const BATCH: c_int = 128;
/// Why a look ended, beside `pn_rg_mesh_stop`: a record that is none, a full batch, a draw the batch does not take.
const STOP_OTHER: i32 = 7;
const STOP_FULL: i32 = 8;
const STOP_REFUSED: i32 = 9;

/// The phases of a batch (`vka_memu_draw.inc`).
const BATCH_BEGIN: c_int = 0;
const BATCH_ADD: c_int = 1;
const BATCH_SETUP: c_int = 2;
const BATCH_TASK: c_int = 3;
const BATCH_DISTRIBUTE: c_int = 4;
const BATCH_RUN: c_int = 5;
const BATCH_END: c_int = 6;

/// What the look needs of the replay beside the clears' and the copies' callbacks.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbMeshHost {
    /// Whether a jump's or a call's target cannot be a record (`vka_cmdhandle.h`).
    pub no_record: unsafe extern "C" fn(target: *const u8) -> c_int,
    /// Guest bytes as the CPU sees them; 0 = they cannot be read.
    pub read: unsafe extern "C" fn(addr: u64, out: *mut c_void, bytes: usize) -> c_int,
    /// The batch's own draw state: made the queue's as it is now, and given a state record.
    pub state_begins: unsafe extern "C" fn(),
    pub state_takes: unsafe extern "C" fn(op: u32, record: *const c_void),
    /// A phase of the batch, for draw `index` of the look (`p_draw` and its record) under that state, `barriers` behind its
    /// begin, or (null) for all. 0 = the draw is not taken.
    pub batch: unsafe extern "C" fn(
        phase: c_int,
        draw: *const c_void,
        record: *const u8,
        index: c_int,
        barriers: c_int,
    ) -> c_int,
    /// Whether the batch has the draw of a record, and that the replay has come to it.
    pub has: unsafe extern "C" fn(record: *const u8) -> c_int,
    pub reached: unsafe extern "C" fn(record: *const u8),
    /// A pass was split for a draw the batch had not (for the statistics).
    pub split: unsafe extern "C" fn(),
}

static MESHES: OnceLock<PnVkbMeshHost> = OnceLock::new();

/// Hands over what the look needs of the replay. The first call counts.
///
/// # Safety
///
/// `m` points to it; the callbacks stay callable from the replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_mesh_host(m: *const PnVkbMeshHost) {
    // SAFETY: as documented.
    if let Some(m) = unsafe { m.as_ref() } {
        let _ = MESHES.set(*m);
    }
}

/// A draw the replay has come to.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbMeshDraw {
    pub record: *const u8,
    /// Its `p_draw`, null = an indexed draw.
    pub draw: *const c_void,
    /// The records after the calls the replay is in.
    pub returns: *const *const u8,
    pub depth: c_int,
    pub submission: u64,
    /// Draws are left out by a render condition.
    pub skip: bool,
    /// Mesh draws go through compute.
    pub compute: bool,
    /// The last look covers the records from here on (the replay's own flag, which it clears where a look would have ended).
    pub covered: *mut bool,
    /// Looks that found a draw, by why they ended (`PnReplayStats::stops`).
    pub stops: *mut [u64; 10],
}

/// The indirect records are copied: nothing was written since. A write forgets the copies with it.
static COPIES_HOLD: AtomicBool = AtomicBool::new(false);

struct Copies {
    /// The records' addresses, and where their copies are.
    made: Vec<(u64, (u64, u64))>,
    submission: u64,
    copies: u64,
    looks: u64,
    splits: u64,
}

/// The replay thread alone uses it.
static COPIES: Mutex<Copies> = Mutex::new(Copies {
    made: Vec::new(),
    submission: u64::MAX,
    copies: 0,
    looks: 0,
    splits: 0,
});

/// A record of a command list.
#[derive(Clone, Copy)]
struct Record {
    op: u32,
    size: u32,
    at: *const u8,
}

impl Record {
    fn payload(&self) -> *const c_void {
        self.at.wrapping_add(8).cast()
    }

    /// The draw of an `OP_DRAW`; the fields a short record leaves out are 0. (One of no size is read whole: the replay draws it,
    /// before it ends the list.)
    fn draw(&self) -> PDraw {
        let bytes = (self.size.wrapping_sub(8) as usize).min(size_of::<PDraw>());
        let mut d = std::mem::MaybeUninit::<PDraw>::zeroed();
        // SAFETY: the record's bytes, into integers all of them.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.payload().cast(),
                d.as_mut_ptr().cast::<u8>(),
                bytes,
            );
            d.assume_init()
        }
    }
}

/// Goes along the records from one on. Jumps, calls and ends are followed and not seen.
struct Look<'a> {
    host: &'a PnVkbMeshHost,
    at: *const u8,
    returns: [*const u8; RETURNS],
    depth: usize,
    left: u32,
}

impl<'a> Look<'a> {
    fn from(host: &'a PnVkbMeshHost, d: &PnVkbMeshDraw) -> Self {
        let depth = d.depth.clamp(0, RETURNS as c_int) as usize;
        let mut returns = [null(); RETURNS];
        for (i, r) in returns.iter_mut().enumerate().take(depth) {
            // SAFETY: the replay has as many.
            *r = unsafe { *d.returns.add(i) };
        }
        Self {
            host,
            at: d.record,
            returns,
            depth,
            left: STEPS,
        }
    }

    fn enter(&mut self, r: &Record) -> bool {
        // SAFETY: a jump's or a call's payload; its target is asked about before it is read.
        unsafe {
            self.at = r.payload().cast::<*const u8>().read_unaligned();
            (self.host.no_record)(self.at) == 0
        }
    }

    /// The record it is at, which [`Self::pass`] goes on from; None at the end.
    fn record(&mut self) -> Option<Record> {
        while self.left > 0 {
            self.left -= 1;
            // SAFETY: a record of the list, which the submission has handed over.
            let [op, size] = unsafe { self.at.cast::<[u32; 2]>().read_unaligned() };
            let r = Record {
                op,
                size,
                at: self.at,
            };
            match op {
                OP_END => {
                    self.depth = self.depth.checked_sub(1)?;
                    self.at = self.returns[self.depth];
                }
                OP_JUMP => {
                    if !self.enter(&r) {
                        return None;
                    }
                }
                OP_CALL => {
                    *self.returns.get_mut(self.depth)? = self.at.wrapping_add(size as usize);
                    self.depth += 1;
                    if !self.enter(&r) {
                        return None;
                    }
                }
                _ => return Some(r),
            }
        }
        None
    }

    fn pass(&mut self, r: &Record) {
        self.at = r.at.wrapping_add(r.size as usize);
    }
}

/// Game barriers are crossed (`DM_VK_MESH_EMU_BAR`, `DM_VK_BAR_KEEP`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_mesh_crosses() -> bool {
    super::host()
        .and_then(|h| h.live())
        .is_none_or(|l| l.mesh_emu_bar.load(Relaxed) && l.bar_keep.load(Relaxed))
}

// The callbacks take what they are given here, on the replay thread.
impl Copies {
    fn place(&self, record: u64) -> Option<(u64, u64)> {
        let holds = COPIES_HOLD.load(Relaxed);
        let made = self.made.iter().find(|m| holds && m.0 == record);
        made.map(|m| m.1)
    }

    fn copy(&mut self, x: &Copying<'_>, host: &PnVkbMeshHost, records: &[u64]) {
        if self.made.len() + records.len() > COPIED {
            static SAID: AtomicI32 = AtomicI32::new(0);
            x.h.red_once(&SAID, || {
                format!("indirect mesh draws: more than {COPIED} records between two writes: the rest drawn from their records")
            });
            return;
        }
        let Some(to) = x.scratch(16 * records.len() as u64, 16) else {
            static SAID: AtomicI32 = AtomicI32::new(0);
            x.h.red_once(&SAID, || {
                "indirect mesh draws: no scratch memory for the {count, 1, 1} copies".into()
            });
            return;
        };
        // after what wrote the records
        x.barrier((HERE, line!()));
        for (i, &record) in records.iter().enumerate() {
            let Some(from) = x.whole(record, 8).filter(|p| p.1 & 3 == 0) else {
                continue;
            };
            let at = to.offset + 16 * i as u64;
            x.copy(from, (to.buffer, at), 4);
            let f = &x.d.fns;
            // SAFETY: scratch memory of this submission, outside a pass.
            unsafe { call!(f.fill_buffer(x.cmd(), to.buffer, at + 4, 8, 1)) };
            self.made.push((record, (to.buffer, at)));
            self.copies += 1;
            let mut words = [0u32; 2];
            // SAFETY: a result of its own, of as many bytes.
            let read = unsafe { (host.read)(record, words.as_mut_ptr().cast(), 8) } != 0;
            if read && words[1] != 0 {
                static SAID: AtomicI32 = AtomicI32::new(0);
                x.h.red_once(&SAID, || {
                    format!(
                        "indirect mesh draw record at {} has first workgroup {} (as the CPU sees it): not applied",
                        Address(record),
                        words[1]
                    )
                });
            }
        }
        // before the indirect reads
        x.barrier((HERE, line!()));
        let n = self.looks + self.splits;
        if n == 1 || n % 20_000 == 0 {
            x.h.log(format!(
                "indirect mesh draws: {{count, first}} records copied as {{count, 1, 1}}: {} copies, {} look-aheads, {} render passes split for one",
                self.copies, self.looks, self.splits
            ));
        }
    }

    /// The indirect mesh draws from here on, up to the next write that could change a record.
    fn look(&mut self, x: &Copying<'_>, host: &PnVkbMeshHost, d: &PnVkbMeshDraw) {
        let mut found: Vec<u64> = Vec::new();
        let mut look = Look::from(host, d);
        while found.len() < FOUND {
            let Some(r) = look.record() else {
                break;
            };
            let writes = matches!(
                r.op,
                OP_DISPATCH | OP_COPY_B2B | OP_CLEAR_BUF | OP_COPY_T2B | OP_UPDATE_UB
            );
            if writes {
                break;
            }
            if r.op == OP_DRAW {
                let PDraw { prim, ind, .. } = r.draw();
                let known = || self.place(ind).is_some() || found.contains(&ind);
                if prim == PN_VKB_PRIM_MESH && ind != 0 && !known() {
                    found.push(ind);
                }
            }
            if r.size < 8 {
                break;
            }
            look.pass(&r);
        }
        if !COPIES_HOLD.swap(true, Relaxed) {
            self.made.clear();
        }
        if !found.is_empty() {
            self.looks += 1;
            self.copy(x, host, &found);
        }
    }

    fn before(&mut self, x: &Copying<'_>, host: &PnVkbMeshHost, d: &PnVkbMeshDraw) {
        if self.submission != d.submission {
            self.submission = d.submission;
            COPIES_HOLD.store(false, Relaxed);
        }
        // SAFETY: null or the draw.
        let draw = unsafe { d.draw.cast::<PDraw>().as_ref() };
        let indirect = draw.filter(|d| d.prim == PN_VKB_PRIM_MESH && d.ind != 0);
        let missing = indirect.is_some_and(|d| self.place(d.ind).is_none());
        // SAFETY: a plain query.
        if unsafe { (x.p.pass_open)() } == 0 {
            if missing || !COPIES_HOLD.load(Relaxed) {
                self.look(x, host, d);
            }
        } else if missing {
            // SAFETY: on the replay thread.
            unsafe { (x.c.end_pass)(PN_RG_END_MESH) };
            self.splits += 1;
            if !x.cmd().is_null() {
                self.look(x, host, d);
            }
        }
    }
}

/// One walk of the batch.
#[derive(Clone, Copy, PartialEq)]
enum Walk {
    /// Whether there is a draw for it at all, without the state: most passes have none.
    Any,
    /// A phase for each draw. The later ones meet the draws of [`BATCH_ADD`] in the same order, and pass over those it did not take.
    Phase(c_int),
}

// As above.
impl PnVkbMeshHost {
    fn all(&self, phase: c_int) {
        // SAFETY: on the replay thread.
        unsafe { (self.batch)(phase, null(), null(), 0, 0) };
    }

    /// The mesh draws met.
    fn walk(&self, d: &PnVkbMeshDraw, how: Walk) -> c_int {
        let crosses = pn_vkb_mesh_crosses();
        let (mut n, mut barriers, mut stop) = (0, 0, -1);
        if how != Walk::Any {
            // SAFETY: on the replay thread.
            unsafe { (self.state_begins)() };
        }
        let mut look = Look::from(self, d);
        while let Some(r) = look.record() {
            if r.op == OP_BARRIER && crosses && r.size >= 8 {
                barriers += 1;
                look.pass(&r);
                continue;
            }
            stop = pn_rg_mesh_stop(r.op);
            if stop >= 0 {
                break;
            }
            if r.size < 8 {
                stop = STOP_OTHER;
                break;
            }
            if r.op == OP_DRAW {
                let draw = r.draw();
                if draw.prim == PN_VKB_PRIM_MESH && draw.mdi_cnt == 0 {
                    if n == BATCH {
                        stop = STOP_FULL;
                        break;
                    }
                    let Walk::Phase(phase) = how else {
                        return 1;
                    };
                    let p = (&raw const draw).cast();
                    // SAFETY: the draw and its record, for the call.
                    if unsafe { (self.batch)(phase, p, r.at, n, barriers) } == 0 {
                        stop = STOP_REFUSED;
                        break;
                    }
                    n += 1;
                }
            } else if r.op != OP_DRAW_IDX && how != Walk::Any {
                // SAFETY: a state record's payload.
                unsafe { (self.state_takes)(r.op, r.payload()) };
            }
            look.pass(&r);
        }
        if how == Walk::Phase(BATCH_ADD) && n != 0 && stop >= 0 {
            // SAFETY: the replay's statistics.
            unsafe { (*d.stops)[stop as usize] += 1 };
        }
        n
    }

    fn look(&self, d: &PnVkbMeshDraw) {
        // SAFETY: the replay's flag.
        unsafe { *d.covered = true };
        // (also with no mesh draw ahead: a draw of the last batch that the replay passed over is not taken later)
        self.all(BATCH_BEGIN);
        if d.skip || self.walk(d, Walk::Any) == 0 || self.walk(d, Walk::Phase(BATCH_ADD)) == 0 {
            return;
        }
        self.all(BATCH_SETUP);
        self.walk(d, Walk::Phase(BATCH_TASK));
        self.all(BATCH_DISTRIBUTE);
        self.walk(d, Walk::Phase(BATCH_RUN));
        self.all(BATCH_END);
    }

    fn before(&self, x: &Copying<'_>, d: &PnVkbMeshDraw) {
        static SUBMISSION: Mutex<u64> = Mutex::new(u64::MAX);
        let last = {
            let mut s = SUBMISSION.lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut *s, d.submission)
        };
        // SAFETY: the replay's flag; null or the draw; on the replay thread.
        unsafe {
            if last != d.submission {
                *d.covered = false;
            }
            let draw = d.draw.cast::<PDraw>().as_ref();
            let missing =
                || draw.is_some_and(|d| d.prim == PN_VKB_PRIM_MESH) && (self.has)(d.record) == 0;
            if (x.p.pass_open)() == 0 {
                if !*d.covered || missing() {
                    self.look(d);
                }
            } else if missing() {
                (x.c.end_pass)(PN_RG_END_MESH);
                (self.split)();
                self.look(d);
            }
            // (after the look: a record met twice in one has an entry for each time)
            (self.reached)(d.record);
        }
    }
}

/// Before a draw: looks ahead where a pass is about to open, and ends one for a mesh draw that no look has covered.
///
/// # Safety
///
/// `d` is what its type says; on the replay thread, with a command buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_mesh_before_draw(d: *const PnVkbMeshDraw) {
    // SAFETY: as documented.
    let d = unsafe { &*d };
    let Some(host) = MESHES.get() else {
        return;
    };
    copying(Scale::default(), |x| {
        if d.compute {
            host.before(x, d);
        } else {
            let mut copies = COPIES.lock().unwrap_or_else(PoisonError::into_inner);
            copies.before(x, host, d);
        }
    });
}

/// Something is written that could be an indirect mesh draw's record.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_mesh_write() {
    COPIES_HOLD.store(false, Relaxed);
}

/// Where an indirect mesh draw's {count, 1, 1} is; false: it was not copied.
///
/// # Safety
///
/// `buffer` and `offset` are valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_mesh_arguments(
    record: u64,
    buffer: *mut u64,
    offset: *mut u64,
) -> bool {
    let copies = COPIES.lock().unwrap_or_else(PoisonError::into_inner);
    let place = copies.place(record);
    if let Some(p) = place {
        // SAFETY: as documented.
        unsafe { (*buffer, *offset) = p };
    }
    place.is_some()
}
