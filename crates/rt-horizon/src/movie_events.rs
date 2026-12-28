// SPDX-License-Identifier: GPL-3.0-only
//! Deferred movie events. C holds the decoder lock across each call and signal.
//! The queue stores opaque decoder identities without dereferencing them.
use std::ffi::c_void;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnMovieEvent {
    pub decoder: *mut c_void,
    pub event: i32,
    pub due: u64,
}

#[repr(C)]
pub struct PnMovieEvents {
    pub entries: [PnMovieEvent; 64],
    pub len: usize,
}

/// Return 1 for a new event, 0 for an earlier or equal one already pending,
/// and -1 for a full queue. Preserve distinct later notifications.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_movie_enqueue(queue: &mut PnMovieEvents, item: PnMovieEvent) -> i32 {
    if queue.entries[..queue.len]
        .iter()
        .any(|e| e.decoder == item.decoder && e.event == item.event && e.due <= item.due)
    {
        return 0;
    }
    let Some(slot) = queue.entries.get_mut(queue.len) else {
        return -1;
    };
    *slot = item;
    queue.len += 1;
    1
}

/// Retire every pending notification for one decoder before destruction.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_movie_cancel(queue: &mut PnMovieEvents, decoder: *mut c_void) {
    let mut keep = 0;
    for i in 0..queue.len {
        let item = queue.entries[i];
        if item.decoder != decoder {
            queue.entries[keep] = item;
            keep += 1;
        }
    }
    queue.len = keep;
}

/// Pop the first ready entry in insertion order. Otherwise return the earliest
/// deadline, or zero when empty, with a null decoder.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_movie_next(queue: &mut PnMovieEvents, now: u64) -> PnMovieEvent {
    let mut next = PnMovieEvent::default();
    for i in 0..queue.len {
        let item = queue.entries[i];
        if item.due <= now {
            queue.entries.copy_within(i + 1..queue.len, i);
            queue.len -= 1;
            return item;
        }
        if next.due == 0 || item.due < next.due {
            next.due = item.due;
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    fn empty() -> PnMovieEvents {
        PnMovieEvents {
            entries: [PnMovieEvent::default(); 64],
            len: 0,
        }
    }
    fn item(id: usize, event: i32, due: u64) -> PnMovieEvent {
        PnMovieEvent {
            decoder: std::ptr::without_provenance_mut(id),
            event,
            due,
        }
    }
    #[test]
    fn earlier_events_and_ready_order() {
        let mut q = empty();
        assert_eq!(pn_hz_movie_enqueue(&mut q, item(1, 1, 30)), 1);
        assert_eq!(pn_hz_movie_enqueue(&mut q, item(1, 1, 31)), 0);
        assert_eq!(pn_hz_movie_enqueue(&mut q, item(1, 1, 20)), 1);
        assert_eq!(pn_hz_movie_enqueue(&mut q, item(2, 1, 10)), 1);
        let wait = pn_hz_movie_next(&mut q, 9);
        assert!(wait.decoder.is_null());
        assert_eq!(wait.due, 10);
        assert_eq!(pn_hz_movie_next(&mut q, 10).decoder.addr(), 2);
        assert_eq!(pn_hz_movie_next(&mut q, 35).due, 30);
        assert_eq!(pn_hz_movie_next(&mut q, 35).due, 20);
        assert_eq!(pn_hz_movie_next(&mut q, 35).due, 0);
    }
    #[test]
    fn a_full_queue_can_cancel_one_decoder() {
        let mut q = empty();
        for i in 0..64 {
            assert_eq!(pn_hz_movie_enqueue(&mut q, item(i % 2 + 1, i as i32, 8)), 1);
        }
        assert_eq!(pn_hz_movie_enqueue(&mut q, item(1, 0, 8)), 0);
        assert_eq!(pn_hz_movie_enqueue(&mut q, item(3, 1, 8)), -1);
        pn_hz_movie_cancel(&mut q, item(1, 0, 0).decoder);
        assert_eq!(q.len, 32);
        for i in 0..32 {
            assert_eq!(pn_hz_movie_next(&mut q, 8).event, 2 * i + 1);
        }
        assert_eq!(q.len, 0);
    }
}
