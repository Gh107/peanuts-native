// SPDX-License-Identifier: GPL-3.0-only
// Based on igawa6's C implementation in engine/host/android/av_android.h.
//! A linear resampler for a device that will not open at 48 kHz, in the pull form a callback needs: [`Resampler::need`] says how many
//! source frames the output takes, the caller pulls exactly that many, and [`Resampler::run`] makes the output.
//!
//! It interpolates between two frames S(i) and S(i + 1) and keeps the last two it was given, so the source runs two frames behind and
//! nothing pulled is lost between calls.

const MOST_CHANNELS: usize = 8;

#[derive(Clone, Copy, Default)]
pub(super) struct Resampler {
    /// Source frames an output frame, in 16.16 fixed point, and the position's fraction.
    step: u32,
    fraction: u32,
    channels: usize,
    /// S(0) and S(1).
    kept: [[i16; MOST_CHANNELS]; 2],
}

impl Resampler {
    pub(super) fn new(from: i32, to: i32, channels: i32) -> Self {
        Self {
            step: (((from as u64) << 16) / to.max(1) as u64) as u32,
            channels: channels.clamp(1, MOST_CHANNELS as i32) as usize,
            ..Self::default()
        }
    }

    pub(super) fn need(&self, frames: u32) -> u32 {
        (self.position(frames) >> 16) as u32
    }

    fn position(&self, frame: u32) -> u64 {
        u64::from(self.fraction) + u64::from(frame) * u64::from(self.step)
    }

    /// Sample `c` of S(k), none beyond the frames of `source`.
    fn sample(&self, source: &[i16], k: usize, c: usize) -> Option<i16> {
        match self.kept.get(k) {
            Some(frame) => Some(frame[c]),
            None => source.get((k - 2) * self.channels + c).copied(),
        }
    }

    /// Fills `output` from the frames of `source`, which are what [`Self::need`] asked for, or fewer.
    pub(super) fn run(&mut self, source: &[i16], output: &mut [i16]) {
        let channels = self.channels;
        let frames = output.len() / channels;
        for (j, out) in output.chunks_exact_mut(channels).enumerate() {
            let position = self.position(j as u32);
            let (i, f) = ((position >> 16) as usize, (position & 0xffff) as i32);
            for (c, out) in out.iter_mut().enumerate() {
                let a = i32::from(self.sample(source, i, c).unwrap_or(0));
                let b = self.sample(source, i + 1, c).map_or(a, i32::from);
                // a full swing times the fraction does not fit 32 bits: it wraps, as in C
                *out = (a + ((b - a).wrapping_mul(f) >> 16)) as i16;
            }
        }
        let end = self.position(frames as u32);
        self.fraction = (end & 0xffff) as u32;
        let on = ((end >> 16) as usize).min(source.len() / channels);
        let mut kept = self.kept;
        for (k, kept) in kept.iter_mut().enumerate() {
            for (c, kept) in kept[..channels].iter_mut().enumerate() {
                *kept = self.sample(source, on + k, c).unwrap_or(0);
            }
        }
        self.kept = kept;
    }
}
