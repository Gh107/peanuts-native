// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

// Image and view lifetime: what the Mali-G720 field crash needed (a view handed out after its image was
// destroyed) cannot happen through the table, and nothing is destroyed before the last submission
// that used it is done.

use rt_memory::lifetime::{Lifetimes, PnResHandle, ReleaseError};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Vk {
    Image(u32),
    View(u32),
}

fn drain(t: &mut Lifetimes<Vk>, done: u64) -> Vec<Vk> {
    let mut v = Vec::new();
    t.collect(done, |p| v.push(p));
    v
}

#[test]
fn a_released_view_is_never_handed_out_again() {
    let mut t = Lifetimes::new();
    let img = t.create(Vk::Image(1), None).unwrap();
    let view = t.create(Vk::View(1), Some(img)).unwrap();
    assert_eq!(t.use_at(view, 10), Some(&Vk::View(1)));
    t.release(img, 11).unwrap();
    // the cache evicted the image while submission 11 records: every later lookup misses
    assert_eq!(t.use_at(view, 11), None);
    assert_eq!(t.use_at(img, 11), None);
    assert!(!t.is_live(view) && !t.is_live(img));
    // and the driver objects live until 11 is done, view first
    assert!(drain(&mut t, 10).is_empty());
    assert_eq!(drain(&mut t, 11), vec![Vk::View(1), Vk::Image(1)]);
}

#[test]
fn destruction_waits_for_the_newest_use() {
    let mut t = Lifetimes::new();
    let img = t.create(Vk::Image(1), None).unwrap();
    let view = t.create(Vk::View(1), Some(img)).unwrap();
    // a submission reserved ahead of the one being recorded used the view (vka_tex.c last_fence)
    t.use_at(view, 40);
    assert_eq!(t.last_use(img), Some(40), "a view's use is its image's use");
    assert_eq!(t.release(img, 12), Ok(40));
    assert!(drain(&mut t, 39).is_empty());
    assert_eq!(drain(&mut t, 40).len(), 2);
}

#[test]
fn a_recorded_submission_covers_uses_the_stamp_missed() {
    // vto_retire_fence: a memoized binding in the recording submission did not stamp the image
    let mut t = Lifetimes::new();
    let img = t.create(Vk::Image(7), None).unwrap();
    t.use_at(img, 3);
    assert_eq!(t.release(img, 9), Ok(9));
    assert!(drain(&mut t, 8).is_empty());
    assert_eq!(drain(&mut t, 9), vec![Vk::Image(7)]);
}

#[test]
fn pinned_resources_refuse_release() {
    let mut t = Lifetimes::new();
    let img = t.create(Vk::Image(1), None).unwrap();
    let view = t.create(Vk::View(1), Some(img)).unwrap();
    assert!(t.pin(view));
    assert_eq!(
        t.release(img, 5),
        Err(ReleaseError::Pinned),
        "a queue holds the image through its view"
    );
    assert!(t.is_live(img) && t.is_live(view));
    assert!(t.unpin(view));
    assert!(!t.unpin(view), "not pinned any more");
    assert!(t.pin(img));
    assert!(t.pinned(img));
    assert_eq!(t.release(img, 5), Err(ReleaseError::Pinned));
    t.unpin(img);
    assert!(t.release(img, 5).is_ok());
    assert_eq!(t.release(img, 5), Err(ReleaseError::Stale), "released once");
    assert!(!t.pin(img), "a stale handle cannot be pinned");
}

#[test]
fn a_reused_slot_does_not_answer_to_the_old_handle() {
    let mut t = Lifetimes::new();
    let a = t.create(Vk::Image(1), None).unwrap();
    t.release(a, 1).unwrap();
    assert_eq!(drain(&mut t, 1), vec![Vk::Image(1)]);
    let b = t.create(Vk::Image(2), None).unwrap();
    assert_eq!(a.index, b.index, "the slot is reused");
    assert_ne!(a, b);
    assert_eq!(t.use_at(a, 2), None, "the old handle is stale for good");
    assert_eq!(t.use_at(b, 2), Some(&Vk::Image(2)));
    assert!(!t.is_live(PnResHandle::NULL));
    assert_eq!(
        t.use_at(
            PnResHandle {
                index: 99,
                generation: 1
            },
            2
        ),
        None
    );
}

#[test]
fn a_view_alone_can_go_and_its_image_stays() {
    let mut t = Lifetimes::new();
    let img = t.create(Vk::Image(1), None).unwrap();
    let view_a = t.create(Vk::View(1), Some(img)).unwrap();
    let view_b = t.create(Vk::View(2), Some(img)).unwrap();
    t.use_at(view_a, 20);
    assert_eq!(t.release(view_a, 4), Ok(20));
    assert!(t.is_live(img) && t.is_live(view_b));
    assert_eq!(
        t.last_use(img),
        Some(20),
        "the image outlives its released view's use"
    );
    assert_eq!(drain(&mut t, 20), vec![Vk::View(1)]);
    assert_eq!(t.release(img, 21), Ok(21));
    assert_eq!(drain(&mut t, 21), vec![Vk::View(2), Vk::Image(1)]);
    assert_eq!(t.live_count(), 0);
    assert_eq!(t.retiring_count(), 0);
}

#[test]
fn views_need_a_live_image() {
    let mut t = Lifetimes::new();
    let img = t.create(Vk::Image(1), None).unwrap();
    let view = t.create(Vk::View(1), Some(img)).unwrap();
    assert_eq!(t.create(Vk::View(9), Some(view)), None, "no view of a view");
    t.release(img, 1).unwrap();
    assert_eq!(
        t.create(Vk::View(2), Some(img)),
        None,
        "no view of a released image"
    );
}

#[test]
fn many_images_retire_in_fence_order() {
    let mut t = Lifetimes::new();
    let hs: Vec<_> = (0..100u32)
        .map(|i| t.create(Vk::Image(i), None).unwrap())
        .collect();
    for (i, h) in hs.iter().enumerate() {
        t.use_at(*h, i as u64);
        t.release(*h, 0).unwrap();
    }
    assert_eq!(drain(&mut t, 49).len(), 50);
    assert_eq!(drain(&mut t, 49).len(), 0);
    assert_eq!(drain(&mut t, 1000).len(), 50);
}

#[test]
fn forget_removes_head_middle_tail_and_absent_in_o1() {
    let mut t = Lifetimes::new();
    let hs: Vec<_> = (0..5u32)
        .map(|i| t.create(Vk::Image(10 + i), None).unwrap())
        .collect();
    for &h in &hs {
        t.release(h, 5).unwrap();
    }
    assert_eq!(t.retiring_count(), 5);

    // Absent / out-of-range index returns None and keeps count intact.
    assert_eq!(t.forget(99), None);
    assert_eq!(t.retiring_count(), 5);

    // Forget head (index 0): tail swaps into pos 0.
    assert_eq!(t.forget(hs[0].index), Some(Vk::Image(10)));
    assert_eq!(t.retiring_count(), 4);
    // Forgetting it again returns None.
    assert_eq!(t.forget(hs[0].index), None);

    // Forget middle (index 2).
    assert_eq!(t.forget(hs[2].index), Some(Vk::Image(12)));
    assert_eq!(t.retiring_count(), 3);

    // Forget original tail (index 4, which swapped into head position earlier).
    assert_eq!(t.forget(hs[4].index), Some(Vk::Image(14)));
    assert_eq!(t.retiring_count(), 2);

    // Remaining two collect cleanly and leave zero retiring.
    let rest = drain(&mut t, 10);
    assert_eq!(rest.len(), 2);
    assert!(rest.contains(&Vk::Image(11)));
    assert!(rest.contains(&Vk::Image(13)));
    assert_eq!(t.retiring_count(), 0);
    assert_eq!(t.live_count(), 0);
}
