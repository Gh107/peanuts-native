// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A recording's begin and end, and lists copied or called.

use super::{PnNvnImpl, bytes, count, given, host, implementations, record};
use crate::cmd_memory::{Source, ended, next_record};
use rt_config::log::log;
use rt_ir::objects::PnNvnCommandBuffer;
use rt_ir::*;
use std::ffi::c_int;
use std::mem::offset_of;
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

/// Where a record names textures it may carry itself ([`super::targets`] `record_with`): the first field's offset in the payload
/// and how many follow each other.
const fn textures_of(op: u32) -> [(usize, usize); 2] {
    const DEPTH: (usize, usize) = (offset_of!(PSetRt, depth), 1);
    const TO: (usize, usize) = (offset_of!(PCopyT2t, dst), 1);
    match op {
        OP_SET_RT => [(offset_of!(PSetRt, color), 8), DEPTH],
        OP_COPY_B2T | OP_COPY_T2B => [(offset_of!(PCopyB2t, tex), 1), (0, 0)],
        OP_COPY_T2T => [(offset_of!(PCopyT2t, src), 1), TO],
        OP_CLEAR_TEX => [(offset_of!(PClearTex, tex), 1), (0, 0)],
        OP_DLSS => [(offset_of!(PDlss, tex), DLSS_TEXTURES as usize), (0, 0)],
        _ => [(0, 0); 2],
    }
}

/// A record was copied: the textures it carries are named where they are now. The replay comes a frame later, when the game may
/// have recorded other commands over the source. One the record does not carry (a game's object that was invalid while
/// recording) stays named as it is.
///
/// # Safety
/// `payload` has `size` bytes, aligned to 8, which were at `source`.
#[inline(always)]
unsafe fn carry(op: u32, payload: *mut u8, size: usize, source: *const u8) {
    for (first, n) in textures_of(op) {
        for at in (0..n).map(|i| first + 8 * i) {
            if at + 8 > size {
                return;
            }
            // SAFETY: inside the payload.
            let name = unsafe { &mut *payload.add(at).cast::<u64>() };
            let inside = name.wrapping_sub(source.addr() as u64);
            if inside < size as u64 {
                *name = payload.addr() as u64 + inside;
            }
        }
    }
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
            unsafe {
                to.copy_from_nonoverlapping(from.at, size);
                carry(*to.cast(), to.add(8), size - 8, from.at.add(8));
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
    use super::super::{HOST, PnNvnRecHost, PnNvnRecSwitch, pn_nvn_rec_targets};
    use super::*;
    use crate::record::targets::{copied, record_with};
    use rt_ir::objects::PnNvnTexture;
    use std::ffi::{c_char, c_void};
    use std::ptr::null;

    unsafe extern "C" fn room(_: *mut PnNvnCommandBuffer, _: u32) {
        panic!("the tests give enough");
    }
    extern "C" fn named(_: c_int, _: u64, _: u64) {}
    extern "C" fn place(_: *const c_void, _: u64, _: *const c_char) {}
    unsafe extern "C" fn call_site(_: u64, to: *mut c_char, _: usize) {
        // SAFETY: room for a text.
        unsafe { to.write(0) };
    }
    unsafe extern "C" fn unmapped(_: usize, _: usize) -> u64 {
        0
    }
    extern "C" fn switch(_: PnNvnRecSwitch) -> c_int {
        0
    }

    fn buffer(memory: &mut [u64]) -> PnNvnCommandBuffer {
        let _ = HOST.set(PnNvnRecHost {
            room,
            named,
            place,
            call_site,
            unmapped,
            switch,
        });
        // SAFETY: numbers and pointers.
        let mut c: PnNvnCommandBuffer = unsafe { std::mem::zeroed() };
        let all = memory.as_mut_ptr_range();
        (c.cur, c.end) = (all.start.cast(), all.end.cast());
        // SAFETY: the test's.
        unsafe { begin_recording(&mut c) };
        c
    }

    fn texture(serial: u64) -> PnNvnTexture {
        // SAFETY: numbers and pointers.
        let mut t: PnNvnTexture = unsafe { std::mem::zeroed() };
        (t.magic, t.serial) = (PnNvnTexture::MAGIC, serial);
        t
    }

    /// Copies the list, lets the game record over the source, and returns the copy's payloads.
    fn copy(mut c: PnNvnCommandBuffer, source: &mut [u64]) -> Vec<(u32, Vec<u64>, u64)> {
        let mut memory = vec![0u64; 1024];
        let mut to = buffer(&mut memory);
        // SAFETY: the test's buffers; every record is followed up to the END.
        unsafe {
            let list = end_recording(&mut c);
            copy_commands(&mut to, 1, &list);
            end_recording(&mut to);
        }
        source.fill(0xcdcd_cdcd_cdcd_cdcd);
        let (mut at, mut records) = (0, Vec::new());
        loop {
            let (op, size) = (memory[at] as u32, (memory[at] >> 32) as usize / 8);
            if op == OP_END {
                return records;
            }
            let payload = &memory[at + 1..at + size];
            records.push((op, payload.to_vec(), payload.as_ptr().addr() as u64));
            at += size;
        }
    }

    /// The serial of the texture a copied record names at `offset`, read from the copy itself.
    fn serial(record: &(u32, Vec<u64>, u64), offset: usize) -> u64 {
        let (_, payload, at) = record;
        let texture = record.1[offset / 8].wrapping_sub(*at) as usize;
        assert!(texture < 8 * payload.len(), "names a texture elsewhere");
        payload[(texture + offset_of!(PnNvnTexture, serial)) / 8]
    }

    #[test]
    fn a_copied_record_keeps_its_textures_when_the_source_is_reused() {
        let mut source = vec![0u64; 1024];
        let mut c = buffer(&mut source);
        let t = [1, 2, 3, 4].map(texture);
        let mut gone = texture(9);
        gone.magic = 5;
        let buffer = &raw const source[1];
        // SAFETY: the test's textures and records.
        unsafe {
            let colors = [&raw const t[0], null(), &raw const t[1]];
            pn_nvn_rec_targets(&mut c, 3, colors.as_ptr(), null(), &t[2], null(), 0);
            pn_nvn_rec_targets(&mut c, 0, null(), null(), &gone, null(), 0);
            for op in [OP_COPY_B2T, OP_COPY_T2B] {
                let (r, copies) = record_with::<PCopyB2t>(&mut c, op, 1);
                r.src = buffer.addr() as u64;
                r.tex = copied(copies, 0, &t[3], 0);
            }
            let (r, copies) = record_with::<PCopyT2t>(&mut c, OP_COPY_T2T, 2);
            r.src = copied(copies, 0, &t[1], 0);
            r.dst = copied(copies, 1, &t[2], 0);
            let (r, copies) = record_with::<PClearTex>(&mut c, OP_CLEAR_TEX, 1);
            r.tex = copied(copies, 0, &t[0], 0);
            let (r, copies) = record_with::<PDlss>(&mut c, OP_DLSS, DLSS_TEXTURES as usize);
            for k in 0..DLSS_TEXTURES as usize {
                let given = if k == 1 { null() } else { &raw const t[k % 4] };
                r.tex[k] = copied(copies, k, given, 0);
            }
        }
        let copies = copy(c, &mut source);
        assert_eq!(copies.len(), 7);
        let color = offset_of!(PSetRt, color);
        assert_eq!(serial(&copies[0], color), 1);
        assert_eq!(copies[0].1[color / 8 + 1], 0, "no colour there");
        assert_eq!(serial(&copies[0], color + 16), 2);
        assert_eq!(serial(&copies[0], offset_of!(PSetRt, depth)), 3);
        let depth = copies[1].1[offset_of!(PSetRt, depth) / 8];
        let object = (&raw const gone).addr() as u64;
        assert_eq!(depth, object, "read at submit");
        for copy in &copies[2..4] {
            assert_eq!(serial(copy, offset_of!(PCopyB2t, tex)), 4);
            let from = copy.1[offset_of!(PCopyB2t, src) / 8];
            assert_eq!(from, buffer.addr() as u64, "a buffer's address stays");
        }
        assert_eq!(serial(&copies[4], offset_of!(PCopyT2t, src)), 2);
        assert_eq!(serial(&copies[4], offset_of!(PCopyT2t, dst)), 3);
        assert_eq!(serial(&copies[5], offset_of!(PClearTex, tex)), 1);
        for k in [0, 2, 3, 4, 5] {
            assert_eq!(serial(&copies[6], 8 * k), [1, 2, 3, 4][k % 4]);
        }
        assert_eq!(copies[6].1[1], 0);
    }

    /// `carry` names the same fields as the capture's walk: an op that gets textures of its own shows here.
    #[test]
    fn every_texture_the_capture_knows_is_carried() {
        use crate::capture::{PnNvnCapKind, PnNvnCapOps, pn_nvn_cap_record};
        unsafe extern "C" fn addr(_: *mut c_void, _: *mut u64, _: u64, _: c_int) -> c_int {
            1
        }
        unsafe extern "C" fn obj(
            fields: *mut c_void,
            kind: c_int,
            field: *mut u64,
            payload: *mut u8,
            _: u32,
        ) -> c_int {
            if kind == PnNvnCapKind::Texture as c_int {
                // SAFETY: the test's list.
                unsafe { &mut *fields.cast::<Vec<usize>>() }.push(field.addr() - payload.addr());
            }
            1
        }
        let ops = PnNvnCapOps { addr, obj };
        for op in 0..OP_COUNT {
            let mut payload = [0u64; 512];
            if op == OP_SET_RT {
                payload[0] = 8;
            }
            let mut walked = Vec::<usize>::new();
            // SAFETY: the payload is larger than any record's fields.
            unsafe {
                let fields = (&raw mut walked).cast();
                pn_nvn_cap_record(op, payload.as_mut_ptr().cast(), 4096, &ops, fields);
            }
            let ours = textures_of(op);
            let ours = ours
                .iter()
                .flat_map(|&(first, n)| (0..n).map(move |i| first + 8 * i));
            assert_eq!(ours.collect::<Vec<_>>(), walked, "op {op}");
        }
    }
}
