// SPDX-License-Identifier: GPL-3.0-only
// The player and stick rules of engine/host/hle_hid.c as they were in C, their state in plain variables. pads_compare.c checks crates/rt-scheduler/src/pads.rs against them.
#pragma once
#include <stdint.h>
#include "../../../../engine/host/dm_input.h"
enum { NPAD_NO1 = 0, NPAD_HANDHELD = 0x20 };
enum { STYLE_FULLKEY = 1u << 0, STYLE_HANDHELD = 1u << 1 };
enum { STICK_THRESH = 0x4000 };
static int g_opmode, g_styles_set;
static uint32_t g_players, g_ids_supported;

static uint32_t connected_id(void) { return g_opmode == 0 ? NPAD_HANDHELD : NPAD_NO1; }
static uint32_t old_player_npad(int p) { return p <= 0 ? connected_id() : (uint32_t)p; }
static uint32_t id_bit(uint32_t id) { return id < DM_PLAYERS ? 1u << id : id == NPAD_HANDHELD ? 1u << 8 : id == 0x10 ? 1u << 9 : 0; }
static int reported(int p) { return p == 0 || (g_players >> p & 1 && g_ids_supported & id_bit((uint32_t)p)); }
static uint32_t unsupported_players(void) {
    uint32_t m = 0; for (int p = 1; p < DM_PLAYERS; p++) if (g_players >> p & 1 && !reported(p)) m |= 1u << p;
    return m;
}
static int one_player(void) { return !(g_ids_supported & ((1u << DM_PLAYERS) - 2)); }
static uint32_t merged_players(void) { return one_player() ? unsupported_players() : 0; }
static int player_of(uint32_t id) {
    if (id == connected_id()) return 0;
    return id > 0 && id < DM_PLAYERS && reported((int)id) ? (int)id : -1;
}
static uint32_t style_for_player(uint32_t id, int p) { return p < 0 || !g_styles_set ? 0 : id == NPAD_HANDHELD ? STYLE_HANDHELD : STYLE_FULLKEY; }
static uint32_t old_sources(int pl) { return pl ? 1u << pl : 1u | merged_players(); }   // fill, vib_targets, motion_live
static uint32_t old_usable(void) {
    if (one_player()) return (1u << DM_PLAYERS) - 1;
    uint32_t m = 1; for (int p = 1; p < DM_PLAYERS; p++) if (g_ids_supported & id_bit((uint32_t)p)) m |= 1u << p;
    return m;
}
static int player_of_npad(uint32_t id) { return id == connected_id() ? 0 : id > 0 && id < DM_PLAYERS ? (int)id : -1; }
static uint32_t old_ids(const uint32_t *ids, uint64_t n) { uint32_t m = 0; for (uint64_t i = 0; ids && i < n; i++) m |= id_bit(ids[i]); return m; }

static int32_t ax(uint64_t v, int i) { return (int16_t)(v >> (16 * i)); }
static int32_t pick(int32_t a, int32_t b) { return (a < 0 ? -a : a) >= (b < 0 ? -b : b) ? a : b; }
static uint64_t old_buttons(uint64_t b, const int32_t a[4]) {
    b &= 0xffffull;
    if (a[0] < -STICK_THRESH) b |= 1u << 16;
    if (a[1] > STICK_THRESH) b |= 1u << 17;
    if (a[0] > STICK_THRESH) b |= 1u << 18;
    if (a[1] < -STICK_THRESH) b |= 1u << 19;
    if (a[2] < -STICK_THRESH) b |= 1u << 20;
    if (a[3] > STICK_THRESH) b |= 1u << 21;
    if (a[2] > STICK_THRESH) b |= 1u << 22;
    if (a[3] < -STICK_THRESH) b |= 1u << 23;
    return b;
}
// The sticks of a read, v its sources in the order fill, dm_pad_raw and dm_cheats_keys joined them: player 1's reads began with the first two sources, the others with a centred stick
static void old_sticks(int32_t a[4], const uint64_t *v, uint32_t n, int from_two) {
    uint32_t k = 0;
    for (int i = 0; i < 4; i++) a[i] = 0;
    if (from_two) { for (int i = 0; i < 4; i++) a[i] = pick(ax(v[0], i), ax(v[1], i)); k = 2; }
    for (; k < n; k++) for (int i = 0; i < 4; i++) a[i] = pick(a[i], ax(v[k], i));
}
