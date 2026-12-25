// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A recording's begin and end, and lists copied or called.

use super::{PnNvnImpl, bytes, count, given, host, implementations, record};
use crate::capture::moved;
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

/// The lists' records, copied ([`crate::cmd_memory`] `next_record` has the why). The textures a record carries are the copy's
/// own then, not the source's, which the game records over.
unsafe extern "C" fn copy_commands(c: &mut PnNvnCommandBuffer, n: c_int, lists: *const u64) {
    // SAFETY: the game gives `n`.
    for &list in unsafe { given(lists, n) } {
        let mut from = Source::new(ptr::with_exposed_provenance(list as usize));
        // SAFETY: the guest's mappings are right about it.
        while let size @ 1.. = unsafe { next_record(&mut from, host().unmapped) } as usize {
            let to = bytes(c, size, super::JUMP);
            // SAFETY: a record of that size, which is another list's. It is counted by its bytes alone.
            unsafe {
                to.copy_from_nonoverlapping(from.at, size);
                moved(
                    from.at.cast::<u32>().read_unaligned(),
                    to.add(8),
                    from.at.add(8),
                    size,
                );
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use rt_ir::objects::PnNvnTexture;
    use std::mem::offset_of;

    /// A record of `T` with a texture of each serial behind it, as the commands write them; its fields are set by `fill`, which
    /// gets the textures' addresses.
    fn with_textures<T: Payload>(
        list: &mut Vec<u64>,
        op: u32,
        serials: &[u64],
        fill: impl Fn(&mut T, &[u64]),
    ) {
        let at = list.len();
        let own = size_of::<T>().next_multiple_of(8);
        let size = 8 + own + serials.len() * size_of::<PnNvnTexture>();
        assert!(at + size / 8 <= list.capacity());
        list.push((size as u64) << 32 | u64::from(op));
        list.resize(at + size / 8, 0);
        let record = list[at + 1..].as_mut_ptr();
        // SAFETY: room for the payload and the textures; any bytes are both.
        unsafe {
            let textures = record.byte_add(own).cast::<PnNvnTexture>();
            for (i, &serial) in serials.iter().enumerate() {
                (*textures.add(i)).magic = PnNvnTexture::MAGIC;
                (*textures.add(i)).serial = serial;
            }
            let places: Vec<u64> = (0..serials.len())
                .map(|i| textures.add(i).expose_provenance() as u64)
                .collect();
            fill(&mut *record.cast::<T>(), &places);
        }
    }

    #[test]
    fn a_copied_record_has_its_own_textures() {
        const OTHERS: u64 = 0x7000_1234_5678;
        let mut source: Vec<u64> = Vec::with_capacity(1024);
        let buffer = source.as_ptr().addr() as u64 + 16;
        with_textures::<PSetRt>(&mut source, OP_SET_RT, &[101, 102, 0], |r, at| {
            r.n = 2;
            (r.color[0], r.color[1], r.depth) = (at[0], at[1], OTHERS);
        });
        with_textures::<PCopyB2t>(&mut source, OP_COPY_B2T, &[103], |r, at| {
            (r.src, r.tex) = (buffer, at[0]);
        });
        with_textures::<PCopyT2t>(&mut source, OP_COPY_T2T, &[104, 105], |r, at| {
            (r.src, r.dst) = (at[0], at[1]);
        });
        with_textures::<PClearTex>(&mut source, OP_CLEAR_TEX, &[106], |r, at| r.tex = at[0]);
        with_textures::<PDlss>(&mut source, OP_DLSS, &[0, 107], |r, at| r.tex[1] = at[1]);
        source.push(8 << 32 | u64::from(PATCH));

        let mut copy = source.clone();
        let mut at = 0;
        let mut starts = Vec::new();
        while at < copy.len() {
            let (op, size) = (copy[at] as u32, (copy[at] >> 32) as usize);
            starts.push(at + 1);
            let (to, from) = (copy[at + 1..].as_mut_ptr(), source[at + 1..].as_ptr());
            // SAFETY: a record and its copy.
            unsafe { moved(op, to.cast(), from.cast(), size) };
            at += size / 8;
        }
        source.fill(0xcdcd_cdcd_cdcd_cdcd); // the game's next commands

        let field = |record: usize, at: usize| copy[starts[record] + at / 8];
        let inside = copy.as_ptr_range();
        let serial = |at: u64| {
            let texture = std::ptr::with_exposed_provenance::<PnNvnTexture>(at as usize);
            assert!(inside.contains(&texture.cast()));
            // SAFETY: inside the copy.
            unsafe { ((*texture).magic, (*texture).serial) }
        };
        copy.as_ptr().expose_provenance();
        let color = offset_of!(PSetRt, color);
        for (record, at, wanted) in [
            (0, color, 101),
            (0, color + 8, 102),
            (1, offset_of!(PCopyB2t, tex), 103),
            (2, offset_of!(PCopyT2t, src), 104),
            (2, offset_of!(PCopyT2t, dst), 105),
            (3, offset_of!(PClearTex, tex), 106),
            (4, offset_of!(PDlss, tex) + 8, 107),
        ] {
            assert_eq!(serial(field(record, at)), (PnNvnTexture::MAGIC, wanted));
        }
        // An object of the game's stays it, an address stays one also where it falls into the source, and none stays none.
        assert_eq!(field(0, offset_of!(PSetRt, depth)), OTHERS);
        assert_eq!(field(1, offset_of!(PCopyB2t, src)), buffer);
        assert_eq!(field(4, offset_of!(PDlss, tex)), 0);
    }

    /// A record that is only a header, which the walk refuses: nothing is changed.
    const PATCH: u32 = OP_PATCH_SIZE;
}
