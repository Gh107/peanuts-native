// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on the C implementation in engine/gfx/nvn/nvn_progsnap.h.
//! A queue's program bindings: what a stage is bound to from its bind until another one takes its place, submissions later.
//!
//! A `BindProgram` record names a copy of the program ([`crate::programs`]), and when the host keeps no more copies it carries one
//! itself, in the game's command memory. The game reuses that memory once the submission's fence has passed, while the queue draws on
//! without binding again. So the queue binds a copy it owns, one for each bind, shared by the stages that bind binds. Its pool has
//! more slots than there are bindings, so one is always free: a slot no binding names.

use rt_ir::objects::{PnNvnProgram, PnNvnProgramCopy};

/// Whether the replay may read the stages of the program at `p`: an initialized object or a copy of one. Anything else is memory
/// the game finalized or reused (Assassin's Creed Brotherhood finalizes programs during play).
///
/// # Safety
/// `p` must be null or readable as a program.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_is_program(p: *const PnNvnProgram) -> bool {
    // SAFETY: the caller's contract. Only the magic is read: the rest may be anything.
    !p.is_null()
        && matches!(
            unsafe { (*p).magic },
            PnNvnProgram::MAGIC | PnNvnProgram::COPY_MAGIC
        )
}

/// What the queue binds for the program `p` of a record: its own copy of it, in a slot of `pool` that none of the `bound` bindings
/// names. A `p` that is no record's copy (the object itself, which a finalize unbinds, or null) is bound as it is.
///
/// # Safety
/// `pool` must hold `slots` copies and `bindings` `bound` pointers; `p` must be null or a program, the one in a `PnNvnProgramCopy`
/// if it has that magic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_own(
    pool: *mut PnNvnProgramCopy,
    slots: u32,
    bindings: *const *const PnNvnProgram,
    bound: u32,
    p: *const PnNvnProgram,
) -> *const PnNvnProgram {
    // SAFETY: the caller's contract.
    if p.is_null() || unsafe { (*p).magic } != PnNvnProgram::COPY_MAGIC {
        return p;
    }
    // SAFETY: as above.
    let bindings = unsafe { std::slice::from_raw_parts(bindings, bound as usize) };
    let free = (0..slots as usize)
        .map(|i| pool.wrapping_add(i))
        .find(|slot| !bindings.contains(&slot.cast_const().cast()));
    let Some(slot) = free else {
        return p; // not reached: there are more slots than bindings
    };
    // SAFETY: a slot of the pool and a whole copy, as above. `p` may be a slot itself, but then a bound one or this one.
    unsafe { slot.copy_from(p.cast(), 1) };
    slot.cast_const().cast()
}

/// The binding `b` of a queue's state after the whole state was copied to another place: the same slot in the pool there, `to`, if it
/// named one of the old pool, `from`.
///
/// # Safety
/// `from` and `to` must be pools of `slots` copies. None of them is read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_moved(
    b: *const PnNvnProgram,
    from: *const PnNvnProgramCopy,
    to: *const PnNvnProgramCopy,
    slots: u32,
) -> *const PnNvnProgram {
    let slot = b.addr().wrapping_sub(from.addr()) / size_of::<PnNvnProgramCopy>();
    if slot < slots as usize {
        to.wrapping_add(slot).cast()
    } else {
        b
    }
}

/// Whether a queue's binding `b` goes when the program object `finalized` is finalized: a binding of the object itself, or a copy with
/// the serial the finalize retires. `serial` is 0 when it retires none: the object was a copy the game made, and the owner of the
/// serial may still draw with the binding (Ori and the Will of the Wisps, [`crate::programs::pn_nvn_prog_owns`]).
///
/// # Safety
/// `b` must be null, `finalized` or readable as a program. `finalized` is only compared.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_prog_unbinds(
    b: *const PnNvnProgram,
    finalized: *const PnNvnProgram,
    serial: u64,
) -> bool {
    if b.is_null() || b == finalized {
        return !b.is_null();
    }
    // SAFETY: the caller's contract.
    serial != 0 && unsafe { (*b).magic == PnNvnProgram::COPY_MAGIC && (*b).serial == serial }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_ir::objects::PnNvnShaderData;
    use std::ptr;

    const BINDINGS: usize = 9;
    const SLOTS: usize = 10;

    fn copy(magic: u32, serial: u64) -> PnNvnProgramCopy {
        let sd = PnNvnShaderData {
            data: 0x40_4555_4e00,
            control: ptr::without_provenance(0x1000),
        };
        PnNvnProgramCopy {
            p: PnNvnProgram {
                magic,
                nstage: 2,
                sd: [sd; 6],
                serial,
            },
            key: [[serial as u8; 8]; 6],
            ok: 0b11,
        }
    }

    fn made(serial: u64) -> PnNvnProgramCopy {
        copy(PnNvnProgram::COPY_MAGIC, serial)
    }

    /// A pointer to the whole copy, as a record has it.
    fn program(c: &PnNvnProgramCopy) -> *const PnNvnProgram {
        ptr::from_ref(c).cast()
    }

    /// As the replay's `vka_dstate`.
    struct Queue {
        bound: [*const PnNvnProgram; BINDINGS],
        pool: Box<[PnNvnProgramCopy; SLOTS]>,
    }

    impl Queue {
        fn new() -> Self {
            Self {
                bound: [ptr::null(); BINDINGS],
                pool: Box::new([copy(0, 0); SLOTS]),
            }
        }

        fn bind(&mut self, p: *const PnNvnProgram, which: impl IntoIterator<Item = usize>) {
            // SAFETY: the queue's own arrays, and a program of the test's.
            let own = unsafe {
                pn_nvn_prog_own(
                    self.pool.as_mut_ptr(),
                    SLOTS as u32,
                    self.bound.as_ptr(),
                    BINDINGS as u32,
                    p,
                )
            };
            which.into_iter().for_each(|i| self.bound[i] = own);
        }

        fn slot(&self, i: usize) -> Option<usize> {
            (0..SLOTS).find(|&s| ptr::addr_eq(&self.pool[s], self.bound[i]))
        }

        fn serial(&self, i: usize) -> u64 {
            // SAFETY: bound to a program that lives.
            unsafe { (*self.bound[i]).serial }
        }
    }

    #[test]
    fn a_binding_outlives_the_record_that_made_it() {
        let mut q = Queue::new();
        let mut record = made(7);
        q.bind(program(&record), 0..5);
        assert!(q.slot(0).is_some() && (1..5).all(|i| q.bound[i] == q.bound[0]));
        record = copy(0xCCCC_CCCC, 0xCCCC); // the game's next commands
        assert_ne!(record.p.magic, q.pool[q.slot(0).unwrap()].p.magic);
        let own = &q.pool[q.slot(0).unwrap()];
        assert_eq!((own.p.serial, own.p.nstage, own.ok), (7, 2, 0b11));
        assert_eq!(own.key, [[7; 8]; 6], "the keys come along");
        // A later bind of one stage leaves the others.
        q.bind(program(&made(11)), [0]);
        assert_eq!((q.serial(0), q.serial(1)), (11, 7));
    }

    #[test]
    fn every_binding_can_have_a_copy_of_its_own() {
        let mut q = Queue::new();
        for round in 0..3 {
            for i in 0..BINDINGS {
                q.bind(program(&made(100 * round + i as u64)), [i]);
            }
            let mut slots: Vec<_> = (0..BINDINGS).map(|i| q.slot(i).unwrap()).collect();
            slots.sort_unstable();
            slots.dedup();
            assert_eq!(slots.len(), BINDINGS);
            assert!((0..BINDINGS).all(|i| q.serial(i) == 100 * round + i as u64));
        }
    }

    #[test]
    fn what_is_no_copy_is_bound_as_it_is() {
        let mut q = Queue::new();
        let object = copy(PnNvnProgram::MAGIC, 5);
        q.bind(program(&object), [0]);
        assert_eq!(q.bound[0], program(&object));
        q.bind(ptr::null(), [0]);
        assert!(q.bound[0].is_null());
    }

    #[test]
    fn a_moved_state_names_its_own_pool() {
        let mut from = Queue::new();
        let object = copy(PnNvnProgram::MAGIC, 5);
        for i in 0..7 {
            from.bind(program(&made(i as u64)), [i]);
        }
        from.bind(program(&object), [7]);
        let mut to = Queue {
            bound: from.bound,
            pool: from.pool.clone(),
        };
        for b in &mut to.bound {
            // SAFETY: two pools of that many slots.
            *b = unsafe {
                pn_nvn_prog_moved(*b, from.pool.as_ptr(), to.pool.as_ptr(), SLOTS as u32)
            };
        }
        let slots = |q: &Queue| (0..7).map(|i| q.slot(i).unwrap()).collect::<Vec<_>>();
        assert_eq!(slots(&to), slots(&from));
        assert_eq!(to.bound[7], program(&object), "no copy of the pool");
        assert!(to.bound[8].is_null());
        // One past the pool's end is not in it.
        let past = from.pool.as_ptr_range().end.cast::<PnNvnProgram>();
        // SAFETY: as above.
        let moved =
            unsafe { pn_nvn_prog_moved(past, from.pool.as_ptr(), to.pool.as_ptr(), SLOTS as u32) };
        assert_eq!(moved, past);
    }

    #[test]
    fn a_finalize_drops_the_object_and_the_serial_it_retires() {
        let (of_7, object) = (made(7), copy(PnNvnProgram::MAGIC, 7));
        let (of_7, object) = (program(&of_7), program(&object));
        // SAFETY: programs of the test's, or null.
        let goes = |b, serial| unsafe { pn_nvn_prog_unbinds(b, object, serial) };
        assert!(goes(of_7, 7), "the owner's finalize");
        assert!(!goes(of_7, 0), "the finalize of a copy of the object");
        assert!(!goes(of_7, 8), "another serial");
        assert!(goes(object, 0), "the object itself");
        assert!(!goes(ptr::null(), 7), "nothing is bound");
        let other = copy(PnNvnProgram::MAGIC, 7);
        assert!(!goes(program(&other), 7), "another object, no copy");
        // SAFETY: null is nothing bound, also when nothing is what was finalized.
        assert!(!unsafe { pn_nvn_prog_unbinds(ptr::null(), ptr::null(), 0) });
    }

    #[test]
    fn finalized_memory_is_no_program() {
        // SAFETY: programs of the test's, or null.
        let is = |p| unsafe { pn_nvn_prog_is_program(p) };
        assert!(is(program(&copy(PnNvnProgram::MAGIC, 1))) && is(program(&made(1))));
        assert!(!is(program(&copy(0, 1))) && !is(ptr::null()));
    }
}
