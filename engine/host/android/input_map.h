// Android input → the host's touch and motion state, the pure part (no Android or JNI headers, no host state), so tests/t_android_input.c checks it on the Mac.
// input_android.c feeds it from the launcher's events and publishes the results through dm_input.h / front.h. Gamepads: crates/rt-horizon/src/gamepad.rs
#pragma once
#include <stddef.h>
#include <stdint.h>
#include "../dm_input.h"

enum { AM_DOWN = 0, AM_UP = 1, AM_MOVE = 2, AM_CANCEL = 3, AM_POINTER_DOWN = 5, AM_POINTER_UP = 6 };   // MotionEvent actions (masked)

// ---------- On-screen controls ----------
// A data model the launcher draws: each control has a centre in normalized screen coordinates (0..1, origin top left) and a radius in units of the screen height,
// so circles stay round on any aspect ratio. Touches that land on a control drive it; every other touch inside the game's picture is a touchscreen finger
enum { NXIN_INVERT_RX = 1, NXIN_INVERT_RY = 2 };   // the right stick's axes turned over (also PnGamepadSticks.invert)
enum { NXT_BUTTON = 0, NXT_STICK = 1, NXT_DPAD = 2 };
#define NXT_MAX 24
typedef struct { int kind; uint64_t buttons; int stick; float x, y, r; char label[8]; } nxhost_touch_control;   // stick: 0 left, 1 right (NXT_STICK only)
// ctl: the control the touch landed on, or -1 for a touchscreen finger in slot (dm_touch id), -2 for a touch outside both. A finger that landed on a stick drives it for
// its whole life; one that landed on a button or the D-pad presses what lies under it now (on: control bits, dir: its D-pad's directions) and slides from control to control.
// size: the contact's diameter in units of the screen height (0: none reported)
typedef struct { int id, ctl, slot; float x, y, size; uint32_t on; uint64_t dir; } nxin_pointer;
enum { NXT_FINGER_POINT = 0, NXT_CONTACT_AREA = 1, NXT_BOTH = 2 };   // how a finger on the buttons and the D-pad is read (nxin_touch_tune)
typedef struct {
    nxhost_touch_control c[NXT_MAX]; int n;
    int enabled;                    // 0: the controls are hidden and every touch goes to the game's touchscreen
    float sw, sh;                   // screen size in pixels (aspect for hit tests; any unit)
    float gx, gy, gw, gh;           // the game's picture inside the screen, normalized
    nxin_pointer p[16]; int np;
    uint64_t pressed[NXT_MAX];      // what each control holds now (buttons), for the launcher's drawing
    float sx[2], sy[2];             // stick deflection, -1..1, y up
    int pair, diagonal, dpad_slide, method, contact;   // the feel, nxin_touch_tune
    int invert;                     // the right stick's axes turned over for the game (NXIN_INVERT_* bits); sx / sy stay as the thumb is, for the drawing
    float wide[NXT_MAX], tall[NXT_MAX]; int centre[NXT_MAX];   // each D-pad's shape, nxin_touch_dpad_shape (0: as round)
} nxin_touch;
void nxin_touch_init(nxin_touch *t);              // the default layout, enabled, 16:9 screen, picture full screen
void nxin_touch_default_layout(nxin_touch *t);
// A layout of the launcher's own (it draws the controls): n controls (at most NXT_MAX), or the default layout when n <= 0. Pointers on the old layout are let go
// (bit 1 / 2 of the return say whether the pad / touchscreen changed, as nxin_touch_event); *kept is the number of controls now
int nxin_touch_set_layout(nxin_touch *t, const nxhost_touch_control *c, int n, int *kept);
// A D-pad's shape (control i of the layout): how far it reaches across and up and down, in its radii (0.5 to 1.5; 1, 1 is round), and whether its centre
// presses too (the direction a touch lies in; 0: a dead spot of 0.2 radii in the middle). A new layout is round again. Returns 0 when control i is not a D-pad
int nxin_touch_dpad_shape(nxin_touch *t, int i, float wide, float tall, int centre);
// One pointer event: action is MotionEvent's (masked), id its pointer id, x / y normalized screen coordinates. Returns bit 1 when the pad state changed, bit 2 when the touchscreen did
int nxin_touch_event(nxin_touch *t, int action, int id, float x, float y);
int nxin_touch_event2(nxin_touch *t, int action, int id, float x, float y, float size);   // with the contact's size (nxin_pointer)
// How the buttons and the D-pad feel (clamped; nxin_touch_init sets the defaults in brackets):
// - the ring between two such buttons (out to 1.5 radii, a lone button reaches 1) is theirs whatever the pair %; pair only decides when both press
// - pair (0-100 %, 50): a point between two buttons that can be pressed together (A / B / X / Y, side-by-side D-pad directions) presses both. Measured as the angle between them, as on a diamond of four: at 50 % the middle third of the way presses
//   both, at 0 % never two
// - diagonal (0-100 %, 80): the D-pad's diagonal share; 80 % gives 50° straight and 40° diagonal zones, 100 % even eight ways, 0 % four
// - dpad_slide (1): 0 keeps a D-pad finger on its first direction until it lifts
// - method (NXT_FINGER_POINT): NXT_CONTACT_AREA presses what the four tips of the contact (its size × contact %, 50-300, 100) cover, each the one direction or button it lies on;
//   NXT_BOTH adds them to the finger point
void nxin_touch_tune(nxin_touch *t, int pair, int diagonal, int dpad_slide, int method, int contact);
void nxin_touch_pad(const nxin_touch *t, uint64_t *buttons, int32_t *lx, int32_t *ly, int32_t *rx, int32_t *ry);
typedef struct { uint32_t id; float x, y; } nxin_finger;   // the same layout as front.h's dm_touch
int nxin_touch_fingers(const nxin_touch *t, nxin_finger *out, int max);   // touchscreen fingers in the picture's normalized coordinates

// ---------- Motion ----------
// Android sensors: x to the right of the natural (portrait) screen, y to its top, z out of it, as CoreMotion; acceleration in m/s² as the specific force (+9.81 on z lying face up),
// rotation rate in rad/s. Out: the Switch frame for the display rotation (Surface.ROTATION_0..3), acceleration in G as gravity's direction, as dm_motion_set_switch takes them
void nxin_motion_to_switch(int rotation, const float acc_ms2[3], const float gyro[3], float acc_g[3], float rot[3]);
// Shaking the phone (DM_BTN_SHAKE), as the iOS front end detects it: gravity followed by a slow low-pass (about 0.8 s), a sample whose acceleration beyond it exceeds thr G is a hit,
// shaking lasts until 120 ms after the last hit. Returns 1 while shaking
typedef struct { float g[3], thr; int init; uint64_t last_ns, hit_ns; } nxin_shake;
int nxin_shake_feed(nxin_shake *s, const float acc_g[3], uint64_t t_ns);
// A sensor's clock behind the host's (GitHub issue #3256). Android stamps a sensor event on CLOCK_BOOTTIME, but a sensor hub's own clock can fall seconds behind it across
// deep sleep and be slewed back over minutes: an AYN Thor's gyroscope samples came 13 s "late" after its lid was closed for 27 minutes, 0.9 s less every minute, and the host
// dropped every one as stale (hle_hid.c motion_set: more than 300 ms old), so the gyroscope did nothing in the game for a quarter of an hour. A read's newest sample cannot
// really be that old: the sensor queue wakes its thread for each batch (delivery takes about 2 ms, at most about 20). Feed each read's lag (now minus its newest sample's time
// on the host clock): the smallest lag of the last 0.5 to 1 s is the clock's, and what of it exceeds NXIN_SENSOR_LAG_OK_NS is returned, to add to the times of that read's
// samples (their spacing kept). One late read among prompt ones (the thread held up, a backlog) moves nothing. A workaround: the sensor's clock is the platform's (its sensor hub
// and HAL) and cannot be set right here, so the host corrects for it
enum { NXIN_SENSOR_WINDOW_NS = 500000000, NXIN_SENSOR_LAG_OK_NS = 20000000 };
typedef struct { uint64_t t0; int64_t cur, prev; int have_cur, have_prev; } nxin_sensor_skew;
int64_t nxin_sensor_skew_feed(nxin_sensor_skew *s, uint64_t now_ns, int64_t lag_ns);
