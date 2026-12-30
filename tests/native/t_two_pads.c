// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Two controllers in one game, from the launcher's calls (engine/host/android/input_android.c) to what the game reads (rt-horizon host_os/hid.rs), and a game for single Joy-Cons
// only. Built by tests/test_two_pads.py
#define HOOKS_HID
#include "host_hooks.h"
#include "dm_input.h"
#include <math.h>
#include <stdio.h>
#include "android/input_android.h"
enum { AKEYCODE_BUTTON_A = 96, AKEYCODE_BUTTON_B = 97, AKEYCODE_BUTTON_START = 108, AMOTION_AXIS_X = 0 };   // android/input.h and keycodes.h
enum { NPAD_NO1 = 0, NPAD_HANDHELD = 0x20, STYLE_FULLKEY = 1, STYLE_HANDHELD = 2, STYLE_JOYLEFT = 8, STYLE_JOYRIGHT = 16 };
typedef PnNpadState NpadState;
static int checks, fails;
#define CHECK(c, s) do { checks++; if (!(c)) { fails++; fprintf(stderr, "FAIL %d: %s\n", __LINE__, s); } } while (0)

// The host around them: a clock, and the events the game binds
static uint64_t time_now = 1000000000000ull; static int g_signals;
uint64_t now_ns(void) { return time_now; }
uint64_t guest_ns(void) { return time_now; }
uint64_t dm_guest_frame(void) { return 0; }
void hle_bind_system_event(void *ev, int autoclear) { (void)ev; (void)autoclear; }
void hle_signal_system_event(void *ev) { (void)ev; }
int hle_signal_bound_system_event(void *ev) { (void)ev; g_signals++; return 1; }
void nxhost_graphics_mode_set(int scale, int mode);
uint32_t hle_hid_connected_npad(void);
static void operation_mode(int m) { nxhost_graphics_mode_set(-1, m); }
static PnHapticState vibration[DM_PLAYERS];
static void vibration_sink(PnHapticState s) { vibration[s.player] = s; }

enum { ONE = 11, TWO = 12 };   // Android's device IDs
static void later(uint64_t ns) { time_now += ns; }
static uint64_t on(uint32_t npad) {   // ~0: nobody there
    NpadState s; h_hid_StateFullKey(&s, &npad); if (!s.attributes) h_hid_StateHandheld(&s, &npad);
    return s.attributes ? s.buttons & 0xffff : ~0ull;
}
static void game_for(uint32_t n) { uint32_t v[5] = {0, 1, 2, 3, NPAD_HANDHELD}; if (n < 4) v[n] = NPAD_HANDHELD; h_hid_SetIds(v, n + 1); }

static void lets_go(void) {   // DisconnectNpad while the button that asked for it is still held
    operation_mode(1); game_for(4); h_hid_SetStyles(7);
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
    static uint8_t bound[0x80]; const uint32_t no1 = NPAD_NO1;
    operation_mode(0); game_for(4);
    CHECK(hle_hid_connected_npad() == NPAD_HANDHELD && on(0) == ~0ull && on(NPAD_HANDHELD) == 0, "in handheld mode player 1 is on Handheld");
    h_hid_BindStyleEv(&no1, bound, 1);
    int told = g_signals; h_hid_SetIds((uint32_t[]){0, 1}, 2);
    CHECK(hle_hid_connected_npad() == NPAD_NO1 && on(0) == 0 && g_signals > told, "but on No1, and the game is told, where it takes no Handheld");
    nxhost_input_key(ONE, AKEYCODE_BUTTON_A, true);
    CHECK(on(0) == DM_BTN_B && on(1) == 0, "player 1's button is player 1's");
    CHECK(on(NPAD_HANDHELD) == DM_BTN_B, "and on Handheld, for a game that reads it all the same");
    nxhost_input_key(ONE, AKEYCODE_BUTTON_A, false);
    operation_mode(1);
}
static float turn_of(int p) {   // rad/s, as set
    PnSixAxisState m;
    uint32_t handle = (uint32_t)p << 8 | 3;
    return h_hid_SixStates(&m, 1, &handle) ? m.gyro[2] * 2 * (float)M_PI : -1;
}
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
static void single_joy_cons(void) {   // a game that supports only the left and the right single Joy-Con (styles 0x18)
    static uint8_t no1[0x80], handheld[0x80]; const uint32_t one = 0, two = 1, console = NPAD_HANDHELD; NpadState s; uint32_t h[2] = {0}, info[2] = {0};
    operation_mode(0); game_for(4); h_hid_SetStyles(7);
    dm_haptics_init(vibration_sink, 1); dm_haptics_route(0, 1);
    h_hid_BindStyleEv(&one, no1, 1); h_hid_BindStyleEv(&console, handheld, 1);
    int told = g_signals; h_hid_SetStyles(STYLE_JOYLEFT | STYLE_JOYRIGHT);
    CHECK(g_signals == told + 2 && h_hid_GetStyle(&one) == STYLE_JOYRIGHT && h_hid_GetStyle(&two) == STYLE_JOYRIGHT && h_hid_GetStyle(&console) == 0,
          "handheld mode: each player has a right Joy-Con, player 1 on No1, and the game is told");
    told = g_signals; h_hid_SetStyles(STYLE_JOYLEFT | STYLE_JOYRIGHT);
    CHECK(g_signals == told, "the same styles again say nothing");
    dm_pad_set_player(0, DM_BTN_A | DM_BTN_L, 1000, 0, 0, 0); h_hid_HoldType(1);
    h_hid_StateJoyRight(&s, &one);
    CHECK(s.attributes == 0x11 && s.buttons == (DM_BTN_X | 1u << 26) && s.lx == 0 && s.ry == 1000, "sideways: A is X, L is SL, right is up on its stick");
    h_hid_HoldType(0); h_hid_StateJoyRight(&s, &one);
    CHECK((s.buttons & 0xffff) == DM_BTN_A && s.rx == 1000 && s.ry == 0, "upright: as they are");
    h_hid_StateFullKey(&s, &one); CHECK(!s.attributes, "and no full controller");
    dm_pad_set_player(0, 0, 0, 0, 0, 0);
    // one motor, the right one: its value reaches the game's question, the controller's snapshot and what the phone makes of it
    CHECK(h_hid_VibHandles(h, 2, &one, STYLE_JOYRIGHT) == 1 && h[0] == 0x10007 && h[1] == 0, "one vibration handle, of motor 1");
    h_hid_VibInfo(info, &h[0]);
    CHECK(info[0] == 1 && info[1] == 2 && h_hid_VibMounted(&h[0]), "a mounted right motor");
    PnVibration v = {0.5f, 160, 0, 320}, got; h_hid_SendVib(&h[0], &v); h_hid_VibActual(&got, &h[0]);
    CHECK(got.amplitude_low == 0.5f && vibration[0].motor[1].amplitude_low == 0.5f && vibration[0].motor[0].amplitude_low == 0, "its value reaches the controller's right motor");
    CHECK(dm_haptics_level(vibration[0].motor, 2, 1).intensity == 0.5f, "and is not silent in the phone's mix");
    h_hid_SetStyles(STYLE_JOYLEFT);
    CHECK(vibration[0].motor[1].amplitude_low == 0 && !h_hid_VibMounted(&h[0]), "another kind of controller: the motor stops, and the old handle is nobody's");
    CHECK(h_hid_VibHandles(h, 2, &one, STYLE_JOYLEFT) == 1 && h[0] == 6, "a left Joy-Con's one motor is 0");
    h_hid_VibInfo(info, &h[0]); CHECK(info[0] == 1 && info[1] == 1, "a left motor");
    told = g_signals; h_hid_SetStyles(7);
    CHECK(g_signals == told + 2 && h_hid_GetStyle(&one) == 0 && h_hid_GetStyle(&console) == STYLE_HANDHELD, "full controllers again: player 1 is on Handheld");
    dm_haptics_init(NULL, 0); operation_mode(1);
}
int main(void) {
    lets_go(), goes_away(), old_presses(), no_handheld(), aims(), trades(), single_joy_cons();
    printf("two controllers: %d checks, %d failed\n", checks, fails);
    return fails != 0;
}
