// A queue's program bindings. A BindProgram record names a copy of the program that the host keeps (crates/rt-nvn/src/programs.rs), or carries one when the host keeps
// no more. Free of locks, so engine/host/tests/t_nvn_progsnap.c can check it
#pragma once
#include "nvn_obj.h"
#include "../../include/pn_nvn.h"

#define PROG_MAGIC MAGIC('P', 'R', 'O', 'G')        // nvnProgramInitialize
#define PROG_SNAP_MAGIC MAGIC('P', 'R', 'G', 'S')   // a copy of an initialized program
// Whether the replay may read p's stages: an initialized program object or a record's copy. Anything else is memory the game finalized or reused
static inline int nvn_prog_is_program(const prog_t *p) { return p && (p->magic == PROG_MAGIC || p->magic == PROG_SNAP_MAGIC); }
// A queue's own copy of a record's program (vka_dstate.pown; vka_dstate.c vka_state_op OP_BIND_PROGRAM). A record lives in the game's command memory, which the game
// reuses once the submission's fence has passed, while a queue's bindings last into later submissions that draw without binding again: so the queue binds a copy it
// owns. refs: the queue's n bindings; pool: npool > n slots, so one is always free (a slot no binding names). One copy per bind, shared by the stages that bind binds.
// p that is no record's copy (the program object itself, which a finalize unbinds, or NULL) is bound as it is
static inline const prog_t *nvn_prog_own(prog_snap_t *pool, unsigned npool, const prog_t *const *refs, unsigned n, const prog_t *p) {
    if (!p || p->magic != PROG_SNAP_MAGIC) return p;
    for (unsigned k = 0; k < npool; k++) {
        unsigned i = 0; while (i < n && refs[i] != &pool[k].p) i++;
        if (i == n) { memcpy(&pool[k], (const prog_snap_t *)p, sizeof pool[k]); return &pool[k].p; }
    }
    return p;   // (npool > n: not reached)
}
// A binding b of a queue state that was copied whole from one whose pool is from: the same slot in the copy's own pool to (vka_exec.c, after each struct copy)
static inline const prog_t *nvn_prog_moved(const prog_t *b, const prog_snap_t *from, prog_snap_t *to, unsigned npool) {
    uintptr_t a = (uintptr_t)b, lo = (uintptr_t)from, hi = (uintptr_t)(from + npool);
    return a >= lo && a < hi ? &to[(a - lo) / sizeof *from].p : b;
}
// Whether a queue's binding b goes when the program object fin is finalized (vka_exec.c prog_unbind): a binding of that object, or a record's copy of the serial the
// finalize retires (serial: fin's serial when fin owns its keys, pn_nvn_prog_owns; 0 for a copy of the object, whose owner may still draw with the binding)
static inline int nvn_prog_bound_gone(const prog_t *b, const prog_t *fin, uint64_t serial) {
    return b && (b == fin || (serial && b->magic == PROG_SNAP_MAGIC && b->serial == serial));
}
