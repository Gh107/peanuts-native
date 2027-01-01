// SPDX-License-Identifier: GPL-3.0-only
// The gamepad part of engine/host/android/input_map.h and input_map.c as it was before crates/rt-horizon/src/gamepad.rs, for compare_gamepad.c: only the range correction in nxin_stick_range differs.
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include "../../../../engine/host/dm_input.h"

// Android's own numbers (android/keycodes.h, android/input.h), repeated so the Mac build needs no NDK
enum {
    AK_BACK = 4, AK_DPAD_UP = 19, AK_DPAD_DOWN = 20, AK_DPAD_LEFT = 21, AK_DPAD_RIGHT = 22, AK_DPAD_CENTER = 23,
    AK_BUTTON_A = 96, AK_BUTTON_B = 97, AK_BUTTON_C = 98, AK_BUTTON_X = 99, AK_BUTTON_Y = 100, AK_BUTTON_Z = 101,
    AK_BUTTON_L1 = 102, AK_BUTTON_R1 = 103, AK_BUTTON_L2 = 104, AK_BUTTON_R2 = 105, AK_BUTTON_THUMBL = 106, AK_BUTTON_THUMBR = 107,
    AK_BUTTON_START = 108, AK_BUTTON_SELECT = 109, AK_BUTTON_MODE = 110,
};
enum {
    AA_X = 0, AA_Y = 1, AA_Z = 11, AA_RX = 12, AA_RY = 13, AA_RZ = 14, AA_HAT_X = 15, AA_HAT_Y = 16,
    AA_LTRIGGER = 17, AA_RTRIGGER = 18, AA_GAS = 22, AA_BRAKE = 23,
};

// ---------- Gamepads ----------
// Face buttons: Android names them by position as on an Xbox pad (BUTTON_A bottom, B right, X left, Y top), the Switch's layout is right A, bottom B, top X, left Y,
// so by default a pad maps by position (pad_apple.h does the same). labelled = 1 maps name for name instead, for a pad whose driver reports Nintendo's labels
uint64_t nxin_key_button(int keycode, int labelled);   // DM_BTN_* bit, 0 when the key is not a pad button
// Button remapping (DM_PAD_MAP, the launcher's Button mapping): each physical source is an Android button by its key name without KEYCODE_ (BUTTON_A … DPAD_RIGHT,
// BUTTON_C, BUTTON_Z); the analog triggers count as BUTTON_L2 / BUTTON_R2 and the hat as DPAD_*. A source with an entry presses its Switch button (or nothing: NONE),
// whatever DM_PAD_LABELLED says; one without keeps the default mapping. The spec: "BUTTON_A=A,BUTTON_B=B,BUTTON_L2=NONE" (Switch names A B X Y L R ZL ZR LS RS PLUS
// MINUS UP DOWN LEFT RIGHT NONE)
enum { NXIN_SRC_N = 18 };
extern const char *const nxin_src_names[NXIN_SRC_N];
extern const char *const nxin_switch_names[16];   // by DM_BTN_* bit
typedef struct { uint64_t to[NXIN_SRC_N]; uint32_t set; } nxin_map;
int nxin_src_of_key(int keycode);   // the source index of a keycode, -1 when it is none
// Parses spec into m (cleared first); returns the number of entries taken, and writes the first entry it could not read to bad ("" when all were read)
int nxin_map_parse(nxin_map *m, const char *spec, char *bad, size_t nbad);
// One map over another (a controller's own over DM_PAD_MAP): own's entries win, base's stay for the rest; base NULL is the default mapping
void nxin_map_over(nxin_map *out, const nxin_map *base, const nxin_map *own);
typedef struct {
    const nxin_map *map;           // DM_PAD_MAP, or NULL: the default mapping
    uint64_t keys;                 // buttons held from key events
    float lx, ly, rx, ry;          // sticks as Android reports them (-1..1, y down)
    float hat_x, hat_y, lt, rt;    // D-pad hat (-1, 0, 1) and the triggers (0..1)
    int lt_on, rt_on;              // the triggers as ZL / ZR, with hysteresis
    int z_kind;                    // what Z / RZ are on a pad that also has RX / RY and no trigger axis: 0 not known yet, NXIN_Z_STICK, NXIN_Z_TRIGGERS (nxin_pad_axes)
} nxin_pad;
enum { NXIN_Z_STICK = 1, NXIN_Z_TRIGGERS = 2 };
int nxin_pad_key(nxin_pad *p, int keycode, int down, int labelled);   // 1 when the key is a pad button or a mapped source (the launcher then consumes the event)
uint64_t nxin_pad_button(const nxin_pad *p, int keycode, int labelled);   // the Switch button a key presses on this pad (its map first), 0 for none
int nxin_pad_axis(nxin_pad *p, int axis, float v);                     // 1 when the axis is used
// One MotionEvent's axes (only those the device has: InputDevice.getMotionRange). A device that has Z / RZ has its right stick there (Android's key layouts put it there,
// with the triggers on LTRIGGER / RTRIGGER), and its RX / RY are left out, so a pad that also reports RX / RY as idle or as triggers does not pull the stick back.
// The other way round is a pad Android has no key layout for (the kernel's "Generic X-Box pad"): Generic.kl leaves its triggers on Z / RZ and its right stick on
// RX / RY, with no trigger axis. Android centres Z / RZ, so such a trigger rests at -1 and reaches 1 fully pressed. Which it is shows in where the axes rest
// (p->z_kind, kept until the pad's state is cleared): Z and RZ both at -1 are two released triggers, both near 0 a resting stick; until one of the two is seen
// they are the stick, as before. As triggers they go to lt / rt as 0..1 and RX / RY are the right stick. Returns 1 when any is used
int nxin_pad_axes(nxin_pad *p, const int *axes, const float *values, int n);

// Buttons and sticks for dm_pad_set_player: stick y up, ±DM_STICK_MAX, a radial dead zone (0..0.9) rescaled to the full range, and optional anti-deadzone (0..0.9)
void nxin_pad_out(nxin_pad *p, float deadzone, uint64_t *buttons, int32_t *lx, int32_t *ly, int32_t *rx, int32_t *ry);
void nxin_pad_out_ex(nxin_pad *p, float deadzone, float anti_l, float anti_r, uint64_t *buttons, int32_t *lx, int32_t *ly, int32_t *rx, int32_t *ry);
void nxin_stick(float x, float y, float deadzone, int32_t *ox, int32_t *oy);   // one stick, Android axes in (y down), Switch axes out (y up)
void nxin_stick_ex(float x, float y, float deadzone, float anti_deadzone, int32_t *ox, int32_t *oy);

// Each stick its own dead zone, anti-dead zone and range (the launcher's Controllers page, per controller): range < 1 reaches full tilt before the edge
// (a worn stick), > 1 needs more than the edge's travel; 0.5..1.5, 1 is Android's own. [0] the left stick, [1] the right
// invert: the right stick's axes turned over, NXIN_INVERT_* bits
enum { NXIN_INVERT_RX = 1, NXIN_INVERT_RY = 2 };
typedef struct { float dz[2], anti[2], range[2]; int invert; } nxin_sticks;
void nxin_pad_out_sticks(nxin_pad *p, const nxin_sticks *k, uint64_t *buttons, int32_t *lx, int32_t *ly, int32_t *rx, int32_t *ry);
void nxin_stick_range(float x, float y, float deadzone, float anti_deadzone, float range, int32_t *ox, int32_t *oy);

uint64_t nxin_key_button(int k, int labelled) {
    switch (k) {
    case AK_BUTTON_A: return labelled ? DM_BTN_A : DM_BTN_B;   // bottom
    case AK_BUTTON_B: return labelled ? DM_BTN_B : DM_BTN_A;   // right
    case AK_BUTTON_X: return labelled == 1 ? DM_BTN_X : DM_BTN_Y;   // left (labelled 2: A and B by label, X and Y by position)
    case AK_BUTTON_Y: return labelled == 1 ? DM_BTN_Y : DM_BTN_X;   // top
    case AK_BUTTON_L1: return DM_BTN_L;
    case AK_BUTTON_R1: return DM_BTN_R;
    case AK_BUTTON_L2: return DM_BTN_ZL;
    case AK_BUTTON_R2: return DM_BTN_ZR;
    case AK_BUTTON_THUMBL: return DM_BTN_LS;
    case AK_BUTTON_THUMBR: return DM_BTN_RS;
    case AK_BUTTON_START: return DM_BTN_PLUS;
    case AK_BUTTON_SELECT: return DM_BTN_MINUS;
    case AK_DPAD_UP: return DM_BTN_UP;
    case AK_DPAD_DOWN: return DM_BTN_DOWN;
    case AK_DPAD_LEFT: return DM_BTN_LEFT;
    case AK_DPAD_RIGHT: return DM_BTN_RIGHT;
    default: return 0;   // BUTTON_MODE (Home), C, Z, BACK: nothing on the Switch side; left to the launcher
    }
}
const char *const nxin_src_names[NXIN_SRC_N] = {
    "BUTTON_A", "BUTTON_B", "BUTTON_X", "BUTTON_Y", "BUTTON_L1", "BUTTON_R1", "BUTTON_L2", "BUTTON_R2", "BUTTON_THUMBL", "BUTTON_THUMBR",
    "BUTTON_START", "BUTTON_SELECT", "DPAD_UP", "DPAD_DOWN", "DPAD_LEFT", "DPAD_RIGHT", "BUTTON_C", "BUTTON_Z",
};
static const int src_keys[NXIN_SRC_N] = {
    AK_BUTTON_A, AK_BUTTON_B, AK_BUTTON_X, AK_BUTTON_Y, AK_BUTTON_L1, AK_BUTTON_R1, AK_BUTTON_L2, AK_BUTTON_R2, AK_BUTTON_THUMBL, AK_BUTTON_THUMBR,
    AK_BUTTON_START, AK_BUTTON_SELECT, AK_DPAD_UP, AK_DPAD_DOWN, AK_DPAD_LEFT, AK_DPAD_RIGHT, AK_BUTTON_C, AK_BUTTON_Z,
};
enum { SRC_L2 = 6, SRC_R2 = 7, SRC_UP = 12, SRC_DOWN = 13, SRC_LEFT = 14, SRC_RIGHT = 15 };
const char *const nxin_switch_names[16] = {"A", "B", "X", "Y", "LS", "RS", "L", "R", "ZL", "ZR", "PLUS", "MINUS", "LEFT", "UP", "RIGHT", "DOWN"};
int nxin_src_of_key(int k) { for (int i = 0; i < NXIN_SRC_N; i++) if (src_keys[i] == k) return i; return -1; }
static int name_is(const char *a, size_t n, const char *b) { return strlen(b) == n && !strncmp(a, b, n); }
int nxin_map_parse(nxin_map *m, const char *spec, char *bad, size_t nbad) {
    memset(m, 0, sizeof *m);
    if (bad && nbad) *bad = 0;
    int took = 0;
    for (const char *s = spec ? spec : ""; *s;) {
        while (*s == ',' || *s == ' ') s++;
        if (!*s) break;
        const char *e = s; while (*e && *e != ',') e++;
        const char *eq = memchr(s, '=', (size_t)(e - s));
        int src = -1, to = -2;
        if (eq) {
            for (int i = 0; i < NXIN_SRC_N; i++) if (name_is(s, (size_t)(eq - s), nxin_src_names[i])) src = i;
            if (name_is(eq + 1, (size_t)(e - eq - 1), "NONE")) to = -1;
            for (int i = 0; i < 16; i++) if (name_is(eq + 1, (size_t)(e - eq - 1), nxin_switch_names[i])) to = i;
        }
        if (src >= 0 && to >= -1) { m->to[src] = to < 0 ? 0 : 1ull << to; m->set |= 1u << src; took++; }
        else if (bad && nbad && !*bad) { size_t n = (size_t)(e - s) < nbad - 1 ? (size_t)(e - s) : nbad - 1; memcpy(bad, s, n); bad[n] = 0; }
        s = e;
    }
    return took;
}
void nxin_map_over(nxin_map *out, const nxin_map *base, const nxin_map *own) {
    nxin_map m;
    if (base) m = *base; else memset(&m, 0, sizeof m);
    for (int i = 0; own && i < NXIN_SRC_N; i++) if (own->set & (1u << i)) { m.to[i] = own->to[i]; m.set |= 1u << i; }
    *out = m;
}
static uint64_t mapped(const nxin_map *m, int src, uint64_t def) { return m && src >= 0 && (m->set & (1u << src)) ? m->to[src] : def; }
uint64_t nxin_pad_button(const nxin_pad *p, int k, int labelled) { return mapped(p->map, nxin_src_of_key(k), nxin_key_button(k, labelled)); }
int nxin_pad_key(nxin_pad *p, int k, int down, int labelled) {
    int src = nxin_src_of_key(k);
    uint64_t b = nxin_pad_button(p, k, labelled);
    if (!b) return p->map && src >= 0 && (p->map->set & (1u << src));   // a source mapped to NONE is still the pad's: it does nothing, and the launcher does not act on it
    if (down) p->keys |= b; else p->keys &= ~b;
    return 1;
}
static float clamp1(float v) { return !(v == v) ? 0 : v > 1 ? 1 : v < -1 ? -1 : v; }
int nxin_pad_axis(nxin_pad *p, int axis, float v) {
    v = clamp1(v);
    switch (axis) {
    case AA_X: p->lx = v; return 1;
    case AA_Y: p->ly = v; return 1;
    case AA_Z: case AA_RX: p->rx = v; return 1;    // Android's key layouts put the right stick on Z / RZ; generic HID pads report RX / RY
    case AA_RZ: case AA_RY: p->ry = v; return 1;
    case AA_HAT_X: p->hat_x = v; return 1;
    case AA_HAT_Y: p->hat_y = v; return 1;
    case AA_LTRIGGER: case AA_BRAKE: p->lt = v < 0 ? 0 : v; return 1;
    case AA_RTRIGGER: case AA_GAS: p->rt = v < 0 ? 0 : v; return 1;
    default: return 0;
    }
}
int nxin_pad_axes(nxin_pad *p, const int *axes, const float *v, int n) {
    int z = 0, used = 0, zi = -1, rzi = -1, rxy = 0, trig = 0;
    for (int i = 0; i < n; i++) {
        z |= axes[i] == AA_Z || axes[i] == AA_RZ;
        if (axes[i] == AA_Z) zi = i; else if (axes[i] == AA_RZ) rzi = i;
        else if (axes[i] == AA_RX) rxy |= 1; else if (axes[i] == AA_RY) rxy |= 2;
        else if (axes[i] == AA_LTRIGGER || axes[i] == AA_RTRIGGER || axes[i] == AA_GAS || axes[i] == AA_BRAKE) trig = 1;
    }
    // Z / RZ beside RX / RY and no trigger axis: the triggers or the right stick, by where they rest (input_map.h)
    int kind = NXIN_Z_STICK;
    if (zi >= 0 && rzi >= 0 && rxy == 3 && !trig) {
        float a = clamp1(v[zi]), b = clamp1(v[rzi]);
        if (!p->z_kind) p->z_kind = a <= -0.9f && b <= -0.9f ? NXIN_Z_TRIGGERS : fabsf(a) < 0.5f && fabsf(b) < 0.5f ? NXIN_Z_STICK : 0;
        if (p->z_kind) kind = p->z_kind;
    }
    if (kind == NXIN_Z_TRIGGERS) {
        for (int i = 0; i < n; i++) {
            if (axes[i] == AA_Z) { p->lt = (clamp1(v[i]) + 1) / 2; used = 1; }
            else if (axes[i] == AA_RZ) { p->rt = (clamp1(v[i]) + 1) / 2; used = 1; }
            else used |= nxin_pad_axis(p, axes[i], v[i]);   // RX / RY: the right stick
        }
        return used;
    }
    for (int i = 0; i < n; i++) if (!(z && (axes[i] == AA_RX || axes[i] == AA_RY))) used |= nxin_pad_axis(p, axes[i], v[i]);
    return used;
}

void nxin_stick_ex(float x, float y, float dz, float adz, int32_t *ox, int32_t *oy) { nxin_stick_range(x, y, dz, adz, 1, ox, oy); }
void nxin_stick_range(float x, float y, float dz, float adz, float range, int32_t *ox, int32_t *oy) {
    if (!(dz >= 0)) dz = 0; if (dz > 0.9f) dz = 0.9f;
    if (!(adz >= 0)) adz = 0; if (adz > 0.9f) adz = 0.9f;
    if (!(range >= 0.5f)) range = range > 0 ? 0.5f : 1; if (range > 1.5f) range = 1.5f;
    // The old C clamped after division, turning (1, 0.5) into (1, 1) at half range. Clamp the input and let the radial limit below preserve the heading.
    x = clamp1(x) / range; y = clamp1(y) / range;
    float m = sqrtf(x * x + y * y);
    if (m <= dz || m == 0) { *ox = *oy = 0; return; }
    float t = (m - dz) / (1 - dz); if (t > 1) t = 1;
    float s = (adz + (1 - adz) * t) / m; if (m * s > 1) s = 1 / m;   // rescaled radius, at most full tilt
    *ox = (int32_t)lrintf(x * s * DM_STICK_MAX); *oy = (int32_t)lrintf(-y * s * DM_STICK_MAX);
}
void nxin_stick(float x, float y, float dz, int32_t *ox, int32_t *oy) { nxin_stick_ex(x, y, dz, 0, ox, oy); }
void nxin_pad_out_ex(nxin_pad *p, float dz, float anti_l, float anti_r, uint64_t *buttons, int32_t *lx, int32_t *ly, int32_t *rx, int32_t *ry) {
    nxin_sticks k = {{dz, dz}, {anti_l, anti_r}, {1, 1}, 0};
    nxin_pad_out_sticks(p, &k, buttons, lx, ly, rx, ry);
}
void nxin_pad_out_sticks(nxin_pad *p, const nxin_sticks *k, uint64_t *buttons, int32_t *lx, int32_t *ly, int32_t *rx, int32_t *ry) {
    p->lt_on = p->lt_on ? p->lt > 0.4f : p->lt > 0.5f;   // the trigger hysteresis is state
    p->rt_on = p->rt_on ? p->rt > 0.4f : p->rt > 0.5f;
    const nxin_map *m = p->map;   // the analog triggers are BUTTON_L2 / R2 and the hat DPAD_* for the map
    uint64_t b = p->keys | (p->lt_on ? mapped(m, SRC_L2, DM_BTN_ZL) : 0) | (p->rt_on ? mapped(m, SRC_R2, DM_BTN_ZR) : 0);
    if (p->hat_x < -0.5f) b |= mapped(m, SRC_LEFT, DM_BTN_LEFT); if (p->hat_x > 0.5f) b |= mapped(m, SRC_RIGHT, DM_BTN_RIGHT);
    if (p->hat_y < -0.5f) b |= mapped(m, SRC_UP, DM_BTN_UP); if (p->hat_y > 0.5f) b |= mapped(m, SRC_DOWN, DM_BTN_DOWN);
    *buttons = b;
    nxin_stick_range(p->lx, p->ly, k->dz[0], k->anti[0], k->range[0], lx, ly); nxin_stick_range(p->rx, p->ry, k->dz[1], k->anti[1], k->range[1], rx, ry);
    if (k->invert & NXIN_INVERT_RX) *rx = -*rx;
    if (k->invert & NXIN_INVERT_RY) *ry = -*ry;
}
void nxin_pad_out(nxin_pad *p, float dz, uint64_t *buttons, int32_t *lx, int32_t *ly, int32_t *rx, int32_t *ry) {
    nxin_pad_out_ex(p, dz, 0, 0, buttons, lx, ly, rx, ry);
}
