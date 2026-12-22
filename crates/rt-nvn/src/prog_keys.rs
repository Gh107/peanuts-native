// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A program's stage keys in the host's side table (`engine/gfx/nvn/nvn_program.c` "Programs"): which record a program
//! object finds, and who may drop it. The table and its lock are the caller's.
//!
//! The record is found by the program's serial, which `nvnProgramSetShaders` gives and a copy of the `NVNprogram`
//! carries, not by the object's address: a game may copy its program objects after `SetShaders` and draw with the copies
//! (Ori and the Will of the Wisps, Unity 2018.4), and a copy found no keys by address. It then made them from a control
//! section the game had reused: 32 vertex shaders got keys no split has, a black picture. The record holds the object
//! `SetShaders` ran on (its owner); a `Finalize` or a new `SetShaders` of another object, a copy, leaves the record to the
//! owner, which may still draw with it.

use std::ffi::c_void;

/// The side table's key for a serial: never 0 (the pointer map's empty slot) nor 1 (its tombstone); serials start at 1.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_prog_id(serial: u64) -> *const c_void {
    std::ptr::without_provenance(serial.wrapping_add(2) as usize)
}

/// Whether the program object `p` may drop the record its serial finds: the owner may, and so may anyone when it has none
/// (keys a frame capture set). Only the addresses are compared.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_prog_may_drop(owner: *const c_void, p: *const c_void) -> bool {
    owner.is_null() || owner == p
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::ptr;

    #[derive(Clone)]
    struct Prog {
        serial: u64,
    }

    fn addr(p: &Prog) -> *const c_void {
        ptr::from_ref(p).cast()
    }

    /// The rules over a table of its own, as `nvn_program.c` runs them over its pointer map: id to (owner, key).
    #[derive(Default)]
    struct Table {
        records: HashMap<*const c_void, (*const c_void, u64)>,
        serials: u64,
    }

    impl Table {
        fn key(&self, p: &Prog) -> Option<u64> {
            Some(self.records.get(&pn_nvn_prog_id(p.serial))?.1)
        }

        /// `pk_drop`
        fn drop(&mut self, p: &Prog) {
            let id = pn_nvn_prog_id(p.serial);
            if let Some(&(owner, _)) = self.records.get(&id)
                && pn_nvn_prog_may_drop(owner, addr(p))
            {
                self.records.remove(&id);
            }
        }

        /// `nvnProgramSetShaders`: the old serial's record goes, a new serial, its keys made and owned here.
        fn set_shaders(&mut self, p: &mut Prog, key: u64) {
            self.drop(p);
            self.serials += 1;
            p.serial = self.serials;
            self.records
                .insert(pn_nvn_prog_id(p.serial), (addr(p), key));
        }
    }

    #[test]
    fn an_id_is_never_a_reserved_key_of_the_pointer_map() {
        for s in 1..1000 {
            let id = pn_nvn_prog_id(s);
            assert!(id.addr() > 1, "serial {s}");
            assert_ne!(id, pn_nvn_prog_id(s + 1), "serial {s}");
        }
        assert_eq!(pn_nvn_prog_id(0).addr(), 2);
    }

    #[test]
    fn a_copy_finds_the_keys_and_leaves_them_to_the_owner() {
        let mut t = Table::default();
        let mut a = Prog { serial: 0 };
        t.set_shaders(&mut a, 0xa1);
        let b = a.clone();
        assert_eq!(t.key(&b), Some(0xa1), "the Ori black picture");

        t.drop(&b);
        assert_eq!(t.key(&a), Some(0xa1), "finalizing a copy");

        // a new SetShaders on a copy gives the copy its own serial
        let mut c = a.clone();
        t.set_shaders(&mut c, 0xc1);
        assert_eq!((t.key(&c), t.key(&a)), (Some(0xc1), Some(0xa1)));

        // a new SetShaders on the owner drops its old serial's record: copies made before find none
        let d = a.clone();
        t.set_shaders(&mut a, 0xa2);
        assert_eq!((t.key(&a), t.key(&d)), (Some(0xa2), None));

        t.drop(&a);
        assert_eq!(t.key(&a), None, "finalizing the owner");
        assert_eq!(t.records.len(), 1, "only the copy c's own is left");
    }

    #[test]
    fn anyone_may_drop_a_record_without_an_owner() {
        let mut t = Table::default();
        let e = Prog { serial: 7 };
        t.records.insert(pn_nvn_prog_id(7), (ptr::null(), 0xe1));
        t.drop(&e.clone());
        assert_eq!(t.key(&e), None);
    }
}
