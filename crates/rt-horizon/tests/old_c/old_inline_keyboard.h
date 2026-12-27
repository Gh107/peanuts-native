// SPDX-License-Identifier: GPL-3.0-only
// The inline keyboard of engine/host/hle_swkbd.c as it was before crates/rt-horizon/src/inline_keyboard.rs, for compare_inline_keyboard.c: copied as it stood without its lock and its log; the
// delay, the word guard and what the player typed are the caller's.
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "pn_horizon.h"
typedef void (*ikb_cb0)(void);
typedef struct { uint16_t str[502]; int32_t length, dic_start, dic_end, cursor; } ikb_str_arg;
_Static_assert(offsetof(ikb_str_arg, length) == 0x3ec && offsetof(ikb_str_arg, cursor) == 0x3f8, "swkbd ChangedStringArg / DecidedEnterArg");
typedef void (*ikb_cb1)(const ikb_str_arg *);
typedef struct { char str[2004]; int32_t length, dic_start, dic_end, cursor; } ikb_str_arg_u8;
_Static_assert(offsetof(ikb_str_arg_u8, length) == 0x7d4 && offsetof(ikb_str_arg_u8, cursor) == 0x7e0, "swkbd ChangedStringArgUtf8 / DecidedEnterArgUtf8");
typedef void (*ikb_cb1_u8)(const ikb_str_arg_u8 *);
static int old_word_guard;
static struct { const void *kb; ikb_cb0 cancel, fin_init, released, finished; ikb_cb1 enter, changed; ikb_cb1_u8 enter_u8, changed_u8; int pending, fin_init_due, released_due, finished_due, has_words, utf8_mode, max_len, state; } g_ikb[4];   // enter_u8, changed_u8, has_words; finished: called on the Calc after Disappear (the keyboard has closed)
static int ikb_slot(const void *kb) {   // the caller holds the lock
    for (int i = 0; i < 4; i++) if (g_ikb[i].kb == kb) return i;
    for (int i = 0; i < 4; i++) if (!g_ikb[i].kb) { g_ikb[i].kb = kb; return i; }
    return -1;
}
static void old_init(const void *kb) {
    int i = ikb_slot(kb); if (i >= 0) g_ikb[i].fin_init_due = 1; }
static void old_fin(const void *kb) {
    for (int i = 0; i < 4; i++) if (g_ikb[i].kb == kb) memset(&g_ikb[i], 0, sizeof g_ikb[i]); }
static void old_appear(const void *kb, int32_t max, int delay) {
    int i = ikb_slot(kb); if (i >= 0) { g_ikb[i].pending = delay; g_ikb[i].state = 3; g_ikb[i].max_len = max > 0 && max <= 500 ? max : 0; } }
static void old_disappear(const void *kb) {
    int i = ikb_slot(kb); if (i >= 0) { g_ikb[i].pending = 0; g_ikb[i].finished_due = 1; if (g_ikb[i].state) g_ikb[i].state = 1; } }
static int old_calc(const void *kb, int typed, const char *typed_text) {
    ikb_cb0 fn = NULL, init = NULL, rel = NULL, fin = NULL; ikb_cb1 enter = NULL, changed = NULL;
    ikb_cb1_u8 enter_u8 = NULL, changed_u8 = NULL;   // UTF-8 callbacks
    int ask = 0, max = 0, u8 = 0;
    int i = ikb_slot(kb);
    if (i >= 0 && g_ikb[i].fin_init_due) { if (!g_ikb[i].state) g_ikb[i].state = 1; if (g_ikb[i].fin_init) { g_ikb[i].fin_init_due = 0; init = g_ikb[i].fin_init; } }
    if (i >= 0 && g_ikb[i].released_due && g_ikb[i].released) { g_ikb[i].released_due = 0; rel = g_ikb[i].released; }
    if (i >= 0 && g_ikb[i].finished_due) { g_ikb[i].finished_due = 0; fin = g_ikb[i].finished; }
    // countdown when ikb_appear_delay > 1; capture UTF-8 callbacks alongside UTF-16
    if (i >= 0 && g_ikb[i].pending > 1) { g_ikb[i].pending--; }
    else if (i >= 0 && g_ikb[i].pending == 1) { g_ikb[i].pending = 0; ask = 1; fn = g_ikb[i].cancel; enter = g_ikb[i].enter; changed = g_ikb[i].changed; enter_u8 = g_ikb[i].enter_u8; changed_u8 = g_ikb[i].changed_u8; u8 = g_ikb[i].utf8_mode; max = g_ikb[i].max_len; }
    if (init) init();   // guest code, called on the guest thread that called Calc (as on hardware)
    if (rel) rel();
    if (fin) fin();
    if (!ask) return i >= 0 ? g_ikb[i].state : 0;
    const char *text = typed_text; int r = 0;
    if (enter || enter_u8) r = typed;
    if (g_ikb[i].kb == kb) g_ikb[i].state = 1;   // the keyboard closes once the text is decided or cancelled
    if (r <= 0) { if (fn) fn(); return 1; }
    static ikb_str_arg a; memset(&a, 0, sizeof a);   // one keyboard request at a time; static keeps 1 KB off the guest stack
    size_t n = pn_hz_swkbd_utf16(text, max > 0 ? (size_t)max : 500, a.str, 502);
    a.length = (int32_t)n; a.cursor = (int32_t)n;
    // dispatch only the UTF-8 or UTF-16 callback set based on SetUtf8Mode
    if ((changed_u8 || enter_u8) && (u8 || (!changed && !enter))) {
        static ikb_str_arg_u8 a8; memset(&a8, 0, sizeof a8);
        pn_hz_swkbd_utf8(a.str, n, a8.str, sizeof a8.str);
        a8.length = (int32_t)n; a8.cursor = (int32_t)n;
        if (changed_u8) changed_u8(&a8);
        if (enter_u8) enter_u8(&a8);
    } else {
        if (changed) changed(&a);
        if (enter) enter(&a);
    }
    return 1;
}
static void old_set_words(const void *kb, const void *words, int32_t count) {
    int i = ikb_slot(kb);
    if (i >= 0) {
        if (words && count > 0) g_ikb[i].has_words = 1;
        else { if (old_word_guard && g_ikb[i].has_words) g_ikb[i].released_due = 1; g_ikb[i].has_words = 0; }
    }
    }
static void old_unset_words(const void *kb) {
    int i = ikb_slot(kb);
    if (i >= 0 && (!old_word_guard || g_ikb[i].has_words)) { g_ikb[i].has_words = 0; g_ikb[i].released_due = 1; }
    }
