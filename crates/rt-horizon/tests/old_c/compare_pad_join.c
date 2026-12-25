// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/pad_slots.rs and pad_join.rs against the C they were ported from (old_pad_slots.h, old_pad_join.h): random calls, the answer and the whole state
// compared after each. It also fails when a kind of answer was never seen. Built and run by tests/test_pad_join_old_c.py.
#include <stdlib.h>
#include "old_pad_join.h"
#include "pn_horizon.h"
static uint64_t rs = 88172645463325252ull;
static uint32_t rnd(uint32_t n) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return (uint32_t)((rs >> 11) % n); }
static long nf, checks;
#define SAME(a, b) do { long long a_ = (long long)(a), b_ = (long long)(b); checks++; if (a_ != b_ && nf++ < 10) \
    printf("FAIL line %d: %s: C %lld, Rust %lld\n", __LINE__, #b, a_, b_); } while (0)
enum { KEPT_NAME, NINTH, TRADED, FILLED, FILLED_LATEST, BACK, SWAPPED, CUT_NAME, JOINED, KEPT_1, TOUCH, ENDED, CANCELED, MOVED_UP, KEYS_FULL, COLOURS, TEXTS, SEEN };
static const char *const seen_name[SEEN] = {"a name's slot kept", "a ninth controller", "player 1 traded", "a slot filled", "filled by the last press", "a device come back", "a swap", "a name cut",
    "joined", "player 1 kept", "the screen's button", "ended", "canceled", "players moved up", "every place for keys taken", "colours", "texts"};
static long seen[SEEN];

static char pads[24];   // the controllers are their addresses
static const void *any(uint32_t n) { uint32_t i = rnd(n + 1); return i ? &pads[i - 1] : NULL; }

static void same_slots(const pad_slots *c, const PnPadSlots *r) {
    for (int i = 0; i < DM_PLAYERS; i++) {
        SAME((intptr_t)c->owner[i], (intptr_t)r->owner[i]); SAME(c->pressed[i], r->pressed[i]); SAME(0, strcmp(c->last[i], r->last[i]));
    }
}
static void slots(void) {
    static char names[8][100] = {"", "Xbox", "DualSense", "Pro Controller", "8BitDo"};
    memset(names[5], 'a', 63); memset(names[6], 'a', 64); memset(names[7], 'a', 99);   // the longest that fits, and two that are cut
    for (int run = 0; run < 20000; run++) {
        pad_slots c; PnPadSlots r; memset(&c, 0, sizeof c); memset(&r, 0, sizeof r);
        uint64_t cs[DM_PLAYERS], since[DM_PLAYERS]; for (int i = 0; i < DM_PLAYERS; i++) cs[i] = since[i] = rnd(50);
        uint32_t npads = 2 + rnd(14);
        for (int step = 0; step < 60; step++) {
            const void *o = any(npads); uint32_t nm = rnd(9); const char *name = nm < 8 ? names[nm] : NULL;
            int cf = 7, a = (int)rnd(12) - 2, b = (int)rnd(12) - 2; int32_t rf = 7;
            switch (rnd(8)) {
            case 0: case 1: {
                int was = pad_slot_of(&c, o), p = pad_slot_take(&c, o, name); SAME(p, pn_hz_slot_take(&r, o, name));
                seen[NINTH] += o && p < 0; seen[KEPT_NAME] += was < 0 && p > 0 && !c.owner[0]; seen[CUT_NAME] += was < 0 && p >= 0 && nm >= 6 && nm < 8; break; }
            case 2: SAME(pad_slot_free(&c, o), pn_hz_slot_free(&r, o)); break;
            case 3: { uint64_t t = rnd(20); pad_slot_press(&c, o, t); pn_hz_slot_press(&r, o, t); break; }
            case 4: SAME(pad_slot_first(&c, o, name, &cf), pn_hz_slot_first(&r, o, name, &rf)); SAME(cf, rf); seen[TRADED] += cf > 0; break;
            case 5: { uint32_t usable = rnd(256); const void *only = rnd(2) ? o : NULL; int to = pad_slot_fill(&c, usable, only, &cf);
                SAME(to, pn_hz_slot_fill(&r, usable, only, &rf)); SAME(cf, rf); seen[FILLED] += to >= 0; seen[FILLED_LATEST] += to >= 0 && !only && c.pressed[to]; break; }
            case 6: { uint64_t now = rnd(60), window = rnd(30); int q = pad_slot_back(&c, a, cs, now, window); SAME(q, pn_hz_slot_back(&r, a, since, now, window));
                SAME(0, memcmp(cs, since, sizeof cs)); seen[BACK] += q >= 0; break; }
            default: pad_slot_swap(&c, a, b); pn_hz_slot_swap(&r, a, b); seen[SWAPPED] += a >= 0 && b >= 0 && a < 8 && b < 8 && a != b; break;
            }
            SAME(pad_slot_mask(&c), pn_hz_slot_mask(&r)); SAME(pad_slot_of(&c, o), pn_hz_slot_of(&r, o)); same_slots(&c, &r);
        }
    }
    pad_slots c; PnPadSlots r; memset(&c, 0, sizeof c); memset(&r, 0, sizeof r);   // the answers a caller does not want
    SAME(pad_slot_first(&c, pads, "x", NULL), pn_hz_slot_first(&r, pads, "x", NULL)); SAME(pad_slot_fill(&c, 2, NULL, NULL), pn_hz_slot_fill(&r, 2, NULL, NULL)); same_slots(&c, &r);
}

static void same_arg(const ctrl_arg *c, const PnJoinArg *r) {
    SAME(c->min, r->min); SAME(c->max, r->max); SAME(c->take_over, r->take_over); SAME(c->left_justify, r->left_justify); SAME(c->permit_dual, r->permit_dual);
    SAME(c->single, r->single); SAME(c->color_on, r->color_on); SAME(c->text_on, r->text_on);
    SAME(0, memcmp(c->color, r->color, sizeof c->color)); SAME(sizeof c->text, sizeof r->text); SAME(0, memcmp(c->text, r->text, sizeof c->text));
}
static void same_join(const pad_join *c, const PnPadJoin *r) {
    SAME(c->max, r->max); SAME(c->min, r->min); SAME(c->done, r->done); SAME(c->provisional, r->provisional); SAME((intptr_t)c->keep, (intptr_t)r->keep);
    for (int i = 0; i < DM_PLAYERS; i++) SAME((intptr_t)c->player[i], (intptr_t)r->player[i]);
    for (int i = 0; i < JOIN_KEYS; i++) { SAME((intptr_t)c->k[i].o, (intptr_t)r->keys[i].owner); if (c->k[i].o) { SAME(c->k[i].l, r->keys[i].l); SAME(c->k[i].r, r->keys[i].r); } }
    SAME(pad_join_count(c), pn_hz_join_count(r)); SAME(pad_join_can_end(c), pn_hz_join_can_end(r));
}
static void join(void) {
    static const uint64_t buttons[] = {DM_BTN_L, DM_BTN_R, DM_BTN_L, DM_BTN_R, DM_BTN_L, DM_BTN_R, DM_BTN_A, DM_BTN_B, 1u << 2, DM_BTN_L | DM_BTN_R, 0, 1ull << 63};
    enum { NB = sizeof buttons / sizeof *buttons };
    SAME(CTRL_ARG_SIZE, PN_JOIN_ARG_SIZE); SAME(JOIN_KEYS, PN_JOIN_KEYS);
    for (int run = 0; run < 40000; run++) {
        // the argument in a block of its own size: 0x28 bytes when it has no texts, as an older SDK's (a sanitizer build sees a read past it)
        int texts = !rnd(4); size_t size = texts ? PN_JOIN_ARG_SIZE : 0x28; uint8_t *b = malloc(size);
        for (size_t i = 0; i < size; i++) b[i] = (uint8_t)rnd(256);
        b[0] = (uint8_t)(rnd(12) - 2); b[1] = (uint8_t)(rnd(12) - 1); for (int i = 2; i < 7; i++) b[i] = (uint8_t)(rnd(3) * (i != 5 || !rnd(6))); b[0x27] = (uint8_t)texts;
        ctrl_arg ca; ctrl_arg_parse(&ca, run ? b : NULL); PnJoinArg ra = pn_hz_join_arg(run ? b : NULL); same_arg(&ca, &ra); free(b);
        seen[COLOURS] += ca.color_on; seen[TEXTS] += ca.text_on;
        uint32_t npads = 2 + rnd(22), usable = rnd(3) ? 0xff : rnd(256); int none = !rnd(8);
        const void *held[DM_PLAYERS] = {0}; for (int i = 0; i < DM_PLAYERS; i++) if (rnd(2)) held[i] = &pads[i];   // (a controller is on one player)
        pad_join c; PnPadJoin r; memset(&r, 0xa5, sizeof r);
        pad_join_start(&c, &ca, none ? NULL : held, usable); pn_hz_join_start(&r, &ra, none ? NULL : held, usable); same_arg(&c.a, &r.arg); same_join(&c, &r);
        if (rnd(2)) { const void *o = rnd(4) ? c.player[0] : any(npads); pad_join_keep(&c, o); pn_hz_join_keep(&r, o); same_join(&c, &r); }
        for (int step = 0; step < 80; step++) {
            const void *o = any(npads); int was = c.done;
            switch (rnd(40)) {
            case 0: pad_join_finish(&c); pn_hz_join_finish(&r); break;
            case 1: if (!rnd(6)) { pad_join_cancel(&c); pn_hz_join_cancel(&r); } break;
            case 2: { int first = !pad_join_first(&c, o); SAME(first, pn_hz_join_first(&r, o)); seen[TOUCH] += first; break; }
            case 3: { int p = pad_join_of(&c, o), n = pad_join_count(&c); pad_join_gone(&c, o); pn_hz_join_gone(&r, o); seen[MOVED_UP] += p >= 0 && p < n - 1 && c.a.left_justify; break; }
            default: {
                uint64_t button = buttons[rnd(NB)]; int down = rnd(4) != 0, full = 1, keep = c.keep != NULL && c.provisional;
                for (int i = 0; i < JOIN_KEYS; i++) full &= c.k[i].o && c.k[i].o != o;
                int p = pad_join_key(&c, o, button, down); SAME(p, pn_hz_join_key(&r, o, button, down));
                seen[JOINED] += p >= 0; seen[KEPT_1] += keep && p == 1; seen[KEYS_FULL] += full && o && !was && (button == DM_BTN_L || button == DM_BTN_R); }
            }
            seen[ENDED] += !was && c.done == 1; seen[CANCELED] += !was && c.done == -1;
            SAME(pad_join_first_free(&c, o), pn_hz_join_first_free(&r, o)); same_join(&c, &r);
        }
    }
}
int main(void) {
    slots(); join();
    for (int i = 0; i < SEEN; i++) if (!seen[i]) { printf("FAIL never seen: %s\n", seen_name[i]); nf++; }
    printf("pad_slots.rs, pad_join.rs: %ld comparisons with the old C, %ld different\n", checks, nf);
    return nf != 0;
}
