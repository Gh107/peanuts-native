// SPDX-License-Identifier: GPL-3.0-only
//! What the tests of the C side look at (`tests/native/fs_host.h`). Not in the Android host.

use super::mounts::{CHANGES, TABLE};
use super::{lock, save};
use std::ffi::c_int;
use std::sync::atomic::Ordering::SeqCst;

/// As after a restart of the game: nothing is mounted.
#[unsafe(no_mangle)]
extern "C" fn pn_test_fs_restart() {
    let mut paths = lock(&TABLE);
    let _changes = lock(&CHANGES);
    *paths = None;
    save::TXNS.iter().for_each(save::Txn::clear);
}

/// Whether a lookup would have to wait.
#[unsafe(no_mangle)]
extern "C" fn pn_test_fs_paths_free() -> c_int {
    c_int::from(TABLE.try_lock().is_ok())
}

/// How many entries the mount table has, free ones too.
#[unsafe(no_mangle)]
extern "C" fn pn_test_fs_entries() -> c_int {
    lock(&TABLE).as_ref().map_or(0, |t| t.mounts.len() as c_int)
}

#[unsafe(no_mangle)]
extern "C" fn pn_test_fs_commits() -> u64 {
    save::COMMITS.load(SeqCst)
}
