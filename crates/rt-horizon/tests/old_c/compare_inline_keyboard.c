// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/inline_keyboard.rs against the C it was ported from (old_inline_keyboard.h): the same random calls to both, by six keyboards of which four fit, with callbacks that call
// the keyboard again. Built and run by tests/test_inline_keyboard_old_c.py.
#include <stdlib.h>
#include "old_inline_keyboard.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

static PnIkb table[PN_IKB_MAX];
static int side;   // 0 the old C, 1 Rust: whose calls run now
// What the callbacks were given, by side: which one, and a sum of its text argument
static struct { int n; struct { int what; uint64_t sum; } call[16]; } seen[2];
static long told[8], full, both, reentered;
static int again; static const void *again_kb;   // what the next callback does: 1 Appear, 2 Disappear, 3 Finalize

static void rust_appear(const void *kb, int32_t max, int delay) { pn_hz_ikb_appear(table, kb, max, delay); }
static void note(int what, const void *arg, size_t size) {
    uint64_t sum = 14695981039346656037ull;
    for (size_t i = 0; i < size; i++) sum = (sum ^ ((const uint8_t *)arg)[i]) * 1099511628211ull;
    int n = seen[side].n++;
    if (n < 16) { seen[side].call[n].what = what; seen[side].call[n].sum = sum; }
    told[what]++;
    if (n || !again) return;   // the first callback of a Calc only
    reentered++;
    if (again == 1) { if (side) rust_appear(again_kb, 9, 1); else old_appear(again_kb, 9, 2); }
    if (again == 2) { if (side) pn_hz_ikb_disappear(table, again_kb); else old_disappear(again_kb); }
    if (again == 3) { if (side) pn_hz_ikb_finalize(table, again_kb); else old_fin(again_kb); }
}
static void on_cancel(void) { note(0, NULL, 0); }
static void on_fin_init(void) { note(1, NULL, 0); }
static void on_released(void) { note(2, NULL, 0); }
static void on_finished(void) { note(3, NULL, 0); }
static void on_enter(const PnIkbText *a) { note(4, a, sizeof *a); }
static void on_changed(const PnIkbText *a) { note(5, a, sizeof *a); }
static void on_enter_u8(const PnIkbTextUtf8 *a) { note(6, a, sizeof *a); }
static void on_changed_u8(const PnIkbTextUtf8 *a) { note(7, a, sizeof *a); }

// Calc as hle_swkbd.c has it now, without Appear's answer (c.answer), which the old C did not give
static int rust_calc(const void *kb, int typed, const char *text) {
    PnIkbCalc c; pn_hz_ikb_calc(table, kb, &c);
    if (c.fin_init) c.fin_init();
    if (c.released) c.released();
    if (c.finished) c.finished();
    if (!c.ask) return pn_hz_ikb_state(table, kb);
    int r = c.takes_text ? typed : 0;
    pn_hz_ikb_closed(table, kb);
    if (r <= 0) { if (c.cancel) c.cancel(); return 1; }
    static PnIkbText a; static PnIkbTextUtf8 a8;
    pn_hz_ikb_text(text, c.max_len, &a, &a8);
    if (c.utf8) {
        if (c.changed_u8) c.changed_u8(&a8);
        if (c.enter_u8) c.enter_u8(&a8);
    } else {
        if (c.changed) c.changed(&a);
        if (c.enter) c.enter(&a);
    }
    return 1;
}

static void type(char *out, unsigned n) {   // at most n bytes, most of them whole characters
    static const char *const some[] = {"a", "\xc3\xa9", "\xe5\x90\x8d", "\xf0\x9f\x98\x80", "\xff"};
    unsigned i = 0;
    for (;;) { const char *c = some[R(5)]; unsigned k = (unsigned)strlen(c); if (i + k > n) break; memcpy(out + i, c, k); i += k; }
    out[i] = 0;
}
#define SET(field, fn) do { int on = R(4) != 0; int a = ikb_slot(kb), b = pn_hz_ikb_place(table, kb); SAME(a == b, "call %ld: place %d %d", call, a, b); if (a < 0) { full++; break; } \
    g_ikb[a].field = on ? (void *)fn : NULL; table[b].field = on ? fn : NULL; } while (0)

int main(void) {
    static uint8_t object[7][16]; static char text[1507];
    for (long call = 0; call < 6000000; call++) {
        const void *kb = object[R(R(40) ? 4 : 6)]; int a, b;
        switch (R(20)) {
        case 0: old_init(kb); a = pn_hz_ikb_place(table, kb); if (a >= 0) table[a].fin_init_due = 1; break;
        case 1: if (!R(4)) { old_fin(kb); pn_hz_ikb_finalize(table, kb); } break;
        case 2: SET(cancel, on_cancel); break;
        case 3: SET(fin_init, on_fin_init); break;
        case 4: SET(released, on_released); break;
        case 5: SET(finished, on_finished); break;
        case 6: SET(enter, on_enter); break;
        case 7: SET(changed, on_changed); break;
        case 8: SET(enter_u8, on_enter_u8); break;
        case 9: SET(changed_u8, on_changed_u8); break;
        case 10: a = ikb_slot(kb); b = pn_hz_ikb_place(table, kb); if (a >= 0 && b >= 0) g_ikb[a].utf8_mode = table[b].utf8_mode = (int)R(2); break;
        case 11: case 12: { int32_t max = R(3) ? (int32_t)R(30) - 3 : (int32_t)R(600); int delay = R(3) ? 1 : 1 + (int)R(4); old_appear(kb, max, delay < 2 ? 2 : delay); rust_appear(kb, max, delay); break; }
        case 13: old_disappear(kb); pn_hz_ikb_disappear(table, kb); break;
        case 14: {   // the words' rules stay in C: the same state goes to both
            old_word_guard = (int)R(2); if (R(2)) old_set_words(kb, R(2) ? kb : NULL, (int32_t)R(3) - 1); else old_unset_words(kb);
            b = pn_hz_ikb_place(table, kb); if (b >= 0) { table[b].has_words = g_ikb[b].has_words; table[b].released_due = g_ikb[b].released_due; }
            break;
        }
        default: {
            int typed = (int)R(4) - 1; type(text, R(50) ? R(40) : 1506);
            again = R(6) ? 0 : 1 + (int)R(3); again_kb = R(3) ? kb : object[R(6)];
            memset(seen, 0, sizeof seen);
            side = 0; a = old_calc(kb, typed, text);
            side = 1; b = rust_calc(kb, typed, text);
            SAME(a == b, "call %ld: Calc %d %d", call, a, b);
            SAME(!memcmp(&seen[0], &seen[1], sizeof seen[0]), "call %ld: the callbacks", call);
            both += seen[0].n > 1;
        }
        }
        for (int i = 0; i < PN_IKB_MAX; i++) {
            const PnIkb *n = &table[i];
#define EQ(f) (g_ikb[i].f == n->f)
#define EQF(f) ((void *)g_ikb[i].f == (void *)n->f)
            SAME(EQ(kb) && EQ(pending) && EQ(fin_init_due) && EQ(released_due) && EQ(finished_due) && EQ(has_words) && EQ(utf8_mode) && EQ(max_len) && EQ(state) && EQF(cancel) && EQF(fin_init)
                 && EQF(released) && EQF(finished) && EQF(enter) && EQF(changed) && EQF(enter_u8) && EQF(changed_u8), "call %ld: keyboard %d", call, i);
        }
    }
    for (int i = 0; i < 8; i++) if (!told[i]) { printf("callback %d was never made\n", i); failed++; }
    if (!full || !both || !reentered) { printf("a state was never reached: %ld %ld %ld\n", full, both, reentered); failed++; }
    printf("inline keyboard: %s\n", failed ? "FAILED" : "as the old C");
    return failed != 0;
}
