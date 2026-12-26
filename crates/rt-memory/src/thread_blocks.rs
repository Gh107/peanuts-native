//! A zeroed block of memory lent to a thread until it ends, then to the next new thread.
//!
//! The Vulkan renderer's segment lookup (`vka_mem.c` `lookup`) keeps a cache of about 88 KiB for every thread that
//! asks it. C freed none of them: MELTY BLOOD: TYPE LUMINA starts a short thread for each thing it loads, and a
//! player's log had 12,939 such blocks (974 MiB), on the way to `vm.max_map_count`.
//!
//! A block that comes back is not cleared. Its user checks what it holds (the lookup by its generation number), so
//! the next thread may start with a warm cache.

use core::alloc::Layout;
use core::ffi::c_void;
use std::alloc::alloc_zeroed;
use std::cell::RefCell;
use std::sync::{Mutex, PoisonError};

/// Alignment of a block, as `calloc` gives it on 64-bit systems.
const ALIGN: usize = 16;

/// Address and size of a block no thread holds. An address, so that the list may be shared between threads.
static FREE: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// The block this thread holds, and the C variable that points to it.
struct Held {
    slot: *mut *mut c_void,
    block: *mut c_void,
    size: usize,
}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: `lend`'s caller guarantees that `slot` is this thread's own variable and outlives this destructor.
        // It is cleared before the block goes on the list, so a later call on this thread cannot use another's block.
        unsafe { self.slot.write(core::ptr::null_mut()) };
        FREE.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((self.block as usize, self.size));
    }
}

thread_local! {
    static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
}

fn take(size: usize) -> *mut c_void {
    {
        let mut free = FREE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(i) = free.iter().rposition(|&(_, s)| s == size) {
            return free.swap_remove(i).0 as *mut c_void;
        }
    }
    match Layout::from_size_align(size, ALIGN) {
        // SAFETY: the layout's size is not 0 (`lend` checks it).
        Ok(layout) if size != 0 => unsafe { alloc_zeroed(layout) }.cast(),
        _ => core::ptr::null_mut(),
    }
}

/// Points `*slot` to a block of `size` bytes for the rest of this thread's life and returns it. The block is zeroed
/// or as an ended thread left it. Null, with `*slot` untouched, when there is no memory, when the thread is already
/// ending, or when it holds a block for another variable or of another size: a thread has one.
///
/// # Safety
/// `slot` is a thread-local variable of the calling thread that stays valid until its destructors have run.
pub unsafe fn lend(slot: *mut *mut c_void, size: usize) -> *mut c_void {
    if slot.is_null() || size == 0 {
        return core::ptr::null_mut();
    }
    HELD.try_with(|held| {
        let Ok(mut held) = held.try_borrow_mut() else {
            return core::ptr::null_mut();
        };
        if let Some(h) = held.as_ref() {
            if h.slot != slot || h.size != size {
                return core::ptr::null_mut();
            }
            // SAFETY: the caller guarantees `slot` is valid.
            unsafe { slot.write(h.block) };
            return h.block;
        }
        let block = take(size);
        if !block.is_null() {
            // SAFETY: the caller guarantees `slot` is valid.
            unsafe { slot.write(block) };
            *held = Some(Held { slot, block, size });
        }
        block
    })
    .unwrap_or(core::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::HashSet;
    use std::sync::{Arc, Barrier};

    thread_local! {
        static SLOT: Cell<*mut c_void> = const { Cell::new(core::ptr::null_mut()) };
    }

    fn mine(size: usize) -> *mut u64 {
        // SAFETY: SLOT has no destructor, so it stays valid while the thread's destructors run.
        SLOT.with(|s| unsafe { lend(s.as_ptr(), size) }).cast()
    }

    // Each test uses a size of its own: the list is the process's.

    #[test]
    fn threads_one_after_another_share_one_block() {
        const SIZE: usize = 88 * 1024;
        let seen: HashSet<usize> = (0..200u64)
            .map(|i| {
                std::thread::spawn(move || {
                    let p = mine(SIZE);
                    assert!(!p.is_null());
                    // SAFETY: the block is this thread's and holds SIZE bytes.
                    unsafe {
                        assert_eq!(
                            p.read(),
                            i,
                            "a block comes back as it was left, a new one zeroed"
                        );
                        p.write(i + 1);
                    }
                    p as usize
                })
                .join()
                .unwrap()
            })
            .collect();
        assert_eq!(seen.len(), 1);
    }

    #[test]
    fn threads_at_the_same_time_never_share() {
        const SIZE: usize = 4096;
        for _ in 0..50 {
            let gate = Arc::new(Barrier::new(8));
            let all: Vec<_> = (0..8u64)
                .map(|i| {
                    let gate = Arc::clone(&gate);
                    std::thread::spawn(move || {
                        let p = mine(SIZE);
                        // SAFETY: the block is this thread's and holds SIZE bytes.
                        unsafe { p.write(i) };
                        gate.wait();
                        // SAFETY: as above.
                        assert_eq!(unsafe { p.read() }, i);
                        gate.wait();
                        p as usize
                    })
                })
                .collect();
            let seen: HashSet<usize> = all.into_iter().map(|t| t.join().unwrap()).collect();
            assert_eq!(seen.len(), 8);
        }
        let n = FREE.lock().unwrap().iter().filter(|b| b.1 == SIZE).count();
        assert_eq!(n, 8, "400 threads, 8 at a time, made 8 blocks");
    }

    #[test]
    fn a_thread_keeps_its_block_and_has_one() {
        let first = mine(1024);
        SLOT.set(core::ptr::null_mut());
        assert_eq!(mine(1024), first);
        assert_eq!(SLOT.get(), first.cast());
        assert!(mine(2048).is_null(), "one block a thread");
        assert_eq!(
            SLOT.get(),
            first.cast(),
            "a refusal leaves the variable alone"
        );
        // SAFETY: a null variable is refused before anything is written.
        assert!(unsafe { lend(core::ptr::null_mut(), 1024) }.is_null());
        assert!(mine(0).is_null());
    }
}
