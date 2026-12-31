// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use rt_texture::gpu_writes::{GW_BM_BITS, GW_WIDE_BYTES, GW_WIDE_MAX, GwKind, PnTexGw};
use std::collections::HashMap;

#[derive(Clone)]
struct ModelEntry {
    lo: u64,
    hi: u64,
    src: u64,
    seq: u64,
    fence: u64,
    kind: GwKind,
    value: u32,
    data: Vec<u8>,
    queued: bool,
}

fn read_from_mem(mem: &HashMap<u64, u8>, addr: u64, out: &mut [u8]) -> bool {
    for (i, b) in out.iter_mut().enumerate() {
        *b = *mem.get(&(addr + i as u64)).unwrap_or(&0xAA);
    }
    true
}

fn model_since(entries: &[ModelEntry], addr: u64, n: u64, seq: u64) -> bool {
    let Some(end) = addr.checked_add(n) else {
        return true;
    };
    if n == 0 {
        return false;
    }
    entries
        .iter()
        .rev()
        .take_while(|e| e.seq > seq)
        .any(|e| e.lo < end && addr < e.hi)
}

fn model_tbuf_pending(entries: &[ModelEntry], addr: u64, n: u64, done: u64) -> bool {
    let Some(end) = addr.checked_add(n) else {
        return true;
    };
    if n == 0 {
        return false;
    }
    entries.iter().any(|e| {
        e.kind == GwKind::Opaque
            && e.value != 0
            && (e.fence == 0 || e.fence > done)
            && e.lo < end
            && e.hi > addr
    })
}

fn model_src_overwritten(entries: &[ModelEntry], i: usize, s: u64, n: u64, done: u64) -> bool {
    let Some(end) = s.checked_add(n) else {
        return true;
    };
    entries[i + 1..].iter().any(|x| {
        let on_gpu = if x.fence != 0 {
            x.fence > done
        } else {
            x.queued
        };
        on_gpu && x.lo < end && x.hi > s
    })
}

fn model_overlay(
    entries: &[ModelEntry],
    addr: u64,
    n: u64,
    done: u64,
    mem: &HashMap<u64, u8>,
) -> (bool, Vec<u8>) {
    let mut out = vec![0u8; n as usize];
    read_from_mem(mem, addr, &mut out);
    let end = addr + n;
    let mut covered = vec![false; n as usize];
    for (idx, w) in entries.iter().enumerate().rev() {
        if (w.fence != 0 && w.fence <= done) || w.hi <= addr || w.lo >= end {
            continue;
        }
        let lo = w.lo.max(addr);
        let hi = w.hi.min(end);
        let all_cov = (lo..hi).all(|k| covered[(k - addr) as usize]);
        if all_cov {
            continue;
        }
        match w.kind {
            GwKind::Opaque => return (false, Vec::new()),
            GwKind::Copy => {
                let s = w.src + (lo - w.lo);
                let se = w.src + (hi - w.lo);
                if entries[..idx]
                    .iter()
                    .any(|x| (x.fence == 0 || x.fence > done) && x.lo < se && x.hi > s)
                {
                    return (false, Vec::new());
                }
                if model_src_overwritten(entries, idx, s, hi - lo, done) {
                    return (false, Vec::new());
                }
                for k in lo..hi {
                    if !covered[(k - addr) as usize] {
                        let sk = w.src + (k - w.lo);
                        out[(k - addr) as usize] = *mem.get(&sk).unwrap_or(&0xAA);
                    }
                }
            }
            GwKind::Fill => {
                let vb = w.value.to_ne_bytes();
                for k in lo..hi {
                    if !covered[(k - addr) as usize] {
                        out[(k - addr) as usize] = vb[((k - w.lo) & 3) as usize];
                    }
                }
            }
            GwKind::Update => {
                for k in lo..hi {
                    if !covered[(k - addr) as usize] {
                        out[(k - addr) as usize] = w.data[(k - w.lo) as usize];
                    }
                }
            }
        }
        for k in lo..hi {
            covered[(k - addr) as usize] = true;
        }
        if covered.iter().all(|&c| c) {
            break;
        }
    }
    (true, out)
}

#[test]
fn zero_len_and_u64_overflow_safety() {
    let gw = PnTexGw::new();
    assert!(!gw.has_any());
    assert!(!gw.tbuf_has());
    assert_eq!(gw.seq(), 0);
    assert_eq!(gw.other_count(), 0);

    unsafe {
        // Zero-length write: bumps other_count for non-Update, inserts no entry.
        gw.add_locked(GwKind::Copy, 0x1000, 0, 0x2000, 0, None);
        assert_eq!(gw.other_count(), 1);
        assert!(!gw.has_any());
        assert_eq!(gw.seq(), 0);

        gw.add_locked(GwKind::Update, 0x1000, 0, 0, 0, Some(&[]));
        assert_eq!(gw.other_count(), 1);
        assert!(!gw.has_any());

        // Wrapping u64 ranges must never panic or insert corrupt lo > hi entries.
        gw.add_locked(GwKind::Fill, u64::MAX - 8, 16, 0, 0x11223344, None);
        assert!(!gw.has_any());
        gw.add_opaque_fenced_locked(u64::MAX - 4, 8, 1, 32);
        assert!(!gw.has_any());

        // Real entry near top of space (no overflow: (u64::MAX - 8) + 8 == u64::MAX).
        gw.add_locked(GwKind::Opaque, u64::MAX - 8, 8, 0, 1, None);
        assert!(gw.has_any());
        assert!(gw.tbuf_has());

        // Queries with zero len return false / ok without panic.
        assert!(!gw.since_may_hit(0x1000, 0, 0));
        assert!(!gw.since_locked(0x1000, 0, 0));
        assert!(!gw.tbuf_pending_locked(0x1000, 0));
        assert!(!gw.overlaps_range_locked(0x1000, 0, true));
        assert_eq!(
            gw.overlay_locked(0x1000, 0, 0, None, |_, _, _| true),
            (true, 0)
        );
        assert_eq!(
            gw.content_locked(0x1000, 0, 0, |_, _, _| true, |_, _, _| true),
            (None, gw.seq())
        );

        // Queries overflowing u64 fail conservatively without panic.
        assert!(gw.may_hit(u64::MAX - 4, 16));
        assert!(gw.tbuf_may_hit(u64::MAX - 4, 16));
        assert!(gw.since_may_hit(u64::MAX - 4, 16, 0));
        assert!(gw.since_locked(u64::MAX - 4, 16, 0));
        assert!(gw.tbuf_pending_locked(u64::MAX - 4, 16));
        assert!(gw.overlaps_range_locked(u64::MAX - 4, 16, false));
        assert!(
            !gw.overlay_locked(u64::MAX - 4, 16, 0, None, |_, _, _| true)
                .0
        );
        assert_eq!(
            gw.content_locked(u64::MAX - 4, 16, 0, |_, _, _| true, |_, _, _| true),
            (None, 0)
        );
    }
}

#[test]
fn bloom_wide_overflow_and_drain_rebuild() {
    let gw = PnTexGw::new();
    unsafe {
        // Fill all 16 wide slots with non-overlapping >4 MiB spans.
        let wide = GW_WIDE_BYTES + 4096;
        for i in 0..GW_WIDE_MAX {
            let base = 0x1000_0000u64 + (i as u64) * 0x0200_0000;
            gw.add_locked(GwKind::Fill, base, wide, 0, i as u32, None);
            gw.commit_locked((i + 1) as u64);
        }
        // Unrelated address misses while not overflowed.
        assert!(!gw.may_hit(0x0001_0000, 64));
        // Wide entry hits.
        assert!(gw.may_hit(0x1000_0000 + 8192, 64));

        // 17th wide entry triggers overflow -> every query reports may_hit.
        let extra = 0x9000_0000u64;
        gw.add_locked(GwKind::Fill, extra, wide, 0, 99, None);
        gw.commit_locked(100);
        assert!(gw.may_hit(0x0001_0000, 64));

        // Draining completed entries clears overflow and restores precision.
        let drained = gw.drain_done_locked(50);
        assert_eq!(drained.len(), GW_WIDE_MAX);
        assert!(!gw.may_hit(0x0001_0000, 64));
        assert!(gw.may_hit(extra + 16, 64));

        // Bloom aliasing: 64-KiB chunks wrap modulo GW_BM_BITS.
        gw.drain_done_locked(100);
        assert!(!gw.has_any());
        gw.add_locked(GwKind::Fill, 0x2000_0000, 64, 0, 1, None);
        let alias = 0x2000_0000u64 + (GW_BM_BITS as u64) * (1u64 << 16);
        assert!(gw.may_hit(alias, 64));
        assert!(!gw.may_hit(0x2001_0000, 64));
    }
}

#[test]
fn opaque_coalesce_preserves_tb_count_and_gwtbf() {
    let gw = PnTexGw::new();
    unsafe {
        // Non-tbuf opaque write first.
        gw.add_locked(GwKind::Opaque, 0x5000, 128, 0, 0, None);
        assert!(!gw.tbuf_has());
        assert_eq!(gw.len_locked(), 1);
        let s1 = gw.seq();

        // Same range upgraded to tbuf write (value = 1): coalesced in place, tb_count becomes 1.
        gw.add_locked(GwKind::Opaque, 0x5000, 128, 0, 1, None);
        assert_eq!(gw.len_locked(), 1);
        assert!(gw.tbuf_has());
        assert!(gw.tbuf_may_hit(0x5000, 128));
        assert!(gw.tbuf_pending_locked(0x5000, 128));
        assert!(gw.seq() > s1);
        let s2 = gw.seq();

        // Another non-tbuf opaque write on same range must preserve value |= 1 and tb_count == 1.
        gw.add_locked(GwKind::Opaque, 0x5000, 128, 0, 0, None);
        assert_eq!(gw.len_locked(), 1);
        assert!(gw.tbuf_has());
        assert!(gw.tbuf_may_hit(0x5000, 128));
        assert!(gw.tbuf_pending_locked(0x5000, 128));
        assert!(gw.seq() > s2);

        // Drain decrements tb_count back to 0 cleanly.
        gw.commit_locked(7);
        let drained = gw.drain_done_locked(7);
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].value, 1);
        assert!(!gw.tbuf_has());
        assert!(!gw.tbuf_may_hit(0x5000, 128));
    }
}

#[test]
fn update_coalesce_stops_at_copy_and_overlap() {
    let gw = PnTexGw::new();
    let mem = HashMap::new();
    unsafe {
        // Basic coalesce: second update replaces first in place.
        gw.add_locked(GwKind::Update, 0x1000, 4, 0, 0, Some(&[1, 2, 3, 4]));
        gw.add_locked(GwKind::Update, 0x1000, 4, 0, 0, Some(&[5, 6, 7, 8]));
        assert_eq!(gw.len_locked(), 1);

        // Copy acts as a barrier: update after copy must NOT coalesce across it.
        gw.add_locked(GwKind::Copy, 0x9000, 64, 0x1000, 0, None);
        gw.add_locked(GwKind::Update, 0x1000, 4, 0, 0, Some(&[9, 9, 9, 9]));
        assert_eq!(gw.len_locked(), 3);

        // Overlapping Fill stops coalesce across it.
        gw.add_locked(GwKind::Fill, 0x2000, 16, 0, 0xAABBCCDD, None);
        gw.add_locked(GwKind::Update, 0x2000, 4, 0, 0, Some(&[1, 1, 1, 1]));
        gw.add_locked(GwKind::Fill, 0x2002, 4, 0, 0x11223344, None);
        gw.add_locked(GwKind::Update, 0x2000, 4, 0, 0, Some(&[2, 2, 2, 2]));
        assert_eq!(gw.len_locked(), 7);

        // Latest update bytes win in overlay.
        let mut out = [0u8; 4];
        let (ok, _) = gw.overlay_locked(0x1000, 4, 0, Some(&mut out), |a, _, b| {
            read_from_mem(&mem, a, b)
        });
        assert!(ok);
        assert_eq!(out, [9, 9, 9, 9]);
    }
}

#[test]
fn src_overwritten_queued_and_unfenced_done() {
    let gw = PnTexGw::new();
    let mut mem = HashMap::new();
    for i in 0..16u64 {
        mem.insert(0x1000 + i, (0x40 + i) as u8);
        mem.insert(0x2000 + i, (0x80 + i) as u8);
    }
    unsafe {
        // Copy 0x1000 -> 0x2000, then unqueued unfenced overwrite of 0x1000.
        // Because the overwrite is NOT queued yet, memory still holds original bytes.
        gw.add_locked(GwKind::Copy, 0x2000, 16, 0x1000, 0, None);
        gw.add_locked(GwKind::Fill, 0x1000, 16, 0, 0xFFFFFFFF, None);
        let mut out = [0u8; 16];
        let (ok, _) = gw.overlay_locked(0x2000, 16, 0, Some(&mut out), |a, _, b| {
            read_from_mem(&mem, a, b)
        });
        assert!(ok);
        assert_eq!(out[0], 0x40);

        // Mark part submitted: now the later overwrite is on the GPU -> copy source is ambiguous.
        gw.part_locked();
        let (ok2, _) = gw.overlay_locked(0x2000, 16, 0, Some(&mut out), |a, _, b| {
            read_from_mem(&mem, a, b)
        });
        assert!(!ok2);

        // In content_locked, ambiguous copy is skipped and caps seen below copy's seq.
        let copy_seq = 1u64;
        let (buf, seen) = gw.content_locked(
            0x2000,
            16,
            0,
            |a, _, b| read_from_mem(&mem, a, b),
            |a, _, b| read_from_mem(&mem, a, b),
        );
        assert!(buf.is_some());
        assert_eq!(seen, copy_seq - 1);

        // Once both are committed to fence 5 and done >= 5, they are landed.
        gw.commit_locked(5);
        let (ok3, _) = gw.overlay_locked(0x2000, 16, 5, Some(&mut out), |a, _, b| {
            read_from_mem(&mem, a, b)
        });
        assert!(ok3);
    }
}

#[test]
fn newest_first_overlay_hides_older_opaque_copy_and_fill_byte_lane() {
    let gw = PnTexGw::new();
    let mem = HashMap::new();
    unsafe {
        // Older opaque and copy over [0x3000, 0x3010).
        gw.add_locked(GwKind::Opaque, 0x3000, 16, 0, 1, None);
        gw.add_locked(GwKind::Copy, 0x3000, 16, 0x4000, 0, None);
        // Newer fill covering the whole range hides both opaque and copy completely.
        let val = 0x44332211u32;
        gw.add_locked(GwKind::Fill, 0x3000, 16, 0, val, None);

        // Query an unaligned sub-slice starting at offset +1.
        let mut out = [0u8; 7];
        let (ok, _) = gw.overlay_locked(0x3001, 7, 0, Some(&mut out), |a, _, b| {
            read_from_mem(&mem, a, b)
        });
        assert!(ok);
        let vb = val.to_ne_bytes();
        for (i, &b) in out.iter().enumerate() {
            assert_eq!(b, vb[(i + 1) & 3]);
        }

        // Partial coverage leaves opaque exposed -> overlay returns false.
        gw.add_locked(GwKind::Opaque, 0x5000, 16, 0, 0, None);
        gw.add_locked(GwKind::Update, 0x5008, 8, 0, 0, Some(&[7; 8]));
        let (ok2, _) = gw.overlay_locked(0x5000, 16, 0, None, |_, _, _| true);
        assert!(!ok2);
    }
}

#[test]
fn content_order_and_opaque_seq_cap() {
    let gw = PnTexGw::new();
    let mut mem = HashMap::new();
    for i in 0..16u64 {
        mem.insert(0x1000 + i, 0x10);
        mem.insert(0x2000 + i, 0x20 + i as u8);
    }
    unsafe {
        // Entry 1 (seq 1): Fill [0x1000, 0x1008)
        gw.add_locked(GwKind::Fill, 0x1000, 8, 0, 0x01020304, None);
        // Entry 2 (seq 2): Update [0x1004, 0x100A)
        gw.add_locked(
            GwKind::Update,
            0x1004,
            6,
            0,
            0,
            Some(&[0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5]),
        );
        // Entry 3 (seq 3): Opaque [0x100C, 0x1010) -> caps seen at 2.
        gw.add_locked(GwKind::Opaque, 0x100C, 4, 0, 0, None);
        // Entry 4 (seq 4): Copy [0x2000, 0x2002) -> [0x1000, 0x1002)
        gw.add_locked(GwKind::Copy, 0x1000, 2, 0x2000, 0, None);

        let (buf, seen) = gw.content_locked(
            0x1000,
            16,
            0,
            |a, _, b| read_from_mem(&mem, a, b),
            |a, _, b| read_from_mem(&mem, a, b),
        );
        let buf = buf.expect("expected reconstructed content");
        assert_eq!(seen, 2);
        let vb = 0x01020304u32.to_ne_bytes();
        assert_eq!(&buf[0..2], &[0x20, 0x21]);
        assert_eq!(&buf[2..4], &vb[2..4]);
        assert_eq!(&buf[4..10], &[0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5]);
        assert_eq!(&buf[10..16], &[0x10; 6]);
    }
}

#[test]
fn tbuf_pending_uses_prepared_done_snapshot() {
    let gw = PnTexGw::new();
    unsafe {
        gw.add_locked(GwKind::Opaque, 0x8000, 256, 0, 1, None);
        gw.commit_locked(10);
        // done_snap starts at 0 -> fence 10 is pending.
        assert!(gw.tbuf_pending_locked(0x8000, 64));

        // Preparing with done = 9 leaves fence 10 pending.
        assert!(gw.drain_done_locked(9).is_empty());
        assert_eq!(gw.done_snap_locked(), 9);
        assert!(gw.tbuf_pending_locked(0x8000, 64));

        // Preparing with done = 10 drains fence 10 and updates snapshot.
        let drained = gw.drain_done_locked(10);
        assert_eq!(drained.len(), 1);
        assert_eq!(gw.done_snap_locked(), 10);
        assert!(!gw.tbuf_pending_locked(0x8000, 64));
    }
}

#[test]
fn rows_extend_and_overlaps_range_check_copy_src() {
    let gw = PnTexGw::new();
    unsafe {
        // Fill covering [0x1040, 0x1080) on fence 5, update on [0x1200, 0x1210), opaque on [0x1300, 0x1310).
        gw.add_locked(GwKind::Fill, 0x1040, 0x40, 0, 0x11111111, None);
        gw.commit_locked(5);
        gw.add_locked(GwKind::Update, 0x1200, 0x10, 0, 0, Some(&[0x55; 0x10]));
        let upd_seq = gw.seq();
        gw.add_locked(GwKind::Opaque, 0x1300, 0x10, 0, 0, None);
        let opq_seq = gw.seq();
        gw.add_locked(GwKind::Copy, 0x9000, 0x100, 0x5000, 0, None);

        // Extend rows with done = 5: Fill is landed and skipped; Update widens [lo, hi); Opaque lowers cap only.
        let (lo, hi, cap) = gw.rows_extend_locked(0x1000, 0x1000, 5, u64::MAX, 0, u64::MAX);
        assert_eq!(lo, 0x200);
        assert_eq!(hi, 0x210);
        assert_eq!(cap, upd_seq.min(opq_seq) - 1);

        // Copy source check.
        assert!(!gw.overlaps_range_locked(0x5000, 0x100, false));
        assert!(gw.overlaps_range_locked(0x5000, 0x100, true));
        assert!(gw.overlaps_range_locked(0x9050, 0x10, false));
        assert!(!gw.overlaps_range_locked(0x6000, 0x100, true));
    }
}

#[test]
fn randomized_fuzz_against_linear_model() {
    let gw = PnTexGw::new();
    let mut model: Vec<ModelEntry> = Vec::new();
    let mut next_seq = 1u64;
    let mut rng = 0x1234_5678_9ABC_DEF0u64;
    let mut next_u64 = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };

    let mut mem = HashMap::new();
    for a in 0..0x20000u64 {
        mem.insert(a, (a.wrapping_mul(31) & 0xFF) as u8);
    }

    for step in 0..800u64 {
        let op = next_u64() % 10;
        unsafe {
            match op {
                0..=4 => {
                    let kind = match next_u64() % 4 {
                        0 => GwKind::Copy,
                        1 => GwKind::Fill,
                        2 => GwKind::Update,
                        _ => GwKind::Opaque,
                    };
                    let dst = (next_u64() % 0x10000) & !3;
                    let n = ((next_u64() % 512) + 1) & !3;
                    let n = n.max(4);
                    let src = (next_u64() % 0x10000) & !3;
                    let val = if kind == GwKind::Opaque {
                        (next_u64() & 1) as u32
                    } else {
                        next_u64() as u32
                    };
                    let data = if kind == GwKind::Update {
                        Some((0..n).map(|k| (next_u64() ^ k) as u8).collect::<Vec<_>>())
                    } else {
                        None
                    };
                    gw.add_locked(kind, dst, n, src, val, data.as_deref());

                    // Mirror add logic in brute-force model (without the address index and the bloom filter).
                    let end = dst + n;
                    let mut coalesced = false;
                    if kind == GwKind::Opaque {
                        let floor = model.len().saturating_sub(16);
                        for i in (floor..model.len()).rev() {
                            if model[i].fence != 0 {
                                break;
                            }
                            if model[i].kind == GwKind::Opaque
                                && model[i].lo == dst
                                && model[i].hi == end
                            {
                                let mut w = model.remove(i);
                                w.seq = next_seq;
                                next_seq += 1;
                                w.value |= val;
                                model.push(w);
                                coalesced = true;
                                break;
                            }
                        }
                    } else if kind == GwKind::Update {
                        let floor = model.len().saturating_sub(16);
                        for i in (floor..model.len()).rev() {
                            if model[i].fence != 0 || model[i].kind == GwKind::Copy {
                                break;
                            }
                            if model[i].kind == GwKind::Update
                                && model[i].lo == dst
                                && model[i].hi == end
                            {
                                model[i].data = data.clone().unwrap();
                                let mut w = model.remove(i);
                                w.seq = next_seq;
                                next_seq += 1;
                                model.push(w);
                                coalesced = true;
                                break;
                            }
                            if model[i].lo < end && dst < model[i].hi {
                                break;
                            }
                        }
                    }
                    if !coalesced {
                        model.push(ModelEntry {
                            lo: dst,
                            hi: end,
                            src,
                            seq: next_seq,
                            fence: 0,
                            kind,
                            value: val,
                            data: data.unwrap_or_default(),
                            queued: false,
                        });
                        next_seq += 1;
                    }
                }
                5 => {
                    gw.part_locked();
                    for e in model.iter_mut().rev() {
                        if e.fence != 0 || e.queued {
                            break;
                        }
                        e.queued = true;
                    }
                }
                6 => {
                    let fence = (step / 2) + 1;
                    gw.commit_locked(fence);
                    for e in model.iter_mut().rev() {
                        if e.fence != 0 {
                            break;
                        }
                        e.fence = fence;
                    }
                }
                _ => {
                    let done = step / 4;
                    let drained = gw.drain_done_locked(done);
                    let mut expected = 0usize;
                    model.retain(|e| {
                        if e.fence != 0 && e.fence <= done {
                            expected += 1;
                            false
                        } else {
                            true
                        }
                    });
                    assert_eq!(drained.len(), expected);
                    assert_eq!(gw.len_locked(), model.len());
                }
            }

            // Cross-check queries against brute-force model.
            let done = gw.done_snap_locked();
            // All of memory: the count answers it without a walk.
            assert_eq!(
                gw.tbuf_has(),
                model_tbuf_pending(&model, 0, u64::MAX, done),
                "tbuf_has mismatch at step {step}"
            );
            for _ in 0..3 {
                let qaddr = next_u64() % 0x10000;
                let qn = (next_u64() % 256) + 1;
                let qseq = next_u64() % (next_seq + 1);

                let exp_since = model_since(&model, qaddr, qn, qseq);
                let got_since =
                    gw.since_may_hit(qaddr, qn, qseq) && gw.since_locked(qaddr, qn, qseq);
                assert_eq!(got_since, exp_since, "since mismatch at step {step}");

                let exp_tb = model_tbuf_pending(&model, qaddr, qn, done);
                let got_tb = gw.tbuf_may_hit(qaddr, qn) && gw.tbuf_pending_locked(qaddr, qn);
                assert_eq!(got_tb, exp_tb, "tbuf_pending mismatch at step {step}");

                let (exp_ok, exp_buf) = model_overlay(&model, qaddr, qn, done, &mem);
                let mut got_buf = vec![0u8; qn as usize];
                read_from_mem(&mem, qaddr, &mut got_buf);
                let got_ok = if gw.may_hit(qaddr, qn) {
                    gw.overlay_locked(qaddr, qn, done, Some(&mut got_buf), |a, _, b| {
                        read_from_mem(&mem, a, b)
                    })
                    .0
                } else {
                    true
                };
                assert_eq!(got_ok, exp_ok, "overlay ok mismatch at step {step}");
                if exp_ok {
                    assert_eq!(got_buf, exp_buf, "overlay bytes mismatch at step {step}");
                }

                // Cross-check content_locked against brute-force linear model.
                let (exp_content, exp_seen) = model_content(&model, qaddr, qn, done, &mem);
                let (got_content, got_seen) = gw.content_locked(
                    qaddr,
                    qn,
                    done,
                    |a, _, b| read_from_mem(&mem, a, b),
                    |a, _, b| read_from_mem(&mem, a, b),
                );
                assert_eq!(got_seen, exp_seen, "content seen mismatch at step {step}");
                assert_eq!(
                    got_content, exp_content,
                    "content bytes mismatch at step {step}"
                );
            }
        }
    }
}

fn model_content(
    entries: &[ModelEntry],
    addr: u64,
    n: u64,
    done: u64,
    mem: &HashMap<u64, u8>,
) -> (Option<Vec<u8>>, u64) {
    let mut cap = entries.last().map_or(0, |e| e.seq);
    if n == 0 {
        return (None, cap);
    }
    let b = addr + n;
    let mut out: Option<Vec<u8>> = None;
    for (i, w) in entries.iter().enumerate() {
        if (w.fence != 0 && w.fence <= done) || w.hi <= addr || w.lo >= b {
            continue;
        }
        if w.kind == GwKind::Opaque {
            cap = cap.min(w.seq - 1);
            continue;
        }
        if out.is_none() {
            let mut buf = vec![0u8; n as usize];
            read_from_mem(mem, addr, &mut buf);
            out = Some(buf);
        }
        let lo = w.lo.max(addr);
        let hi = w.hi.min(b);
        if w.kind == GwKind::Copy {
            let s = w.src + (lo - w.lo);
            let se = w.src + (hi - w.lo);
            if entries[..i]
                .iter()
                .any(|x| (x.fence == 0 || x.fence > done) && x.lo < se && x.hi > s)
            {
                cap = cap.min(w.seq - 1);
            }
            if model_src_overwritten(entries, i, s, hi - lo, done) {
                cap = cap.min(w.seq - 1);
                continue;
            }
        }
        if let Some(buf) = out.as_deref_mut() {
            match w.kind {
                GwKind::Copy => {
                    for k in lo..hi {
                        let sk = w.src + (k - w.lo);
                        buf[(k - addr) as usize] = *mem.get(&sk).unwrap_or(&0xAA);
                    }
                }
                GwKind::Fill => {
                    let vb = w.value.to_ne_bytes();
                    for k in lo..hi {
                        buf[(k - addr) as usize] = vb[((k - w.lo) & 3) as usize];
                    }
                }
                GwKind::Update => {
                    let s0 = (lo - w.lo) as usize;
                    let d0 = (lo - addr) as usize;
                    let len = (hi - lo) as usize;
                    buf[d0..d0 + len].copy_from_slice(&w.data[s0..s0 + len]);
                }
                GwKind::Opaque => {}
            }
        }
    }
    (out, cap)
}

#[test]
fn wide_spans_in_fuzz_and_span_index() {
    let gw = PnTexGw::new();
    let mem = HashMap::new();
    unsafe {
        // Wide span (>256 KiB, hits SpanIndex wide list; >4 MiB, hits GwFilt wide table).
        let huge = GW_WIDE_BYTES + 0x10000;
        gw.add_locked(GwKind::Fill, 0x0100_0000, huge, 0, 0x12345678, None);
        // Medium wide span (512 KiB, hits SpanIndex wide list and GwFilt bloom).
        gw.add_locked(
            GwKind::Update,
            0x0100_1000,
            512 * 1024,
            0,
            0,
            Some(&[0x77; 512 * 1024]),
        );
        assert!(gw.may_hit(0x0100_2000, 64));
        assert!(gw.may_hit(0x0100_0000 + GW_WIDE_BYTES + 4096, 64));
        assert!(!gw.may_hit(0x0800_0000, 64));

        let mut out = [0u8; 8];
        let (ok, _) = gw.overlay_locked(0x0100_0FFC, 8, 0, Some(&mut out), |a, _, b| {
            read_from_mem(&mem, a, b)
        });
        assert!(ok);
        let vb = 0x12345678u32.to_ne_bytes();
        assert_eq!(&out[0..4], &[vb[0], vb[1], vb[2], vb[3]]);
        assert_eq!(&out[4..8], &[0x77; 4]);
    }
}

#[test]
fn read_callbacks_false_and_none_propagate() {
    let gw = PnTexGw::new();
    let mut mem = HashMap::new();
    mem.insert(0x2000, 0x42);
    unsafe {
        gw.add_locked(GwKind::Copy, 0x1000, 16, 0x2000, 0, None);
        let copy_seq = gw.seq();

        // base_read returning false yields (None, 0).
        let (buf, seen) = gw.content_locked(0x1000, 16, 0, |_, _, _| false, |_, _, _| true);
        assert!(buf.is_none());
        assert_eq!(seen, 0);

        // copy_read returning false in content_locked caps seen at copy_seq - 1.
        let (buf2, seen2) = gw.content_locked(
            0x1000,
            16,
            0,
            |a, _, b| read_from_mem(&mem, a, b),
            |_, _, _| false,
        );
        assert!(buf2.is_some());
        assert_eq!(seen2, copy_seq - 1);

        // copy_read returning false in overlay_locked fails with ok = false.
        let mut out = [0u8; 16];
        let (ok, _) = gw.overlay_locked(0x1000, 16, 0, Some(&mut out), |_, _, _| false);
        assert!(!ok);

        // FFI overlay with read_cb = None also fails cleanly.
        let mut scanned = 0usize;
        let ok_ffi = rt_texture::pn_tex_gw_overlay_locked(
            &gw as *const PnTexGw as *mut PnTexGw,
            0x1000,
            16,
            0,
            out.as_mut_ptr(),
            None,
            core::ptr::null_mut(),
            &mut scanned,
        );
        assert!(!ok_ffi);
    }
}

#[test]
fn add_opaque_fenced_coalesce_window_and_update_fallback() {
    let gw = PnTexGw::new();
    unsafe {
        // Same-fence covering opaque entry within window skips duplicate and leaves other_count unchanged.
        assert!(gw.add_opaque_fenced_locked(0x4000, 0x1000, 3, 32));
        assert_eq!(gw.other_count(), 1);
        assert!(!gw.add_opaque_fenced_locked(0x4100, 0x100, 3, 32));
        assert_eq!(gw.other_count(), 1);
        assert_eq!(gw.len_locked(), 1);

        // Outside coalesce window (window = 0), entry is appended and bumps other_count.
        assert!(gw.add_opaque_fenced_locked(0x4100, 0x100, 3, 0));
        assert_eq!(gw.other_count(), 2);
        assert_eq!(gw.len_locked(), 2);

        // Update fallback to Opaque (missing data / mismatched len) bumps other_count and caps seen.
        let before = gw.other_count();
        gw.add_locked(GwKind::Update, 0x6000, 16, 0, 0, None);
        assert_eq!(gw.other_count(), before + 1);
        let fb_seq = gw.seq();
        let (buf, seen) = gw.content_locked(0x6000, 16, 0, |_, _, _| true, |_, _, _| true);
        assert!(buf.is_none());
        assert_eq!(seen, fb_seq - 1);

        gw.add_locked(GwKind::Update, 0x7000, 16, 0, 0, Some(&[1, 2, 3]));
        assert_eq!(gw.other_count(), before + 2);
    }
}

#[test]
fn ffi_abi_and_null_safety() {
    use core::ptr;
    use rt_texture::*;

    unsafe {
        // Null gw safety across every entry point.
        pn_tex_gw_free(ptr::null_mut());
        pn_tex_gw_buf_free(ptr::null_mut(), 0);
        pn_tex_gw_views_free(ptr::null_mut(), 0);
        assert_eq!(pn_tex_gw_other(ptr::null()), 0);
        pn_tex_gw_note_other(ptr::null());
        assert!(!pn_tex_gw_has(ptr::null()));
        assert!(!pn_tex_gw_tbuf_has(ptr::null()));
        assert_eq!(pn_tex_gw_seq(ptr::null()), 0);
        assert!(!pn_tex_gw_may_hit(ptr::null(), 0x1000, 64));
        assert!(!pn_tex_gw_tbuf_may_hit(ptr::null(), 0x1000, 64));
        assert!(!pn_tex_gw_since(ptr::null(), 0x1000, 64, 0));
        pn_tex_gw_add(
            ptr::null_mut(),
            GwKind::Fill as u32,
            0x1000,
            64,
            0,
            1,
            ptr::null(),
        );
        assert!(!pn_tex_gw_add_opaque_fenced(
            ptr::null_mut(),
            0x1000,
            64,
            1,
            0
        ));
        pn_tex_gw_part(ptr::null_mut());
        pn_tex_gw_commit(ptr::null_mut(), 1);
        assert!(!pn_tex_gw_tbuf_pending_locked(ptr::null_mut(), 0x1000, 64));
        assert!(!pn_tex_gw_since_locked(ptr::null_mut(), 0x1000, 64, 0));
        assert!(!pn_tex_gw_overlaps_range_locked(
            ptr::null_mut(),
            0x1000,
            64,
            true
        ));
        assert!(pn_tex_gw_drain_done_locked(ptr::null_mut(), 1, ptr::null_mut()).is_null());

        // Live handle round-trip.
        let gw = pn_tex_gw_new();
        assert!(!gw.is_null());

        // Null data for Update downgrades to Opaque and bumps other_count.
        pn_tex_gw_add(gw, GwKind::Update as u32, 0x1000, 16, 0, 0, ptr::null());
        assert_eq!(pn_tex_gw_other(gw), 1);
        assert!(pn_tex_gw_has(gw));

        // Fill + content_locked + buf_free.
        pn_tex_gw_add(
            gw,
            GwKind::Fill as u32,
            0x2000,
            16,
            0,
            0x11223344,
            ptr::null(),
        );
        unsafe extern "C" fn zero_read(
            _ctx: *mut core::ffi::c_void,
            _addr: u64,
            n: u64,
            out: *mut u8,
        ) -> bool {
            unsafe { ptr::write_bytes(out, 0, n as usize) };
            true
        }
        let mut seen = 0u64;
        let mut len = 0usize;
        let buf = pn_tex_gw_content_locked(
            gw,
            0x2000,
            16,
            0,
            Some(zero_read),
            Some(zero_read),
            ptr::null_mut(),
            &mut seen,
            &mut len,
        );
        assert!(!buf.is_null());
        assert_eq!(len, 16);
        assert_eq!(*buf, 0x11223344u32.to_ne_bytes()[0]);
        pn_tex_gw_buf_free(buf, len);

        // Drain with null out_count returns null immediately and does NOT drain entries.
        pn_tex_gw_commit(gw, 5);
        assert!(pn_tex_gw_drain_done_locked(gw, 5, ptr::null_mut()).is_null());
        assert!(pn_tex_gw_has(gw));

        // Drain with valid out_count returns drained views and frees cleanly.
        let mut count = 0usize;
        let views = pn_tex_gw_drain_done_locked(gw, 5, &mut count);
        assert!(!views.is_null());
        assert_eq!(count, 2);
        assert!(!pn_tex_gw_has(gw));
        pn_tex_gw_views_free(views, count);

        pn_tex_gw_free(gw);
    }
}

#[test]
fn concurrent_lock_free_reader_no_false_negatives() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;

    const HOT_ADDR: u64 = 0x3000_0000;
    const HOT_LEN: u64 = 64;

    let gw = Arc::new(PnTexGw::new());
    // Permanently live tbuf entry (fence = u64::MAX) so every lock-free check MUST report true.
    unsafe {
        gw.add_locked(GwKind::Opaque, HOT_ADDR, HOT_LEN, 0, 1, None);
        gw.commit_locked(u64::MAX);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let g = Arc::clone(&gw);
        let s = Arc::clone(&stop);
        handles.push(thread::spawn(move || {
            let mut iters = 0u64;
            while !s.load(Ordering::Relaxed) || iters < 20_000 {
                assert!(g.has_any(), "false negative on has_any at iter {iters}");
                assert!(g.tbuf_has(), "false negative on tbuf_has at iter {iters}");
                assert!(
                    g.may_hit(HOT_ADDR, HOT_LEN),
                    "false negative on may_hit during rebuild at iter {iters}"
                );
                assert!(
                    g.tbuf_may_hit(HOT_ADDR, HOT_LEN),
                    "false negative on tbuf_may_hit during rebuild at iter {iters}"
                );
                assert!(
                    g.since_may_hit(HOT_ADDR, HOT_LEN, 0),
                    "false negative on since_may_hit during rebuild at iter {iters}"
                );
                iters += 1;
            }
        }));
    }

    // Repeatedly add normal + wide entries, commit, and drain to hammer GwFilt::rebuild.
    let wide = GW_WIDE_BYTES + 4096;
    for round in 1..=200u64 {
        unsafe {
            let base = 0x4000_0000u64 + (round % 32) * 0x0010_0000;
            gw.add_locked(GwKind::Fill, base, 128, 0, round as u32, None);
            gw.add_locked(GwKind::Opaque, base + 0x1000, 64, 0, 1, None);
            if round % 5 == 0 {
                gw.add_locked(
                    GwKind::Fill,
                    0x5000_0000 + round * 0x10000,
                    wide,
                    0,
                    7,
                    None,
                );
            }
            gw.commit_locked(round);
            let _ = gw.drain_done_locked(round);
        }
    }
    stop.store(true, Ordering::Relaxed);
    for h in handles {
        h.join().expect("reader thread panicked");
    }
}
