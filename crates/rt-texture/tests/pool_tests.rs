// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The texture pool read by ID: the tables' lengths, what a slot holds, and which IDs the GPU reported.

use rt_texture::pool::{
    PnPoolLimit, READS_BYTES, READS_RING, Reads, Slots, table_sizes, vertex_reports,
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
