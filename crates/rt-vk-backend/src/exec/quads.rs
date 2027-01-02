// SPDX-License-Identifier: GPL-3.0-only
//! A dispatch can write an indirect quad record in the submission consuming
//! it. Read it on the GPU before the pass, with a shared quad index list.
//! Nights of Azure 2 otherwise interpreted stale guest bytes as vertex counts.

use super::copies::{Copying, PnVkbScratch, Scale, copying};
use super::meshes::{MESHES, PN_VKB_QUAD_BATCH, PnVkbMeshDraw, pn_vkb_quad_records};
use crate::texture::{compute::QuadKernel, vk::BufferPart};
use rt_ir::PDraw;
use rt_rendergraph::PN_RG_END_MESH;
use std::cell::RefCell;
use std::ffi::c_int;
use std::ptr::{null_mut, with_exposed_provenance};
use std::sync::OnceLock;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};

const LIMIT: u32 = 65536;
const INDEX_BYTES: u64 = LIMIT as u64 * 6 * 4;
const RECORD: u64 = 64;
const OUT: u64 = 32;
const CAPACITY: usize = 1024;

type PnVkbQuadStorage = unsafe extern "C" fn(u64, u64, *mut PnVkbScratch) -> c_int;

struct Pipeline {
    kernel: QuadKernel,
    indices: (u64, u64),
    note: (u64, u64, usize),
}

#[derive(Clone, Copy)]
pub(crate) struct Arguments {
    pub indices: u64,
    pub first: u64,
    pub size: u64,
    pub buffer: u64,
    pub offset: u64,
}

#[derive(Default)]
struct Records {
    submission: Option<u64>,
    scanned: bool,
    made: Vec<(u64, Arguments)>,
    over: u32,
}

static PIPELINE: OnceLock<Option<Pipeline>> = OnceLock::new();
static PIPELINE_READY: AtomicBool = AtomicBool::new(false);
static SCANNED_VALID: AtomicBool = AtomicBool::new(false);
static SCANNED_SUB: AtomicU64 = AtomicU64::new(0);
thread_local! {
    // The replay thread prepares records and reads them back in vka_draw
    // and pn_vkb_draw_call before handing commands to the encoder.
    static RECORDS: RefCell<Records> = const {
        RefCell::new(Records {
            submission: None,
            scanned: false,
            made: Vec::new(),
            over: 0,
        })
    };
}
static WRITTEN: AtomicBool = AtomicBool::new(false);

pub(super) fn written() {
    WRITTEN.store(true, Release);
    SCANNED_VALID.store(false, Release);
}

fn can_skip_non_quad(
    submission: u64,
    pipeline_ready: bool,
    scanned_valid: bool,
    scanned_sub: u64,
    written: bool,
) -> bool {
    if !pipeline_ready {
        return true;
    }
    scanned_valid && scanned_sub == submission && !written
}

fn fill_indices(words: &mut [u32]) {
    for (i, quad) in words.chunks_exact_mut(6).enumerate() {
        let base = 4 * i as u32;
        quad.copy_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

impl Pipeline {
    fn new(x: &Copying<'_>, allocate: PnVkbQuadStorage) -> Option<Self> {
        let space = |bytes| {
            let mut s = PnVkbScratch {
                buffer: 0,
                offset: 0,
                bytes: null_mut(),
            };
            // SAFETY: process-lifetime memory dedicated to this pipeline.
            if unsafe { allocate(bytes, 256, &mut s) } == 0 || s.bytes.is_null() {
                return None;
            }
            Some(s)
        };
        let kernel = QuadKernel::new().map_err(|r| {
            x.h.red(format!("indirect quads: cannot create the record pipeline ({r}), reading records on the CPU"));
        }).ok()?;
        let indices = space(INDEX_BYTES)?;
        let note = space(16)?;
        // SAFETY: freshly allocated mapped spans with the requested size and alignment.
        unsafe {
            fill_indices(std::slice::from_raw_parts_mut(
                indices.bytes.cast(),
                INDEX_BYTES as usize / 4,
            ));
            note.bytes.write_bytes(0, 16);
        }
        x.h.log(format!(
            "indirect quads: their records are read by the GPU (at most {LIMIT} quads a draw)"
        ));
        Some(Self {
            kernel,
            indices: (indices.buffer, indices.offset),
            note: (note.buffer, note.offset, note.bytes.expose_provenance()),
        })
    }
}

impl Records {
    fn invalidate(&mut self, submission: u64, write: bool) {
        if write || self.submission != Some(submission) {
            self.submission = Some(submission);
            self.scanned = false;
            SCANNED_VALID.store(false, Release);
            self.made.clear();
        }
    }

    fn get(&self, ind: u64) -> Option<Arguments> {
        self.made.iter().find(|p| p.0 == ind).map(|p| p.1)
    }

    fn prepare(&mut self, x: &Copying<'_>, pipe: &Pipeline, d: &PnVkbMeshDraw) {
        let Some(host) = MESHES.get() else { return };
        let mut records = [0; PN_VKB_QUAD_BATCH];
        // SAFETY: same live command list and return stack as for mesh look-ahead.
        let found = unsafe { pn_vkb_quad_records(host, d, &mut records) } as usize;
        let mut n = 0;
        for i in 0..found {
            if self.get(records[i]).is_none() {
                records[n] = records[i];
                n += 1;
            }
        }
        self.scanned = true;
        SCANNED_SUB.store(d.submission, Relaxed);
        SCANNED_VALID.store(true, Release);
        if n == 0 || self.made.len() + n > CAPACITY {
            return;
        }
        let bytes = RECORD * n as u64;
        let Some(s) = x.scratch(bytes, 256) else {
            return;
        };
        // Rule B2 can retain uniform updates until the draw hazard check.
        // This transfer reads guest memory first, even during look-ahead.
        // SAFETY: replay owns the command buffer and the pass is closed.
        unsafe { (x.p.flush_updates)() };
        let cmd = x.cmd();
        let note = with_exposed_provenance::<u32>(pipe.note.2);
        // SAFETY: the GPU's two diagnostic words in the mapped static span.
        let over = unsafe { note.read_volatile() };
        if over != self.over {
            self.over = over;
            static SAID: AtomicI32 = AtomicI32::new(0);
            // SAFETY: second diagnostic word in the same 16-byte span.
            let largest = unsafe { note.add(1).read_volatile() };
            x.h.red_once(&SAID, || {
                format!("indirect quads: {largest} vertices exceed {LIMIT} quads, drawn as nothing")
            });
        }
        x.barrier((c"quads.rs", line!()));
        let Some(fill) = x.d.fns.fill_buffer else {
            return;
        };
        // SAFETY: writable scratch memory of this submission outside a pass.
        unsafe { fill(cmd, s.buffer, s.offset, bytes, 0) };
        x.barrier((c"quads.rs", line!()));
        let before = self.made.len();
        for (i, &addr) in records[..n].iter().enumerate() {
            let Some(from) = x.whole(addr, 16).filter(|p| p.1 & 3 == 0) else {
                continue;
            };
            let at = s.offset + RECORD * i as u64;
            x.copy(from, (s.buffer, at), 16);
            self.made.push((
                addr,
                Arguments {
                    indices: pipe.indices.0,
                    first: pipe.indices.1,
                    size: INDEX_BYTES,
                    buffer: s.buffer,
                    offset: at + OUT,
                },
            ));
        }
        x.barrier((c"quads.rs", line!()));
        let input = BufferPart {
            buffer: s.buffer,
            offset: s.offset,
            range: bytes,
        };
        let note = BufferPart {
            buffer: pipe.note.0,
            offset: pipe.note.1,
            range: 16,
        };
        if !pipe.kernel.convert(cmd, &input, note, LIMIT, n as u32) {
            self.made.truncate(before);
            return;
        }
        // SAFETY: the next game draw or dispatch must restore its own bindings.
        unsafe { (x.c.pipeline_changed)() };
        x.barrier((c"quads.rs", line!()));
    }
}

/// Prepare non-indexed indirect quad draws before the next render pass.
///
/// # Safety
/// As for pn_vkb_mesh_before_draw. The allocator supplies process-lifetime
/// mapped spans of the requested size and alignment on the replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_quad_before_draw(
    draw: *const PnVkbMeshDraw,
    allocate: PnVkbQuadStorage,
) {
    // SAFETY: the caller supplies the current command and its optional draw.
    let (d, current) = unsafe { (&*draw, (*draw).draw.cast::<PDraw>().as_ref()) };
    let mine = current.filter(|r| r.prim == 7 && r.ind != 0 && r.mdi_cnt == 0);
    if mine.is_none()
        && can_skip_non_quad(
            d.submission,
            PIPELINE_READY.load(Acquire),
            SCANNED_VALID.load(Acquire),
            SCANNED_SUB.load(Relaxed),
            WRITTEN.load(Acquire),
        )
    {
        return;
    }
    RECORDS.with_borrow_mut(|records| {
        if mine.is_none()
            && records.scanned
            && records.submission == Some(d.submission)
            && !WRITTEN.load(Acquire)
        {
            return;
        }
        copying(Scale::default(), |x| {
            let Some(pipe) = PIPELINE.get_or_init(|| {
                let p = Pipeline::new(x, allocate);
                if p.is_some() {
                    PIPELINE_READY.store(true, Release);
                }
                p
            }) else {
                return;
            };
            records.invalidate(d.submission, WRITTEN.swap(false, AcqRel));
            let need = mine.is_some_and(|r| records.get(r.ind).is_none());
            // SAFETY: the replay thread owns the pass and command buffer.
            if unsafe { (x.p.pass_open)() } != 0 {
                if !need {
                    return;
                }
                // SAFETY: compute and transfer commands belong outside the pass.
                unsafe { (x.c.end_pass)(PN_RG_END_MESH) };
            }
            if !x.cmd().is_null() && (need || !records.scanned) {
                records.prepare(x, pipe, d);
            }
        });
    });
}

pub(crate) fn arguments(ind: u64) -> Option<Arguments> {
    if WRITTEN.load(Relaxed) {
        return None;
    }
    RECORDS.with_borrow(|records| records.get(ind))
}

/// A prepared array quad uses its GPU record. Other expansions still need the CPU.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_quad_ready(expand: i32, array: bool, multi: u64, ind: u64) -> bool {
    expand == 1 && array && multi == 0 && arguments(ind).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quad_indices_use_both_triangles_and_the_correct_base() {
        let mut words = [0; 12];
        fill_indices(&mut words);
        assert_eq!(words, [0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7]);
    }

    #[test]
    fn prepared_records_belong_to_the_replay_thread() {
        RECORDS.with_borrow_mut(|records| {
            records.made.push((
                42,
                Arguments {
                    indices: 1,
                    first: 0,
                    size: INDEX_BYTES,
                    buffer: 2,
                    offset: OUT,
                },
            ));
        });
        assert!(RECORDS.with_borrow(|records| records.get(42).is_some()));
        std::thread::spawn(|| {
            assert!(RECORDS.with_borrow(|records| records.get(42).is_none()));
        })
        .join()
        .unwrap();
        RECORDS.with_borrow_mut(|records| records.made.clear());
    }

    #[test]
    fn copies_expire_on_writes_and_submission_changes() {
        let mut records = Records::default();
        let a = Arguments {
            indices: 3,
            first: 0,
            size: INDEX_BYTES,
            buffer: 4,
            offset: OUT,
        };
        records.invalidate(1, false);
        records.made.push((99, a));
        records.invalidate(1, false);
        assert_eq!(records.get(99).unwrap().offset, OUT);
        records.invalidate(1, true);
        assert!(records.get(99).is_none());
        records.made.push((99, a));
        records.invalidate(2, false);
        assert!(records.get(99).is_none());
    }

    #[test]
    fn non_quad_fast_skip_guards_tls_borrow() {
        // Pipeline absent -> always skip non-quad draws.
        assert!(can_skip_non_quad(1, false, false, 0, false));
        assert!(can_skip_non_quad(1, false, true, 1, true));
        // Pipeline present, not yet scanned -> must enter TLS.
        assert!(!can_skip_non_quad(1, true, false, 1, false));
        // Pipeline present, scanned same submission, clean -> skip TLS.
        assert!(can_skip_non_quad(7, true, true, 7, false));
        // New submission or concurrent write -> must enter TLS.
        assert!(!can_skip_non_quad(8, true, true, 7, false));
        assert!(!can_skip_non_quad(7, true, true, 7, true));
    }
}
