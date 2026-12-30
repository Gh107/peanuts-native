// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The in-process audio renderer's output (`host_os/audio_renderer.rs`): the mix buffers a DeviceSink names, mixed down to stereo, brought
//! to 48 kHz and clamped to 16 bits. Which buffers those are is read from the command list by [`crate::audren`].
//!
//! A renderer at 32 kHz (DRAGON QUEST VII Reimagined: 160 samples per 5 ms frame) has its DeviceSink upsampled to the output's
//! 48 kHz by the SDK's upsampler, which the SDK allocates only for the DSP. With the host's CPU rendering there is none
//! (the renderer answers so), and the stereo downmix is upsampled 3:2 here: a windowed sinc (Blackman, 16 taps, cutoff 0.9
//! of the input's Nyquist) in three phases, evaluated 8 input samples late so every tap is known, with the last 15 samples
//! kept across frames.

use crate::audren::PnAudrenFrame;

/// The most samples a frame can have, before and after the upsampler. Every block a frame is written to has room for this many
/// stereo samples.
pub const PN_AUDREN_FRAME_MAX: usize = 1024;
/// No frame was made: a DeviceSink without inputs, or more samples than fit.
pub const PN_AUDREN_NOT_MIXED: i32 = -1;
/// No frame was made: the renderer's sample rate is neither of the two the SDK takes, 32000 and 48000.
pub const PN_AUDREN_BAD_RATE: i32 = -2;

const TAPS: usize = 16;
/// The samples kept across frames.
const KEPT: usize = TAPS - 1;

/// The filter, by the output sample's position between two input samples in thirds. For phase p and tap k, x = p/3 + 7 - k:
/// 0.9 sinc(0.9 x), times the Blackman window 0.42 - 0.5 cos(2πt) + 0.08 cos(4πt) at t = (x + 8) / 16, each phase divided by
/// its sum; made in f64. The entries near 1e-17 are the sinc's zeros as f64 has them, kept because a sum near 0.5 can round
/// by them.
const FILTER: [[f32; TAPS]; 3] = [
    [
        0.0005381894,
        -0.0033527054,
        0.010956012,
        -0.025733138,
        0.047623284,
        -0.07236799,
        0.09231834,
        0.90003604,
        0.09231834,
        -0.07236799,
        0.047623284,
        -0.025733138,
        0.010956012,
        -0.0033527054,
        0.0005381894,
        3.2457603e-19,
    ],
    [
        0.00026088706,
        -0.0017904153,
        0.0045609404,
        -0.0062987763,
        -6.460535e-17,
        0.029666679,
        -0.1253224,
        0.7672161,
        0.44153422,
        -0.15994331,
        0.07152687,
        -0.028656675,
        0.008873624,
        -0.001647688,
        -9.468995e-19,
        1.9909327e-05,
    ],
    [
        1.9909327e-05,
        -9.468995e-19,
        -0.001647688,
        0.008873624,
        -0.028656675,
        0.07152687,
        -0.15994331,
        0.44153422,
        0.7672161,
        -0.1253224,
        0.029666679,
        -6.460535e-17,
        -0.0062987763,
        0.0045609404,
        -0.0017904153,
        0.00026088706,
    ],
];

/// One renderer's samples between the downmix and the output, and what its upsampler keeps from frame to frame. Zeroed at the
/// start.
#[repr(C)]
pub struct PnAudrenMixer {
    /// The last 15 samples of the frame before, then room for a frame (`PN_AUDREN_FRAME_MAX`).
    pub samples: [[i32; 2]; 1039],
    /// The next output sample's position in thirds of an input sample, from the frame's start.
    pub pos: u32,
}

const _: () = assert!(KEPT + PN_AUDREN_FRAME_MAX == 1039);

/// `sum + c * x`, rounded as clang rounded C's `sum += c * x`: once where the CPU has a fused multiply-add from the start
/// (arm64), else twice.
#[inline(always)]
fn add_product(sum: f32, c: f32, x: f32) -> f32 {
    if cfg!(target_arch = "aarch64") {
        c.mul_add(x, sum)
    } else {
        sum + c * x
    }
}

/// `lrintf` to 32 bits: ties to even, and a sum beyond i32 keeps its low 32 bits.
#[inline(always)]
fn round(v: f32) -> i32 {
    v.round_ties_even() as i64 as i32
}

/// Clamps to 16 bits; whether any sample is not silent.
fn write(out: &mut [[i16; 2]], samples: impl Iterator<Item = [i32; 2]>) -> bool {
    let mut loud = 0;
    for (out, sample) in out.iter_mut().zip(samples) {
        *out = sample.map(|v| v.clamp(-32768, 32767) as i16);
        loud |= out[0] | out[1];
    }
    loud != 0
}

/// One 5.1 frame to stereo, unclamped. Horizon's Q15 mix keeps the full sum until the arithmetic shift.
fn stereo([fl, fr, c, lfe, bl, br]: [i32; 6]) -> [i32; 2] {
    const FRONT: i64 = 32768;
    const CENTER: i64 = 23167;
    const LFE: i64 = 8224;
    const BACK: i64 = 23167;
    let c = i64::from(c) * CENTER + i64::from(lfe) * LFE;
    let side = |f, b| ((i64::from(f) * FRONT + c + i64::from(b) * BACK) >> 15) as i32;
    [side(fl, bl), side(fr, br)]
}

/// Mix interleaved AudioOut PCM16 from 5.1 to stereo.
///
/// # Safety
/// For nonzero frames, src and dst must be disjoint, aligned buffers with
/// six readable and two writable samples per frame respectively.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_audioout_downmix(src: *const i16, dst: *mut i16, frames: usize) {
    if frames == 0 {
        return;
    }
    // SAFETY: the caller supplies the two nonoverlapping frame buffers above.
    let (input, output) = unsafe {
        (
            std::slice::from_raw_parts(src.cast::<[i16; 6]>(), frames),
            std::slice::from_raw_parts_mut(dst.cast::<std::mem::MaybeUninit<[i16; 2]>>(), frames),
        )
    };
    for (frame, out) in input.iter().zip(output) {
        out.write(stereo(frame.map(i32::from)).map(|v| v.clamp(-32768, 32767) as i16));
    }
}

/// Mixes the inputs down to stereo.
///
/// Channel order front-left front-right center LFE back-left back-right; 6 → 2 with the system default downmix coefficients
/// (front 1.0, center 0.707, LFE 0.251, back 0.707, Q15). Two to five inputs: the first two; one: both sides.
fn downmix<'a>(out: &mut [[i32; 2]], inputs: u32, input: impl Fn(usize) -> &'a [i32]) {
    let front = out.iter_mut().zip(input(0));
    if inputs >= 6 {
        let rest = input(1).iter().zip(input(2)).zip(input(3));
        let back = input(4).iter().zip(input(5));
        for (((out, &fl), ((&fr, &c), &lfe)), (&bl, &br)) in front.zip(rest).zip(back) {
            *out = stereo([fl, fr, c, lfe, bl, br]);
        }
    } else {
        let right = input(if inputs > 1 { 1 } else { 0 });
        for ((out, &l), &r) in front.zip(right) {
            *out = [l, r];
        }
    }
}

impl PnAudrenMixer {
    /// The `n` samples after the kept ones, 3:2 into `out`; the samples made, and whether any is not silent.
    fn upsample(&mut self, n: usize, out: &mut [[i16; 2]]) -> (usize, bool) {
        let end = 3 * n as u32;
        let made = end.saturating_sub(self.pos).div_ceil(2);
        let at = (self.pos..end).step_by(2);
        let loud = write(
            out,
            at.map(|pos| {
                let x = &self.samples[(pos / 3) as usize..][..TAPS];
                let mut sum = [0f32; 2];
                for (&c, x) in FILTER[(pos % 3) as usize].iter().zip(x) {
                    sum = [
                        add_product(sum[0], c, x[0] as f32),
                        add_product(sum[1], c, x[1] as f32),
                    ];
                }
                sum.map(round)
            }),
        );
        self.pos = self.pos.wrapping_add(2 * made).wrapping_sub(end);
        self.samples.copy_within(n..n + KEPT, 0);
        (made as usize, loud)
    }
}

/// The input an index below 0 names. C read it from the memory before the mix buffers; no list seen has one.
static SILENCE: [i32; PN_AUDREN_FRAME_MAX] = [0; PN_AUDREN_FRAME_MAX];

/// Makes the output's 48 kHz stereo frame from the mix buffers `frame` names, into `out`. Returns its samples and sets `loud`
/// when one of them is not 0; below 0 (`PN_AUDREN_NOT_MIXED`, `PN_AUDREN_BAD_RATE`) nothing is written.
///
/// # Safety
/// `mixer` is valid and only this call uses it (the render lock); `frame` is a frame `pn_hz_audren_list` found a DeviceSink
/// for, and every mix buffer that is one of its inputs is there, with nothing writing to it during the call; `out` has room
/// for `PN_AUDREN_FRAME_MAX` stereo samples; `loud` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_audren_mix(
    mixer: *mut PnAudrenMixer,
    frame: *const PnAudrenFrame,
    out: *mut i16,
    loud: *mut bool,
) -> i32 {
    // SAFETY: the caller's contract.
    let (mixer, frame) = unsafe { (&mut *mixer, &*frame) };
    let n = frame.samples as usize;
    let most = if frame.rate == 48000 {
        PN_AUDREN_FRAME_MAX
    } else {
        PN_AUDREN_FRAME_MAX * 2 / 3 - 1
    };
    if frame.inputs == 0 || n > most {
        return PN_AUDREN_NOT_MIXED;
    }
    if frame.rate != 48000 && frame.rate != 32000 {
        return PN_AUDREN_BAD_RATE;
    }
    // The mix buffers lie one after the other, at the renderer's rate (with CPU rendering the SDK makes no upsampler)
    let input = |j: usize| match usize::try_from(frame.input[j]) {
        // SAFETY: the caller's contract; the SDK's mix buffers are arrays of i32.
        Ok(buffer) if n != 0 => unsafe { std::slice::from_raw_parts(frame.mix.add(buffer * n), n) },
        _ => &SILENCE[..n],
    };
    let mixed = KEPT..KEPT + n;
    downmix(&mut mixer.samples[mixed.clone()], frame.inputs, input);
    // SAFETY: the caller's contract.
    let out = unsafe { std::slice::from_raw_parts_mut(out.cast(), PN_AUDREN_FRAME_MAX) };
    let (made, any) = if frame.rate == 48000 {
        let samples = mixer.samples[mixed].iter().copied();
        (n, write(out, samples))
    } else {
        mixer.upsample(n, out)
    };
    // SAFETY: the caller's contract.
    unsafe { loud.write(any) };
    made as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn audioout_routes_shifts_and_saturates_whole_frames() {
        let input: [[i16; 6]; 5] = [
            [15, -23, 0, 0, 0, 0],
            [0, 0, 16384, 8192, 0, -16384],
            [0, 0, 0, 0, -1, 1],
            [i16::MAX; 6],
            [i16::MIN; 6],
        ];
        let mut out = [[42_i16; 2]; 6];
        // SAFETY: distinct arrays with room for all five frames.
        unsafe {
            pn_hz_audioout_downmix(input.as_ptr().cast(), out.as_mut_ptr().cast(), input.len())
        };
        assert_eq!(
            out,
            [
                [15, -23],
                [13639, 2056],
                [-1, 0],
                [32767; 2],
                [-32768; 2],
                [42; 2]
            ]
        );
    }

    fn mixer() -> Box<PnAudrenMixer> {
        Box::new(PnAudrenMixer {
            samples: [[0; 2]; 1039],
            pos: 0,
        })
    }

    /// One frame of `inputs` inputs, `input[j]` naming the buffer of `n` samples in `mix`.
    fn run(m: &mut PnAudrenMixer, rate: u32, n: usize, input: &[i16], mix: &[i32]) -> Frame {
        let mut frame = PnAudrenFrame {
            commands: 0,
            samples: n as u32,
            rate,
            inputs: input.len() as u32,
            mix: mix.as_ptr(),
            upsampled: std::ptr::null(),
            input: [0; 6],
        };
        for (to, &j) in frame.input.iter_mut().zip(input) {
            *to = j;
        }
        let mut out = vec![[77i16; 2]; PN_AUDREN_FRAME_MAX];
        let mut loud = false;
        // SAFETY: every index of a test names a buffer of `mix`, or none.
        let made = unsafe { pn_hz_audren_mix(m, &frame, out.as_mut_ptr().cast(), &mut loud) };
        let end = made.max(0) as usize;
        assert!(out[end..].iter().all(|s| *s == [77; 2]), "past the frame");
        out.truncate(end);
        Frame { made, loud, out }
    }

    struct Frame {
        made: i32,
        loud: bool,
        out: Vec<[i16; 2]>,
    }

    #[test]
    fn the_filter_is_the_windowed_sinc() {
        for (p, phase) in FILTER.iter().enumerate() {
            let w: [f64; TAPS] = std::array::from_fn(|k| {
                let x = p as f64 / 3.0 + 8.0 - 1.0 - k as f64;
                let s = if x == 0.0 {
                    0.9
                } else {
                    (PI * 0.9 * x).sin() / (PI * x)
                };
                let t = (x + 8.0) / 16.0;
                s * (0.42 - 0.5 * (2.0 * PI * t).cos() + 0.08 * (4.0 * PI * t).cos())
            });
            let sum = w.iter().fold(0.0, |sum, w| sum + w);
            assert_eq!(
                w.map(|w| ((w / sum) as f32).to_bits()),
                phase.map(f32::to_bits)
            );
        }
    }

    #[test]
    fn one_input_is_both_sides_and_up_to_five_are_the_first_two() {
        let mix = [1, 2, 3, 4, 50, 60, 70, 80, 9, 9, 9, 9];
        let f = run(&mut mixer(), 48000, 4, &[1], &mix);
        assert_eq!((f.made, f.loud), (4, true));
        assert_eq!(f.out, [[50, 50], [60, 60], [70, 70], [80, 80]]);
        for inputs in [&[1, 0][..], &[1, 0, 2, 2, 2]] {
            let f = run(&mut mixer(), 48000, 4, inputs, &mix);
            assert_eq!(f.out, [[50, 1], [60, 2], [70, 3], [80, 4]]);
        }
    }

    #[test]
    fn six_inputs_are_mixed_with_the_default_coefficients() {
        let six = [0, 1, 2, 3, 4, 5];
        for (channel, expected) in [
            [10000, 0],
            [0, 10000],
            [7070, 7070],
            [2509, 2509],
            [7070, 0],
            [0, 7070],
        ]
        .into_iter()
        .enumerate()
        {
            let mut mix = [0; 6];
            mix[channel] = 10000;
            assert_eq!(run(&mut mixer(), 48000, 1, &six, &mix).out, [expected]);
        }
        // the sum is 64 bits wide, shifted down (not divided) and cut to 32 before the clamp
        assert_eq!(
            run(&mut mixer(), 48000, 1, &six, &[0, 0, -1, 0, 0, 0]).out,
            [[-1; 2]]
        );
        let f = run(
            &mut mixer(),
            48000,
            1,
            &six,
            &[i32::MAX, i32::MIN, 0, 0, i32::MAX, 0],
        );
        assert_eq!(f.out, [[-32768, -32768]]);
    }

    #[test]
    fn samples_are_clamped_and_silence_is_not_loud() {
        let f = run(
            &mut mixer(),
            48000,
            2,
            &[0, 1],
            &[32768, i32::MIN, -32769, 5],
        );
        assert_eq!(f.out, [[32767, -32768], [-32768, 5]]);
        assert!(!run(&mut mixer(), 48000, 2, &[0], &[0; 2]).loud);
        assert!(run(&mut mixer(), 48000, 2, &[0, 1], &[0, 0, 0, -1]).loud);
    }

    #[test]
    fn an_index_below_0_is_silent() {
        let f = run(&mut mixer(), 48000, 2, &[-1, 0], &[3, 4]);
        assert_eq!(f.out, [[0, 3], [0, 4]]);
    }

    #[test]
    fn frames_that_are_not_mixed() {
        let mix = vec![1; 1024];
        let made = |rate, n, inputs: &[i16]| run(&mut mixer(), rate, n, inputs, &mix).made;
        assert_eq!(made(48000, 1024, &[0]), 1024);
        assert_eq!(made(48000, 1025, &[0]), PN_AUDREN_NOT_MIXED);
        assert_eq!(made(48000, 240, &[]), PN_AUDREN_NOT_MIXED);
        assert_eq!(made(32000, 681, &[0]), 1022);
        assert_eq!(made(32000, 682, &[0]), PN_AUDREN_NOT_MIXED);
        assert_eq!(made(44100, 240, &[0]), PN_AUDREN_BAD_RATE);
        assert_eq!(made(44100, 682, &[0]), PN_AUDREN_NOT_MIXED);
        assert_eq!(made(48000, 0, &[0]), 0);
        assert_eq!(made(32000, 0, &[0]), 0);
    }

    #[test]
    fn the_upsampler_goes_on_across_frames() {
        // a constant comes out as itself once the 15 samples before it have passed, whatever the frames' sizes
        let (mut m, mix) = (mixer(), vec![20000; 160]);
        let mut all = Vec::new();
        for n in [160, 1, 1, 7, 0, 160] {
            all.extend(run(&mut m, 32000, n, &[0], &mix).out);
        }
        assert_eq!(all.len(), 494);
        assert!(all[24..].iter().all(|s| *s == [20000; 2]));
        // the same input in one piece
        let mut whole = mixer();
        assert_eq!(
            run(&mut whole, 32000, 329, &[0], &vec![20000; 329]).out,
            all
        );
        assert_eq!(m.pos, whole.pos);
        assert_eq!(m.samples[..KEPT], whole.samples[..KEPT]);
    }

    #[test]
    fn a_sum_beyond_32_bits_keeps_its_low_ones() {
        assert_eq!(round(0.5), 0);
        assert_eq!(round(1.5), 2);
        assert_eq!(round(-2.5), -2);
        assert_eq!(round(2_147_483_648.0), i32::MIN);
        assert_eq!(round(4_294_967_296.0 + 512.0), 512);
    }
}
