// SPDX-License-Identifier: GPL-3.0-or-later
//! Replay operations with standalone C ABIs in the corresponding vka_*.h headers.
use std::ffi::c_void;
use std::ptr::null_mut;

// vka_memu_order.h, from Banana Native (GPL-3.0-or-later). A record can occur in both prepass and colour draws.
// Only the prefix before n is initialized, and reset may receive fresh C storage.
#[repr(C)]
struct Order {
    records: [std::mem::MaybeUninit<*const c_void>; 128],
    n: i32,
    next: i32,
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_memu_order_reset(order: *mut Order) {
    // SAFETY: the caller owns writable storage for one Order.
    unsafe {
        order.write(Order {
            records: [std::mem::MaybeUninit::uninit(); 128],
            n: 0,
            next: 0,
        })
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_memu_order_add(order: &mut Order, record: *const c_void) -> i32 {
    let i = order.n;
    let Some(slot) = order.records.get_mut(i as usize) else {
        return -1;
    };
    slot.write(record);
    order.n += 1;
    i
}

#[unsafe(no_mangle)]
extern "C" fn vka_memu_order_find(order: &Order, record: *const c_void) -> i32 {
    // SAFETY: add initializes each slot before advancing n.
    (order.next..order.n)
        .find(|&i| unsafe { order.records[i as usize].assume_init() } == record)
        .unwrap_or(-1)
}

#[unsafe(no_mangle)]
extern "C" fn vka_memu_order_take(order: &mut Order, record: *const c_void) -> i32 {
    let i = vka_memu_order_find(order, record);
    if i >= 0 {
        order.next = i + 1;
    }
    i
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_memu_order_cut(order: &mut Order, bar: *const u16, bars: i32) -> i32 {
    let end = order.n;
    // SAFETY: the walk records one barrier count per occupied slot.
    while order.n > 0 && unsafe { i32::from(*bar.add(order.n as usize - 1)) } > bars {
        order.n -= 1;
    }
    order.next = order.next.min(order.n);
    end - order.n
}

// vka_presentpin.h. The replay holds the texture lock across the lookup.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_present_pin(
    serial: *const c_void,
    search: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    ctx: *mut c_void,
) -> *mut c_void {
    if serial.is_null() {
        // SAFETY: the caller supplies the matching context for this synchronous search.
        unsafe { search(ctx) }
    } else {
        null_mut()
    }
}

// vka_sparse_plain.h. Unset profiles, including old profile.bin files, default on.
#[unsafe(no_mangle)]
extern "C" fn sparse_plain_all_default(profile: u32) -> i32 {
    i32::from(profile != 2)
}

// vka_compwake.h. Both callers hold the fence mutex. Keep raw pointers across
// cond_wait because the producer can change the counts while the lock is released.
#[cfg(unix)]
#[unsafe(no_mangle)]
unsafe extern "C" fn vkcw_sleep(
    cv: *mut libc::pthread_cond_t,
    mu: *mut libc::pthread_mutex_t,
    idle: *mut i32,
    done: *const u64,
    submitted: *const u64,
) {
    // SAFETY: the mutex guards all three fields, including after spurious wakes.
    unsafe {
        loop {
            if *done < *submitted {
                break;
            }
            *idle = 1;
            libc::pthread_cond_wait(cv, mu);
            *idle = 0;
        }
    }
}

#[cfg(unix)]
#[unsafe(no_mangle)]
unsafe extern "C" fn vkcw_wake(cv: *mut libc::pthread_cond_t, idle: i32) -> i32 {
    if idle != 0 {
        // SAFETY: the caller holds the mutex for this initialized condition.
        unsafe {
            libc::pthread_cond_broadcast(cv);
        }
    }
    idle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_records_and_barrier_cut() {
        let mut storage = std::mem::MaybeUninit::uninit();
        // SAFETY: reset initializes fresh storage and the counts cover every entry.
        unsafe {
            vka_memu_order_reset(storage.as_mut_ptr());
            let mut o = storage.assume_init();
            let p = std::ptr::dangling();
            for i in 0..128 {
                assert_eq!(vka_memu_order_add(&mut o, p), i);
            }
            assert_eq!(vka_memu_order_add(&mut o, p), -1);
            assert_eq!(vka_memu_order_take(&mut o, p), 0);
            assert_eq!(vka_memu_order_take(&mut o, std::ptr::null()), -1);
            assert_eq!(vka_memu_order_take(&mut o, p), 1);
            let mut bars = [1; 128];
            bars[0] = 0;
            assert_eq!(vka_memu_order_cut(&mut o, bars.as_ptr(), 0), 127);
            assert_eq!((o.n, o.next), (1, 1));
        }
    }

    #[test]
    fn storage_search_only_on_miss() {
        extern "C" fn search(ctx: *mut c_void) -> *mut c_void {
            ctx
        }
        let ctx = std::ptr::dangling_mut();
        // SAFETY: search returns its argument without dereferencing it.
        unsafe {
            assert!(vka_present_pin(ctx, search, ctx).is_null());
            assert_eq!(vka_present_pin(null_mut(), search, ctx), ctx);
        }
        assert_eq!(
            [0, 1, 2, 3].map(|v| sparse_plain_all_default(v)),
            [1, 1, 0, 1]
        );
    }
}
