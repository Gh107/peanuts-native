// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-scheduler/src/pads.rs against the C rules it was ported from (old_pads.h): every state of the players (operation mode, styles set or not, controllers, supported
// npads) with every kind of npad ID, then random controller reads. It also fails when a kind of answer was never seen. Built and run by tests/test_pads_old_c.py.
#include <stdio.h>
#include <string.h>
#include "old_pads.h"
#include "pn_scheduler.h"
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static long nf;
#define SAME(a, b) do { long long a_ = (long long)(a), b_ = (long long)(b); if (a_ != b_ && nf++ < 10) \
    printf("FAIL line %d: %s: C %lld, Rust %lld (mode %d styles %d players %#x ids %#x)\n", __LINE__, #b, a_, b_, g_opmode, g_styles_set, g_players, g_ids_supported); } while (0)
enum { ST_NOBODY, ST_PLAYER_1, ST_FURTHER, ST_NO_STYLE, ST_MERGED, ST_UNUSED, ST_TIE, ST_LOWEST, ST_DIRECTION, ST_N };
static const char *const st_name[ST_N] = {"nobody", "player 1", "a further player", "no style yet", "merged players", "unused players", "a tie", "-32768", "a direction"};
static long seen[ST_N];

static void players(void) {
    static const uint32_t id[] = {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0xf, 0x10, 0x11, 0x1f, 0x20, 0x21, 0xff, 0x100, 0x7fffffff, 0x80000000, 0xffffffff};
    enum { NID = sizeof id / sizeof *id };
    for (g_players = 0; g_players < 256; g_players++) for (g_ids_supported = 0; g_ids_supported < 1024; g_ids_supported++) {
        uint32_t told = 0; for (int p = 0; p < DM_PLAYERS; p++) told |= (uint32_t)reported(p) << p;
        SAME(told, pn_sched_pad_reported(g_players, g_ids_supported));
        SAME(unsupported_players(), g_players & ~pn_sched_pad_reported(g_players, g_ids_supported) & ~1u);   // note_merged
        SAME(merged_players() != 0, pn_sched_pad_sources(g_players, g_ids_supported, 0) != 1);
        for (int p = 0; p < DM_PLAYERS; p++) SAME(old_sources(p), pn_sched_pad_sources(g_players, g_ids_supported, p));
        seen[merged_players() ? ST_MERGED : ST_UNUSED] += unsupported_players() != 0;
        for (g_opmode = 0; g_opmode < 2; g_opmode++) for (g_styles_set = 0; g_styles_set < 2; g_styles_set++) for (int i = 0; i < NID; i++) {
            PnPads s = {g_players, g_ids_supported, g_opmode == 0, g_styles_set};
            PnPad pad = pn_sched_pad_on(s, id[i]); int p = player_of(id[i]);
            SAME(p, pad.player); SAME(style_for_player(id[i], p), pad.style); SAME(p < 0 ? 0 : old_sources(p), pad.sources);
            seen[p < 0 ? ST_NOBODY : p ? ST_FURTHER : ST_PLAYER_1]++; seen[ST_NO_STYLE] += p >= 0 && !pad.style;
        }
    }
    for (g_ids_supported = 0; g_ids_supported < 1024; g_ids_supported++) {
        SAME(old_usable(), pn_sched_pad_usable(g_ids_supported));
    }
    for (g_opmode = 0; g_opmode < 2; g_opmode++) {
        for (int i = 0; i < NID; i++) SAME(player_of_npad(id[i]), pn_sched_pad_player(g_opmode == 0, id[i]));
        for (int p = -2; p < 10; p++) SAME(old_player_npad(p), pn_sched_pad_npad(g_opmode == 0, p));
    }
    for (uint32_t i = 0; i < 0x200; i++) SAME(old_ids(&i, 1), pn_sched_pad_ids(&i, 1));
    for (int r = 0; r < 100000; r++) {
        uint32_t list[12]; uint64_t n = rnd() % 13; for (uint64_t i = 0; i < n; i++) list[i] = id[rnd() % NID];
        SAME(old_ids(list, n), pn_sched_pad_ids(list, n));
    }
    SAME(old_ids(NULL, 4), pn_sched_pad_ids(NULL, 4));
}

static int16_t stick(void) {   // often one of the values around a limit, so that ties and the threshold come up
    static const int16_t edge[] = {0, 1, -1, 100, -100, 0x3fff, 0x4000, 0x4001, -0x3fff, -0x4000, -0x4001, 32767, -32767, -32768};
    return rnd() & 1 ? edge[rnd() % (sizeof edge / sizeof *edge)] : (int16_t)rnd();
}
static void reads(void) {
    for (int r = 0; r < 3000000; r++) {
        uint64_t v[DM_PLAYERS + 3], b = rnd() << 32 ^ rnd(); uint32_t n = 1 + (uint32_t)(rnd() % (DM_PLAYERS + 3)); int32_t a[4];
        for (uint32_t k = 0; k < n; k++) { v[k] = 0; for (int i = 0; i < 4; i++) v[k] |= (uint64_t)(uint16_t)stick() << (16 * i); }
        old_sticks(a, v, n, n > 1 && rnd() & 1);
        PnPadRead got = pn_sched_pad_merge(b, v, n);
        SAME(old_buttons(b, a), got.buttons); seen[ST_DIRECTION] += got.buttons > 0xffff;
        for (int i = 0; i < 4; i++) { SAME(a[i], got.axes[i]); seen[ST_LOWEST] += a[i] == -32768; seen[ST_TIE] += n > 1 && ax(v[0], i) && ax(v[0], i) == -ax(v[1], i); }
    }
}

int main(void) {
    players(); reads();
    for (int i = 0; i < ST_N; i++) if (!seen[i]) { printf("FAIL never seen: %s\n", st_name[i]); nf++; }
    for (int i = 0; i < ST_N; i++) printf("%s%s %ld", i ? ", " : "", st_name[i], seen[i]);
    printf("\n%s\n", nf ? "FAILED" : "ok"); return nf != 0;
}
