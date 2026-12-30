// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The texture pool read by ID: the tables' lengths, what a slot holds, and which IDs the GPU reported.

use rt_texture::pool::{
    Again, PnPoolLimit, READS_BYTES, READS_RING, Reads, Rest, Slots, table_sizes, vertex_reports,
};

#[test]
fn vertex_modules_report_only_with_vertex_stores_and_without_the_simulation() {
    assert!(vertex_reports(true, false));
    assert!(
        !vertex_reports(false, false),
        "a device without them (Mali-G1)"
    );
    assert!(!vertex_reports(true, true), "the simulation");
}

#[test]
fn the_tables_leave_room_for_the_direct_set() {
    let limit = |set, stage| PnPoolLimit { set, stage };
    let many = limit(1 << 23, 1 << 22);
    assert_eq!(
        table_sizes([many; 3], 320, 32768),
        [1 << 20, 32768, 1 << 16]
    );
    let few = [limit(5000, 2000), limit(700, 641), limit(600, 640)];
    assert_eq!(table_sizes(few, 320, 32768), [1680, 321, 300]);
}

#[test]
fn a_slot_is_written_only_when_its_view_changes() {
    let mut t = Slots::new();
    assert_eq!(t.put(5, 0xa, 10), Some(0), "a first write");
    assert_eq!((t.writes, t.changes), (1, 0));
    assert_eq!(t.put(5, 0xa, 10), None, "the same view again");
    assert_eq!(t.put(5, 0xb, 10), Some(0xa), "another view of the image");
    assert_eq!(t.put(5, 0xb, 11), Some(0xb), "its handle for a new image");
    assert_eq!(t.put(5, 0, 0), None, "no view: the slot keeps its own");
    assert_eq!(t.put(5, 0xb, 11), None);
    assert_eq!(t.put(3_000_000, 0xa, 1), Some(0), "a high ID");
    assert_eq!(t.put(5, 0xb, 11), None, "earlier slots are kept");
    assert_eq!((t.writes, t.changes), (4, 2));
}

#[test]
fn an_image_that_goes_takes_its_slots_with_it() {
    let mut t = Slots::new();
    let lose = |t: &mut Slots, image| {
        let mut lost = Vec::new();
        t.lose(image, |id| lost.push(id));
        lost
    };
    for (id, view, image) in [
        (1, 0xa, 7),
        (2, 0xb, 7),
        (3, 0xc, 8),
        (4, 0xa, 7),
        (9, 0xe, 0),
    ] {
        t.put(id, view, image);
    }
    assert_eq!(t.put(2, 0xc, 8), Some(0xb), "out of the middle of a list");
    assert_eq!(lose(&mut t, 7), [4, 1]);
    assert!(lose(&mut t, 7).is_empty() && lose(&mut t, 0).is_empty());
    assert_eq!(t.put(1, 0xa, 7), Some(0xa), "a new view of the same handle");
    assert_eq!(t.next_lost(), Some(4), "1 was written meanwhile");
    assert_eq!(t.next_lost(), None);
    t.still_lost(4);
    assert_eq!(
        t.next_lost(),
        None,
        "put aside, so that a loop over them ends"
    );
    t.again();
    assert_eq!(t.next_lost(), Some(4));
    assert_eq!(t.zeroed, 0, "an image took slot 1, nothing slot 4");
    assert_eq!(t.put(4, 0xf, 0), Some(0xa), "zeros, of no image that goes");
    assert_eq!(t.zeroed, 1);
    assert_eq!(t.put(4, 0xf, 0), None, "zeros already");
    assert_eq!(t.put(9, 0xf, 0), Some(0xe), "no image went from this one");
    assert_eq!(t.zeroed, 1);
    t.still_lost(4);
    t.again();
    assert_eq!(t.next_lost(), None);
    assert_eq!(lose(&mut t, 8), [2, 3]);
    assert_eq!(lose(&mut t, 7), [1]);
}

#[test]
fn an_id_is_written_again_once_for_all_that_ask() {
    let mut again = Again::new();
    for id in [5, 3, 5, 1 << 19, 3] {
        again.add(id);
    }
    assert_eq!(again.take(), Some(5));
    again.add(5);
    let left: Vec<_> = std::iter::from_fn(|| again.take()).collect();
    assert_eq!(left, [3, 1 << 19, 5]);
}

#[test]
fn a_slot_at_rest_has_the_shape_of_its_registration() {
    // NVN_FORMAT_RGBA8 and _RGBA8UI; 2D, cube and 2D multisampled array
    let view = |r: Rest| (r.view, r.class, r.layers(), r.multisampled);
    assert_eq!(view(Rest::of(false, 1, 0x25, 1)), (1, 0, 1, false));
    assert_eq!(view(Rest::of(false, 8, 0x27, 6)), (3, 1, 6, false));
    assert_eq!(view(Rest::of(true, 8, 0x27, 6)), (5, 1, 1, false));
    assert_eq!(view(Rest::of(false, 6, 0x25, 2)), (5, 0, 1, true));
    assert_eq!(view(Rest::of(false, 0, 0, 0)), (1, 0, 1, false), "nothing");
}

#[test]
fn a_read_asks_for_the_image_of_a_null_slot() {
    let mut r = Reads::new();
    assert!(!r.take_wanted(7), "not reported yet");
    r.start();
    assert!(r.note(7, false), "no image: the slot is written again");
    assert!(r.note(7, false), "and again, until it is");
    assert!(r.take_wanted(7) && !r.take_wanted(7));
    r.slot_holds(7, true);
    assert!(
        r.note(7, true),
        "an image, but the slot names the null view"
    );
    r.slot_holds(7, false);
    assert!(!r.note(7, true), "a slot that names its image");
}

#[test]
fn a_bitmap_waits_for_a_free_place_and_for_its_fence() {
    let mut r = Reads::new();
    r.start();
    assert_eq!(r.place(1, 0), None, "no IDs");
    for k in 0..READS_RING {
        assert_eq!(r.place(10 + k as u64, 33), Some((k, 8)));
    }
    assert_eq!(r.place(99, 33), None, "every place waits");
    assert_eq!((r.arrived(1, 10), r.arrived(1, 11)), (None, Some(8)));
    r.free(1);
    assert_eq!(r.arrived(1, 11), None);
    assert_eq!(r.place(99, u32::MAX), Some((1, READS_BYTES)));
    let line = r.report().unwrap();
    assert!(line.contains(" 1 readbacks (2 put off"), "{line}");
    assert_eq!(r.report(), None);
}

#[test]
fn feedback_remembers_the_exact_id_bound_across_ring_reuse() {
    let mut reads = Reads::new();
    let (a, bytes) = reads.place(10, 33).unwrap();
    let (b, other) = reads.place(11, 64).unwrap();
    assert_eq!((bytes, other), (8, 8));
    assert_eq!(reads.arrived(a, 10), Some(8));
    assert_eq!(reads.arrived(b, 10), None);
    assert_eq!(reads.submitted_ids(a), 33);
    assert_eq!(reads.submitted_ids(b), 64);
    reads.free(a);
    assert_eq!(reads.submitted_ids(a), 0);
    assert_eq!(reads.place(12, u32::MAX), Some((a, READS_BYTES)));
    assert_eq!(reads.submitted_ids(a), READS_BYTES * 8);
    assert_eq!(reads.submitted_ids(b), 64);
}

#[test]
fn reported_ids_respect_submission_and_current_slots_across_word_edges() {
    let mut reads = Reads::new();
    let words = [u32::MAX, 0x8000_0003, 0x8000_0001];
    for submitted in [1, 31, 32, 33, 63, 64, 65, u32::MAX] {
        let (k, _) = reads.place(42, submitted).unwrap();
        for current in [0, 1, 31, 32, 33, 63, 64, 65, 96, 128] {
            let expected: Vec<u32> = (1..96)
                .filter(|&id| {
                    id < current.min(submitted) && words[id as usize / 32] & (1 << (id % 32)) != 0
                })
                .collect();
            assert_eq!(
                reads.reported_ids(k, current, &words).collect::<Vec<_>>(),
                expected
            );
        }
        reads.free(k);
        assert_eq!(reads.reported_ids(k, 96, &words).next(), None);
    }
}

#[test]
fn feedback_flags_are_independent_across_word_edges_and_restarts() {
    use rt_texture::pool::POOL_IDS;
    let mut reads = Reads::new();
    reads.start();
    for id in [62, 63, 64, POOL_IDS - 1] {
        reads.slot_holds(id, true);
        assert!(reads.note(id, true));
        reads.made(id, 1);
    }
    reads.slot_holds(63, false);
    assert!(!reads.note(63, true));
    assert!(reads.note(62, true));
    assert!(!reads.note(65, true));
    reads.made(63, 1);
    for id in [64, 62, POOL_IDS - 1, 63] {
        assert!(reads.take_wanted(id));
        assert!(!reads.take_wanted(id));
    }
    let (k, _) = reads.place(1, POOL_IDS).unwrap();
    reads.free(k);
    let line = reads.report().unwrap();
    assert!(
        line.contains("4 slots made") && line.contains("1 of them for an ID made before"),
        "{line}"
    );
    reads.start();
    assert!(!reads.note(62, true));
}
