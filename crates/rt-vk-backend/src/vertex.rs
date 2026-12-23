// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A draw's vertex input: which attribute feeds each input of its vertex shader, the streams those read, and which of it the
//! command buffer holds already.
//!
//! It is made in the two calls a draw makes anyway. [`pn_vkb_key`](crate::key::pn_vkb_key) describes the input, which is
//! dynamic state or, on a device without that, part of the pipeline key; [`pn_vkb_dyn_draw`](crate::dynamic::pn_vkb_dyn_draw)
//! finds the streams' memory and answers what to set and bind. Both keep what they made while nothing it came from changed.

use crate::diag;
use crate::dynamic::{PN_VKB_DYN_VERTEX_BUFFERS, PN_VKB_DYN_VERTEX_INPUT};
use crate::facts::*;
use crate::state::{PnVkbRange, PnVkbState};
use crate::vin_format::vin_format;
use rt_pso::PN_PSO_VIN_CVT;
use std::ffi::c_void;
use std::sync::atomic::AtomicI32;

/// NVN's vertex streams, and its attributes.
const STREAMS: usize = 16;
/// The locations of a vertex shader's inputs.
const LOCATIONS: usize = 32;
/// The streams and the binding of the inputs no attribute feeds.
const BINDINGS: usize = STREAMS + 1;
/// The slots a binding may have: the last one that inputs without an attribute take is 31.
const SLOTS: usize = 32;

/// `DMSH_VK_TYPE_*`: how the shader reads an input.
const FLOAT: i32 = 0;
const SINT: i32 = 1;
const UINT: i32 = 2;

const VK_BINDING_DESCRIPTION: i32 = 1_000_352_001;
const VK_ATTRIBUTE_DESCRIPTION: i32 = 1_000_352_002;
const VK_RATE_VERTEX: i32 = 0;
const VK_RATE_INSTANCE: i32 = 1;
const VK_RGBA32_UINT: u32 = 107;
const VK_RGBA32_SINT: u32 = 108;
const VK_RGBA32_SFLOAT: u32 = 109;

/// The bytes at [`PnVkbVertexHost::zeros`] and at [`PnVkbVertexHost::unfed`].
const ZEROS_SIZE: u64 = 65536;
const UNFED_SIZE: u64 = 16;

/// `VkVertexInputBindingDescription2EXT`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnVkbBinding {
    pub s_type: i32,
    pub next: *const c_void,
    pub binding: u32,
    pub stride: u32,
    pub rate: i32,
    pub divisor: u32,
}

/// `VkVertexInputAttributeDescription2EXT`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnVkbAttribute {
    pub s_type: i32,
    pub next: *const c_void,
    pub location: u32,
    pub binding: u32,
    pub format: u32,
    pub offset: u32,
}

/// The vertex input in a `vka_gkey`, behind its [`PnVkbKey`](crate::key::PnVkbKey): only without vertex input dynamic
/// state, and stored in the prewarm list as these bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnVkbKeyVertex {
    pub vin_static: u32,
    /// By location.
    pub va: [PnVkbKeyAttribute; 32],
    /// By slot.
    pub vb: [PnVkbKeyBinding; 33],
}

impl Default for PnVkbKeyVertex {
    fn default() -> Self {
        PnVkbKeyVertex {
            vin_static: 0,
            va: Default::default(),
            vb: [Default::default(); 33],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbKeyAttribute {
    pub fmt: u32,
    pub offset: u32,
    pub binding: u8,
    pub used: u8,
    pub pad: [u8; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbKeyBinding {
    pub stride: u32,
    pub divisor: u32,
    pub used: u8,
    pub pad: [u8; 3],
}

/// Consecutive slots to bind in one call.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbRun {
    pub first: u32,
    pub count: u32,
}

/// A part of a `VkBuffer`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnVkbSpan {
    pub buf: *mut c_void,
    pub at: u64,
    pub size: u64,
}

const NO_SPAN: PnVkbSpan = PnVkbSpan {
    buf: std::ptr::null_mut(),
    at: 0,
    size: 0,
};

/// The last whole lookup of a stream: at the same address and size, under the same maps, it is in the same place, and a
/// whole one asks for no placement or join, so it is not looked up again.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbStreamPlace {
    pub addr: u64,
    pub places: PnVkbPlaces,
    /// Its size is the stream's.
    pub span: PnVkbSpan,
}

/// The vertex input the last draw described, what the command buffer holds of it, and the vertex buffers to bind.
///
/// One for the process: only the replay thread draws. Zeros are its start.
#[repr(C)]
pub struct PnVkbVertex {
    /// The command buffer holds `held`, `held_bindings` and `held_attributes`; cleared by `vka_dyn_invalidate`.
    pub valid: i32,
    /// A pipeline was bound since the vertex input was set: it is set again, in case the driver lost it.
    pub stale: i32,
    /// How often the description was made and kept, the buffers compared and kept (the pace line).
    pub described: u64,
    pub description_kept: u64,
    pub bound: u64,
    pub bound_kept: u64,

    /// The streams the draw reads, a bit each.
    pub used: u32,
    pub nbindings: u32,
    pub nattributes: u32,
    pub bindings: [PnVkbBinding; 17],
    pub attributes: [PnVkbAttribute; 32],

    /// What to bind now, a call for each run: its slots' buffers follow those of the run before it.
    pub nruns: u32,
    pub runs: [PnVkbRun; 9],
    pub bufs: [*mut c_void; 17],
    pub offsets: [u64; 17],
    pub sizes: [u64; 17],

    /// The slot of the inputs no attribute feeds, when there are any.
    unfed: bool,
    unfed_slot: u32,
    /// What the description was made from, and its part of the key.
    vertex: *const PnVkbShader,
    s_vfmt: u64,
    retyped: [u32; 2],
    pub(crate) key: PnVkbKeyVertex,
    /// The buffers were bound for this description, `s_vbuf` and `places`.
    settled: bool,
    s_vbuf: u64,
    places: PnVkbPlaces,
    streams: [PnVkbStreamPlace; 16],

    held: [PnVkbSpan; 32],
    held_nbindings: u32,
    held_nattributes: u32,
    held_bindings: [PnVkbBinding; 17],
    held_attributes: [PnVkbAttribute; 32],
    /// The formats already logged, by number.
    converted_said: [u64; 4],
    changed_said: [u64; 4],
}

impl Default for PnVkbVertex {
    fn default() -> Self {
        // SAFETY: integers, bools and raw pointers, for which zeros are a value.
        unsafe { std::mem::zeroed() }
    }
}

/// True the first time for each vertex format.
fn first_time(said: &mut [u64; 4], format: u8) -> bool {
    let (word, bit) = (usize::from(format >> 6), 1 << (format & 63));
    let first = said[word] & bit == 0;
    said[word] |= bit;
    first
}

/// The bits of a mask, lowest first.
fn bits(mut mask: u32) -> impl Iterator<Item = u32> {
    std::iter::from_fn(move || {
        let bit = (mask != 0).then(|| mask.trailing_zeros())?;
        mask &= mask - 1;
        Some(bit)
    })
}

impl PnVkbVertex {
    /// Describes the input of a draw's vertex shader; the locations to retype in it as unsigned and as signed integers, the
    /// upper half for those it converts to floats.
    pub(crate) fn describe(
        &mut self,
        f: &PnVkbFacts,
        state: &PnVkbState,
        host: &PnVkbVertexHost,
    ) -> [u32; 2] {
        // (no state has the stamp 0: the first draw describes)
        if f.flags & PN_VKB_DRAW_VERTEX_KEEP != 0
            && self.vertex == f.vertex
            && self.s_vfmt == state.s_vfmt
        {
            self.description_kept += 1;
            return self.retyped;
        }
        self.described += 1;
        self.settled = false;
        self.vertex = f.vertex;
        self.s_vfmt = state.s_vfmt;
        self.attributes(f, state, host);
        self.bindings(f, state);
        if f.flags & PN_VKB_DRAW_VERTEX_DYNAMIC == 0 {
            self.fill_key();
        }
        self.retyped
    }

    /// An attribute for each input the vertex shader reads (its location is the NVN attribute's index), from its stream. An
    /// input no attribute feeds reads (0, 0, 0, 1) through a binding with stride 0.
    fn attributes(&mut self, f: &PnVkbFacts, state: &PnVkbState, host: &PnVkbVertexHost) {
        // SAFETY: the draw's vertex shader and its entry, which outlive the draw.
        let (shader, entry) = unsafe { (&*f.vertex, &*(*f.vertex).entry) };
        self.nattributes = 0;
        self.used = 0;
        self.unfed = false;
        self.retyped = [0; 2];
        // past the 16 streams when the device has room
        self.unfed_slot = match host.max_bindings {
            33.. => 31,
            n @ 17..=32 => n - 1,
            _ => 15,
        };
        let count = usize::try_from(state.nattr).unwrap_or(0);
        for location in bits(entry.vin_mask) {
            let want = (entry.vin_types >> (2 * location) & 3) as i32;
            let attr = state.attr.iter().take(count).nth(location as usize);
            // `va_st`: the format in 8 bits, the offset in 19, the stream in 5
            let attr = attr.copied().unwrap_or(0);
            let made = self.attribute(f, shader.key, location, attr, want);
            let made = made.unwrap_or_else(|| {
                self.unfed = true;
                let format = match want {
                    UINT => VK_RGBA32_UINT,
                    SINT => VK_RGBA32_SINT,
                    _ => VK_RGBA32_SFLOAT,
                };
                (self.unfed_slot, format, 0)
            });
            let (binding, format, offset) = made;
            self.attributes[self.nattributes as usize] = PnVkbAttribute {
                s_type: VK_ATTRIBUTE_DESCRIPTION,
                next: std::ptr::null(),
                location,
                binding,
                format,
                offset,
            };
            self.nattributes += 1;
        }
    }

    /// The binding, format and offset of an NVN attribute for an input of the type `want`; none when it has no format, or
    /// one Vulkan has not.
    fn attribute(
        &mut self,
        f: &PnVkbFacts,
        shader: u64,
        location: u32,
        attr: u32,
        want: i32,
    ) -> Option<(u32, u32, u32)> {
        let nvn = attr as u8;
        if nvn == 0 {
            return None;
        }
        let convert = f.flags & PN_VKB_DRAW_VERTEX_CONVERT != 0;
        let (format, changed, retype, converted) = vin_format(nvn.into(), want, convert);
        // attributes feed the locations 0 to 15 only: the upper half is free for the converted ones
        let mut locations = 1 << location;
        if converted != 0 {
            locations |= 1 << (location + PN_PSO_VIN_CVT);
            if first_time(&mut self.converted_said, nvn) {
                diag::log(move || {
                    format!(
                        "vertex attribute format {nvn:#x} (integers read as floats) at location {location} of vertex shader {shader:016x}: fetched as VkFormat {format} and converted in the shader (DM_VK_VIN_SCALED_CVT)"
                    )
                });
            }
        }
        match retype {
            UINT => self.retyped[0] |= locations,
            SINT => self.retyped[1] |= locations,
            _ => {}
        }
        if format == 0 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            diag::red(&SAID, 4, move || {
                format!(
                    "vertex attribute format {nvn:#x} is not mapped: the input reads (0, 0, 0, 1)"
                )
            });
        }
        if changed != 0 && first_time(&mut self.changed_said, nvn) {
            static ALWAYS: AtomicI32 = AtomicI32::new(0);
            let class = match want {
                FLOAT => "float",
                SINT => "sint",
                _ => "uint",
            };
            diag::red(&ALWAYS, i32::MAX, move || {
                format!(
                    "vertex attribute format {nvn:#x} feeds a {class} input: bound as VkFormat {format} of that class (values may differ from Maxwell's fetch)"
                )
            });
        }
        if format == 0 {
            return None;
        }
        let stream = attr >> 27 & 15;
        self.used |= 1 << stream;
        Some((stream, format, attr >> 8 & 0x7ffff))
    }

    /// A binding for each stream the attributes read, and one for the inputs none feeds.
    fn bindings(&mut self, f: &PnVkbFacts, state: &PnVkbState) {
        let mut n = 0;
        let mut add = |binding, stride, divisor| {
            self.bindings[n] = PnVkbBinding {
                s_type: VK_BINDING_DESCRIPTION,
                next: std::ptr::null(),
                binding,
                stride,
                rate: if divisor != 0 {
                    VK_RATE_INSTANCE
                } else {
                    VK_RATE_VERTEX
                },
                divisor: if divisor != 0 { divisor } else { 1 },
            };
            n += 1;
        };
        for stream in bits(self.used) {
            let [stride, mut divisor] = state.stream[stream as usize];
            if stride == 0 {
                divisor = 0; // every fetch reads the same element, whatever the instance
            }
            if divisor > 1 && f.flags & PN_VKB_DRAW_DIVISOR == 0 {
                static SAID: AtomicI32 = AtomicI32::new(0);
                diag::red_once(&SAID, move || {
                    format!(
                        "instance divisor {divisor} and no vertexAttributeInstanceRateDivisor: drawn with divisor 1"
                    )
                });
                divisor = 1;
            }
            add(stream, stride, divisor);
        }
        if self.unfed {
            add(self.unfed_slot, 0, 0);
        }
        self.nbindings = n as u32;
    }

    fn fill_key(&mut self) {
        self.key = PnVkbKeyVertex {
            vin_static: 1,
            ..Default::default()
        };
        for a in &self.attributes[..self.nattributes as usize] {
            self.key.va[a.location as usize] = PnVkbKeyAttribute {
                fmt: a.format,
                offset: a.offset,
                binding: a.binding as u8,
                used: 1,
                pad: [0; 2],
            };
        }
        for b in &self.bindings[..self.nbindings as usize] {
            self.key.vb[b.binding as usize] = PnVkbKeyBinding {
                stride: b.stride,
                divisor: if b.rate == VK_RATE_INSTANCE {
                    b.divisor
                } else {
                    0
                },
                used: 1,
                pad: [0; 3],
            };
        }
    }

    /// Takes the described input into what the command buffer holds; what to set and bind now, as `PN_VKB_DYN_VERTEX_*`.
    pub(crate) fn bind(
        &mut self,
        f: &PnVkbFacts,
        state: &PnVkbState,
        host: &PnVkbVertexHost,
    ) -> u32 {
        let has = |flag| f.flags & flag != 0;
        let dynamic = has(PN_VKB_DRAW_VERTEX_DYNAMIC);
        let keep = self.valid != 0 && has(PN_VKB_DRAW_BUFFER_FILTER);
        if keep
            && has(PN_VKB_DRAW_VERTEX_KEEP)
            && self.settled
            && self.s_vbuf == state.s_vbuf
            && self.places == f.places
        {
            self.bound_kept += 1;
            if dynamic && self.stale != 0 {
                self.stale = 0;
                return PN_VKB_DYN_VERTEX_INPUT;
            }
            return 0;
        }
        self.bound += 1;
        let mut m = 0;
        if dynamic {
            if !keep || self.stale != 0 || !self.holds_input() {
                self.hold_input();
                m = PN_VKB_DYN_VERTEX_INPUT;
            }
            self.stale = 0;
        }
        if self.valid == 0 {
            self.held = [NO_SPAN; SLOTS];
        }
        self.nruns = 0;
        let mut n = 0;
        for stream in bits(self.used) {
            let span = self.stream(stream as usize, f, state, host);
            self.take(&mut n, keep, stream, span);
        }
        if self.unfed {
            let span = PnVkbSpan {
                buf: host.unfed,
                at: host.unfed_at,
                size: UNFED_SIZE,
            };
            self.take(&mut n, keep, self.unfed_slot, span);
        }
        self.valid = 1;
        self.settled = true;
        self.s_vbuf = state.s_vbuf;
        self.places = f.places;
        if self.nruns != 0 {
            m |= PN_VKB_DYN_VERTEX_BUFFERS;
        }
        m
    }

    fn holds_input(&self) -> bool {
        let (nb, na) = (self.nbindings as usize, self.nattributes as usize);
        self.held_nbindings == self.nbindings
            && self.held_nattributes == self.nattributes
            && self.held_bindings[..nb] == self.bindings[..nb]
            && self.held_attributes[..na] == self.attributes[..na]
    }

    fn hold_input(&mut self) {
        let (nb, na) = (self.nbindings as usize, self.nattributes as usize);
        self.held_nbindings = self.nbindings;
        self.held_nattributes = self.nattributes;
        self.held_bindings[..nb].copy_from_slice(&self.bindings[..nb]);
        self.held_attributes[..na].copy_from_slice(&self.attributes[..na]);
    }

    /// A stream at its address, as far as it is bound and placed. Without a buffer, of size 0 or not placed it reads zeros,
    /// as on Maxwell.
    fn stream(
        &mut self,
        stream: usize,
        f: &PnVkbFacts,
        state: &PnVkbState,
        host: &PnVkbVertexHost,
    ) -> PnVkbSpan {
        let zeros = PnVkbSpan {
            buf: host.zeros,
            at: host.zeros_at,
            size: ZEROS_SIZE,
        };
        let PnVkbRange { addr, size } = state.vbuf[stream];
        if addr == 0 || size == 0 {
            return zeros;
        }
        let kept = &mut self.streams[stream];
        if kept.addr == addr && kept.span.size == size && kept.places == f.places {
            return kept.span;
        }
        let mut span = NO_SPAN;
        if let Some(place) = host.place {
            // SAFETY: the replay's callback, for two variables of ours.
            span.size = unsafe { place(addr, size, &mut span.buf, &mut span.at) };
        }
        *kept = PnVkbStreamPlace {
            addr: if span.size == size { addr } else { 0 }, // (no stream looked up has the address 0)
            places: f.places,
            span,
        };
        if span.size != 0 { span } else { zeros }
    }

    /// Binds a slot, unless `keep` and the command buffer holds that: with the slot before it in one call.
    fn take(&mut self, n: &mut usize, keep: bool, slot: u32, span: PnVkbSpan) {
        let held = &mut self.held[slot as usize];
        if keep && *held == span {
            return;
        }
        *held = span;
        let runs = self.nruns as usize;
        match self.runs[..runs].last_mut() {
            Some(run) if run.first + run.count == slot => run.count += 1,
            _ => {
                self.runs[runs] = PnVkbRun {
                    first: slot,
                    count: 1,
                };
                self.nruns += 1;
            }
        }
        self.bufs[*n] = span.buf;
        self.offsets[*n] = span.at;
        self.sizes[*n] = span.size;
        *n += 1;
    }
}

// The arrays' sizes are written out above for the C header.
const _: () = assert!(BINDINGS == 17 && LOCATIONS == 32 && SLOTS == 32);

// What the C made of 200,000 draws is compared in tests/c_state.rs.
#[cfg(test)]
mod tests {
    use super::*;

    const DYNAMIC: u32 =
        PN_VKB_DRAW_VERTEX_DYNAMIC | PN_VKB_DRAW_VERTEX_KEEP | PN_VKB_DRAW_BUFFER_FILTER;
    /// `NVN_FORMAT_RGBA32F`.
    const RGBA32F: u32 = 0x2e;

    /// The attribute of an RGBA32F vector at `offset` of `stream`.
    fn attr(stream: u32, offset: u32) -> u32 {
        RGBA32F | offset << 8 | stream << 27
    }

    /// Two streams with an attribute each, and a shader that reads both.
    fn two_streams() -> Draw {
        let mut d = Draw::new();
        d.facts.flags = DYNAMIC;
        d.vs_entry.vin_mask = 3;
        d.state.nattr = 2;
        d.state.attr[..2].copy_from_slice(&[attr(0, 0), attr(1, 16)]);
        d.state.stream[..2].copy_from_slice(&[[32, 0], [64, 0]]);
        d.state.vbuf[0] = PnVkbRange {
            addr: 0x1000,
            size: 0x100,
        };
        d.state.vbuf[1] = PnVkbRange {
            addr: 0x2000,
            size: 0x200,
        };
        d
    }

    fn draw(v: &mut PnVkbVertex, d: &mut Draw) -> u32 {
        let f = d.facts();
        v.describe(&f, &d.state, &d.vertex_host);
        v.bind(&f, &d.state, &d.vertex_host)
    }

    /// The slots bound, with their offset and size.
    fn slots(v: &PnVkbVertex) -> Vec<(u32, u64, u64)> {
        let runs = v.runs[..v.nruns as usize].iter();
        runs.flat_map(|r| r.first..r.first + r.count)
            .zip(v.offsets.iter().zip(&v.sizes))
            .map(|(slot, (at, size))| (slot, *at, *size))
            .collect()
    }

    #[test]
    fn an_unchanged_input_is_kept_until_the_command_buffer_or_the_maps_change() {
        let (mut v, mut d) = (PnVkbVertex::default(), two_streams());
        let all = PN_VKB_DYN_VERTEX_INPUT | PN_VKB_DYN_VERTEX_BUFFERS;
        assert_eq!(draw(&mut v, &mut d), all);
        assert_eq!(slots(&v), [(0, 0, 0x100), (1, 0x1000, 0x200)]);
        assert_eq!(v.nruns, 1, "both in one call");
        assert_eq!(draw(&mut v, &mut d), 0);
        // after a pipeline only the description is set again
        v.stale = 1;
        assert_eq!(draw(&mut v, &mut d), PN_VKB_DYN_VERTEX_INPUT);
        assert_eq!((v.described, v.description_kept), (1, 2));
        assert_eq!((v.bound, v.bound_kept), (1, 2));
        // a segment or a virtual pool mapped or unmapped: looked up again, and bound where the place is another
        d.facts.places.sparse += 1;
        assert_eq!(draw(&mut v, &mut d), 0);
        unsafe extern "C" fn moved(addr: u64, n: u64, _: *mut *mut c_void, at: *mut u64) -> u64 {
            // SAFETY: the caller's variable.
            unsafe { *at = addr };
            n
        }
        d.vertex_host.place = Some(moved);
        assert_eq!(draw(&mut v, &mut d), 0, "the same maps: not asked again");
        d.facts.places.segments += 1;
        assert_eq!(draw(&mut v, &mut d), PN_VKB_DYN_VERTEX_BUFFERS);
        assert_eq!(slots(&v), [(0, 0x1000, 0x100), (1, 0x2000, 0x200)]);
        // another command buffer
        v.valid = 0;
        assert_eq!(draw(&mut v, &mut d), all);
    }

    #[test]
    fn a_stream_without_memory_reads_zeros() {
        let (mut v, mut d) = (PnVkbVertex::default(), two_streams());
        d.state.vbuf[0].size = 0;
        d.state.vbuf[1].addr = 0x10_0000; // not placed
        draw(&mut v, &mut d);
        let zeros = (d.vertex_host.zeros, d.vertex_host.zeros_at);
        assert_eq!(
            (v.bufs[0], v.offsets[0], v.sizes[0]),
            (zeros.0, zeros.1, 65536)
        );
        assert_eq!(
            (v.bufs[1], v.offsets[1], v.sizes[1]),
            (zeros.0, zeros.1, 65536)
        );
        // one that is placed in part is bound as far as it is
        d.state.vbuf[1] = PnVkbRange {
            addr: 0x8f00,
            size: 0x200,
        };
        d.state.s_vbuf += 1000;
        assert_eq!(draw(&mut v, &mut d), PN_VKB_DYN_VERTEX_BUFFERS);
        assert_eq!(slots(&v), [(1, 0x7f00, 0x100)]);
    }

    /// Kirby and the Forgotten Land's overworld trees multiply their colour by attribute 7's w, which the game leaves
    /// disabled (`peanuts-docs/reference/rendering.md`, "Vertex inputs no attribute feeds").
    #[test]
    fn an_input_no_attribute_feeds_reads_the_default() {
        let (mut v, mut d) = (PnVkbVertex::default(), two_streams());
        d.vs_entry.vin_mask |= 1 << 7 | 1 << 14; // disabled, and past the state's attributes
        d.vs_entry.vin_types = (UINT as u64) << 28;
        d.state.nattr = 9;
        draw(&mut v, &mut d);
        let made = v.attributes[..4].iter();
        let made: Vec<_> = made
            .map(|a| (a.location, a.binding, a.format, a.offset))
            .collect();
        assert_eq!(
            made,
            [
                (0, 0, VK_RGBA32_SFLOAT, 0),
                (1, 1, VK_RGBA32_SFLOAT, 16),
                (7, 31, VK_RGBA32_SFLOAT, 0),
                (14, 31, VK_RGBA32_UINT, 0)
            ]
        );
        let last = v.bindings[v.nbindings as usize - 1];
        assert_eq!((last.binding, last.stride, last.rate), (31, 0, 0));
        assert_eq!(slots(&v)[2], (31, d.vertex_host.unfed_at, 16));
        assert_eq!(v.bufs[2], d.vertex_host.unfed);
        // every input fed: no such binding
        d.vs_entry.vin_mask = 3;
        v.vertex = std::ptr::null(); // another shader
        draw(&mut v, &mut d);
        assert_eq!((v.nbindings, v.nattributes), (2, 2));
    }

    #[test]
    fn integers_read_as_floats_are_converted_in_the_shader() {
        let (mut v, mut d) = (PnVkbVertex::default(), two_streams());
        // RG8_UI2F and RG8_I2F for floats: fetched as integers, retyped, and marked in the upper half
        d.state.attr[..2].copy_from_slice(&[0x57, 0x58]);
        d.facts.flags |= PN_VKB_DRAW_VERTEX_CONVERT;
        let retyped = |v: &mut PnVkbVertex, d: &mut Draw| {
            let f = d.facts();
            v.describe(&f, &d.state, &d.vertex_host)
        };
        assert_eq!(retyped(&mut v, &mut d), [1 | 1 << 16, 2 | 2 << 16]);
        assert_eq!([0, 1].map(|i| v.attributes[i].format), [20, 21]);
        assert_eq!(retyped(&mut v, &mut d), [1 | 1 << 16, 2 | 2 << 16], "kept");
        // without the conversion the scaled formats do it
        d.facts.flags = DYNAMIC;
        v.vertex = std::ptr::null(); // another shader
        assert_eq!(retyped(&mut v, &mut d), [0, 0]);
        assert_eq!([0, 1].map(|i| v.attributes[i].format), [18, 19]);
    }

    #[test]
    fn a_stream_with_stride_0_is_not_instanced() {
        let (mut v, mut d) = (PnVkbVertex::default(), two_streams());
        d.facts.flags |= PN_VKB_DRAW_DIVISOR;
        d.state.stream[..2].copy_from_slice(&[[0, 5], [64, 5]]);
        draw(&mut v, &mut d);
        let rates = [0, 1].map(|i| (v.bindings[i].rate, v.bindings[i].divisor));
        assert_eq!(rates, [(VK_RATE_VERTEX, 1), (VK_RATE_INSTANCE, 5)]);
    }
}
