// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How far the GPU got with a target that left its scale (`DM_RES_SCALE`) in the middle of a submission, for the report of a
//! submission that does not end.
//!
//! Mario Kart 8 Deluxe loses the device on a Mali-G57 (Arm's r40p0) in such submissions, at a size that is new to its
//! dynamic resolution (`peanuts-docs/development/core/validation/open-causes.md`, 12). The times of a
//! submission's parts do not tell the copy into the new image from the pass that draws into it next. Two words do: the GPU
//! writes one before the copy and one after it. With Arm's driver only; nothing is recorded where no target changes its scale.

use super::vk::Handle;
use super::{Tex, lock, tex};
use rt_texture::image::PnTexImg;
use std::ffi::c_int;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering::Relaxed};

const WORD: u64 = 4;
/// Changes that are remembered at once, the newest ones.
const KEPT: usize = 32;

struct Mark {
    /// The submission's own fence: its scratch memory, and so the words, can be used again or freed after it.
    fence: u64,
    words: [*const AtomicU32; 2],
    what: String,
}

// SAFETY: the words are atomics in host-visible memory, read only before their fence (`stalled`).
unsafe impl Send for Mark {}

static MARKS: Mutex<Vec<Mark>> = Mutex::new(Vec::new());

/// Where the second word of a change goes: its buffer and offset.
pub(super) struct After(u64, u64);

fn how_far([before, after]: [u32; 2]) -> &'static str {
    match (before, after) {
        (0, _) => "no sign of the GPU there",
        (_, 0) => "begun, its copy not finished",
        _ => "done: the GPU stands behind it",
    }
}

impl Tex {
    fn write_word(&self, cmd: Handle, buffer: u64, offset: u64) {
        // SAFETY: the command buffer being recorded, outside a pass; a word of this submission's scratch memory.
        unsafe { (self.vk.cmd_fill_buffer)(cmd, buffer, offset, WORD, 1) };
    }

    /// `im` is about to be copied into `to`, an image of another size; everything recorded before is behind a barrier.
    pub(super) fn scale_change_begins(
        &self,
        im: &PnTexImg,
        to: &PnTexImg,
        cmd: Handle,
    ) -> Option<After> {
        if !self.dev.arm_driver {
            return None;
        }
        let m = self.scratch(2 * WORD as usize, 16)?;
        let first = m.ptr.cast::<AtomicU32>();
        let words = [first, first.wrapping_add(1)];
        for word in words {
            // SAFETY: two words that are this submission's alone.
            unsafe { (*word).store(0, Relaxed) };
        }
        // SAFETY: a plain query.
        let done = unsafe { (self.host.lifetime.done)() };
        let mut marks = lock(&MARKS);
        marks.retain(|m| m.fence > done);
        if marks.len() == KEPT {
            marks.remove(0);
        }
        marks.push(Mark {
            // Not `last_fence`: the replay's worker reserves fences ahead of what is being recorded.
            // SAFETY: a plain query.
            fence: unsafe { (self.host.retire_fence)() },
            words: words.map(|w| w.cast_const()),
            what: format!(
                "texture serial {} {}x{} VkFormat {}, image {}x{} -> {}x{} (frame {})",
                im.serial,
                im.d.width,
                im.d.height,
                im.f.vk,
                im.w,
                im.h,
                to.w,
                to.h,
                self.frame()
            ),
        });
        self.write_word(cmd, m.buffer, m.offset);
        Some(After(m.buffer, m.offset + WORD))
    }

    /// The copy is recorded.
    pub(super) fn scale_change_ends(&self, After(buffer, offset): After, cmd: Handle) {
        // SAFETY: the command buffer being recorded.
        unsafe { (self.host.barrier)(cmd, c"scale_marks.rs".as_ptr(), line!() as c_int) };
        self.write_word(cmd, buffer, offset);
    }
}

/// A fence is not reached: a line for each change of scale in the submissions the GPU is not done with.
#[cold]
pub(crate) fn stalled() {
    static SAID: AtomicI32 = AtomicI32::new(0);
    let Some(t) = tex() else {
        return;
    };
    // SAFETY: a plain query.
    let done = unsafe { (t.host.lifetime.done)() };
    // All words before the first line: writing lines takes time, and the GPU may go on meanwhile.
    let seen: Vec<_> = lock(&MARKS)
        .iter()
        .filter(|m| m.fence > done)
        // SAFETY: the GPU has not reached the fence, so the memory is still the submission's.
        .map(|m| {
            (
                m.fence,
                m.what.clone(),
                m.words.map(|w| unsafe { (*w).load(Relaxed) }),
            )
        })
        .collect();
    for (fence, what, words) in seen {
        t.red(&SAID, KEPT as i32, || {
            format!(
                "GPU stall: change of scale of {what} in submission {fence}: {}",
                how_far(words)
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_say_how_far_the_gpu_got() {
        assert_eq!(how_far([0, 0]), "no sign of the GPU there");
        assert_eq!(how_far([1, 0]), "begun, its copy not finished");
        assert_eq!(how_far([1, 1]), "done: the GPU stands behind it");
    }
}
