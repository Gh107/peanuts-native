// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Underrun concealment for the host's audio outputs. Where the sound card asks for more than is
// queued, host_os/audio_out.rs zero-fills the gap: a step from the last sample to silence and back, heard as
// a crackle (a game whose CPU was throttled below 30 fps underran in bursts, 184 times in 49
// minutes). Concealed, the last frame fades to silence over PN_AUDIO_CONCEAL_FRAMES and the first
// frames after the gap fade back in. The ramps count the stream's own frames (48 kHz: 3 ms).

/// Frames of each fade (3 ms at 48 kHz).
pub const PN_AUDIO_CONCEAL_FRAMES: u32 = 144;
/// More channels than this: the gap stays silent, as without concealment.
pub const PN_AUDIO_CONCEAL_MAX_CHANNELS: usize = 8;

/// The state of one output: the last frame played and the frames still to fade in. Owned by the
/// thread that fills the output.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnAudioConceal {
    pub last: [i16; PN_AUDIO_CONCEAL_MAX_CHANNELS],
    pub ramp_in: u32,
    /// Frames of the current gap already faded out: a gap that goes on into the next call goes on
    /// fading from there (a callback of 96 to 192 frames is shorter than the fade).
    pub out_pos: u32,
}

impl PnAudioConceal {
    /// `buf` holds `data` frames of real samples followed by `gap` frames that were not there, PCM16
    /// interleaved with `ch` channels: the data fades in after an earlier gap, the gap fades out from
    /// the last frame. `buf` must hold `(data + gap) * ch` samples, and the caller has zeroed the gap: only the fade is
    /// written there.
    pub fn fill(&mut self, buf: &mut [i16], data: usize, gap: usize, ch: usize) {
        let total = (data + gap) * ch;
        assert!(
            buf.len() >= total,
            "concealment: buffer of {} samples for {} frames of {} channels",
            buf.len(),
            data + gap,
            ch
        );
        if ch == 0 || ch > PN_AUDIO_CONCEAL_MAX_CHANNELS {
            return;
        }
        let n = PN_AUDIO_CONCEAL_FRAMES as i32;
        for f in 0..data {
            if self.ramp_in == 0 {
                break;
            }
            let k = n - self.ramp_in as i32; // 0 .. n-1
            for s in &mut buf[f * ch..(f + 1) * ch] {
                *s = (*s as i32 * k / n) as i16;
            }
            self.ramp_in -= 1;
        }
        if data > 0 {
            self.last[..ch].copy_from_slice(&buf[(data - 1) * ch..data * ch]);
            self.out_pos = 0;
        }
        if gap == 0 {
            return;
        }
        // Only the remaining fade needs per-channel arithmetic, even across callbacks.
        let remaining = PN_AUDIO_CONCEAL_FRAMES.saturating_sub(self.out_pos) as usize;
        let fade = gap.min(remaining);
        let ramp = &mut buf[data * ch..(data + fade) * ch];
        for (f, frame) in ramp.chunks_exact_mut(ch).enumerate() {
            let k = (remaining - 1 - f) as i32;
            for (sample, &last) in frame.iter_mut().zip(&self.last) {
                *sample = (last as i32 * k / n) as i16;
            }
        }
        self.out_pos = self
            .out_pos
            .saturating_add(gap.min(u32::MAX as usize) as u32);
        self.ramp_in = PN_AUDIO_CONCEAL_FRAMES;
    }
}

/// C entry: `buf` holds `(data + gap) * ch` samples, those of the gap zeroed.
/// # Safety
/// `c` is null or points to a valid state. For supported channels and a byte count
/// that fits in `isize`, `buf` is null or valid for reads and writes of
/// `(data + gap) * ch` samples and does not overlap `*c`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_audio_conceal_fill(
    c: *mut PnAudioConceal,
    buf: *mut i16,
    data: u64,
    gap: u64,
    ch: u32,
) {
    let Some(c) = (unsafe { c.as_mut() }) else {
        return;
    };
    if buf.is_null() || ch == 0 || ch as usize > PN_AUDIO_CONCEAL_MAX_CHANNELS {
        return;
    }
    // a trust boundary: sizes that overflow (or do not fit this platform) fill nothing
    let (Ok(data), Ok(gap)) = (usize::try_from(data), usize::try_from(gap)) else {
        return;
    };
    let Some(n) = data
        .checked_add(gap)
        .and_then(|f| f.checked_mul(ch as usize))
    else {
        return;
    };
    // The sample count can fit usize even when the PCM byte range cannot
    // be represented by a Rust slice.
    if n > isize::MAX as usize / size_of::<i16>() {
        return;
    }
    let buf = unsafe { std::slice::from_raw_parts_mut(buf, n) };
    let (data, ch) = (data, ch as usize);
    c.fill(buf, data, gap, ch);
}
