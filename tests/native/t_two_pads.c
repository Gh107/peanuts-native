// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Two controllers in one game, from the launcher's calls (engine/host/android/input_android.c) to what the game reads (engine/host/hle_hid.c). engine/host/tests/t_hid.c brings the
// host around them, and its own checks run first. Built by tests/test_two_pads.py
#define main t_hid_main
#include "engine/host/tests/t_hid.c"
#undef main
#include "engine/host/android/input_android.h"
enum { AKEYCODE_BUTTON_A = 96, AKEYCODE_BUTTON_B = 97, AKEYCODE_BUTTON_START = 108, AMOTION_AXIS_X = 0 };   // android/input.h and keycodes.h

enum { ONE = 11, TWO = 12 };   // Android's device IDs
static void later(uint64_t ns) { motion_now += ns; }
static uint64_t on(uint32_t npad) { NpadState s; fill(&s, npad, STYLE_FULLKEY | STYLE_HANDHELD); return s.attributes ? s.buttons & 0xffff : ~0ull; }   // ~0: nobody there
static void game_for(uint32_t n) { uint32_t v[5] = {0, 1, 2, 3, NPAD_HANDHELD}; if (n < 4) v[n] = NPAD_HANDHELD; ids(v, n + 1); }

static void lets_go(void) {   // DisconnectNpad while the button that asked for it is still held
    g_mode = 1; game_for(4); h_hid_SetStyles(7);
    CHECK(nxhost_input_device_added(ONE, "One", 0) == 0 && nxhost_input_device_added(TWO, "Two", 0) == 1, "two controllers are players 1 and 2");
    later(1000000); on(1);
    nxhost_input_key(TWO, AKEYCODE_BUTTON_B, true);
    CHECK(on(1) == DM_BTN_A, "player 2 presses");   // Android's B is where a Switch controller has A
    uint32_t id = 1; h_hid_Disconnect(&id);
    CHECK(on(1) == ~0ull && nxhost_input_device_player(TWO) < 0, "the game lets player 2 go");
    nxhost_input_key(TWO, AKEYCODE_BUTTON_B, true);
    CHECK(nxhost_input_device_player(TWO) < 0, "the held button's repeat brings nobody back");
    nxhost_input_key(TWO, AKEYCODE_BUTTON_B, false);
    CHECK(nxhost_input_device_player(TWO) < 0 && on(1) == ~0ull, "nor does its release");
    nxhost_input_key(TWO, AKEYCODE_BUTTON_A, true);
    CHECK(nxhost_input_device_player(TWO) == 1 && on(1) == DM_BTN_B, "a new press does");
    nxhost_input_key(TWO, AKEYCODE_BUTTON_B, true); on(1);   // A and B held now
    h_hid_Disconnect(&id);
    nxhost_input_key(TWO, AKEYCODE_BUTTON_B, false); nxhost_input_key(TWO, AKEYCODE_BUTTON_A, true);
    CHECK(nxhost_input_device_player(TWO) < 0, "of two held buttons, the other one's repeat brings nobody back either");
    nxhost_input_key(TWO, AKEYCODE_BUTTON_START, true);
    CHECK(nxhost_input_device_player(TWO) == 1 && on(1) == DM_BTN_PLUS, "a new button does, while one is still held");
    nxhost_input_key(TWO, AKEYCODE_BUTTON_START, false); nxhost_input_key(TWO, AKEYCODE_BUTTON_A, false);
}
static void goes_away(void) {   // a controller that goes with a button held; the launcher lets the button go afterwards
    nxhost_input_key(TWO, AKEYCODE_BUTTON_A, true);
    nxhost_input_device_removed(TWO);
    nxhost_input_key(TWO, AKEYCODE_BUTTON_A, false);
    CHECK(nxhost_input_device_player(TWO) < 0 && on(1) == ~0ull, "a release from a controller that went away makes no player");
    CHECK(nxhost_input_device_added(TWO + 1, "Two", 0) == 1 && on(1) == 0, "it comes back as player 2, nothing pressed");
    nxhost_input_device_removed(TWO + 1); nxhost_input_device_added(TWO, "Two", 0);
}
static void old_presses(void) {   // pressed while the game looked at player 1 only
    on(1);
    nxhost_input_key(TWO, AKEYCODE_BUTTON_START, true); nxhost_input_key(TWO, AKEYCODE_BUTTON_START, false);
    later(60000000000ull);
    CHECK(on(1) == 0, "what player 2 pressed a minute ago is not pressed now");
    nxhost_input_key(TWO, AKEYCODE_BUTTON_START, true); nxhost_input_key(TWO, AKEYCODE_BUTTON_START, false);
    later(100000000);
    CHECK(on(1) == DM_BTN_PLUS && on(1) == 0, "a tap between two reads is, once");
    on(0); dm_input_set(DM_BTN_PLUS, 0, 0, 0, 0); dm_input_set(0, 0, 0, 0, 0); later(60000000000ull);
    CHECK(on(0) == 0, "nor what was tapped on the screen during a long load");
}
static void no_handheld(void) {   // a game for No1 and No2, on a handheld
    static uint32_t bound;
    g_mode = 0; game_for(4);
    CHECK(connected_id() == NPAD_HANDHELD && on(0) == ~0ull && on(NPAD_HANDHELD) == 0, "in handheld mode player 1 is on Handheld");
    atomic_store(&g_style_ev[NPAD_NO1], &bound);
    int told = g_signals; ids((uint32_t[]){0, 1}, 2);
    CHECK(connected_id() == NPAD_NO1 && on(0) == 0 && g_signals > told, "but on No1, and the game is told, where it takes no Handheld");
    nxhost_input_key(ONE, AKEYCODE_BUTTON_A, true);
    CHECK(on(0) == DM_BTN_B && on(1) == 0, "player 1's button is player 1's");
    CHECK(on(NPAD_HANDHELD) == DM_BTN_B, "and on Handheld, for a game that reads it all the same");
    nxhost_input_key(ONE, AKEYCODE_BUTTON_A, false);
    atomic_store(&g_style_ev[NPAD_NO1], NULL); g_mode = 1;
}
static float turn_of(int p) { motion_state m = {0}; return motion_live(p, &m) ? m.gyro[2] * 2 * (float)M_PI : -1; }   // rad/s, as set
static void aims(void) {   // a one-player game: the controller in use turns the view, not the one on the table
    game_for(1);
    for (int i = 0; i < 6; i++) {
        later(5000000);
        nxhost_input_axis(ONE, AMOTION_AXIS_X, i & 1 ? 0.6f : 0.7f); later(1000);
        dm_pad_set_player(1, 0, i & 1 ? 200 : -200, 0, 0, 0);   // (a stick at rest)
        dm_motion_set(1, (float[]){0, 0, -1}, (float[]){0, 0, 0}); dm_motion_set(0, (float[]){0, 0, -1}, (float[]){0, 0, 0.5f});
        later(1000); dm_motion_set(1, (float[]){0, 0, -1}, (float[]){0, 0, 0});   // the idle one reports last
        CHECK(fabsf(turn_of(0) - 0.5f) < 0.01f, "the view turns with the controller in use");
    }
    nxhost_input_key(TWO, AKEYCODE_BUTTON_A, true); nxhost_input_key(TWO, AKEYCODE_BUTTON_A, false);
    CHECK(turn_of(0) == 0, "the other one is picked up");
    nxhost_input_device_first(TWO, "Two");
    dm_motion_set(1, (float[]){0, 0, -1}, (float[]){0, 0, 0}); dm_motion_set(0, (float[]){0, 0, -1}, (float[]){0, 0, 0.5f});
    CHECK(fabsf(turn_of(0) - 0.5f) < 0.01f, "and goes on turning it as player 1");
    nxhost_input_device_first(ONE, "One");
    dm_motion_set(1, (float[]){0, 0, -1}, (float[]){0, 0, 0}); dm_motion_set(0, (float[]){0, 0, -1}, (float[]){0, 0, 0.5f});
    game_for(4);
    CHECK(fabsf(turn_of(0) - 0.5f) < 0.01f && turn_of(1) == 0, "two players each have their own");
}
static void trades(void) {   // the panel's "Player 1"
    on(0), on(1);
    CHECK(nxhost_input_device_first(TWO, "Two") == 0 && nxhost_input_device_player(ONE) == 1, "player 2 becomes player 1");
    nxhost_input_key(TWO, AKEYCODE_BUTTON_A, true);
    CHECK(on(0) == DM_BTN_B && on(1) == 0, "with its buttons");
    nxhost_input_key(TWO, AKEYCODE_BUTTON_A, false);
}
int main(void) {
    int bad = t_hid_main();
    dm_pad_players(0); g_mode = 1; checks = fails = 0;
    lets_go(), goes_away(), old_presses(), no_handheld(), aims(), trades();
    printf("two controllers: %d checks, %d failed\n", checks, fails);
    return bad || fails;
}
