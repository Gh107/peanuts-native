// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_audren_svc.c.
//! The audio renderer behind `audren:u` for an SDK with none of its own (SDK 1.3.1, LEGO CITY UNDERCOVER): what a
//! RequestUpdate changes and answers, and the frame mixed from it. The service around it is [`audren_service`](crate::audren_service):
//! the requests, the render thread, its lock, the output and the log. "An SDK with no renderer of its own" in
//! `peanuts-docs/reference/audio.md` has the story.
//!
//! **The update**, as SDK 1.3.1's client builds and reads it (RequestUpdateAudioRenderer, sdk+0x1617d0): a 0x40-byte header
//! each way. Input header, sizes in bytes: +0 revision, +4 behavior, +8 memory pools, +0xc voices, +0x10 voice channel
//! resources, +0x14 effects, +0x18 mixes, +0x1c sinks, +0x20 performance, +0x24 splitter, +0x3c total. The sections follow in
//! the order behavior, memory pools, voice channel resources, voices, effects, splitter, mixes, sinks, performance; their
//! elements are the `…In` structs below, each read from the SDK's writers.
//!
//! Output header: +4 behavior (0xb0), +8 memory pools (0x10 each: +0 state), +0xc voices (0x10 each: u64 played samples, u32
//! wave buffers consumed, u32 drops), +0x14 effects (0x10 each), +0x1c sinks (0x20 each), +0x20 performance (0x10), +0x3c
//! total, which must equal the client's output buffer (sdk+0x161b30). The sections follow in the order memory pools, voices,
//! effects, sinks, performance, behavior (MemoryPoolManager / VoiceInfoManager / EffectManager / SinkManager /
//! PerformanceBufferManager / BehaviorManager UpdateOutStatus). Effects, sinks, performance and behavior (no errors) stay zero.
//!
//! **A frame**: the voices' PCM16 or DSP-ADPCM wave buffers are decoded and resampled (linear, voice rate / renderer rate ×
//! pitch), run through the voice's two biquads, scaled by its volume and each channel resource's destination volumes, and added
//! into the destination mix's buffers. The submixes are added into their destinations through their volume matrices, the
//! deepest first, and the sink's inputs of the final mix are downmixed to stereo PCM16. Played samples and consumed wave
//! buffers come from this rendering, so the game's GetReleasedWaveBuffer and played sample counts move as on a console.
//!
//! Open: effects are not mixed, splitters and the performance buffer are ignored; a renderer rate other than 48000 is resampled linearly
//! block by block.
//!
//! The request, the samples, coefficients and contexts lie in the game's memory, which it may write meanwhile: every element
//! is copied out through a raw pointer and checked as the copy, and no reference to that memory is ever made.

use std::cmp::Ordering;
use std::mem::{offset_of, size_of};
use std::ptr;

/// The most voices a renderer has.
pub const PN_AUDREN_SVC_VOICES: usize = 1024;
/// The channel resources, each with a volume for every destination buffer.
pub const PN_AUDREN_SVC_RESOURCES: usize = 1024;
/// The mixes of a renderer, the mix buffers they share, and the longest frame in samples.
pub const PN_AUDREN_SVC_MIXES: usize = 32;
pub const PN_AUDREN_SVC_BUFFERS: usize = 24;
pub const PN_AUDREN_SVC_FRAME: usize = 1024;

const VOICES: usize = PN_AUDREN_SVC_VOICES;
const MIXES: usize = PN_AUDREN_SVC_MIXES;
const BUFFERS: usize = PN_AUDREN_SVC_BUFFERS;
const FRAME: usize = PN_AUDREN_SVC_FRAME;
/// A voice's wave buffers and channels.
const WAVES: usize = 4;
const CHANNELS: usize = 6;

const OUT_RATE: i32 = 48000;
const PCM16: u8 = 2;
const ADPCM: u8 = 6;
const STARTED: u8 = 0;
const STOPPED: u8 = 1;
/// The most bytes a wave buffer can have.
const DATA_MAX: u64 = 0x4000_0000;
const TO_FLOAT: f32 = 1.0 / 32768.0;

/// The output's sizes: its header (the input's too), the elements of its sections, performance and behavior.
const HEADER: usize = 0x40;
const OUT_ELEMENT: usize = 0x10;
const OUT_SINK: usize = 0x20;
const OUT_PERFORMANCE: usize = 0x10;
const OUT_BEHAVIOR: usize = 0xb0;

#[repr(C)]
#[derive(Clone, Copy)]
struct PoolIn {
    address: u64,
    size: u64,
    state: u32,
    _14: [u8; 0xc],
}

/// UpdateVoiceInParameter (sdk+0x15f684).
#[repr(C)]
#[derive(Clone, Copy)]
struct VoiceIn {
    _0: [u8; 8],
    new: u8,
    used: u8,
    /// 0 started, 1 stopped, 2 paused.
    play: u8,
    /// 2 PCM16, 6 ADPCM.
    format: u8,
    rate: u32,
    _10: [u8; 8],
    channels: u32,
    pitch: f32,
    volume: f32,
    biquad: [BiquadIn; 2],
    _3c: [u8; 0xc],
    coef: u64,
    coef_size: u64,
    /// The destination mix's ID.
    mix: i32,
    _5c: [u8; 4],
    wave: [WaveIn; WAVES],
    resource: [u32; CHANNELS],
    _158: [u8; 0x18],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BiquadIn {
    on: u8,
    _1: u8,
    /// b0 b1 b2 a1 a2 in Q14, a1 and a2 stored negated.
    k: [i16; 5],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WaveIn {
    address: u64,
    size: u64,
    /// Samples.
    start: i32,
    end: i32,
    loops: u8,
    end_of_stream: u8,
    /// Sent to the server: the client sets it for every slot once it has read an output, so a slot it has not marked is a
    /// buffer appended since.
    sent: u8,
    _1b: [u8; 5],
    /// The ADPCM context, six bytes: predictor and scale, two history samples.
    context: u64,
    context_size: u64,
    _30: [u8; 8],
}

/// A voice channel resource (sdk+0x15f840).
#[repr(C)]
#[derive(Clone, Copy)]
struct ResourceIn {
    id: u32,
    volume: [f32; BUFFERS],
    used: u8,
    _65: [u8; 0xb],
}

/// A copy of the SDK's MixInfo. It has no buffer offset: a mix's first buffer is the sum of the buffer counts of the mixes in
/// use before it (the final mix, ID 0, first).
#[repr(C)]
#[derive(Clone, Copy)]
struct MixIn {
    volume: f32,
    rate: i32,
    buffers: u32,
    used: u8,
    _d: [u8; 3],
    id: i32,
    _14: [u8; 0x10],
    /// By source buffer, then destination buffer.
    matrix: [[f32; BUFFERS]; BUFFERS],
    dest: i32,
    _928: [u8; 8],
}

/// SinkInfo::StoreInParameter (sdk+0x15d4f8); the name is at +0x20.
#[repr(C)]
#[derive(Clone, Copy)]
struct SinkIn {
    /// 1 is a device.
    kind: u8,
    used: u8,
    _2: [u8; 0x11e],
    inputs: u32,
    /// Buffers of the final mix.
    input: [i8; CHANNELS],
    _12a: [u8; 0x16],
}

/// EffectInfo in SDK 1.6.0. The first three bytes are type, new and enabled.
const EFFECT_IN: usize = 0xc0;

// The SDK can remove a disabled effect only once its state is 4.
fn effect_state([kind, new, enabled]: [u8; 3], started: bool) -> u8 {
    if kind == 0 {
        0
    } else if new != 0 || (enabled != 0 && started) {
        3
    } else {
        4
    }
}

const _: () = {
    assert!(size_of::<PoolIn>() == 0x20 && offset_of!(PoolIn, state) == 0x10);
    assert!(size_of::<VoiceIn>() == 0x170 && offset_of!(VoiceIn, channels) == 0x18);
    assert!(offset_of!(VoiceIn, biquad) == 0x24 && offset_of!(VoiceIn, coef) == 0x48);
    assert!(offset_of!(VoiceIn, wave) == 0x60 && offset_of!(VoiceIn, resource) == 0x140);
    assert!(size_of::<BiquadIn>() == 0xc && size_of::<WaveIn>() == 0x38);
    assert!(offset_of!(WaveIn, context) == 0x20);
    assert!(size_of::<ResourceIn>() == 0x70 && offset_of!(ResourceIn, used) == 0x64);
    assert!(size_of::<MixIn>() == 0x930 && offset_of!(MixIn, matrix) == 0x24);
    assert!(offset_of!(MixIn, dest) == 0x924);
    assert!(size_of::<SinkIn>() == 0x140 && offset_of!(SinkIn, inputs) == 0x120);
};

/// A wave buffer of a voice.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnAudrenSvcWave {
    pub address: u64,
    pub size: u64,
    pub context: u64,
    pub context_size: u64,
    pub start: i32,
    pub end: i32,
    pub loops: bool,
}

/// One voice: its parameters from the last update, and where the rendering is in its wave buffers.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnAudrenSvcVoice {
    pub wave: [PnAudrenSvcWave; 4],
    pub queued: [bool; 4],
    /// The wave buffer that plays, whether it has begun, and the position in it.
    pub at: u32,
    pub begun: bool,
    pub pos: f64,
    /// The samples played, with their fraction and as the game is told.
    pub total: f64,
    pub played: u64,
    pub consumed: u32,
    pub used: bool,
    pub play: u8,
    pub format: u8,
    pub warned: bool,
    pub rate: u32,
    pub channels: u32,
    pub resource: [u32; 6],
    pub mix: i32,
    pub pitch: f32,
    pub volume: f32,
    /// The ADPCM decoder: the next sample to decode, the last two decoded and the history, each with the older one first.
    pub coef: [i16; 16],
    pub next: i64,
    pub decoded: [i16; 2],
    pub history: [i16; 2],
    /// b0 b1 b2 a1 a2, Q14 divided out; per filter and channel the history x1 x2 y1 y2.
    pub biquad_on: [bool; 2],
    pub biquad: [[f32; 5]; 2],
    pub biquad_history: [[[f32; 4]; 6]; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnAudrenSvcMix {
    pub used: bool,
    pub id: i32,
    pub dest: i32,
    /// Its buffers: how many, and the first.
    pub buffers: u32,
    pub first: u32,
    pub volume: f32,
    pub matrix: [[f32; PN_AUDREN_SVC_BUFFERS]; PN_AUDREN_SVC_BUFFERS],
}

/// A renderer's state. `audren_service.rs` allocates it zeroed, sets the first three fields and holds its lock across every call.
#[repr(C)]
pub struct PnAudrenSvc {
    /// Samples a second (above 0) and in a frame.
    pub rate: i32,
    pub samples: i32,
    /// The voices in use of `voice`.
    pub voices: u32,
    pub mixes: u32,
    /// The device sink's inputs, buffers of the final mix.
    pub sink_inputs: u32,
    pub sink_input: [i8; 6],
    pub mix: [PnAudrenSvcMix; PN_AUDREN_SVC_MIXES],
    pub resource: [[f32; PN_AUDREN_SVC_BUFFERS]; PN_AUDREN_SVC_RESOURCES],
    /// Within a frame: the mix buffers, and a voice's decoded channels.
    pub buffer: [[f32; PN_AUDREN_SVC_FRAME]; PN_AUDREN_SVC_BUFFERS],
    pub channel: [[f32; PN_AUDREN_SVC_FRAME]; 6],
    pub voice: [PnAudrenSvcVoice; PN_AUDREN_SVC_VOICES],
}

/// What a RequestUpdate held, for the log.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnAudrenSvcUpdate {
    /// The bytes its header asks of the input and, when that fits, of the output. More than there are: nothing was done.
    pub input: usize,
    pub output: usize,
    pub pools: u32,
    pub voices: u32,
    pub resources: u32,
    pub effects: u32,
    pub mixes: u32,
    pub sinks: u32,
    /// A voice to be reported for its sample format, which is not mixed, or -1. Of several, each update names one.
    pub unmixed: i32,
    pub format: u32,
}

/// Reads the game's memory at `address`.
///
/// # Safety
/// The `T` there is readable, and any bytes are a `T`.
unsafe fn guest<T: Copy>(address: u64) -> T {
    // SAFETY: the caller's contract.
    unsafe { ptr::with_exposed_provenance::<T>(address as usize).read_unaligned() }
}

/// `a * b + c` rounded as the C compiler of each target did it, so that the output stays the same to the bit: once on ARM64
/// (fmadd), twice on a PC.
fn madd(a: f32, b: f32, c: f32) -> f32 {
    if cfg!(target_arch = "aarch64") {
        a.mul_add(b, c)
    } else {
        a * b + c
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    madd(b - a, t, a)
}

fn add(to: &mut [f32], from: &[f32], gain: f32) {
    for (d, s) in to.iter_mut().zip(from) {
        *d = madd(*s, gain, *d);
    }
}

fn find(mixes: &[PnAudrenSvcMix], id: i32) -> Option<&PnAudrenSvcMix> {
    mixes.iter().find(|m| m.used && m.id == id)
}

/// Hops to a mix with no destination; a circle ends at `MIXES`.
fn depth(mixes: &[PnAudrenSvcMix], mix: &PnAudrenSvcMix) -> usize {
    let mut hops = 0;
    let mut at = Some(mix);
    while let Some(m) = at.filter(|_| hops < MIXES) {
        at = find(mixes, m.dest);
        hops += 1;
    }
    hops
}

impl PnAudrenSvcMix {
    /// Its buffers, those past the last one left out.
    fn rows(&self) -> std::ops::Range<usize> {
        let first = self.first as usize;
        first..(first + self.buffers as usize).min(BUFFERS)
    }
}

impl PnAudrenSvcWave {
    /// # Safety
    /// The buffer's `size` bytes are readable.
    unsafe fn pcm16(&self, channels: u32, channel: usize, sample: i64) -> f32 {
        let at = (sample as u64)
            .wrapping_mul(u64::from(channels))
            .wrapping_add(channel as u64);
        if sample < 0 || at.wrapping_add(1).wrapping_mul(2) > self.size {
            return 0.0;
        }
        // SAFETY: inside the buffer.
        let v = unsafe { guest::<i16>(self.address.wrapping_add(at.wrapping_mul(2))) };
        f32::from(v) * TO_FLOAT
    }
}

impl PnAudrenSvcVoice {
    fn mixed(&self) -> bool {
        matches!(self.format, PCM16 | ADPCM)
    }

    /// The channels that are decoded, of the count the game gives.
    fn decoded_channels(&self) -> usize {
        self.channels.clamp(1, CHANNELS as u32) as usize
    }

    /// The samples of a wave buffer from its start sample, within its data.
    fn length(&self, w: &PnAudrenSvcWave) -> i64 {
        // 64-bit: a channel count of 0x80000000 from the game made the 32-bit product 0, a division by zero
        let have = match self.format {
            ADPCM => (w.size / 8).wrapping_mul(14),
            _ => w.size / (2 * u64::from(self.channels.max(1))),
        };
        let start = i64::from(w.start);
        (i64::from(w.end).min(have as i64) - start).max(0)
    }

    /// A wave buffer starts, or loops. An ADPCM context is the history at a loop or a mid-stream start; a stream's first buffer
    /// starts from the carried history.
    ///
    /// # Safety
    /// The context of a queued buffer is readable.
    unsafe fn begin(&mut self, w: PnAudrenSvcWave, again: bool) {
        self.begun = true;
        self.pos = 0.0;
        if self.format != ADPCM {
            return;
        }
        self.next = i64::from(w.start / 14) * 14;
        self.decoded = [0; 2];
        if w.context_size >= 6 && w.context != 0 && (again || w.start > 0) {
            // SAFETY: the caller's contract.
            let [_, newer, older] = unsafe { guest::<[i16; 3]>(w.context) };
            self.history = [older, newer];
        }
    }

    /// The wave buffer that plays now, and its length: the next in ring order once one is over. `None`: nothing left to play.
    ///
    /// # Safety
    /// As [`Self::begin`].
    unsafe fn playing(&mut self) -> Option<(PnAudrenSvcWave, i64)> {
        for _ in 0..2 * WAVES + 2 {
            let mut i = self.at as usize % WAVES;
            if !self.queued[i] {
                i = (1..WAVES)
                    .map(|k| (i + k) % WAVES)
                    .find(|&k| self.queued[k])?;
                self.at = i as u32;
                self.begun = false;
            }
            let w = self.wave[i];
            if !self.begun {
                // SAFETY: the caller's contract.
                unsafe { self.begin(w, false) };
            }
            let len = self.length(&w);
            if self.pos < len as f64 {
                return Some((w, len));
            }
            if w.loops && len > 0 {
                // SAFETY: the caller's contract.
                unsafe { self.begin(w, true) };
                return Some((w, len));
            }
            self.queued[i] = false;
            self.consumed = self.consumed.wrapping_add(1);
            self.at = ((i + 1) % WAVES) as u32;
            self.begun = false;
        }
        None
    }

    /// Decodes sample `next` of a DSP-ADPCM buffer: 8-byte frames of 14 samples, a byte with the predictor and scale first.
    /// False past the data.
    ///
    /// # Safety
    /// The buffer's `size` bytes are readable.
    unsafe fn decode(&mut self, w: &PnAudrenSvcWave) -> bool {
        let Ok(next) = u64::try_from(self.next) else {
            return false;
        };
        let (frame, k) = (next / 14 * 8, next % 14);
        if frame + 8 > w.size {
            return false;
        }
        let address = w.address.wrapping_add(frame);
        // SAFETY: the frame lies inside the buffer.
        let (head, byte) = unsafe {
            (
                guest::<u8>(address),
                guest::<u8>(address.wrapping_add(1 + k / 2)),
            )
        };
        let nibble = if k & 1 == 1 { byte & 15 } else { byte >> 4 };
        let nibble = (i32::from(nibble) ^ 8) - 8;
        let pair = usize::from(head >> 4 & 7) * 2;
        let [older, newer] = self.history;
        // Two full histories with full coefficients pass 32 bits; the sum wraps, as the C's did
        let x = (nibble * (1 << (head & 15)) * 2048 + 1024)
            .wrapping_add(i32::from(self.coef[pair]) * i32::from(newer))
            .wrapping_add(i32::from(self.coef[pair + 1]) * i32::from(older));
        let sample = (x >> 11).clamp(-32768, 32767) as i16;
        self.history = [newer, sample];
        self.decoded = [self.decoded[1], sample];
        self.next += 1;
        true
    }

    /// One of the last two decoded samples.
    fn adpcm(&self, sample: i64) -> f32 {
        match self.next - sample {
            1 => f32::from(self.decoded[1]) * TO_FLOAT,
            2 => f32::from(self.decoded[0]) * TO_FLOAT,
            _ => 0.0,
        }
    }

    /// Filters the channels with the enabled biquads (LEGO CITY UNDERCOVER's low-pass), filter 0 then filter 1:
    /// y = b0 x + b1 x1 + b2 x2 + a1 y1 + a2 y2. A result that is not finite resets that filter's history and passes the input
    /// through.
    fn filter(&mut self, channel: &mut [[f32; FRAME]], n: usize) {
        for f in 0..2 {
            if !self.biquad_on[f] {
                continue;
            }
            let [b0, b1, b2, a1, a2] = self.biquad[f];
            for (row, history) in channel.iter_mut().zip(&mut self.biquad_history[f]) {
                let [mut x1, mut x2, mut y1, mut y2] = *history;
                for x in &mut row[..n] {
                    let y = madd(b0, *x, b1 * x1);
                    let y = madd(a2, y2, madd(a1, y1, madd(b2, x2, y)));
                    if !y.is_finite() {
                        [x1, x2, y1, y2] = [0.0; 4];
                        continue;
                    }
                    (x2, x1, y2, y1) = (x1, *x, y1, y);
                    *x = y;
                }
                *history = [x1, x2, y1, y2];
            }
        }
    }

    /// Decodes a frame into `channel`, silent past the last wave buffer, and moves the voice on.
    ///
    /// # Safety
    /// What the queued wave buffers name is readable.
    unsafe fn render(&mut self, channel: &mut [[f32; FRAME]; CHANNELS], rate: i32, n: usize) {
        let channel = &mut channel[..self.decoded_channels()];
        for row in &mut *channel {
            row[..n].fill(0.0);
        }
        let own = match self.rate {
            0 => rate as u32,
            own => own,
        };
        let step = f64::from(own) / f64::from(rate) * f64::from(self.pitch);
        let mut j = 0;
        // SAFETY: the caller's contract, here and below.
        while j < n
            && let Some((w, len)) = unsafe { self.playing() }
        {
            let start = i64::from(w.start);
            while j < n && self.pos < len as f64 {
                let i0 = self.pos as i64;
                let i1 = if i0 + 1 < len { i0 + 1 } else { i0 };
                let t = (self.pos - i0 as f64) as f32;
                let (from, to) = (start + i0, start + i1);
                if self.format == ADPCM {
                    // SAFETY: as above.
                    while self.next <= to && unsafe { self.decode(&w) } {}
                    channel[0][j] = lerp(self.adpcm(from), self.adpcm(to), t);
                } else {
                    for (c, row) in channel.iter_mut().enumerate() {
                        // SAFETY: as above.
                        let (a, b) = unsafe {
                            (
                                w.pcm16(self.channels, c, from),
                                w.pcm16(self.channels, c, to),
                            )
                        };
                        row[j] = lerp(a, b, t);
                    }
                }
                self.pos += step;
                self.total += step;
                j += 1;
            }
        }
        self.played = self.total as u64;
        self.filter(channel, n);
    }

    /// Takes the voice's parameters and the wave buffers appended since the last update. What the game is told: the samples
    /// played and the wave buffers given back.
    ///
    /// # Safety
    /// The coefficients the voice names are readable.
    unsafe fn update(&mut self, v: &VoiceIn) -> (u64, u32) {
        if v.new != 0 || v.used == 0 {
            *self = Self::default();
            if v.used == 0 {
                return (0, 0);
            }
        }
        self.used = true;
        self.play = v.play;
        self.format = v.format;
        self.rate = v.rate;
        self.channels = v.channels;
        self.mix = v.mix;
        self.resource = v.resource;
        self.pitch = if v.pitch > 0.0 && v.pitch < 16.0 {
            v.pitch
        } else {
            1.0
        };
        self.volume = if (0.0..=16.0).contains(&v.volume) {
            v.volume
        } else {
            1.0
        };
        for (f, b) in v.biquad.iter().enumerate() {
            let on = b.on != 0;
            if on && !self.biquad_on[f] {
                self.biquad_history[f] = Default::default(); // switched on: its history starts again
            }
            self.biquad_on[f] = on;
            self.biquad[f] = b.k.map(|k| f32::from(k) * (1.0 / 16384.0));
        }
        if self.format == ADPCM && v.coef != 0 && v.coef_size >= 0x20 {
            // SAFETY: the caller's contract.
            self.coef = unsafe { guest(v.coef) };
        }
        for (i, w) in v.wave.iter().enumerate() {
            if w.sent != 0 || self.queued[i] {
                continue; // already known
            }
            self.wave[i] = PnAudrenSvcWave {
                address: w.address,
                size: w.size,
                context: w.context,
                context_size: w.context_size,
                start: w.start,
                end: w.end,
                loops: w.loops != 0,
            };
            if w.address == 0 && w.size == 0 && w.end <= w.start {
                continue; // an empty slot
            }
            let data = w.address != 0 && (1..=DATA_MAX).contains(&w.size);
            if data && w.start >= 0 && w.end > w.start && self.mixed() {
                if !self.queued[self.at as usize % WAVES] {
                    self.at = i as u32;
                }
                self.queued[i] = true;
            } else {
                // not playable (no data, an absurd size, a format not mixed): handed back at once
                self.consumed = self.consumed.wrapping_add(1);
            }
        }
        if self.play == STOPPED {
            // every buffer goes back, the count starts again
            for queued in &mut self.queued {
                self.consumed = self.consumed.wrapping_add(u32::from(*queued));
                *queued = false;
            }
            self.played = 0;
            self.total = 0.0;
            self.pos = 0.0;
            self.begun = false;
        }
        (self.played, self.consumed)
    }
}

impl PnAudrenSvc {
    fn mixes(&self) -> &[PnAudrenSvcMix] {
        &self.mix[..(self.mixes as usize).min(MIXES)]
    }

    /// # Safety
    /// What the queued wave buffers name is readable.
    unsafe fn add_voices(&mut self, n: usize) {
        let mixes = &self.mix[..(self.mixes as usize).min(MIXES)];
        for v in self.voice.iter_mut().take(self.voices as usize) {
            if !v.used || v.play != STARTED || !v.mixed() {
                continue;
            }
            // SAFETY: the caller's contract.
            unsafe { v.render(&mut self.channel, self.rate, n) };
            let Some(to) = find(mixes, v.mix) else {
                continue;
            };
            let channels = match v.format {
                ADPCM => 1,
                _ => v.decoded_channels(),
            };
            for (channel, &id) in self.channel.iter().zip(&v.resource).take(channels) {
                let Some(volume) = self.resource.get(id as usize) else {
                    continue;
                };
                for (row, volume) in to.rows().zip(volume) {
                    let gain = v.volume * volume;
                    if gain != 0.0 {
                        add(&mut self.buffer[row][..n], &channel[..n], gain);
                    }
                }
            }
        }
    }

    /// The submixes into their destinations, the deepest first.
    fn add_mixes(&mut self, n: usize) {
        let mixes = &self.mix[..(self.mixes as usize).min(MIXES)];
        // Once a frame: asked for every mix at every depth it was up to 32 × 32 walks of 32 hops, 200 frames a second
        let mut depths = [0; MIXES];
        for (d, m) in depths.iter_mut().zip(mixes) {
            *d = depth(mixes, m);
        }
        for level in (1..=MIXES).rev() {
            for (m, _) in mixes.iter().zip(depths).filter(|(_, d)| *d == level) {
                let Some(to) = find(mixes, m.dest).filter(|_| m.used) else {
                    continue;
                };
                for (from, volumes) in m.rows().zip(&m.matrix) {
                    for (row, volume) in to.rows().zip(volumes) {
                        let gain = m.volume * volume;
                        if gain == 0.0 {
                            continue;
                        }
                        let (low, high) = self.buffer.split_at_mut(row.max(from));
                        match row.cmp(&from) {
                            Ordering::Less => add(&mut low[row][..n], &high[0][..n], gain),
                            Ordering::Greater => add(&mut high[0][..n], &low[from][..n], gain),
                            // a mix the game sends into itself
                            Ordering::Equal => {
                                for x in &mut high[0][..n] {
                                    *x = madd(*x, gain, *x);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// The final mix through the sink's inputs to stereo: L = FL + 0.707 FC + 0.707 BL, R = FR + 0.707 FC + 0.707 BR, no LFE.
    fn downmix(&self, n: usize) -> [[f32; FRAME]; 2] {
        let silence = [0.0; FRAME];
        let mut out = [silence; 2];
        let inputs = self.sink_inputs as usize;
        let Some(last) = find(self.mixes(), 0).filter(|_| inputs > 0) else {
            return out;
        };
        let mut input = [&silence; CHANNELS];
        for (to, &i) in input.iter_mut().zip(&self.sink_input).take(inputs) {
            if let Some(row) = usize::try_from(i).ok().and_then(|i| last.rows().nth(i)) {
                *to = &self.buffer[row];
            }
        }
        if inputs == 1 {
            input[1] = input[0];
        }
        let [front_left, front_right, center, _, back_left, back_right] = input;
        let [left, right] = &mut out;
        for j in 0..n.min(FRAME) {
            let (mut a, mut b) = (front_left[j], front_right[j]);
            if inputs >= 3 {
                let c = center[j] * 0.707;
                a += c;
                b += c;
            }
            if inputs >= 6 {
                a += back_left[j] * 0.707;
                b += back_right[j] * 0.707;
            }
            left[j] = a * last.volume;
            right[j] = b * last.volume;
        }
        out
    }

    /// # Safety
    /// What the queued wave buffers name is readable.
    pub(crate) unsafe fn render(&mut self, out: &mut [[i16; 2]; FRAME]) -> usize {
        let n = match self.samples {
            n @ 1.. => (n as usize).min(FRAME),
            _ => 240,
        };
        for row in &mut self.buffer {
            row[..n].fill(0.0);
        }
        // SAFETY: the caller's contract.
        unsafe { self.add_voices(n) };
        self.add_mixes(n);
        let mixed = self.downmix(n);
        let frames = match self.rate {
            OUT_RATE | ..=0 => n,
            rate => (n * OUT_RATE as usize / rate as usize).min(FRAME),
        };
        for (side, from) in mixed.iter().enumerate() {
            for (j, out) in out.iter_mut().enumerate().take(frames) {
                let v = if frames == n {
                    from[j]
                } else {
                    // 48000 Hz output; another renderer rate is resampled linearly block by block
                    let at = j as f32 * self.rate as f32 / OUT_RATE as f32;
                    let i = (at as usize).min(n - 1);
                    lerp(from[i], from[(i + 1).min(n - 1)], at - i as f32)
                };
                out[side] = (v * 32768.0) as i16; // saturates
            }
        }
        frames
    }

    /// # Safety
    /// As [`pn_hz_audren_svc_update`].
    pub(crate) unsafe fn update(
        &mut self,
        input: *const u8,
        input_size: usize,
        output: *mut u8,
        output_size: usize,
        started: bool,
    ) -> PnAudrenSvcUpdate {
        // SAFETY: the header is there.
        let header = unsafe { input.cast::<[u32; HEADER / 4]>().read_unaligned() };
        let revision = header[0];
        let [
            _,
            behavior,
            pools,
            voices,
            resources,
            effects,
            mixes,
            sinks,
            perf,
            splitter,
            ..,
        ] = header.map(|n| n as usize);
        // Ten 32-bit sizes: no sum of them wraps
        let pool_at = HEADER + behavior;
        let resource_at = pool_at + pools;
        let voice_at = resource_at + resources;
        let effect_at = voice_at + voices;
        let mix_at = effect_at + effects + splitter;
        let sink_at = mix_at + mixes;
        let mut seen = PnAudrenSvcUpdate {
            input: sink_at + sinks + perf,
            unmixed: -1,
            ..Default::default()
        };
        if seen.input > input_size {
            return seen;
        }
        let pools = pools / size_of::<PoolIn>();
        let resources = resources / size_of::<ResourceIn>();
        let voices = voices / size_of::<VoiceIn>();
        let effects = effects / EFFECT_IN;
        let mixes = mixes / size_of::<MixIn>();
        let sinks = sinks / size_of::<SinkIn>();
        seen.pools = pools as u32;
        seen.resources = resources as u32;
        seen.voices = voices as u32;
        seen.effects = effects as u32;
        seen.mixes = mixes as u32;
        seen.sinks = sinks as u32;
        seen.output = HEADER
            + (pools + voices + effects) * OUT_ELEMENT
            + sinks * OUT_SINK
            + OUT_PERFORMANCE
            + OUT_BEHAVIOR;
        if seen.output > output_size {
            return seen;
        }

        let mut answer = [0; HEADER / 4];
        answer[0] = revision;
        answer[1] = OUT_BEHAVIOR as u32;
        answer[2] = (pools * OUT_ELEMENT) as u32;
        answer[3] = (voices * OUT_ELEMENT) as u32;
        answer[5] = (effects * OUT_ELEMENT) as u32;
        answer[7] = (sinks * OUT_SINK) as u32;
        answer[8] = OUT_PERFORMANCE as u32;
        answer[15] = seen.output as u32;
        // SAFETY: `seen.output` bytes, with the header and the pool, voice and effect elements in them, fit the output, and every
        // element of a section lies inside the input, both checked above. Any bytes are an `…In`.
        unsafe {
            output.write_bytes(0, seen.output);
            output.cast::<[u32; HEADER / 4]>().write_unaligned(answer);
            let mut out = output.add(HEADER);
            for k in 0..pools {
                let pool = element::<PoolIn>(input, pool_at, k);
                let state = match pool.state {
                    4 => 5, // asked to attach: attached
                    2 => 3, // asked to detach: detached
                    state => state,
                };
                out.cast::<u32>().write_unaligned(state);
                out = out.add(OUT_ELEMENT);
            }
            for k in 0..resources {
                let r = element::<ResourceIn>(input, resource_at, k);
                if let Some(volume) = self.resource.get_mut(r.id as usize) {
                    *volume = if r.used != 0 {
                        r.volume
                    } else {
                        [0.0; BUFFERS]
                    };
                }
            }
            let own = (self.voices as usize).min(VOICES);
            for (k, voice) in self.voice[..own].iter_mut().enumerate().take(voices) {
                let (played, consumed) = voice.update(&element::<VoiceIn>(input, voice_at, k));
                out.cast::<u64>().write_unaligned(played);
                out.add(8).cast::<u32>().write_unaligned(consumed);
                out = out.add(OUT_ELEMENT);
                if voice.used && !voice.mixed() && !voice.warned && seen.unmixed < 0 {
                    voice.warned = true;
                    seen.unmixed = k as i32;
                    seen.format = u32::from(voice.format);
                }
            }
            // The client reserves an output slot for every input voice, including any
            // past the end of this renderer's voice array.
            let states = output.add(HEADER + (pools + voices) * OUT_ELEMENT);
            for k in 0..effects {
                let flags = input
                    .add(effect_at + k * EFFECT_IN)
                    .cast::<[u8; 3]>()
                    .read();
                states
                    .add(k * OUT_ELEMENT)
                    .write(effect_state(flags, started));
            }
            self.mixes = mixes.min(MIXES) as u32;
            let mut first = 0;
            for (k, mix) in self.mix.iter_mut().enumerate().take(mixes) {
                let m = element::<MixIn>(input, mix_at, k);
                *mix = PnAudrenSvcMix {
                    used: m.used != 0,
                    id: m.id,
                    dest: m.dest,
                    buffers: m.buffers.min(BUFFERS as u32),
                    first,
                    volume: m.volume,
                    matrix: m.matrix,
                };
                if mix.used {
                    first += mix.buffers;
                }
            }
            self.sink_inputs = 0;
            for k in 0..sinks {
                let s = element::<SinkIn>(input, sink_at, k);
                if s.kind == 1 && s.used != 0 {
                    // the first device sink in use
                    self.sink_inputs = s.inputs.min(CHANNELS as u32);
                    self.sink_input = s.input;
                    break;
                }
            }
        }
        seen
    }
}

/// Element `k` of the section at `at`.
///
/// # Safety
/// It lies inside the input, and any bytes are a `T`.
unsafe fn element<T: Copy>(input: *const u8, at: usize, k: usize) -> T {
    // SAFETY: the caller's contract.
    unsafe {
        input
            .add(at + k * size_of::<T>())
            .cast::<T>()
            .read_unaligned()
    }
}

/// Answers a RequestUpdate and takes over what it says.
///
/// # Safety
/// `mixer` is a renderer's state that nothing else uses during the call. `input` and `output` are the game's buffers with
/// their sizes, at least 0x40 bytes each; the ADPCM coefficients the voices name are readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_audren_svc_update(
    mixer: *mut PnAudrenSvc,
    input: *const u8,
    input_size: usize,
    output: *mut u8,
    output_size: usize,
) -> PnAudrenSvcUpdate {
    // SAFETY: the caller's contract.
    // Standalone mixer callers have no session start/stop state.
    unsafe { (&mut *mixer).update(input, input_size, output, output_size, true) }
}

/// Renders one frame, `samples` at the renderer's rate, into `out` as interleaved stereo at 48000 Hz; returns its length, at
/// most `PN_AUDREN_SVC_FRAME`.
///
/// # Safety
/// `mixer` as in [`pn_hz_audren_svc_update`]; `out` has room for `PN_AUDREN_SVC_FRAME` pairs. The samples and contexts of the
/// wave buffers the game has queued are readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_audren_svc_render(mixer: *mut PnAudrenSvc, out: *mut i16) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { (&mut *mixer).render(&mut *out.cast::<[[i16; 2]; FRAME]>()) as i32 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::{Layout, alloc_zeroed};

    /// A renderer as the service makes it.
    fn mixer(voices: u32) -> Box<PnAudrenSvc> {
        // SAFETY: a zeroed allocation of that layout; zero is a value of every field.
        let mut m = unsafe {
            Box::from_raw(alloc_zeroed(Layout::new::<PnAudrenSvc>()).cast::<PnAudrenSvc>())
        };
        m.rate = 48000;
        m.samples = 240;
        m.voices = voices;
        m
    }

    fn zeroed<T: Copy>() -> T {
        // SAFETY: only used for the `…In` structs, which any bytes are.
        unsafe { std::mem::zeroed() }
    }

    fn bytes<T: Copy>(list: &[T]) -> &[u8] {
        // SAFETY: the `…In` structs have no padding of the compiler's.
        unsafe { std::slice::from_raw_parts(list.as_ptr().cast(), size_of_val(list)) }
    }

    #[derive(Default)]
    struct Request {
        pools: Vec<PoolIn>,
        resources: Vec<ResourceIn>,
        voices: Vec<VoiceIn>,
        mixes: Vec<MixIn>,
        sinks: Vec<SinkIn>,
    }

    impl Request {
        fn build(&self) -> Vec<u8> {
            let sections = [
                bytes(&self.pools),
                bytes(&self.resources),
                bytes(&self.voices),
                bytes(&self.mixes),
                bytes(&self.sinks),
            ];
            let mut header = [0u32; HEADER / 4];
            header[0] = 0x3156_4552;
            for (field, section) in [2, 4, 3, 6, 7].into_iter().zip(sections) {
                header[field] = section.len() as u32;
            }
            [bytes(&header), &sections.concat()].concat()
        }

        fn send(&self, m: &mut PnAudrenSvc) -> (PnAudrenSvcUpdate, Vec<u8>) {
            send(m, &self.build(), 0x1000)
        }
    }

    fn send(m: &mut PnAudrenSvc, input: &[u8], room: usize) -> (PnAudrenSvcUpdate, Vec<u8>) {
        let mut out = vec![0xa5; room];
        // SAFETY: slices' pointers and lengths; the tests' addresses are their own buffers'.
        let seen = unsafe {
            pn_hz_audren_svc_update(m, input.as_ptr(), input.len(), out.as_mut_ptr(), out.len())
        };
        (seen, out)
    }

    fn frame(m: &mut PnAudrenSvc) -> Vec<[i16; 2]> {
        let mut out = vec![[0x55; 2]; FRAME];
        // SAFETY: room for a frame.
        let n = unsafe { pn_hz_audren_svc_render(m, out.as_mut_ptr().cast()) };
        out.truncate(n as usize);
        out
    }

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_ne_bytes(b[at..at + 4].try_into().unwrap())
    }

    fn voice(format: u8, data: &[u8], samples: i32) -> VoiceIn {
        let mut v: VoiceIn = zeroed();
        v.used = 1;
        v.format = format;
        v.rate = 48000;
        v.channels = 1;
        v.pitch = 1.0;
        v.volume = 1.0;
        v.wave[0].address = data.as_ptr().expose_provenance() as u64;
        v.wave[0].size = data.len() as u64;
        v.wave[0].end = samples;
        v
    }

    fn mix(id: i32, dest: i32, buffers: u32, volume: f32) -> MixIn {
        let mut m: MixIn = zeroed();
        (m.used, m.id, m.dest, m.buffers, m.volume) = (1, id, dest, buffers, volume);
        m
    }

    /// Voices through resource 0 into buffer 0 of the final mix, which the sink plays on both sides.
    fn playing(voices: Vec<VoiceIn>) -> Request {
        let mut r: ResourceIn = zeroed();
        r.used = 1;
        r.volume[0] = 1.0;
        let mut sink: SinkIn = zeroed();
        (sink.kind, sink.used, sink.inputs) = (1, 1, 1);
        Request {
            resources: vec![r],
            voices,
            mixes: vec![mix(0, -1, 2, 1.0)],
            sinks: vec![sink],
            ..Default::default()
        }
    }

    fn pcm(samples: &[i16]) -> Vec<u8> {
        bytes(samples).to_vec()
    }

    #[test]
    fn a_voice_reaches_the_sink_through_both_submixes_the_deepest_first() {
        let wave = pcm(&[16384; 480]); // 0.5
        let mut v = voice(PCM16, &wave, 480);
        v.mix = 2;
        let mut r = playing(vec![v]);
        let mut one = mix(1, 0, 1, 1.0); // buffer 2 into 0 and 1, halves
        one.matrix[0][..2].fill(0.5);
        let mut two = mix(2, 1, 1, 0.5); // buffer 3 into 2
        two.matrix[0][0] = 1.0;
        r.mixes.extend([one, two]);
        r.sinks[0].inputs = 2;
        r.sinks[0].input[1] = 1;
        let mut m = mixer(1);
        r.send(&mut m);
        // 0.5 (the wave) × 0.5 (mix 2's volume) × 0.5 (mix 1's matrix) = 0.125
        assert_eq!(frame(&mut m), [[4096; 2]; 240]);
    }

    #[test]
    fn mixes_in_a_circle_and_a_mix_into_itself_end() {
        let wave = pcm(&[8192; 480]);
        let mut r = playing(vec![voice(PCM16, &wave, 480)]);
        r.mixes[0].dest = 0;
        r.mixes[0].matrix[0][0] = 1.0;
        r.mixes.extend([mix(1, 2, 1, 1.0), mix(2, 1, 1, 1.0)]);
        let mut m = mixer(1);
        r.send(&mut m);
        assert_eq!(depth(m.mixes(), &m.mix[1]), MIXES);
        assert_eq!(frame(&mut m)[0], [16384; 2]);
    }

    #[test]
    fn an_absurd_channel_count_is_silence_and_no_division_by_zero() {
        let wave = pcm(&[16384; 480]);
        for channels in [0x8000_0000, u32::MAX] {
            let mut v = voice(PCM16, &wave, 480);
            v.channels = channels;
            let mut m = mixer(1);
            playing(vec![v]).send(&mut m);
            assert_eq!(frame(&mut m), [[0; 2]; 240]);
            assert_eq!(m.voice[0].consumed, 1);
        }
    }

    #[test]
    fn a_short_buffer_ends_in_silence_and_a_looping_one_does_not() {
        let wave = pcm(&[1000, 2000, 3000]);
        let mut r = playing(vec![voice(PCM16, &wave, 9)]); // more samples than there is data
        let mut m = mixer(1);
        r.send(&mut m);
        let out = frame(&mut m);
        assert_eq!(&out[..4], [[1000; 2], [2000; 2], [3000; 2], [0; 2]]);
        let v = &m.voice[0];
        assert_eq!((v.played, v.consumed, v.queued[0]), (3, 1, false));
        r.voices[0].wave[0].loops = 1;
        r.voices[0].wave[0].start = 1;
        r.send(&mut m);
        assert_eq!(
            &frame(&mut m)[..4],
            [[2000; 2], [3000; 2], [2000; 2], [3000; 2]]
        );
        assert_eq!((m.voice[0].played, m.voice[0].consumed), (243, 1));
    }

    #[test]
    fn adpcm_starts_from_the_carried_history_and_loops_from_the_context() {
        // predictor 1 repeats the newest sample, scale 0 adds the nibbles: 1 and then thirteen times 0
        let data = [0x10, 0x10, 0, 0, 0, 0, 0, 0];
        let coef: [i16; 16] = std::array::from_fn(|i| if i == 2 { 2048 } else { 0 });
        let context: [i16; 3] = [0x10, 500, -7];
        let mut v = voice(ADPCM, &data, 14);
        v.wave[0].loops = 1;
        v.wave[0].context = context.as_ptr().expose_provenance() as u64;
        v.wave[0].context_size = 6;
        v.coef = coef.as_ptr().expose_provenance() as u64;
        v.coef_size = 0x20;
        let mut m = mixer(1);
        playing(vec![v]).send(&mut m);
        let out = frame(&mut m);
        assert_eq!(out[..14], [[1; 2]; 14]);
        assert_eq!(out[14..], [[501; 2]; 226]);
        assert_eq!(m.voice[0].history, [501, 501]);
    }

    #[test]
    fn an_adpcm_sum_past_32_bits_wraps() {
        let data = [0x0f, 0x70, 0, 0, 0, 0, 0, 0];
        let mut v = PnAudrenSvcVoice {
            coef: [i16::MIN; 16],
            history: [i16::MIN; 2],
            ..Default::default()
        };
        let w = PnAudrenSvcWave {
            address: data.as_ptr().expose_provenance() as u64,
            size: 8,
            ..Default::default()
        };
        // SAFETY: the buffer is `data`.
        unsafe {
            assert!(v.decode(&w));
            assert_eq!(v.decoded, [0, -32768]); // 7 << 26 + 1 << 31 is below 0
            v.next = 14;
            assert!(!v.decode(&w)); // past the data
        }
    }

    #[test]
    fn a_filter_that_leaves_the_numbers_starts_again() {
        let mut v = PnAudrenSvcVoice {
            biquad_on: [true, false],
            ..Default::default()
        };
        v.biquad[0] = [1.0, 0.5, 0.0, 0.0, 0.0];
        let mut rows = [[0.0; FRAME]; 1];
        rows[0][..4].copy_from_slice(&[1.0, f32::INFINITY, 1.0, 1.0]);
        v.filter(&mut rows, 4);
        assert_eq!(rows[0][..4], [1.0, f32::INFINITY, 1.0, 1.5]);
        assert_eq!(v.biquad_history[0][0], [1.0, 1.0, 1.5, 1.0]);
    }

    #[test]
    fn an_update_is_answered_in_the_clients_layout() {
        let pool = |state| PoolIn {
            state,
            ..zeroed::<PoolIn>()
        };
        let wave = pcm(&[1; 100]);
        let mut r = playing(vec![voice(PCM16, &wave, 100), zeroed()]);
        r.pools = vec![pool(4), pool(2), pool(1)];
        let mut m = mixer(1); // the second voice is past the renderer's
        r.send(&mut m);
        r.voices[0].wave[0].sent = 1;
        frame(&mut m);
        let (seen, out) = r.send(&mut m);
        let total = 0x40 + 3 * 0x10 + 2 * 0x10 + 0x20 + 0x10 + 0xb0;
        assert_eq!((seen.input, seen.output), (r.build().len(), total));
        assert_eq!((seen.pools, seen.voices, seen.resources), (3, 2, 1));
        assert_eq!((seen.mixes, seen.sinks, seen.unmixed), (1, 1, -1));
        let header: Vec<u32> = (0..16).map(|i| u32_at(&out, 4 * i)).collect();
        assert_eq!(header[..6], [0x3156_4552, 0xb0, 0x30, 0x20, 0, 0]);
        assert_eq!(header[6..9], [0, 0x20, 0x10]);
        assert_eq!(header[15] as usize, total);
        assert_eq!([0x40, 0x50, 0x60].map(|at| u32_at(&out, at)), [5, 3, 1]);
        assert_eq!([0x70, 0x74, 0x78].map(|at| u32_at(&out, at)), [100, 0, 1]);
        assert!(out[0x7c..total].iter().all(|&b| b == 0));
        assert!(out[total..].iter().all(|&b| b == 0xa5));
    }

    #[test]
    fn effects_report_their_state_between_voices_and_sinks() {
        let mut m = mixer(1);
        let mut h = [0u32; HEADER / 4];
        h[3] = (2 * size_of::<VoiceIn>()) as u32;
        h[5] = (4 * EFFECT_IN) as u32;
        h[7] = size_of::<SinkIn>() as u32;
        let at = HEADER + h[3] as usize;
        let mut input = vec![0; at + h[5] as usize + h[7] as usize];
        input[..HEADER].copy_from_slice(bytes(&h));
        input[at..at + 3].copy_from_slice(&[2, 1, 1]);
        input[at + EFFECT_IN..at + EFFECT_IN + 3].copy_from_slice(&[2, 0, 1]);
        input[at + 2 * EFFECT_IN] = 5;
        for (started, enabled, expected) in [(true, 1, 3), (true, 0, 4), (false, 1, 4)] {
            input[at + EFFECT_IN + 2] = enabled;
            let mut out = [0xa5; 0x200];
            // SAFETY: valid buffers with zeroed voices and no sample pointers.
            let seen = unsafe {
                m.update(
                    input.as_ptr(),
                    input.len(),
                    out.as_mut_ptr(),
                    out.len(),
                    started,
                )
            };
            assert_eq!(seen.effects, 4);
            assert_eq!(u32_at(&out, 0x14), 4 * OUT_ELEMENT as u32);
            let mut want = [0; 6 * OUT_ELEMENT + OUT_SINK];
            want[2 * OUT_ELEMENT] = 3;
            want[3 * OUT_ELEMENT] = expected;
            want[4 * OUT_ELEMENT] = 4;
            assert_eq!(&out[HEADER..HEADER + want.len()], &want);
        }
    }

    #[test]
    fn an_update_that_does_not_fit_does_nothing() {
        let wave = pcm(&[1; 100]);
        let mut r = playing(vec![voice(PCM16, &wave, 100)]).build();
        let mut m = mixer(1);
        let (seen, out) = send(&mut m, &r, 0x100);
        assert!(seen.output > 0x100 && out.iter().all(|&b| b == 0xa5));
        let n = r.len();
        let (seen, out) = send(&mut m, &r[..n - 1], 0x1000);
        assert_eq!((seen.input, seen.output, out[0]), (n, 0, 0xa5));
        // a behavior section whose size passes 32 bits with the header (the C took it)
        r[4..8].copy_from_slice(&0xffff_ffc0u32.to_ne_bytes());
        let (seen, _) = send(&mut m, &r, 0x1000);
        assert_eq!(seen.input, n + 0xffff_ffc0);
        assert!(!m.voice[0].used && m.mixes == 0);
    }

    #[test]
    fn a_stopped_voice_gives_back_all_its_buffers() {
        let wave = pcm(&[1; 1000]);
        let mut v = voice(PCM16, &wave, 1000);
        v.wave[1] = v.wave[0];
        v.wave[2] = v.wave[0];
        v.wave[2].size = DATA_MAX + 1; // not playable
        let mut m = mixer(1);
        playing(vec![v]).send(&mut m);
        frame(&mut m);
        assert_eq!((m.voice[0].played, m.voice[0].consumed), (240, 1));
        v.play = STOPPED;
        v.wave.iter_mut().for_each(|w| w.sent = 1);
        playing(vec![v]).send(&mut m);
        let s = &m.voice[0];
        assert_eq!((s.played, s.consumed, s.queued), (0, 3, [false; 4]));
    }

    #[test]
    fn voices_in_a_format_not_mixed_are_named_one_an_update() {
        let wave = pcm(&[1; 100]);
        let r = playing(vec![voice(4, &wave, 100), voice(5, &wave, 100)]);
        let mut m = mixer(2);
        let named: Vec<_> = (0..258)
            .map(|_| r.send(&mut m).0)
            .map(|s| (s.unmixed, s.format))
            .collect();
        assert_eq!(named[..3], [(0, 4), (1, 5), (-1, 0)]);
        assert!(named[3..].iter().all(|n| n.0 < 0)); // once a voice
        assert_eq!(frame(&mut m)[0], [0; 2]);
    }

    #[test]
    fn another_renderer_rate_gives_a_frame_of_the_same_time_at_48000() {
        let wave = pcm(&std::array::from_fn::<i16, 200, _>(|i| i as i16 * 100));
        let mut v = voice(PCM16, &wave, 200);
        v.rate = 24000;
        let mut m = mixer(1);
        (m.rate, m.samples) = (24000, 120);
        playing(vec![v]).send(&mut m);
        let out = frame(&mut m);
        assert_eq!(out.len(), 240);
        assert_eq!(out[..4], [[0; 2], [50; 2], [100; 2], [150; 2]]);
        assert_eq!(out[238..], [[11900; 2]; 2]);
    }
}
