// The Android host's pure input part (android/input_map.c, and rt-horizon's gamepad.rs), on the Mac: gamepad key and axis mapping, the on-screen controls and touchscreen routing, the sensor frame, shakes
#include "android/input_map.c"
#include "../../include/pn_horizon.h"   // pn_hz_gamepad_* (crates/rt-horizon/src/gamepad.rs)
#include "../../include/pn_scheduler.h"
#include <stdio.h>

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

// Android's own numbers (android/keycodes.h, android/input.h), repeated so the Mac build needs no NDK (gamepad.rs has its own)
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
static uint64_t key_button(int k, int labelled) { PnGamepad p = {0}; return pn_hz_gamepad_button(&p, k, labelled); }
static int pad_axis(PnGamepad *p, int axis, float v) { return pn_hz_gamepad_axes(p, &axis, &v, 1); }
static void pad_out(PnGamepad *p, float dz, uint64_t *b, int32_t *lx, int32_t *ly, int32_t *rx, int32_t *ry) {
    PnGamepadSticks k = {{dz, dz}, {0, 0}, {1, 1}, 0};
    PnPadRead r = pn_hz_gamepad_read(p, &k); *b = r.buttons; *lx = r.axes[0]; *ly = r.axes[1]; *rx = r.axes[2]; *ry = r.axes[3];
}

static void t_keys(void) {
    // by position: Android's bottom / right / left / top are the Switch's B / A / Y / X
    CHECK(key_button(AK_BUTTON_A, 0) == DM_BTN_B && key_button(AK_BUTTON_B, 0) == DM_BTN_A, "A / B by position");
    CHECK(key_button(AK_BUTTON_X, 0) == DM_BTN_Y && key_button(AK_BUTTON_Y, 0) == DM_BTN_X, "X / Y by position");
    CHECK(key_button(AK_BUTTON_A, 1) == DM_BTN_A && key_button(AK_BUTTON_Y, 1) == DM_BTN_Y, "by label");
    CHECK(key_button(AK_BUTTON_A, 2) == DM_BTN_A && key_button(AK_BUTTON_B, 2) == DM_BTN_B
          && key_button(AK_BUTTON_X, 2) == DM_BTN_Y && key_button(AK_BUTTON_Y, 2) == DM_BTN_X, "A / B by label, X / Y by position");
    static const struct { int k; uint64_t b; } m[] = {
        {AK_BUTTON_L1, DM_BTN_L}, {AK_BUTTON_R1, DM_BTN_R}, {AK_BUTTON_L2, DM_BTN_ZL}, {AK_BUTTON_R2, DM_BTN_ZR}, {AK_BUTTON_THUMBL, DM_BTN_LS}, {AK_BUTTON_THUMBR, DM_BTN_RS},
        {AK_BUTTON_START, DM_BTN_PLUS}, {AK_BUTTON_SELECT, DM_BTN_MINUS}, {AK_DPAD_UP, DM_BTN_UP}, {AK_DPAD_DOWN, DM_BTN_DOWN}, {AK_DPAD_LEFT, DM_BTN_LEFT}, {AK_DPAD_RIGHT, DM_BTN_RIGHT},
        {AK_BUTTON_MODE, 0}, {AK_BACK, 0}, {AK_BUTTON_C, 0}, {29 /* KEYCODE_A, a keyboard letter */, 0},
    };
    for (size_t i = 0; i < sizeof m / sizeof *m; i++) CHECK(key_button(m[i].k, 0) == m[i].b, "keycode %d → %#llx", m[i].k, (unsigned long long)key_button(m[i].k, 0));
    // every button bit is reached exactly once
    uint64_t all = 0; for (int k = 0; k < 300; k++) { uint64_t b = key_button(k, 0); CHECK(!(all & b), "bit %#llx twice", (unsigned long long)b); all |= b; }
    CHECK(all == 0xffff, "all sixteen buttons: %#llx", (unsigned long long)all);
}

static void t_pad(void) {
    PnGamepad p = {0}; uint64_t b; int32_t lx, ly, rx, ry;
    pn_hz_gamepad_key(&p, AK_BUTTON_B, 1, 0); pn_hz_gamepad_key(&p, AK_BUTTON_R1, 1, 0);
    pad_axis(&p, AA_X, 1); pad_axis(&p, AA_Y, -1);   // left stick right and up (Android y is down)
    pad_axis(&p, AA_Z, -0.5f); pad_axis(&p, AA_RZ, 0.05f);
    pad_out(&p, 0.1f, &b, &lx, &ly, &rx, &ry);
    CHECK(b == (DM_BTN_A | DM_BTN_R), "buttons %#llx", (unsigned long long)b);
    CHECK(lx == 23170 && ly == 23170, "a diagonal at full tilt stays on the circle: %d %d", lx, ly);
    CHECK(rx < 0 && rx > -DM_STICK_MAX / 2 && ry < 0, "right stick rescaled past the dead zone (y down on Android is y down here too): %d %d", rx, ry);
    pad_axis(&p, AA_Z, 0.05f); pad_axis(&p, AA_RZ, -0.05f); pad_out(&p, 0.1f, &b, &lx, &ly, &rx, &ry);
    CHECK(rx == 0 && ry == 0, "inside the dead zone: %d %d", rx, ry);
    pad_axis(&p, AA_X, 1); pad_axis(&p, AA_Y, 0); pad_out(&p, 0.1f, &b, &lx, &ly, &rx, &ry);
    CHECK(lx == DM_STICK_MAX && ly == 0, "full right: %d %d", lx, ly);
    pn_hz_gamepad_key(&p, AK_BUTTON_B, 0, 0);
    // triggers: on above 0.5, off below 0.4; the gas / brake axes count too
    pad_axis(&p, AA_LTRIGGER, 0.45f); pad_out(&p, 0.1f, &b, &lx, &ly, &rx, &ry); CHECK(!(b & DM_BTN_ZL), "ZL off at 0.45");
    pad_axis(&p, AA_LTRIGGER, 0.6f); pad_out(&p, 0.1f, &b, &lx, &ly, &rx, &ry); CHECK(b & DM_BTN_ZL, "ZL on at 0.6");
    pad_axis(&p, AA_LTRIGGER, 0.45f); pad_out(&p, 0.1f, &b, &lx, &ly, &rx, &ry); CHECK(b & DM_BTN_ZL, "ZL holds at 0.45");
    pad_axis(&p, AA_LTRIGGER, 0.3f); pad_out(&p, 0.1f, &b, &lx, &ly, &rx, &ry); CHECK(!(b & DM_BTN_ZL), "ZL off at 0.3");
    pad_axis(&p, AA_GAS, 1); pad_out(&p, 0.1f, &b, &lx, &ly, &rx, &ry); CHECK(b & DM_BTN_ZR, "gas is ZR");
    // the hat is the D-pad
    pad_axis(&p, AA_HAT_X, -1); pad_axis(&p, AA_HAT_Y, 1); pad_out(&p, 0.1f, &b, &lx, &ly, &rx, &ry);
    CHECK((b & (DM_BTN_LEFT | DM_BTN_DOWN | DM_BTN_UP | DM_BTN_RIGHT)) == (DM_BTN_LEFT | DM_BTN_DOWN), "hat left + down: %#llx", (unsigned long long)b);
    CHECK(!pad_axis(&p, 32 /* AXIS_GENERIC_1 */, 1), "an unknown axis is not used");
    {   // a batch with Z / RZ keeps RX / RY off the right stick; without Z / RZ, RX / RY are the right stick
        PnGamepad q = {0}; int ax[4] = {AA_Z, AA_RZ, AA_RX, AA_RY}; float v[4] = {0.9f, -0.9f, 0, 0};
        CHECK(pn_hz_gamepad_axes(&q, ax, v, 4) && q.rx == 0.9f && q.ry == -0.9f, "Z / RZ win: %f %f", q.rx, q.ry);
        float v2[2] = {0.3f, 0.4f};
        CHECK(pn_hz_gamepad_axes(&q, ax + 2, v2, 2) && q.rx == 0.3f && q.ry == 0.4f, "RX / RY alone: %f %f", q.rx, q.ry);
        int bad[1] = {40}; CHECK(!pn_hz_gamepad_axes(&q, bad, v, 1), "no used axis");
    }
    {   // a pad with no key layout (Generic.kl): the triggers on Z / RZ rest at -1, the right stick is RX / RY
        PnGamepad q = {0}; int ax[4] = {AA_Z, AA_RZ, AA_RX, AA_RY}; float rest[4] = {-1, -1, 0, 0};
        uint64_t b; int32_t lx, ly, rx, ry;
        CHECK(pn_hz_gamepad_axes(&q, ax, rest, 4) && q.z_kind == PN_GAMEPAD_Z_TRIGGERS && q.rx == 0 && q.ry == 0 && q.lt == 0 && q.rt == 0, "two released triggers: kind %d stick %f %f triggers %f %f", q.z_kind, q.rx, q.ry, q.lt, q.rt);
        pad_out(&q, 0.1f, &b, &lx, &ly, &rx, &ry);
        CHECK(!b && !rx && !ry, "released triggers press nothing and leave the right stick: %llx %d %d", (unsigned long long)b, rx, ry);
        float lt[4] = {1, -1, 0.5f, -0.25f};
        pn_hz_gamepad_axes(&q, ax, lt, 4); pad_out(&q, 0.1f, &b, &lx, &ly, &rx, &ry);
        CHECK(b == DM_BTN_ZL && q.rx == 0.5f && q.ry == -0.25f, "Z pressed is ZL, RX / RY the stick: %llx %f %f", (unsigned long long)b, q.rx, q.ry);
        float rt[4] = {-1, 1, 0, 0};
        pn_hz_gamepad_axes(&q, ax, rt, 4); pad_out(&q, 0.1f, &b, &lx, &ly, &rx, &ry);
        CHECK(b == DM_BTN_ZR, "RZ pressed is ZR: %llx", (unsigned long long)b);
        // its state cleared while a trigger is held: not known until both are released, then triggers again
        PnGamepad r = {0}; float held[4] = {0.8f, -1, 0, 0};
        pn_hz_gamepad_axes(&r, ax, held, 4); CHECK(r.z_kind == 0, "one trigger held: not decided (%d)", r.z_kind);
        pn_hz_gamepad_axes(&r, ax, rest, 4); CHECK(r.z_kind == PN_GAMEPAD_Z_TRIGGERS && r.rx == 0 && r.ry == 0, "decided when both are released (%d)", r.z_kind);
        // a right stick on Z / RZ rests at the centre: kept, also when it later reaches its corner
        PnGamepad s = {0}; float centre[4] = {0.02f, -0.01f, -1, -1}, corner[4] = {-1, -1, -1, -1};
        pn_hz_gamepad_axes(&s, ax, centre, 4); pn_hz_gamepad_axes(&s, ax, corner, 4);
        CHECK(s.z_kind == PN_GAMEPAD_Z_STICK && s.rx == -1 && s.ry == -1 && s.lt == 0, "a stick in its corner stays a stick: kind %d %f %f", s.z_kind, s.rx, s.ry);
        // a pad with trigger axes of its own never has Z / RZ as triggers
        PnGamepad t = {0}; int ax6[6] = {AA_Z, AA_RZ, AA_RX, AA_RY, AA_LTRIGGER, AA_RTRIGGER}; float v6[6] = {-1, -1, 0, 0, 0, 0};
        pn_hz_gamepad_axes(&t, ax6, v6, 6); CHECK(t.z_kind == 0 && t.rx == -1 && t.ry == -1, "trigger axes present: Z / RZ are the stick (%d)", t.z_kind);
    }
    CHECK(pad_axis(&p, AA_X, 0.0f / 0.0f) && p.lx == 0, "NaN reads 0");
}
static int ctl(const nxin_touch *t, uint64_t b) { for (int i = 0; i < t->n; i++) if (t->c[i].kind == NXT_BUTTON && t->c[i].buttons == b) return i; return -1; }
static int stick(const nxin_touch *t, int s) { for (int i = 0; i < t->n; i++) if (t->c[i].kind == NXT_STICK && t->c[i].stick == s) return i; return -1; }
static void t_touch(void) {
    nxin_touch t; nxin_touch_init(&t);
    uint64_t b; int32_t lx, ly, rx, ry; nxin_finger f[16];
    // the default layout has every button once, inside the screen, and no two controls overlap
    uint64_t all = 0;
    for (int i = 0; i < t.n; i++) {
        const nxhost_touch_control *c = &t.c[i]; all |= c->buttons;
        CHECK(c->x > 0 && c->x < 1 && c->y > 0 && c->y < 1 && c->r > 0, "control %d inside the screen", i);
        for (int j = 0; j < i; j++) { float dx, dy, d = dist(&t, &t.c[j], c->x, c->y, &dx, &dy); CHECK(d >= c->r + t.c[j].r - 1e-4f, "controls %s and %s overlap (%.3f < %.3f)", c->label, t.c[j].label, d, c->r + t.c[j].r); }
    }
    CHECK((all & 0xffff) == (0xffff & ~(DM_BTN_LS | DM_BTN_RS)), "every button but the stick clicks: %#llx", (unsigned long long)all);
    CHECK(stick(&t, 0) >= 0 && stick(&t, 1) >= 0, "two sticks");
    // press A, hold the left stick to the right, touch the picture with a third finger
    const nxhost_touch_control *A = &t.c[ctl(&t, DM_BTN_A)], *L = &t.c[stick(&t, 0)];
    CHECK(nxin_touch_event(&t, AM_DOWN, 7, A->x, A->y) == 1, "A down drives the pad");
    float a = t.sw / t.sh;
    CHECK(nxin_touch_event(&t, AM_POINTER_DOWN, 3, L->x + L->r * 0.3f / a, L->y) == 1, "stick grabbed");
    nxin_touch_event(&t, AM_MOVE, 3, L->x + L->r * 2 / a, L->y);   // dragged past the ring: full tilt
    nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry);
    CHECK(b == DM_BTN_A && lx == DM_STICK_MAX && ly == 0 && rx == 0, "A + stick right: %#llx %d %d", (unsigned long long)b, lx, ly);
    nxin_touch_event(&t, AM_MOVE, 3, L->x, L->y - L->r * 0.4f);   // up, half of full tilt (full at 0.8 r)
    nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry);
    CHECK(lx == 0 && ly > DM_STICK_MAX * 0.45 && ly < DM_STICK_MAX * 0.55, "stick up half: %d %d", lx, ly);
    CHECK(nxin_touch_event(&t, AM_POINTER_DOWN, 9, 0.5f, 0.45f) == 2, "a touch in the open is the touchscreen");
    int n = nxin_touch_fingers(&t, f, 16);
    CHECK(n == 1 && f[0].id == 0 && fabsf(f[0].x - 0.5f) < 1e-5f && fabsf(f[0].y - 0.45f) < 1e-5f, "one finger in slot 0: %d", n);
    CHECK(nxin_touch_event(&t, AM_POINTER_DOWN, 11, 0.55f, 0.5f) == 2 && nxin_touch_fingers(&t, f, 16) == 2 && f[1].id == 1, "the second finger takes slot 1");
    nxin_touch_event(&t, AM_POINTER_UP, 9, 0.5f, 0.45f);
    CHECK(nxin_touch_event(&t, AM_POINTER_DOWN, 12, 0.4f, 0.5f) == 2 && nxin_touch_fingers(&t, f, 16) == 2 && (f[0].id == 0 || f[1].id == 0), "a freed slot is reused");
    nxin_touch_event(&t, AM_POINTER_UP, 7, A->x, A->y);
    nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry); CHECK(b == 0 && ly > 0, "A released, the stick still held");
    nxin_touch_event(&t, AM_CANCEL, 0, 0, 0);
    nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry);
    CHECK(b == 0 && lx == 0 && ly == 0 && nxin_touch_fingers(&t, f, 16) == 0 && t.np == 0, "cancel lets everything go");
    // the D-pad by direction, with a dead spot in its centre
    int di = -1; for (int i = 0; i < t.n; i++) if (t.c[i].kind == NXT_DPAD) di = i;
    const nxhost_touch_control *D = &t.c[di];
    nxin_touch_event(&t, AM_DOWN, 1, D->x, D->y); nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry); CHECK(b == 0, "D-pad centre is nothing");
    nxin_touch_event(&t, AM_MOVE, 1, D->x + D->r * 0.7f / a, D->y + D->r * 0.7f); nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry);
    CHECK(b == (DM_BTN_RIGHT | DM_BTN_DOWN), "D-pad down-right: %#llx", (unsigned long long)b);
    nxin_touch_event(&t, AM_MOVE, 1, D->x, D->y - D->r * 0.8f); nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry); CHECK(b == DM_BTN_UP, "slides to up: %#llx", (unsigned long long)b);
    nxin_touch_event(&t, AM_UP, 1, 0, 0);
    // a cross D-pad's shape: its centre presses too, and its reach across and up and down follows its arms; only a D-pad has one, a new layout is round again
    int ai = ctl(&t, DM_BTN_A), kept = 0;
    CHECK(nxin_touch_dpad_shape(&t, ai, 1, 1, 1) == 0 && nxin_touch_dpad_shape(&t, -1, 1, 1, 1) == 0 && t.wide[ai] == 0, "a button takes no shape");
    CHECK(nxin_touch_dpad_shape(&t, di, 9, 0.1f, 1) == 1 && t.wide[di] == 1.5f && t.tall[di] == 0.5f && t.centre[di] == 1, "the shape is clamped to 0.5-1.5: %.2f %.2f", t.wide[di], t.tall[di]);
    nxin_touch_event(&t, AM_DOWN, 1, D->x + D->r * 0.15f / a, D->y); nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry);
    CHECK(b == DM_BTN_RIGHT, "the centre presses: in the old dead spot, right: %#llx", (unsigned long long)b);
    nxin_touch_event(&t, AM_MOVE, 1, D->x + D->r * 1.8f / a, D->y); nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry);
    CHECK(b == DM_BTN_RIGHT, "a long arm across reaches 1.8 radii: %#llx", (unsigned long long)b);
    nxin_touch_event(&t, AM_UP, 1, 0, 0);
    CHECK(nxin_touch_event(&t, AM_DOWN, 1, D->x, D->y - D->r * 0.8f) != 1, "a short arm up and down: 0.8 radii up is off the D-pad");
    nxin_touch_event(&t, AM_UP, 1, 0, 0);
    nxin_touch_dpad_shape(&t, di, 1, 1, 0);
    nxin_touch_event(&t, AM_DOWN, 1, D->x + D->r * 0.15f / a, D->y); nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry); CHECK(b == 0, "centre off: the dead spot again");
    nxin_touch_event(&t, AM_UP, 1, 0, 0);
    nxin_touch_dpad_shape(&t, di, 1.2f, 1.2f, 1);
    nxin_touch_set_layout(&t, t.c, t.n, &kept);
    CHECK(kept == t.n && t.wide[di] == 0 && t.centre[di] == 0, "a new layout: round");
    // a letterboxed picture: touches map into it, touches in the bars outside any control are dropped
    t.gx = 0.125f; t.gw = 0.75f;
    nxin_touch_event(&t, AM_DOWN, 2, 0.5f, 0.3f); n = nxin_touch_fingers(&t, f, 16);
    CHECK(n == 1 && fabsf(f[0].x - 0.5f) < 1e-5f, "picture coordinates: %.3f", n ? f[0].x : -1);
    nxin_touch_event(&t, AM_MOVE, 2, 0.05f, 0.3f); nxin_touch_fingers(&t, f, 16); CHECK(f[0].x == 0, "a finger that slides off stays on the edge");
    nxin_touch_event(&t, AM_UP, 2, 0, 0);
    CHECK(nxin_touch_event(&t, AM_DOWN, 4, 0.06f, 0.35f) == 0 && nxin_touch_fingers(&t, f, 16) == 0, "a touch in the bar is dropped");
    nxin_touch_event(&t, AM_UP, 4, 0, 0);
    // controls off: a touch on A is a finger
    t.enabled = 0; t.gx = 0; t.gw = 1;
    CHECK(nxin_touch_event(&t, AM_DOWN, 5, A->x, A->y) == 2, "controls off: touchscreen only");
    nxin_touch_event(&t, AM_UP, 5, 0, 0);
}
// The launcher's own layout: its controls drive the pad, a stick click is a button, a held touch is let go when the layout changes, n <= 0 brings the default back
static void t_layout(void) {
    nxin_touch t; nxin_touch_init(&t); uint64_t b; int32_t lx, ly, rx, ry; int kept = -1;
    CHECK(nxin_touch_event(&t, AM_DOWN, 1, t.c[ctl(&t, DM_BTN_A)].x, t.c[ctl(&t, DM_BTN_A)].y) == 1, "A held on the default layout");
    nxhost_touch_control c[3] = {{NXT_STICK, 0, 1, 0.9f, 0.8f, 0.1f, "R"}, {NXT_BUTTON, DM_BTN_RS, 0, 0.8f, 0.6f, 0.04f, "R3"}, {NXT_BUTTON, DM_BTN_B, 7, 0.1f, 0.1f, 0.05f, "B"}};
    CHECK(nxin_touch_set_layout(&t, c, 3, &kept) == 1 && kept == 3 && t.np == 0, "the held A is let go: %d", kept);
    nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry); CHECK(b == 0, "nothing held after the change");
    CHECK(t.c[2].stick == 0, "a button's stick index is normalised");
    CHECK(nxin_touch_event(&t, AM_DOWN, 2, 0.8f, 0.6f) == 1, "R3 pressed");
    nxin_touch_event(&t, AM_POINTER_DOWN, 3, 0.9f, 0.8f - 0.1f);   // right stick, pushed up past full tilt
    nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry);
    CHECK(b == DM_BTN_RS && rx == 0 && ry == DM_STICK_MAX && lx == 0, "R3 + right stick up: %#llx %d %d", (unsigned long long)b, rx, ry);
    CHECK(nxin_touch_event(&t, AM_POINTER_DOWN, 4, 0.5f, 0.5f) == 2, "the open picture is still the touchscreen");
    CHECK(nxin_touch_set_layout(&t, NULL, 0, &kept) == 3 && kept == 13 && ctl(&t, DM_BTN_A) >= 0, "the default layout back: %d", kept);
    nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry); CHECK(b == 0 && rx == 0 && ry == 0, "and nothing held");
}
// The feel (nxin_touch_tune): hold, slide, two buttons at once, D-pad diagonals, D-pad slide off, the contact area, an older launcher
static uint64_t held(const nxin_touch *t) { uint64_t b; int32_t lx, ly, rx, ry; nxin_touch_pad(t, &b, &lx, &ly, &rx, &ry); return b; }
static void around(const nxin_touch *t, const nxhost_touch_control *c, float deg, float radii, float *x, float *y) {   // deg counter-clockwise from the right, screen up
    float w = deg * 0.017453292f; *x = c->x + cosf(w) * radii * c->r * t->sh / t->sw; *y = c->y - sinf(w) * radii * c->r;
}
static void between(const nxhost_touch_control *a, const nxhost_touch_control *b, float f, float *x, float *y) { *x = a->x + (b->x - a->x) * f; *y = a->y + (b->y - a->y) * f; }
static uint64_t tap(nxin_touch *t, float x, float y, float size) { nxin_touch_event2(t, AM_DOWN, 1, x, y, size); uint64_t b = held(t); nxin_touch_event(t, AM_UP, 1, x, y); return b; }
static uint64_t tap_at(nxin_touch *t, const nxhost_touch_control *c, float deg, float radii) { float x, y; around(t, c, deg, radii, &x, &y); return tap(t, x, y, 0); }
static uint64_t tap_between(nxin_touch *t, const nxhost_touch_control *a, const nxhost_touch_control *b, float f) { float x, y; between(a, b, f, &x, &y); return tap(t, x, y, 0); }
#define RT DM_BTN_RIGHT
#define UP DM_BTN_UP
// Which buttons may press together (chordable) and the pair share's boundary, on buttons 2 radii apart so the 1.5 radius reach does not decide it
static void t_chord(void) {
    nxin_touch t; nxin_touch_init(&t); float x, y; const float a = 16.f / 9, r = 0.05f, d = 2 * r / a;
    const nxhost_touch_control c[] = {
        {NXT_BUTTON, DM_BTN_A, 0, 0.5f, 0.5f, r, "A"}, {NXT_BUTTON, DM_BTN_B, 0, 0.5f + d, 0.5f, r, "B"},   // face: chordable
        {NXT_BUTTON, DM_BTN_ZL, 0, 0.5f, 0.5f + 2.4f * r, r, "ZL"},   // 2.4 radii under A: the middle is 1.2 radii from each, in the ring, but not chordable with A
        {NXT_BUTTON, DM_BTN_UP, 0, 0.2f, 0.3f, r, "U"}, {NXT_BUTTON, DM_BTN_LEFT, 0, 0.2f - d, 0.3f, r, "L"}, {NXT_BUTTON, DM_BTN_DOWN, 0, 0.2f, 0.3f + 2.4f * r, r, "D"},
    };
    nxin_touch_set_layout(&t, c, 6, NULL); t.gx = 0; t.gy = 0; t.gw = 1; t.gh = 1;
    const nxhost_touch_control *A = &t.c[0], *B = &t.c[1], *Z = &t.c[2], *U = &t.c[3], *Lf = &t.c[4], *Dn = &t.c[5];
    nxin_touch_tune(&t, 100, 80, 1, NXT_FINGER_POINT, 100);
    CHECK(tap_between(&t, A, B, 0.27f) == DM_BTN_A && tap_between(&t, A, B, 0.32f) == (DM_BTN_A | DM_BTN_B), "100 %%: A alone below 29 %% of the way, both above");
    CHECK(tap_between(&t, B, A, 0.32f) == (DM_BTN_A | DM_BTN_B) && tap_between(&t, B, A, 0.27f) == DM_BTN_B, "100 %%: and from B's side");
    nxin_touch_tune(&t, 50, 80, 1, NXT_FINGER_POINT, 100);
    CHECK(tap_between(&t, A, B, 0.34f) == DM_BTN_A && tap_between(&t, A, B, 0.39f) == (DM_BTN_A | DM_BTN_B), "50 %%: both from 37 %% of the way");
    CHECK(tap_between(&t, A, Z, 0.5f) == 0, "A and ZL, 1.2 radii from each: the ring is for buttons that press together, so this is the game's");
    CHECK(tap_between(&t, A, Z, 0.3f) == DM_BTN_A && tap_between(&t, A, Z, 0.7f) == DM_BTN_ZL, "A and ZL: one each inside their own radius, never both");
    CHECK(tap_between(&t, U, Lf, 0.5f) == (DM_BTN_UP | DM_BTN_LEFT), "D-pad neighbours up and left press together");
    CHECK(tap_between(&t, U, Dn, 0.5f) == 0, "opposite D-pad directions do not, and the ring between them is the game's");
    around(&t, A, 90, 1.3f, &x, &y); CHECK(tap(&t, x, y, 0) == 0, "a lone button's ring: nothing");
}
static void t_feel(void) {
    nxin_touch t; nxin_touch_init(&t); float x, y; int32_t lx, ly, rx, ry; uint64_t b; nxin_finger f[16];
    const float a = 16.f / 9, r = 0.05f, off = 1.65f * r;   // the launcher's face buttons: 1.65 radii from the diamond's centre
    const nxhost_touch_control c[] = {
        {NXT_DPAD, DM_BTN_UP | DM_BTN_DOWN | DM_BTN_LEFT | DM_BTN_RIGHT, 0, 0.2f, 0.7f, 0.1f, ""},
        {NXT_BUTTON, DM_BTN_A, 0, 0.8f + off / a, 0.45f, r, "A"}, {NXT_BUTTON, DM_BTN_B, 0, 0.8f, 0.45f + off, r, "B"},
        {NXT_BUTTON, DM_BTN_X, 0, 0.8f, 0.45f - off, r, "X"}, {NXT_BUTTON, DM_BTN_Y, 0, 0.8f - off / a, 0.45f, r, "Y"},
        {NXT_BUTTON, DM_BTN_L, 0, 0.45f, 0.2f, r, "L"}, {NXT_BUTTON, DM_BTN_R, 0, 0.45f + 2 * r / a, 0.2f, r, "R"},   // L and R touch: no gap between them
        {NXT_STICK, 0, 0, 0.2f, 0.3f, 0.1f, ""}, {NXT_BUTTON, DM_BTN_MINUS, 0, 0.2f + 0.25f / a, 0.7f, 0.03f, "-"},
    };
    nxin_touch_set_layout(&t, c, 9, NULL);
    const nxhost_touch_control *D = &t.c[0], *A = &t.c[1], *B = &t.c[2], *L = &t.c[5], *R = &t.c[6], *S = &t.c[7], *M = &t.c[8];
    CHECK(t.pair == 50 && t.diagonal == 80 && t.dpad_slide == 1 && t.method == NXT_FINGER_POINT && t.contact == 100, "the default feel");

    // hold: a finger on A keeps it past its reach (1 radius) inside its hold (1.5 × 1.5 radii); a new finger there gets the tight box; past the hold A lets go and the
    // finger holds nothing (it never turns into a touchscreen finger), and back in reach it presses A again
    nxin_touch_event(&t, AM_DOWN, 1, A->x, A->y); CHECK(held(&t) == DM_BTN_A, "A down");
    around(&t, A, 0, 2.0f, &x, &y); nxin_touch_event(&t, AM_MOVE, 1, x, y); CHECK(held(&t) == DM_BTN_A, "A held 2 radii out: %#llx", (unsigned long long)held(&t));
    CHECK(nxin_touch_event(&t, AM_POINTER_DOWN, 2, x, y) == 2, "a new finger there is a touchscreen finger"); nxin_touch_event(&t, AM_POINTER_UP, 2, x, y);
    around(&t, A, 0, 2.4f, &x, &y); nxin_touch_event(&t, AM_MOVE, 1, x, y);
    CHECK(held(&t) == 0 && nxin_touch_fingers(&t, f, 16) == 0, "let go past the hold: %#llx", (unsigned long long)held(&t));
    around(&t, A, 0, 0.9f, &x, &y); nxin_touch_event(&t, AM_MOVE, 1, x, y); CHECK(held(&t) == DM_BTN_A, "back in reach: A again");
    nxin_touch_event(&t, AM_UP, 1, x, y); CHECK(held(&t) == 0, "A up");
    // the D-pad's hold is its reach (1.3 radii) × 1.4
    CHECK(tap_at(&t, D, 180, 1.6f) == 0, "a new finger 1.6 radii left of the D-pad: nothing");
    around(&t, D, 180, 0.7f, &x, &y); nxin_touch_event(&t, AM_DOWN, 1, x, y);
    around(&t, D, 180, 1.7f, &x, &y); nxin_touch_event(&t, AM_MOVE, 1, x, y); CHECK(held(&t) == DM_BTN_LEFT, "D-pad left held 1.7 radii out");
    around(&t, D, 180, 1.9f, &x, &y); nxin_touch_event(&t, AM_MOVE, 1, x, y); CHECK(held(&t) == 0, "let go past 1.82 radii");
    nxin_touch_event(&t, AM_UP, 1, x, y);

    // slide (two at once off): A to B, over a little past the middle (the held button counts 1.5 times its size), and back the same way
    nxin_touch_tune(&t, 0, 80, 1, NXT_FINGER_POINT, 100);
    nxin_touch_event(&t, AM_DOWN, 1, A->x, A->y);
    static const struct { float f; uint64_t want; } slide[] = {{0.55f, DM_BTN_A}, {0.65f, DM_BTN_B}, {1, DM_BTN_B}, {0.45f, DM_BTN_B}, {0.35f, DM_BTN_A}};
    for (size_t i = 0; i < sizeof slide / sizeof *slide; i++) {
        between(A, B, slide[i].f, &x, &y); nxin_touch_event(&t, AM_MOVE, 1, x, y);
        CHECK(held(&t) == slide[i].want, "slide at %.2f of the way from A to B: %#llx", slide[i].f, (unsigned long long)held(&t));
    }
    nxin_touch_event(&t, AM_UP, 1, x, y);
    // from the D-pad over the gap onto a button; never onto a stick
    around(&t, D, 0, 0.7f, &x, &y); nxin_touch_event(&t, AM_DOWN, 1, x, y); CHECK(held(&t) == RT, "D-pad right");
    nxin_touch_event(&t, AM_MOVE, 1, M->x, M->y); CHECK(held(&t) == DM_BTN_MINUS, "slid onto minus: %#llx", (unsigned long long)held(&t));
    nxin_touch_event(&t, AM_MOVE, 1, S->x + 0.5f * S->r / a, S->y); nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry);
    CHECK(b == 0 && lx == 0 && ly == 0, "over the stick: nothing (%#llx %d %d)", (unsigned long long)b, lx, ly);
    nxin_touch_event(&t, AM_UP, 1, x, y);
    // a stick keeps its finger for its whole life, far past its 4× box; a second finger on it is dropped. Two fingers on one button: it stays down until both lift
    nxin_touch_event(&t, AM_DOWN, 1, S->x, S->y); nxin_touch_event(&t, AM_MOVE, 1, A->x, A->y); nxin_touch_pad(&t, &b, &lx, &ly, &rx, &ry);
    CHECK(b == 0 && lx > DM_STICK_MAX * 0.9, "the stick finger on A: stick right at full tilt, A not pressed (%#llx %d)", (unsigned long long)b, lx);
    CHECK(nxin_touch_event(&t, AM_POINTER_DOWN, 2, S->x, S->y) == 0, "a second finger on the stick is dropped");
    nxin_touch_event(&t, AM_POINTER_UP, 2, S->x, S->y); nxin_touch_event(&t, AM_UP, 1, A->x, A->y);
    nxin_touch_event(&t, AM_DOWN, 1, L->x, L->y); CHECK(nxin_touch_event(&t, AM_POINTER_DOWN, 2, L->x, L->y) == 1, "a second finger on L presses it too");
    nxin_touch_event(&t, AM_POINTER_UP, 1, L->x, L->y); CHECK(held(&t) == DM_BTN_L, "L held by the second finger");
    nxin_touch_event(&t, AM_UP, 2, L->x, L->y); CHECK(held(&t) == 0, "both up");

    // two buttons at once: 50 % presses both in the middle, the one alone a quarter of the way; 0 % never two; 100 % a wider share. Any two buttons in reach, not only a diamond
    nxin_touch_tune(&t, 50, 80, 1, NXT_FINGER_POINT, 100);
    CHECK(tap_between(&t, A, B, 0.5f) == (DM_BTN_A | DM_BTN_B), "50 %%: midway between A and B presses both");
    CHECK(tap_between(&t, A, B, 0.25f) == DM_BTN_A, "50 %%: a quarter of the way from A presses A");
    CHECK(tap_between(&t, A, B, 0.6f) == (DM_BTN_A | DM_BTN_B) && tap_between(&t, A, B, 0.7f) == DM_BTN_B, "50 %%: the middle third presses both");
    b = tap_between(&t, L, R, 0.5f); CHECK(b == DM_BTN_L || b == DM_BTN_R, "50 %%: L and R are never pressed together: %#llx", (unsigned long long)b);
    CHECK(tap_between(&t, A, &t.c[4], 0.5f) == 0, "the diamond's centre is in reach of none");
    nxin_touch_tune(&t, 0, 80, 1, NXT_FINGER_POINT, 100);
    b = tap_between(&t, A, B, 0.5f); CHECK(b == DM_BTN_A || b == DM_BTN_B, "0 %%: one at a time: %#llx", (unsigned long long)b);
    nxin_touch_tune(&t, 100, 80, 1, NXT_FINGER_POINT, 100);
    CHECK(tap_between(&t, A, B, 0.5f) == (DM_BTN_A | DM_BTN_B), "100 %%: midway");

    // reach: a button takes a touch out to 1 radius; the ring out to 1.5 radii is only the middle between two buttons that can be pressed together, anywhere else it is
    // the game's touchscreen (a finger there is a touchscreen finger)
    nxin_touch_tune(&t, 50, 80, 1, NXT_FINGER_POINT, 100); t.gx = 0; t.gy = 0; t.gw = 1; t.gh = 1;
    CHECK(tap_at(&t, A, 0, 0.95f) == DM_BTN_A && tap_at(&t, A, 0, 1.3f) == 0, "alone: A reaches 1 radius, not 1.3");
    around(&t, A, 0, 1.3f, &x, &y); CHECK(nxin_touch_event(&t, AM_DOWN, 1, x, y) == 2, "1.3 radii out: a touchscreen finger"); nxin_touch_event(&t, AM_UP, 1, x, y);
    CHECK(tap_between(&t, A, B, 0.5f) == (DM_BTN_A | DM_BTN_B), "between A and B (1.17 radii from each): both");
    around(&t, L, 90, 1.3f, &x, &y); CHECK(tap(&t, x, y, 0) == 0, "L alone: 1.3 radii out is the game's");
    CHECK(tap_between(&t, &t.c[1], &t.c[5], 0.5f) == 0, "a button and an unrelated one: no ring");
    // D-pad diagonals at 0.7 radii: 80 % straight to 25°, diagonal from there to 65°; 100 % diagonal from 22.5°; 0 % four ways. The dead centre stays 0.2 radii
    static const struct { int pct; float deg; uint64_t want; } diag[] = {
        {80, 24, RT}, {80, 26, RT | UP}, {80, 45, RT | UP}, {80, 64, RT | UP}, {80, 66, UP},
        {100, 21, RT}, {100, 24, RT | UP}, {100, 66, RT | UP}, {100, 69, UP},
        {0, 30, RT}, {0, 44, RT}, {0, 46, UP},
    };
    for (size_t i = 0; i < sizeof diag / sizeof *diag; i++) {
        nxin_touch_tune(&t, 50, diag[i].pct, 1, NXT_FINGER_POINT, 100);
        CHECK(tap_at(&t, D, diag[i].deg, 0.7f) == diag[i].want, "diagonals %d %% at %.0f°: %#llx", diag[i].pct, diag[i].deg, (unsigned long long)tap_at(&t, D, diag[i].deg, 0.7f));
        CHECK(tap_at(&t, D, diag[i].deg, 0.15f) == 0, "dead centre at %d %%", diag[i].pct);
    }
    nxin_touch_tune(&t, 50, 100, 1, NXT_FINGER_POINT, 100); CHECK(tap_at(&t, D, 225, 0.7f) == (DM_BTN_LEFT | DM_BTN_DOWN), "100 %%: down-left");

    // D-pad slide off: the first direction stays until the finger lifts, over other directions and onto a button alike; a touch in the dead centre takes the first it reaches
    nxin_touch_tune(&t, 50, 80, 0, NXT_FINGER_POINT, 100);
    around(&t, D, 0, 0.7f, &x, &y); nxin_touch_event(&t, AM_DOWN, 1, x, y);
    around(&t, D, 90, 0.7f, &x, &y); nxin_touch_event(&t, AM_MOVE, 1, x, y); CHECK(held(&t) == RT, "slide off: still right over up");
    nxin_touch_event(&t, AM_MOVE, 1, M->x, M->y); CHECK(held(&t) == RT, "slide off: still right over minus");
    nxin_touch_event(&t, AM_UP, 1, x, y); CHECK(held(&t) == 0, "lifted");
    nxin_touch_event(&t, AM_DOWN, 1, D->x, D->y); CHECK(held(&t) == 0, "the dead centre");
    around(&t, D, 90, 0.7f, &x, &y); nxin_touch_event(&t, AM_MOVE, 1, x, y);
    around(&t, D, 0, 0.7f, &x, &y); nxin_touch_event(&t, AM_MOVE, 1, x, y); CHECK(held(&t) == UP, "the first direction reached stays: %#llx", (unsigned long long)held(&t));
    nxin_touch_event(&t, AM_UP, 1, x, y);
    nxin_touch_tune(&t, 50, 80, 1, NXT_FINGER_POINT, 100);
    around(&t, D, 0, 0.7f, &x, &y); nxin_touch_event(&t, AM_DOWN, 1, x, y);
    around(&t, D, 90, 0.7f, &x, &y); nxin_touch_event(&t, AM_MOVE, 1, x, y); CHECK(held(&t) == UP, "slide on: up");
    nxin_touch_event(&t, AM_UP, 1, x, y);

    // contact area: a fingertip whose tips reach into two directions or two buttons presses both. Size: the contact's diameter in screen heights, × contact %
    around(&t, D, 15, 0.62f, &x, &y);
    CHECK(tap(&t, x, y, 0.1f) == RT, "finger point: right");
    nxin_touch_tune(&t, 50, 80, 1, NXT_CONTACT_AREA, 100); CHECK(tap(&t, x, y, 0.1f) == (RT | UP), "contact: its top tip reaches up: %#llx", (unsigned long long)tap(&t, x, y, 0.1f));
    nxin_touch_tune(&t, 50, 80, 1, NXT_CONTACT_AREA, 50); CHECK(tap(&t, x, y, 0.1f) == RT, "contact at 50 %%: right alone");
    nxin_touch_tune(&t, 50, 80, 1, NXT_CONTACT_AREA, 300); CHECK(tap(&t, x, y, 0.1f / 3) == (RT | UP), "contact at 300 %% of a third the size: right and up");
    nxin_touch_tune(&t, 50, 80, 1, NXT_CONTACT_AREA, 100); CHECK(tap(&t, x, y, 0) == RT, "contact without a size: the centre, four ways");
    between(L, R, 0.25f, &x, &y);
    CHECK(tap(&t, x, y, 1.2f * r) == (DM_BTN_L | DM_BTN_R), "contact: a fingertip over L and R presses both");
    nxin_touch_tune(&t, 50, 80, 1, NXT_FINGER_POINT, 100); CHECK(tap(&t, x, y, 1.2f * r) == DM_BTN_L, "finger point: L alone");
    nxin_touch_tune(&t, 50, 80, 1, NXT_BOTH, 100); CHECK(tap(&t, x, y, 1.2f * r) == (DM_BTN_L | DM_BTN_R), "both: the contact's");
    around(&t, D, 30, 0.7f, &x, &y); CHECK(tap(&t, x, y, 0) == (RT | UP), "both: the finger point's diagonal");
    nxin_touch_tune(&t, -5, 400, 7, 9, 1000); CHECK(t.pair == 0 && t.diagonal == 100 && t.dpad_slide == 1 && t.method == NXT_BOTH && t.contact == 300, "clamped");
    nxin_touch_tune(&t, 50, 80, 1, NXT_FINGER_POINT, 10); CHECK(t.contact == 50, "contact at least 50 %%");

    // the right stick turned over for the game: each axis on its own, the left stick and the drawn state as the thumbs are
    nxin_touch v; nxin_touch_init(&v); int L0 = -1, R0 = -1;
    for (int i = 0; i < v.n; i++) if (v.c[i].kind == NXT_STICK) { if (v.c[i].stick) R0 = i; else L0 = i; }
    CHECK(L0 >= 0 && R0 >= 0, "the default layout has both sticks");
    nxin_touch_event(&v, AM_DOWN, 1, v.c[L0].x, v.c[L0].y); nxin_touch_event(&v, AM_DOWN, 2, v.c[R0].x, v.c[R0].y);
    nxin_touch_event(&v, AM_MOVE, 1, v.c[L0].x + 0.02f, v.c[L0].y - 0.03f); nxin_touch_event(&v, AM_MOVE, 2, v.c[R0].x + 0.02f, v.c[R0].y - 0.03f);
    int32_t l0, l1, r0, r1; nxin_touch_pad(&v, &b, &l0, &l1, &r0, &r1); const float sx = v.sx[1], sy = v.sy[1];
    CHECK(l0 > 0 && l1 > 0 && r0 > 0 && r1 > 0, "both sticks right and up");
    for (int inv = 0; inv < 4; inv++) {
        v.invert = inv; nxin_touch_pad(&v, &b, &lx, &ly, &rx, &ry);
        CHECK(lx == l0 && ly == l1 && rx == (inv & NXIN_INVERT_RX ? -r0 : r0) && ry == (inv & NXIN_INVERT_RY ? -r1 : r1), "invert %d: %d %d %d %d", inv, lx, ly, rx, ry);
        CHECK(v.sx[1] == sx && v.sy[1] == sy, "invert %d: the drawn stick follows the thumb", inv);
    }

    // an older launcher: no contact size (nxin_touch_event) and no tune, so the default feel; its contact sizes would read 0
    nxin_touch u; nxin_touch_init(&u); nxin_touch_set_layout(&u, c, 9, NULL);
    CHECK(tap_between(&u, A, B, 0.5f) == (DM_BTN_A | DM_BTN_B) && tap_at(&u, D, 30, 0.7f) == (RT | UP) && tap_at(&u, D, 24, 0.7f) == RT, "the default feel without a tune");
    nxin_touch_event(&u, AM_DOWN, 1, A->x, A->y); CHECK(u.p[0].size == 0 && held(&u) == DM_BTN_A, "no size");
    nxin_touch_event2(&u, AM_MOVE, 1, A->x, A->y, NAN); CHECK(u.p[0].size == 0, "a NaN size reads 0");
    nxin_touch_event2(&u, AM_MOVE, 1, A->x, A->y, 5); CHECK(u.p[0].size == 1, "at most the screen's height");
    nxin_touch_event(&u, AM_CANCEL, 0, 0, 0); CHECK(held(&u) == 0 && u.np == 0, "cancel");
}
static void t_motion(void) {
    float acc[3], rot[3];
    // lying face up: +9.81 m/s² on z is gravity (0, 0, -1) in the Switch frame
    nxin_motion_to_switch(0, (float[]){0, 0, 9.80665f}, (float[]){0, 0, 0}, acc, rot);
    CHECK(fabsf(acc[2] + 1) < 1e-5f && fabsf(acc[0]) < 1e-6f, "face up: %f %f %f", acc[0], acc[1], acc[2]);
    // ROTATION_90: landscape with the phone's top to the left; held upright, gravity points to the phone's -x, which is the picture's down (-y)... the phone's +x is the picture's up
    nxin_motion_to_switch(1, (float[]){9.80665f, 0, 0}, (float[]){0, 0.5f, 0}, acc, rot);
    CHECK(fabsf(acc[1] + 1) < 1e-5f && fabsf(acc[0]) < 1e-6f, "ROTATION_90 upright: %f %f %f", acc[0], acc[1], acc[2]);
    CHECK(fabsf(rot[0] + 0.5f) < 1e-6f, "ROTATION_90: the phone's y turn is the picture's -x: %f %f %f", rot[0], rot[1], rot[2]);
    nxin_motion_to_switch(3, (float[]){-9.80665f, 0, 0}, (float[]){0, 0, 0}, acc, rot);
    CHECK(fabsf(acc[1] + 1) < 1e-5f, "ROTATION_270 upright: %f %f %f", acc[0], acc[1], acc[2]);
    nxin_motion_to_switch(2, (float[]){0, -9.80665f, 0}, (float[]){0, 0, 0}, acc, rot);
    CHECK(fabsf(acc[1] + 1) < 1e-5f, "ROTATION_180 upright: %f %f %f", acc[0], acc[1], acc[2]);
}
static void t_shake(void) {
    nxin_shake s = {.thr = 1.5f}; uint64_t t = 1000000000ull; int on = 0;
    for (int i = 0; i < 100; i++, t += 10000000) on |= nxin_shake_feed(&s, (float[]){0, 0, -1}, t);
    CHECK(!on, "still: no shake");
    CHECK(nxin_shake_feed(&s, (float[]){2.5f, 0, -1}, t), "a 2.5 G jolt is a shake"); t += 10000000;
    CHECK(nxin_shake_feed(&s, (float[]){0, 0, -1}, t + 50000000), "still shaking 60 ms later");
    CHECK(!nxin_shake_feed(&s, (float[]){0, 0, -1}, t + 200000000), "over 120 ms after the last hit");
    CHECK(!nxin_shake_feed(&s, (float[]){0.8f, 0, -1}, t + 210000000), "0.8 G is no shake");
}
// a controller's own map (the Controllers page) over DM_PAD_MAP: its entries win, the rest keep DM_PAD_MAP's, not the default by position
static void t_map_over(void) {
    PnGamepadMap base, own, m; char bad[64];
    pn_hz_gamepad_map_parse(&base, "BUTTON_A=A,BUTTON_B=B,BUTTON_X=X,BUTTON_Y=Y", bad, sizeof bad);
    pn_hz_gamepad_map_parse(&own, "BUTTON_A=B,BUTTON_B=A,BUTTON_L1=ZL", bad, sizeof bad);
    pn_hz_gamepad_map_over(&m, &base, &own);
    PnGamepad p = {.map = &m};
    CHECK(pn_hz_gamepad_button(&p, AK_BUTTON_A, 0) == DM_BTN_B && pn_hz_gamepad_button(&p, AK_BUTTON_B, 0) == DM_BTN_A, "the controller's own A / B");
    CHECK(pn_hz_gamepad_button(&p, AK_BUTTON_X, 0) == DM_BTN_X && pn_hz_gamepad_button(&p, AK_BUTTON_Y, 0) == DM_BTN_Y, "X / Y from DM_PAD_MAP, not by position");
    CHECK(pn_hz_gamepad_button(&p, AK_BUTTON_L1, 0) == DM_BTN_ZL && pn_hz_gamepad_button(&p, AK_BUTTON_R1, 0) == DM_BTN_R, "its own L1, the default R1");
    pn_hz_gamepad_map_over(&m, NULL, &own);
    CHECK(pn_hz_gamepad_button(&p, AK_BUTTON_A, 0) == DM_BTN_B && pn_hz_gamepad_button(&p, AK_BUTTON_X, 0) == DM_BTN_Y, "without DM_PAD_MAP the rest by position");
    pn_hz_gamepad_map_over(&m, &base, NULL);
    CHECK(m.set == base.set && pn_hz_gamepad_button(&p, AK_BUTTON_A, 0) == DM_BTN_A, "no own map: DM_PAD_MAP");
}
static void t_map(void) {
    PnGamepadMap m; char bad[64];
    CHECK(pn_hz_gamepad_map_parse(&m, "BUTTON_A=A, BUTTON_B=B,BUTTON_L2=NONE,BUTTON_C=ZR,BUTTON_Q=A,DPAD_UP=xx", bad, sizeof bad) == 4, "four entries");
    CHECK(!strcmp(bad, "BUTTON_Q=A"), "the first unreadable entry: %s", bad);
    PnGamepad p = {.map = &m}; uint64_t b; int32_t lx, ly, rx, ry;
    CHECK(pn_hz_gamepad_button(&p, AK_BUTTON_A, 0) == DM_BTN_A && pn_hz_gamepad_button(&p, AK_BUTTON_B, 0) == DM_BTN_B, "A / B by the map, not by position");
    CHECK(pn_hz_gamepad_button(&p, AK_BUTTON_X, 0) == DM_BTN_Y && pn_hz_gamepad_button(&p, AK_DPAD_UP, 0) == DM_BTN_UP, "unmapped keys keep the default");
    CHECK(pn_hz_gamepad_button(&p, AK_BUTTON_A, 2) == DM_BTN_A && pn_hz_gamepad_button(&p, AK_BUTTON_X, 1) == DM_BTN_X, "the map wins over labelled; the rest follow it");
    CHECK(pn_hz_gamepad_key(&p, AK_BUTTON_L2, 1, 0) == 1 && p.keys == 0, "NONE: consumed, nothing pressed");
    CHECK(pn_hz_gamepad_key(&p, AK_BUTTON_C, 1, 0) == 1 && p.keys == DM_BTN_ZR, "BUTTON_C mapped to ZR");
    pn_hz_gamepad_key(&p, AK_BUTTON_C, 0, 0); CHECK(p.keys == 0, "released");
    CHECK(pn_hz_gamepad_key(&p, AK_BUTTON_Z, 1, 0) == 0, "BUTTON_Z unmapped: not the pad's");
    pad_axis(&p, AA_LTRIGGER, 1); pad_axis(&p, AA_RTRIGGER, 1); pad_out(&p, 0.1f, &b, &lx, &ly, &rx, &ry);
    CHECK(b == DM_BTN_ZR, "the analog L2 follows BUTTON_L2=NONE, R2 stays ZR: %#llx", (unsigned long long)b);
    pn_hz_gamepad_map_parse(&m, "DPAD_LEFT=Y,BUTTON_R2=MINUS", bad, sizeof bad);
    PnGamepad q = {.map = &m}; pad_axis(&q, AA_HAT_X, -1); pad_axis(&q, AA_RTRIGGER, 1); pad_out(&q, 0.1f, &b, &lx, &ly, &rx, &ry);
    CHECK(b == (DM_BTN_Y | DM_BTN_MINUS) && !*bad, "the hat and the analog trigger by the map: %#llx", (unsigned long long)b);
    CHECK(pn_hz_gamepad_map_parse(&m, "", bad, sizeof bad) == 0 && m.set == 0 && pn_hz_gamepad_map_parse(&m, NULL, NULL, 0) == 0, "empty");
    for (int i = 0; i < 16; i++) { char spec[32]; snprintf(spec, sizeof spec, "BUTTON_A=%s", pn_hz_gamepad_button_name((uint32_t)i)); pn_hz_gamepad_map_parse(&m, spec, bad, sizeof bad); CHECK(m.to[0] == 1ull << i, "%s", spec); }
}
static void t_fit(void) {
    int r[4];
    pn_sched_fit_rect(2400, 1080, 1920, 1080, 0, 100, 5000, 5000, r); CHECK(r[0] == 240 && r[1] == 0 && r[2] == 1920 && r[3] == 1080, "fit, centred: %d %d %d %d", r[0], r[1], r[2], r[3]);
    pn_sched_fit_rect(2400, 1080, 1920, 1080, 0, 100, 0, 5000, r); CHECK(r[0] == 0, "placed left");
    pn_sched_fit_rect(1200, 900, 1920, 1080, 0, 100, 5000, 5000, r); CHECK(r[0] == 0 && r[1] == 112 && r[2] == 1200 && r[3] == 675, "4:3, bars top and bottom: %d %d %d %d", r[0], r[1], r[2], r[3]);
    pn_sched_fit_rect(1200, 900, 1920, 1080, 1, 100, 5000, 5000, r); CHECK(r[0] == 0 && r[1] == 0 && r[2] == 1200 && r[3] == 900, "stretch fills");
    pn_sched_fit_rect(1920, 1080, 0, 0, 0, 100, 5000, 5000, r); CHECK(r[2] <= 1920 && r[3] <= 1080, "no crop: inside the display");
    // Picture size: a share of the fitted (or stretched) rectangle, its aspect kept, placed in the larger free space (PictureFit.rect is the launcher's twin)
    pn_sched_fit_rect(2400, 1080, 1920, 1080, 0, 80, 5000, 5000, r); CHECK(r[0] == 432 && r[1] == 108 && r[2] == 1536 && r[3] == 864, "80 %%, centred: %d %d %d %d", r[0], r[1], r[2], r[3]);
    pn_sched_fit_rect(2400, 1080, 1920, 1080, 0, 80, 5000, 0, r); CHECK(r[1] == 0 && r[0] == 432, "80 %%, top: %d %d", r[0], r[1]);
    pn_sched_fit_rect(1200, 900, 1920, 1080, 1, 50, 5000, 5000, r); CHECK(r[0] == 300 && r[1] == 225 && r[2] == 600 && r[3] == 450, "stretch at 50 %%: %d %d %d %d", r[0], r[1], r[2], r[3]);
    pn_sched_fit_rect(2400, 1080, 1920, 1080, 0, 10, 5000, 5000, r); CHECK(r[2] == 960 && r[3] == 540, "below 50 %% reads as 50: %d %d", r[2], r[3]);
    pn_sched_fit_rect(2400, 1080, 1920, 1080, 0, 0, 5000, 5000, r); CHECK(r[2] == 1920 && r[3] == 1080, "0 (unset) reads as 100");
}
// The gyroscope's clock behind the host's (GitHub issue #3256): hle_hid.c motion_set takes a sample only within 300 ms of now and after the last one it took
typedef struct { uint64_t last; int taken, dropped; } skew_sink;
static void skew_take(skew_sink *k, uint64_t now, int64_t ts) {   // input_android.c's clamp, then motion_set's rule
    uint64_t t = ts > 0 && (uint64_t)ts < now ? (uint64_t)ts : now;
    if (!t || t > now || now - t > 300000000ull || (k->last && t <= k->last)) { k->dropped++; return; }
    k->last = t; k->taken++;
}
static void t_sensor_skew(void) {
    const uint64_t ms = 1000000ull, s = 1000 * ms;
    // prompt delivery (1 to 20 ms, as measured on an AYN Thor and a phone at 200 Hz): nothing moves
    { nxin_sensor_skew k = {0}; int moved = 0; uint64_t now = 100 * s;
      for (int i = 0; i < 400; i++, now += 5 * ms) moved |= nxin_sensor_skew_feed(&k, now, (int64_t)((1 + i % 20) * ms)) != 0;
      CHECK(!moved, "prompt samples keep their own times"); }
    // after deep sleep: 13 s behind, slewed back 889 ms a minute (the issue's log), one sample a read every 5 ms. Without the shift every sample is dropped; with it, all are taken,
    // at most 20 ms behind, until the clock catches up
    { nxin_sensor_skew k = {0}; skew_sink with = {0}, without = {0}; uint64_t now = 2000 * s; int64_t lag = 13 * (int64_t)s, worst = 0, back = 0, prev_add = INT64_MAX;
      for (int i = 0; i < 60 * 200; i++, now += 5 * ms, lag -= (int64_t)(889 * ms) / (60 * 200)) {
          int64_t ts = (int64_t)now - lag, add = nxin_sensor_skew_feed(&k, now, lag);
          skew_take(&with, now, ts + add); skew_take(&without, now, ts);
          if ((int64_t)now - (ts + add) > worst) worst = (int64_t)now - (ts + add);
          if (add > prev_add) back++;   // the shift only shrinks while the clock catches up
          prev_add = add;
      }
      CHECK(without.taken == 0, "13 s behind: every sample dropped without the shift (%d taken)", without.taken);
      CHECK(with.dropped == 0 && with.taken == 60 * 200, "13 s behind: every sample taken with it (%d taken, %d dropped)", with.taken, with.dropped);
      CHECK(worst <= (int64_t)(NXIN_SENSOR_LAG_OK_NS + 1 * ms), "at most 20 ms behind: %lld ns", (long long)worst);
      CHECK(!back, "the shift grew %lld times while the clock caught up", (long long)back); }
    // caught up: the shift ends without a step back in the samples' times
    { nxin_sensor_skew k = {0}; skew_sink sk = {0}; uint64_t now = 3000 * s; int64_t lag = 60 * (int64_t)ms, add = 0;
      for (int i = 0; i < 2000; i++, now += 5 * ms, lag = lag > (int64_t)(2 * ms) ? lag - (int64_t)(100 * 1000) : (int64_t)(2 * ms)) { add = nxin_sensor_skew_feed(&k, now, lag); skew_take(&sk, now, (int64_t)now - lag + add); }
      CHECK(add == 0 && sk.dropped == 0, "caught up: no shift (%lld), nothing dropped on the way (%d)", (long long)add, sk.dropped); }
    // a read held up among prompt ones (a backlog, the thread descheduled) moves nothing: its samples keep their own times
    { nxin_sensor_skew k = {0}; uint64_t now = 4000 * s; int moved = 0;
      for (int i = 0; i < 300; i++, now += 5 * ms) moved |= nxin_sensor_skew_feed(&k, now, (int64_t)((i == 150 ? 160 : 2) * ms)) != 0;
      CHECK(!moved, "one late read moves nothing"); }
    // a sleep after prompt reads: the window before it does not hide the new lag
    { nxin_sensor_skew k = {0}; uint64_t now = 5000 * s;
      for (int i = 0; i < 300; i++, now += 5 * ms) nxin_sensor_skew_feed(&k, now, (int64_t)(2 * ms));
      now += 27 * 60 * s;
      int64_t add = nxin_sensor_skew_feed(&k, now, 5 * (int64_t)s);
      CHECK(add == 5 * (int64_t)s - NXIN_SENSOR_LAG_OK_NS, "the first read after a sleep: %lld ns", (long long)add); }
    // a read of several samples: one shift for all, their spacing kept
    { nxin_sensor_skew k = {0}; uint64_t now = 6000 * s; int64_t t[4], add = 0;
      for (int i = 0; i < 4; i++) t[i] = (int64_t)now - 9 * (int64_t)s - (3 - i) * 5 * (int64_t)ms;
      add = nxin_sensor_skew_feed(&k, now, (int64_t)now - t[3]);
      for (int i = 1; i < 4; i++) CHECK((t[i] + add) - (t[i - 1] + add) == 5 * (int64_t)ms, "spacing kept");
      CHECK((int64_t)now - (t[3] + add) == NXIN_SENSOR_LAG_OK_NS, "the newest 20 ms behind: %lld", (long long)((int64_t)now - (t[3] + add))); }
}
int main(void) {
    t_sensor_skew();
    t_map(); t_map_over(); t_fit();
    t_keys(); t_pad(); t_touch(); t_layout(); t_motion(); t_shake();
    t_feel(); t_chord();
    if (fails) { printf("t_android_input: %d failures\n", fails); return 1; }
    printf("t_android_input: ok\n");
    return 0;
}
