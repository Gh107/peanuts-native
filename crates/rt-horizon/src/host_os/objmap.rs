// SPDX-License-Identifier: GPL-3.0-only
//! The side table from a guest object's address to the host's object for it.

use super::lock;
use std::ffi::c_void;
use std::ptr::with_exposed_provenance_mut as pointer;
use std::sync::Mutex;

const SIZE: usize = 1 << 18;
const FREE: usize = 0;
const DELETED: usize = 1;

#[derive(Clone, Copy)]
struct Slot {
    key: usize,
    value: usize,
}

const EMPTY: Slot = Slot {
    key: FREE,
    value: 0,
};
static TABLE: Mutex<[Slot; SIZE]> = Mutex::new([EMPTY; SIZE]);

/// The slots a key can be in, from its own place on.
fn places(key: usize) -> impl Iterator<Item = usize> {
    let mut x = key as u64;
    x ^= x >> 29;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let first = (x >> 40) as usize;
    (0usize..).map(move |i| first.wrapping_add(i) & (SIZE - 1))
}

#[unsafe(no_mangle)]
pub extern "C" fn objmap_get(guest: *const c_void) -> *mut c_void {
    let key = guest.addr();
    let table = lock(&TABLE);
    for i in places(key) {
        if table[i].key == key {
            return pointer(table[i].value);
        }
        if table[i].key == FREE {
            break;
        }
    }
    std::ptr::null_mut()
}

/// Takes the first slot that is the key's, free or deleted.
#[unsafe(no_mangle)]
pub extern "C" fn objmap_put(guest: *const c_void, host: *mut c_void) {
    let key = guest.addr();
    let mut table = lock(&TABLE);
    for i in places(key) {
        if [key, FREE, DELETED].contains(&table[i].key) {
            table[i] = Slot {
                key,
                value: host.expose_provenance(),
            };
            break;
        }
    }
}

/// Takes the key out and returns what it had.
#[unsafe(no_mangle)]
pub extern "C" fn objmap_del(guest: *const c_void) -> *mut c_void {
    let key = guest.addr();
    let mut table = lock(&TABLE);
    for i in places(key) {
        if table[i].key == key {
            let value = table[i].value;
            table[i] = Slot {
                key: DELETED,
                value: 0,
            };
            return pointer(value);
        }
        if table[i].key == FREE {
            break;
        }
    }
    std::ptr::null_mut()
}
