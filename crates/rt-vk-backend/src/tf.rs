// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NVN transform feedback: where a draw's capture goes, what Begin, Pause, Resume and End leave behind, and whether a
//! capture may go into a pass that was kept open for it ([`rt_rendergraph::tf_carry`], `DM_VK_TF_PASS`). The commands are
//! recorded by `vka_tf.c`.
//!
//! The bytes written are counted here, not by the GPU: only direct draws of point, line and triangle lists from the vertex
//! stage capture, and those write their vertices times the stride.

use crate::diag::{self, PN_VKB_DESC_STORAGE_BUFFER, PN_VKB_RES_BUF, PnVkbRes};
use crate::state::PnVkbState;
use rt_rendergraph::ubtrk::pn_rg_ub_bind_size;
use rt_rendergraph::{PN_RG_TF_WHY_OVERLAP, PN_RG_TF_WHY_UNKNOWN, PnRgTfQueue};
use std::ffi::c_int;
use std::sync::atomic::AtomicI32;

/// `p_tf_state::what`.
const BEGIN: i32 = 0;
const RESUME: i32 = 3;

/// `VKA_R_TBUF`, `VKA_R_GMEM_MAP`, `VKA_R_GMEM_LOG` (`vka_bind.h`): memory at addresses that are not known here.
const RES_TEXEL_BUFFER: u8 = 7;
const RES_GLOBAL_MAP: u8 = 8;
const RES_GLOBAL_LOG: u8 = 9;
/// `VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER`, `VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER`.
const DESC_TEXEL: [u8; 2] = [4, 5];

/// What an End or Pause left, by control buffer, for a Resume.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbTfSaved {
    pub control: u64,
    pub written: [u64; 4],
    pub vertices: u32,
}

/// The replay's transform feedback. All zero is the start.
#[repr(C)]
#[derive(Clone, Debug, Default)]
pub struct PnVkbTf {
    /// Bytes written into each buffer and vertices captured since Begin.
    pub written: [u64; 4],
    pub vertices: u32,
    /// Something was captured since the last End or Pause.
    pub since: bool,
    pub saved: [PnVkbTfSaved; 16],
    pub nsaved: u32,
    /// The capture at hand: its vertices, where each buffer's part goes in guest memory (`len` 0: no such buffer) and in the
    /// staging memory from the capture's start, and the staging memory it takes.
    pub count: u32,
    pub dst: [u64; 4],
    pub len: [u64; 4],
    pub at: [u64; 4],
    pub total: u64,
}

impl PnVkbTf {
    /// Lays out a capture of `count` vertices of `instances`, `per` of them a primitive.
    fn plan(
        &mut self,
        strides: [u16; 4],
        buffers: &[[u64; 3]; 4],
        [count, instances, per]: [i32; 3],
        max: u64,
        shader: u64,
    ) -> bool {
        let mut n = (count - count % per) as u64 * instances.max(1) as u64;
        for (b, &stride) in strides.iter().enumerate().filter(|s| *s.1 != 0) {
            let [_, addr, size] = buffers[b];
            if addr == 0 || size == 0 {
                static SAID: AtomicI32 = AtomicI32::new(0);
                diag::red_once(&SAID, move || {
                    format!(
                        "transform feedback: buffer {b} of vertex shader {shader:016x} is not bound: not captured"
                    )
                });
                return false;
            }
            n = n.min(size.saturating_sub(self.written[b]) / u64::from(stride));
        }
        // a primitive that does not fit is not written
        n -= n % per as u64;
        let vertices = u32::try_from(n).unwrap_or(0);
        if vertices == 0 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            diag::red_once(&SAID, || {
                "transform feedback: a capture whose buffers are full (or of more than 2^32 vertices): nothing is written".into()
            });
            return false;
        }
        self.count = vertices;
        self.total = 0;
        for (b, stride) in strides.into_iter().enumerate() {
            self.len[b] = n * u64::from(stride);
            self.at[b] = self.total;
            self.dst[b] = buffers[b][1].wrapping_add(self.written[b]);
            self.total += (self.len[b] + 15) & !15;
        }
        let longest = self.len.into_iter().max().unwrap_or(0);
        if longest > max {
            static SAID: AtomicI32 = AtomicI32::new(0);
            diag::red_once(&SAID, move || {
                format!(
                    "transform feedback: a capture of {longest} bytes into one buffer, the device takes {max}: not captured"
                )
            });
            return false;
        }
        true
    }

    fn captured(&mut self) {
        for (written, len) in self.written.iter_mut().zip(self.len) {
            *written += len;
        }
        self.vertices = self.vertices.wrapping_add(self.count);
        self.since = true;
    }

    /// Begin, Resume, Pause or End: true when captures end here.
    fn state(&mut self, what: i32, control: u64) -> bool {
        match what {
            BEGIN => (self.written, self.vertices, self.since) = ([0; 4], 0, false),
            RESUME => {
                let left = self.saved.iter().find(|s| s.control == control);
                if let Some(s) = left.filter(|_| control != 0) {
                    (self.written, self.vertices) = (s.written, s.vertices);
                }
            }
            _ if std::mem::take(&mut self.since) => {
                let slot = self.saved.iter().position(|s| s.control == control);
                let slot = slot.unwrap_or_else(|| {
                    self.nsaved = self.nsaved.wrapping_add(1);
                    self.nsaved.wrapping_sub(1) as usize % self.saved.len()
                });
                self.saved[slot] = PnVkbTfSaved {
                    control,
                    written: self.written,
                    vertices: self.vertices,
                };
                return true;
            }
            _ => {}
        }
        false
    }

    /// The control buffer: four byte offsets, then the arguments of the draw `DrawTransformFeedback` makes.
    fn control(&self) -> [u32; 8] {
        let [a, b, c, d] = self.written.map(|n| n as u32);
        [a, b, c, d, self.vertices, 1, 0, 0]
    }

    /// Why the pass has to end before this capture (`PN_RG_TF_WHY_*`), if it has to. Only its vertex shader runs: a capture
    /// comes from no other stage, and under rasterizer discard there is no pixel shader.
    fn blocked(&self, q: &PnRgTfQueue, d: &Reads) -> Option<u32> {
        let unknown = |r: &PnVkbRes| {
            matches!(r.what, RES_TEXEL_BUFFER | RES_GLOBAL_MAP | RES_GLOBAL_LOG)
                || DESC_TEXEL.contains(&r.desc)
        };
        if d.unknown || d.res.iter().any(unknown) {
            return Some(PN_RG_TF_WHY_UNKNOWN);
        }
        let buffer = |r: &PnVkbRes| {
            let size = match (r.desc, r.size) {
                (PN_VKB_DESC_STORAGE_BUFFER, 0) => d.storage_max,
                (PN_VKB_DESC_STORAGE_BUFFER, n) => n,
                (_, n) => pn_rg_ub_bind_size(n, u64::MAX, true),
            };
            r.what == PN_VKB_RES_BUF && q.overlaps(r.addr, size)
        };
        let count = usize::try_from(d.state.nattr).unwrap_or(0);
        let stream = |&attr: &u32| {
            // `va_st`: the format in 8 bits, 0 = none; the stream (vertex.rs)
            let v = d.state.vbuf[(attr >> 27 & 15) as usize];
            attr as u8 != 0 && q.overlaps(v.addr, v.size)
        };
        let hit = d.res.iter().any(buffer)
            || d.state.attr.iter().take(count).any(stream)
            || q.overlaps(d.index.0, d.index.1)
            || (0..4).any(|b| q.overlaps(self.dst[b], self.len[b]));
        hit.then_some(PN_RG_TF_WHY_OVERLAP)
    }
}

/// What a capturing draw reads.
struct Reads<'a> {
    state: &'a PnVkbState,
    res: &'a [PnVkbRes],
    /// Its bindings could not be walked, or it reads the texture pool.
    unknown: bool,
    storage_max: u64,
    index: (u64, u64),
}

/// Lays out the capture of a draw of `count` vertices or indices, `per` of them a primitive; `count` is at least `per`.
/// `strides`: the capture layout's; `max`: the most the device captures into one buffer. False: it cannot capture, logged.
///
/// # Safety
/// `t` is valid and no other call uses it meanwhile, `strides` has 4 values, `state` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tf_plan(
    t: *mut PnVkbTf,
    strides: *const u16,
    state: *const PnVkbState,
    count: i32,
    instances: i32,
    per: i32,
    max: u64,
    shader: u64,
) -> bool {
    // SAFETY: the contract.
    let (t, strides, state) = unsafe { (&mut *t, *strides.cast::<[u16; 4]>(), &*state) };
    t.plan(strides, &state.tf, [count, instances, per], max, shader)
}

/// The draw laid out last was made.
///
/// # Safety
/// As [`pn_vkb_tf_plan`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tf_captured(t: *mut PnVkbTf) {
    // SAFETY: the contract.
    unsafe { &mut *t }.captured();
}

/// Begin, Pause, Resume or End (`p_tf_state`): true when it ends captures, which are read next.
///
/// # Safety
/// As [`pn_vkb_tf_plan`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tf_state(t: *mut PnVkbTf, what: i32, control: u64) -> bool {
    // SAFETY: the contract.
    unsafe { &mut *t }.state(what, control)
}

/// Writes the 32 bytes of the control buffer.
///
/// # Safety
/// `t` is valid, `out` holds 32 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tf_control(t: *const PnVkbTf, out: *mut u8) {
    // SAFETY: the contract.
    unsafe { out.cast::<[u32; 8]>().write_unaligned((*t).control()) }
}

/// Whether the pass has to end before the capture laid out last, because it reads or writes a range whose copy still waits,
/// or may. `res`: the vertex shader's bindings, `nres` negative: they could not be walked. `pool`: it reads the texture
/// pool. `storage_max`: what a storage buffer without a size may read. `index_size` 0: no indices.
///
/// # Safety
/// `q` and `t` are valid and no other call uses them meanwhile, `state` is valid, `res` has `nres` bindings.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)] // the draw's own values, as the replay has them
pub unsafe extern "C" fn pn_vkb_tf_blocked(
    q: *mut PnRgTfQueue,
    t: *const PnVkbTf,
    state: *const PnVkbState,
    res: *const PnVkbRes,
    nres: c_int,
    pool: bool,
    storage_max: u64,
    index: u64,
    index_size: u64,
) -> bool {
    // SAFETY: the contract.
    let (q, t, state) = unsafe { (&mut *q, &*t, &*state) };
    let res = match usize::try_from(nres) {
        // SAFETY: the contract.
        Ok(n) if n != 0 => unsafe { std::slice::from_raw_parts(res, n) },
        _ => &[],
    };
    let reads = Reads {
        state,
        res,
        unknown: nres < 0 || pool,
        storage_max,
        index: (index, index_size),
    };
    let why = t.blocked(q, &reads);
    if let Some(why) = why {
        q.stop(why);
    }
    why.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::PnVkbRange;
    use rt_rendergraph::{PnRgTfCopy, pn_rg_tf_end, pn_rg_tf_push};

    const WAITS: u64 = 0x10000;

    /// What of a capture a test changes.
    #[derive(Default)]
    struct Draw {
        t: PnVkbTf,
        res: PnVkbRes,
        walked: bool,
        pool: bool,
        index: (u64, u64),
    }

    /// A capture beside a copy that waits for `WAITS..WAITS + 0x100`: why the pass ends.
    fn ask(change: impl FnOnce(&mut PnVkbState, &mut Draw)) -> Option<u32> {
        // SAFETY: plain integers and floats: all zero is a value of each.
        let mut q: Box<PnRgTfQueue> = unsafe { Box::new_zeroed().assume_init() };
        q.mode = 1;
        // SAFETY: a valid queue.
        unsafe {
            pn_rg_tf_push(&mut *q, 1, 0, WAITS, 0x100);
            assert!(pn_rg_tf_end(&mut *q, std::ptr::null::<PnRgTfCopy>()));
        }
        // SAFETY: as above.
        let mut state: Box<PnVkbState> = unsafe { Box::new_zeroed().assume_init() };
        let mut d = Draw {
            walked: true,
            ..Draw::default()
        };
        change(&mut state, &mut d);
        let n = if d.walked { 1 } else { -1 };
        // SAFETY: all valid, one binding.
        let blocked = unsafe {
            pn_vkb_tf_blocked(
                &mut *q,
                &d.t,
                &*state,
                &d.res,
                n,
                d.pool,
                1 << 27,
                d.index.0,
                d.index.1,
            )
        };
        let why = q.why.iter().position(|&n| n != 0).map(|i| i as u32);
        assert_eq!(blocked, why.is_some());
        why
    }

    fn buffer(desc: u8, addr: u64, size: u64) -> Option<u32> {
        ask(|_, d| {
            (d.res.what, d.res.desc) = (PN_VKB_RES_BUF, desc);
            (d.res.addr, d.res.size) = (addr, size);
        })
    }

    #[test]
    fn a_capture_of_other_memory_goes_on() {
        assert_eq!(ask(|_, _| ()), None);
        assert_eq!(buffer(6, WAITS + 0x100, 0x100), None);
        assert_eq!(
            buffer(PN_VKB_DESC_STORAGE_BUFFER, WAITS - 0x100, 0x100),
            None
        );
        let far = |s: &mut PnVkbState| {
            // a stream no attribute names, and an attribute without a format
            s.nattr = 2;
            s.attr[0] = 1 | 2 << 27;
            s.attr[1] = 3 << 27;
            for i in [1, 3] {
                s.vbuf[i] = PnVkbRange {
                    addr: WAITS,
                    size: 16,
                };
            }
        };
        assert_eq!(ask(|s, _| far(s)), None);
    }

    #[test]
    fn a_capture_on_a_waiting_range_ends_the_pass() {
        let hit = Some(PN_RG_TF_WHY_OVERLAP);
        assert_eq!(buffer(6, WAITS + 0xff, 4), hit);
        assert_eq!(
            buffer(6, WAITS - 0x80, 0x70),
            hit,
            "bound in units of 256 bytes"
        );
        assert_eq!(buffer(6, WAITS - 0x8000, 0), hit, "64 KiB without a size");
        assert_eq!(buffer(PN_VKB_DESC_STORAGE_BUFFER, 0x100, 0), hit);
        assert_eq!(buffer(PN_VKB_DESC_STORAGE_BUFFER, WAITS - 4, 8), hit);
        let stream = |s: &mut PnVkbState| {
            s.nattr = 1;
            s.attr[0] = 1 | 15 << 27;
            s.vbuf[15] = PnVkbRange {
                addr: WAITS - 8,
                size: 16,
            };
        };
        assert_eq!(ask(|s, _| stream(s)), hit);
        assert_eq!(ask(|_, d| d.index = (WAITS + 0x80, 6)), hit);
        assert_eq!(ask(|_, d| (d.t.dst[3], d.t.len[3]) = (WAITS - 12, 24)), hit);
    }

    #[test]
    fn unknown_addresses_end_the_pass() {
        let unknown = Some(PN_RG_TF_WHY_UNKNOWN);
        assert_eq!(ask(|_, d| d.walked = false), unknown);
        assert_eq!(ask(|_, d| d.pool = true), unknown);
        for what in [RES_TEXEL_BUFFER, RES_GLOBAL_MAP, RES_GLOBAL_LOG] {
            assert_eq!(ask(|_, d| d.res.what = what), unknown);
        }
        // a buffer texture bound as a texture
        assert_eq!(ask(|_, d| (d.res.what, d.res.desc) = (5, 4)), unknown);
        // a sampled image is no guest memory
        assert_eq!(ask(|_, d| (d.res.what, d.res.desc) = (5, 1)), None);
    }
}
