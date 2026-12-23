// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A recording's begin and end, and lists copied or called.

use super::{PnNvnImpl, bytes, count, given, host, implementations, record};
use crate::cmd_memory::{Source, ended, next_record};
use rt_config::log::log;
use rt_ir::objects::PnNvnCommandBuffer;
use rt_ir::*;
use std::ffi::c_int;
use std::ptr;

/// A recording starts with its first command, as in NVN: there is no BEGIN record, so an empty recording takes only its END. Games
/// size command memory by `GetCommandMemoryUsed`: Breath of the Wild sums one scratch recording per mesh, shape and render pass
/// into each model's prerecorded commands, and with an 8-byte BEGIN on each of several hundred a model came out a 4 KB page
/// over its resource size table entry.
unsafe extern "C" fn begin_recording(c: &mut PnNvnCommandBuffer) {
    if c.recording != 0 {
        log(format_args!("[RED] BeginRecording re-entered"));
    }
    c.recording = 2; // no command yet
}

unsafe extern "C" fn end_recording(c: &mut PnNvnCommandBuffer) -> u64 {
    // Nothing follows: the END may take the segment's last bytes.
    let at = bytes(c, 8, 0);
    // SAFETY: 8 bytes, aligned.
    unsafe { at.cast::<u64>().write(8 << 32 | u64::from(OP_END)) };
    count(OP_END, 8);
    c.recording = 0;
    ended(c);
    c.begin.addr() as u64
}

unsafe extern "C" fn is_recording(c: &PnNvnCommandBuffer) -> u8 {
    (c.recording != 0).into()
}

/// The lists' records, copied ([`crate::cmd_memory`] `next_record` has the why).
unsafe extern "C" fn copy_commands(c: &mut PnNvnCommandBuffer, n: c_int, lists: *const u64) {
    // SAFETY: the game gives `n`.
    for &list in unsafe { given(lists, n) } {
        let mut from = Source::new(ptr::with_exposed_provenance(list as usize));
        // SAFETY: the guest's mappings are right about it.
        while let size @ 1.. = unsafe { next_record(&mut from, host().unmapped) } as usize {
            let to = bytes(c, size, super::JUMP);
            // SAFETY: a record of that size, which is another list's. It is counted by its bytes alone.
            unsafe { to.copy_from_nonoverlapping(from.at, size) };
            count(OP_END, size);
            from.at = from.at.wrapping_add(size);
        }
    }
}

/// The source stays the game's until the GPU is done with it.
unsafe extern "C" fn call_commands(c: &mut PnNvnCommandBuffer, n: c_int, lists: *const u64) {
    // SAFETY: the game gives `n`.
    for &handle in unsafe { given(lists, n) } {
        record::<PCall>(c, OP_CALL).handle = handle;
    }
}

pub(super) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnCommandBufferBeginRecording" => begin_recording,
    c"nvnCommandBufferEndRecording" => end_recording,
    c"nvnCommandBufferIsRecording" => is_recording,
    c"nvnCommandBufferCopyCommands" => copy_commands,
    c"nvnCommandBufferCallCommands" => call_commands,
};
