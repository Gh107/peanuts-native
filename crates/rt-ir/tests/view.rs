// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use rt_ir::*;
use std::collections::HashMap;

fn rec(op: u32, payload: &[u8]) -> Vec<u8> {
    let size = (8 + payload.len()).div_ceil(8) * 8;
    let mut v = Vec::with_capacity(size);
    v.extend_from_slice(&op.to_le_bytes());
    v.extend_from_slice(&(size as u32).to_le_bytes());
    v.extend_from_slice(payload);
    v.resize(size, 0);
    v
}
fn u64s(x: &[u64]) -> Vec<u8> {
    x.iter().flat_map(|v| v.to_le_bytes()).collect()
}
fn i32s(x: &[i32]) -> Vec<u8> {
    x.iter().flat_map(|v| v.to_le_bytes()).collect()
}

#[test]
fn a_segment_reads_up_to_its_end() {
    let mut seg = rec(OP_DISCARD, &i32s(&[2, DISCARD_COLOR]));
    seg.extend(rec(OP_TILED_CACHE, &i32s(&[3, 0])));
    seg.extend(rec(OP_END, &[]));
    seg.extend(rec(OP_DISCARD, &i32s(&[0, DISCARD_DS]))); // after END: not read
    let r: Vec<_> = segment_records(&seg).collect::<Result<_, _>>().unwrap();
    assert_eq!(
        r.iter().map(|r| r.op).collect::<Vec<_>>(),
        vec![OP_DISCARD, OP_TILED_CACHE, OP_END]
    );
    let d: PDiscard = r[0].read();
    assert_eq!((d.index, d.kind), (2, DISCARD_COLOR));
    assert_eq!(r[1].read::<PTiledCache>().action, 3);
    assert_eq!(r[0].flags(), EFFECT_HINT);
    assert_eq!(r[1].name(), "OP_TILED_CACHE");
}

#[test]
fn a_short_draw_reads_zeros_past_its_end() {
    // a plain draw stops before ind (24 bytes of payload, 32 with the header)
    let seg = rec(OP_DRAW, &i32s(&[4, 0, 3, 1, 0, 0]));
    let r = segment_records(&seg).next().unwrap().unwrap();
    assert_eq!(r.payload.len(), 24);
    let d: PDraw = r.read();
    assert_eq!(
        (d.prim, d.count, d.instances, d.ind, d.mdi_cnt),
        (4, 3, 1, 0, 0)
    );
    assert!(
        r.get::<PDraw>().is_none(),
        "not the whole type: no reference"
    );
}

#[test]
fn a_whole_aligned_record_is_read_in_place() {
    let seg: Vec<u64> = rec(OP_SCISSOR, &i32s(&[1, 2, 3, 4]))
        .chunks(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
        .collect();
    // SAFETY: a u64 buffer viewed as bytes: 8-byte aligned, the same length
    let bytes = unsafe { std::slice::from_raw_parts(seg.as_ptr().cast::<u8>(), seg.len() * 8) };
    let r = segment_records(bytes).next().unwrap().unwrap();
    let s = r.get::<PScissor>().expect("aligned and whole");
    assert_eq!((s.x, s.y, s.w, s.h), (1, 2, 3, 4));
}

#[test]
fn bad_records_are_errors() {
    let mut seg = rec(OP_DISCARD, &i32s(&[0, 0]));
    seg[4] = 12; // not a multiple of 8
    assert_eq!(
        segment_records(&seg).next().unwrap().unwrap_err(),
        IrError::BadSize { at: 0, size: 12 }
    );
    let seg = rec(OP_COUNT, &[]);
    assert_eq!(
        segment_records(&seg).next().unwrap().unwrap_err(),
        IrError::UnknownOp {
            at: 0,
            op: OP_COUNT
        }
    );
    let seg = rec(OP_SET_RT, &[0; 8]);
    assert!(matches!(
        segment_records(&seg).next().unwrap(),
        Err(IrError::Short { op: OP_SET_RT, .. })
    ));
    assert_eq!(
        segment_records(&[1, 2, 3]).next().unwrap().unwrap_err(),
        IrError::Truncated { at: 0 }
    );
    let mut seg = rec(OP_DISCARD, &i32s(&[0, 0]));
    seg[4] = 64; // past the end
    assert_eq!(
        segment_records(&seg).next().unwrap().unwrap_err(),
        IrError::BadSize { at: 0, size: 64 }
    );
}

#[test]
fn a_submission_follows_jump_and_call() {
    // handle 0x100: DISCARD(0), CALL 0x300, JUMP 0x200; 0x200: DISCARD(2), END; 0x300: DISCARD(1), END; handle 0x400: DISCARD(3), END
    let mut a = rec(OP_DISCARD, &i32s(&[0, 0]));
    a.extend(rec(OP_CALL, &u64s(&[0x300])));
    a.extend(rec(OP_JUMP, &u64s(&[0x200])));
    let mut b = rec(OP_DISCARD, &i32s(&[2, 0]));
    b.extend(rec(OP_END, &[]));
    let mut c = rec(OP_DISCARD, &i32s(&[1, 0]));
    c.extend(rec(OP_END, &[]));
    let mut d = rec(OP_DISCARD, &i32s(&[3, 0]));
    d.extend(rec(OP_END, &[]));
    let segs: HashMap<u64, &[u8]> = HashMap::from([
        (0x100, &a[..]),
        (0x200, &b[..]),
        (0x300, &c[..]),
        (0x400, &d[..]),
    ]);
    let handles = [0x100u64, 0x400];
    let view = SubmissionView::new(&handles, &segs);
    let order: Vec<i32> = view
        .ops()
        .map(|r| r.unwrap().read::<PDiscard>().index)
        .collect();
    assert_eq!(order, vec![0, 1, 2, 3]);
}

#[test]
fn a_call_into_itself_or_nowhere_stops() {
    let mut a = rec(OP_CALL, &u64s(&[0x100]));
    a.extend(rec(OP_END, &[]));
    let segs: HashMap<u64, &[u8]> = HashMap::from([(0x100, &a[..])]);
    let handles = [0x100u64];
    let r: Vec<_> = SubmissionView::new(&handles, &segs).ops().collect();
    assert_eq!(r, vec![Err(IrError::TooDeep)]);
    let handles = [0x999u64];
    let r: Vec<_> = SubmissionView::new(&handles, &segs).ops().collect();
    assert_eq!(r, vec![Err(IrError::NoSegment { handle: 0x999 })]);
}

#[test]
fn the_tables_agree() {
    for (p, off, _) in PTR_FIELDS {
        assert_eq!(off % 8, 0, "{p} +{off}");
    }
    assert_eq!(OP_NAMES.len() as u32, OP_COUNT);
    assert_eq!(OP_NAMES[OP_DISCARD as usize], "OP_DISCARD");
    assert_eq!(OP_MIN_SIZE[OP_END as usize], 8);
    assert_eq!(IR_SCHEMA_VERSION, 1);
}
