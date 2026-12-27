// SPDX-License-Identifier: GPL-3.0-only
//! One renderer's sound played at a tempo. The pitch part p = tempo within 0.99-1 goes to a 16-tap windowed-sinc resampler, the
//! rest w = tempo / p to a WSOLA time-stretch (30 ms sequences, 8 ms cross-fades, the best of 10 ms of offsets by normalized
//! cross-correlation). At w = 1 the stretch takes the continuing offset, so its output is its input 40 ms later, sample for
//! sample; at p = 1 the resampler passes frames untouched until it first resamples.

use std::ops::RangeInclusive;

/// Stereo.
type Frame = [i16; 2];

const TAPS: usize = 16;
const HALF: usize = TAPS / 2;
const PHASES: usize = 512;
/// The tempo the resampler takes, as pitch: the inaudible part.
pub(super) const PITCH_MIN: f64 = 0.99;

/// The stretch's sequence, cross-fade and search, in frames at 48 kHz.
const SEQUENCE: usize = 1440;
const FADE: usize = 384;
const SEARCH: usize = 480;
/// The frames the search reads.
const LOOK: usize = SEARCH + FADE;
/// What a sequence gives out.
const STEP: usize = SEQUENCE - FADE;
/// What the stretch takes in before it gives anything out.
pub(super) const LOOK_AHEAD: usize = SEARCH + SEQUENCE;
/// The stretch's input holds the look-ahead and a call's frames, its output a few sequences.
const ROOM: usize = 8192;

/// `a * b + c`, rounded as clang rounded the C: once where the CPU has a fused multiply-add from the start (arm64), else twice.
macro_rules! fused {
    ($a:expr, $b:expr, $c:expr) => {
        if cfg!(target_arch = "aarch64") {
            $a.mul_add($b, $c)
        } else {
            $a * $b + $c
        }
    };
}
pub(super) use fused;

/// The resampler's taps by phase, with one phase more to interpolate to.
pub(super) type Taps = [[f32; TAPS]; PHASES + 1];

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..30 {
        let r = x / f64::from(2 * k);
        term *= r * r;
        sum += term;
    }
    sum
}

pub(super) fn taps() -> Box<Taps> {
    use std::f64::consts::PI;
    const BETA: f64 = 7.0;
    let mut all = Box::new([[0.0; TAPS]; PHASES + 1]);
    for (phase, taps) in all.iter_mut().enumerate() {
        let part = phase as f64 / PHASES as f64;
        // tap j reads the frame at floor(pos) + j - (HALF - 1)
        let h: [f64; TAPS] = std::array::from_fn(|j| {
            let t = (j as f64 - (HALF - 1) as f64) - part;
            let u = t / HALF as f64;
            let sinc = if t.abs() < 1e-9 {
                1.0
            } else {
                (PI * t).sin() / (PI * t)
            };
            let window = if u.abs() >= 1.0 {
                0.0
            } else {
                bessel_i0(BETA * fused!(-u, u, 1.0).sqrt()) / bessel_i0(BETA)
            };
            sinc * window
        });
        let sum: f64 = h.iter().sum();
        *taps = h.map(|h| (h / sum) as f32); // unity gain at DC in every phase
    }
    all
}

/// The first of `offsets` at which `look` matches `end` best.
fn best_of(end: &[f32], look: &[f32], offsets: RangeInclusive<usize>) -> usize {
    let (mut best, mut at) = (-1e300, *offsets.start());
    for o in offsets {
        let (mut c, mut n) = (0.0, 0.0);
        for (m, v) in end.iter().zip(&look[o..o + end.len()]) {
            c += f64::from(m * v);
            n += f64::from(v * v);
        }
        let c = c / (n + 1e-9f64).sqrt();
        if c > best {
            (best, at) = (c, o);
        }
    }
    at
}

fn to_i16(v: f32) -> i16 {
    v.round_ties_even() as i16
}

fn to_f32(frame: Frame) -> [f32; 2] {
    frame.map(f32::from)
}

/// All zeros at the start, so that a static one takes no room in the library.
pub(super) struct Stretch {
    // The resampler: its input from the first frame an output still reads, and the next output's position there. Until it first
    // resamples, the last frames that passed.
    x: [[f32; 2]; ROOM],
    len: usize,
    pos: f64,
    resampling: bool,
    tail: [Frame; TAPS],
    tail_len: usize,
    // The stretch: its input, the end of the last sequence (once there is one) with its offset and the frames taken after it,
    // and its output.
    input: [[f32; 2]; ROOM],
    input_len: usize,
    end: [[f32; 2]; FADE],
    has_end: bool,
    offset: usize,
    taken: usize,
    /// The part of a frame still to take.
    owed: f64,
    output: [Frame; ROOM],
    output_len: usize,
    stretching: bool,
}

impl Stretch {
    pub(super) const fn new() -> Self {
        Self {
            x: [[0.0; 2]; ROOM],
            len: 0,
            pos: 0.0,
            resampling: false,
            tail: [[0; 2]; TAPS],
            tail_len: 0,
            input: [[0.0; 2]; ROOM],
            input_len: 0,
            end: [[0.0; 2]; FADE],
            has_end: false,
            offset: 0,
            taken: 0,
            owed: 0.0,
            output: [[0; 2]; ROOM],
            output_len: 0,
            stretching: false,
        }
    }

    /// Replaces the first `n` frames of `buf` by what to play at `tempo`, at most `cap` frames unless they pass untouched.
    /// Returns how many, and whether the stretch began: its look-ahead is taken then, not played.
    pub(super) fn play(
        &mut self,
        buf: &mut [Frame],
        n: usize,
        cap: usize,
        tempo: f64,
        taps: &Taps,
    ) -> (usize, bool) {
        let pitch = tempo.clamp(PITCH_MIN, 1.0);
        let mut rest = tempo / pitch;
        if (rest - 1.0).abs() < 1e-9 {
            rest = 1.0;
        }
        if !self.stretching && rest == 1.0 {
            return (self.resample(buf, n, cap, pitch, taps), false); // no look-ahead, no latency
        }
        let began = !self.stretching;
        self.stretching = true; // from its first use on it stays: at a tempo of 1 its output is its input
        self.push(&buf[..n]);
        self.stretch(rest);
        // as much as fits `cap` after the resampler, which lengthens by up to 1 / PITCH_MIN
        let fits = (cap.saturating_sub(TAPS) as f64 * PITCH_MIN) as usize;
        let n = self.output_len.min(fits);
        buf[..n].copy_from_slice(&self.output[..n]);
        self.output.copy_within(n..self.output_len, 0);
        self.output_len -= n;
        (self.resample(buf, n, cap, pitch, taps), began)
    }

    fn push(&mut self, frames: &[Frame]) {
        let room = &mut self.input[self.input_len..];
        self.input_len += frames.len().min(room.len()); // (always all: see ROOM)
        for (to, from) in room.iter_mut().zip(frames) {
            *to = to_f32(*from);
        }
    }

    /// The offset whose first frames match the end of the last sequence best (normalized cross-correlation of left + right).
    fn best(&self) -> usize {
        let end = self.end.map(|[l, r]| l + r);
        let look: [f32; LOOK] = std::array::from_fn(|i| self.input[i][0] + self.input[i][1]);
        // every other offset and frame first, then the neighbours, every frame
        let half_end: [f32; FADE / 2] = std::array::from_fn(|i| end[2 * i]);
        let half_look: [f32; LOOK / 2] = std::array::from_fn(|i| look[2 * i]);
        let near = 2 * best_of(&half_end, &half_look, 0..=SEARCH / 2 - 1);
        best_of(&end, &look, near.saturating_sub(1)..=near + 1)
    }

    fn stretch(&mut self, tempo: f64) {
        while self.input_len >= LOOK_AHEAD && self.output_len + STEP <= ROOM {
            let next = (self.offset + STEP).checked_sub(self.taken);
            let offset = match next {
                _ if !self.has_end => 0,
                Some(next) if tempo == 1.0 && next < SEARCH => next, // the output is the input
                _ => self.best(),
            };
            let sequence = &self.input[offset..offset + SEQUENCE];
            let out = &mut self.output[self.output_len..self.output_len + STEP];
            let mut faded = 0;
            if self.has_end {
                faded = FADE;
                for (i, (out, (old, new))) in out
                    .iter_mut()
                    .zip(self.end.iter().zip(sequence))
                    .enumerate()
                {
                    let a = i as f32 / FADE as f32;
                    *out = [0, 1].map(|c| to_i16(fused!(old[c], 1.0 - a, new[c] * a)));
                }
            }
            for (out, new) in out[faded..].iter_mut().zip(&sequence[faded..]) {
                *out = new.map(to_i16);
            }
            self.end.copy_from_slice(&sequence[STEP..]);
            self.output_len += STEP;
            self.has_end = true;
            self.offset = offset;
            self.owed = fused!(tempo, STEP as f64, self.owed);
            let whole = self.owed as usize;
            self.owed -= whole as f64;
            self.taken = whole.min(self.input_len);
            self.input.copy_within(self.taken..self.input_len, 0);
            self.input_len -= self.taken;
        }
    }

    /// The first `n` frames of `buf` read at `rate` input frames for each output frame, in place.
    fn resample(
        &mut self,
        buf: &mut [Frame],
        mut n: usize,
        cap: usize,
        rate: f64,
        taps: &Taps,
    ) -> usize {
        if !self.resampling {
            if rate == 1.0 || n > ROOM - TAPS * 2 {
                // untouched; the last frames are kept for a seamless start
                if n >= TAPS {
                    self.tail.copy_from_slice(&buf[n - TAPS..n]);
                    self.tail_len = TAPS;
                } else {
                    let keep = self.tail_len.min(TAPS - n);
                    self.tail
                        .copy_within(self.tail_len - keep..self.tail_len, 0);
                    self.tail[keep..keep + n].copy_from_slice(&buf[..n]);
                    self.tail_len = keep + n;
                }
                return n;
            }
            // the history is the frames already played (zeros before the first ones); the first new frame is next
            self.resampling = true;
            self.x[..TAPS].fill([0.0; 2]);
            for (x, t) in self.x[TAPS - self.tail_len..TAPS]
                .iter_mut()
                .zip(&self.tail)
            {
                *x = to_f32(*t);
            }
            self.len = TAPS;
            self.pos = TAPS as f64;
        }
        n = n.min(ROOM - self.len);
        for (x, b) in self.x[self.len..].iter_mut().zip(&buf[..n]) {
            *x = to_f32(*b);
        }
        self.len += n;
        let mut made = 0;
        while made < cap {
            let at = self.pos as usize;
            if at + HALF >= self.len {
                break; // the last tap reads x[at + HALF]
            }
            let phase = (self.pos - at as f64) * PHASES as f64;
            let p = phase as usize;
            let f = (phase - p as f64) as f32;
            let x = &self.x[at + 1 - HALF..at + 1 + HALF];
            let mut sum = [0.0f32; 2];
            for ((a, b), x) in taps[p].iter().zip(&taps[p + 1]).zip(x) {
                let c = fused!(f, b - a, *a);
                sum = [fused!(c, x[0], sum[0]), fused!(c, x[1], sum[1])];
            }
            buf[made] = sum.map(to_i16);
            made += 1;
            self.pos += rate;
        }
        // from the first frame a later output still reads
        let done = (self.pos as usize).saturating_sub(HALF - 1);
        self.x.copy_within(done..self.len, 0);
        self.len -= done;
        self.pos -= done as f64;
        made
    }
}
