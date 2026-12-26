// SPDX-License-Identifier: GPL-3.0-only
// The font engines' owners of engine/host/hle_fontll.c as they were in C, for compare_font_engines.c. Not built into any host. The lock, the wait itself and the log are
// left out: font_ask is one turn of font_enter's loop, and a wait is what is counted before it and after it.
#pragma once
#include <stdint.h>
#include <stddef.h>
#define FONT_ENG_SLOTS 64
typedef struct { void *self; uint64_t owner; int inside, waiters; } font_eng_t;
static font_eng_t font_eng[FONT_ENG_SLOTS];
static int font_eng_n;
static unsigned font_eng_waits, font_eng_takes;
static int old_held, old_woke;   // dm_core_excl_held as the call left it; whether it woke the waiters

static void font_release_locked(uint64_t me) {
    int still = 0, woke = 0;
    for (int i = 0; i < font_eng_n; i++) {
        font_eng_t *e = &font_eng[i];
        if (!e->self || e->owner != me) continue;
        if (e->inside) { still = 1; continue; }   // an engine call that itself makes an SVC (an allocator's mutex) keeps its engine
        e->owner = 0; woke |= e->waiters;
    }
    old_held = still;
    old_woke = woke != 0;
}
static font_eng_t *font_slot(void *self) {   // NULL when the table is full
    font_eng_t *free_slot = NULL;
    for (int i = 0; i < font_eng_n; i++) {
        if (font_eng[i].self == self) return &font_eng[i];
        if (!font_eng[i].self && !free_slot) free_slot = &font_eng[i];
    }
    if (!free_slot && font_eng_n < FONT_ENG_SLOTS) free_slot = &font_eng[font_eng_n++];
    if (free_slot) *free_slot = (font_eng_t){.self = self};
    return free_slot;
}
enum { OLD_ENTER, OLD_TAKE, OLD_WAIT_CALL, OLD_WAIT_OWNER };
static int font_ask(font_eng_t *e, uint64_t me, int (*excl_wait)(uint64_t), unsigned *say) {
    int took = OLD_ENTER; *say = 0;
    if (e->owner && e->owner != me) {
        int in_call = e->inside > 0;
        if (!in_call && !excl_wait(e->owner)) {   // free between two calls for this thread: it takes the engine over
            unsigned n = ++font_eng_takes;
            if (!(n & (n - 1))) *say = n;
            took = OLD_TAKE;
        } else {
            unsigned n = ++font_eng_waits;
            if (!(n & (n - 1))) *say = n;
            return in_call ? OLD_WAIT_CALL : OLD_WAIT_OWNER;
        }
    }
    e->owner = me; e->inside++;
    return took;
}
static void font_leave(font_eng_t *e, int finalized) {
    old_woke = 0;
    if (!--e->inside) {
        if (e->waiters) old_woke = 1;
        else if (finalized) e->self = NULL, e->owner = 0;
    }
}
