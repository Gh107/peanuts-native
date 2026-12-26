// Android input → touch / motion state, the pure part (input_map.h)
#include "input_map.h"
#include "../motion_fusion.h"
#include <math.h>
#include <string.h>

// ---------- On-screen controls ----------
// Reach (GRAB): a touch this close to a control's centre (times its radius) takes it. Hold: a control a finger presses counts this much larger for that finger, so a small
// drift does not drop it and a slide to a neighbour moves over a little past the middle
#define STICK_GRAB 1.4f
#define STICK_FULL 0.8f   // full tilt at this fraction of the radius
#define STICK_DEAD 0.1f
#define DPAD_GRAB 1.3f
#define DPAD_HOLD 1.4f
#define DPAD_DEAD 0.2f   // the D-pad's dead spot in the middle, in radii (none with its centre on: nxin_touch_dpad_shape)
#define BUTTON_GRAB 1.5f   // out to here only between two buttons that can be pressed together; alone a button reaches 1.0 radius
#define BUTTON_HOLD 1.5f
static void add(nxin_touch *t, int kind, uint64_t b, int stick, float x, float y, float r, const char *label) {
    if (t->n >= NXT_MAX) return;
    nxhost_touch_control *c = &t->c[t->n++];
    memset(c, 0, sizeof *c); c->kind = kind; c->buttons = b; c->stick = stick; c->x = x; c->y = y; c->r = r;
    strncpy(c->label, label, sizeof c->label - 1);
}
// Landscape, laid out as a Switch in handheld: left stick high and D-pad low on the left, the face buttons high and the right stick low on the right, shoulders in the top corners
void nxin_touch_default_layout(nxin_touch *t) {
    t->n = 0;
    add(t, NXT_STICK, 0, 0, 0.13f, 0.60f, 0.15f, "L");
    add(t, NXT_DPAD, DM_BTN_UP | DM_BTN_DOWN | DM_BTN_LEFT | DM_BTN_RIGHT, 0, 0.28f, 0.83f, 0.11f, "+");
    add(t, NXT_BUTTON, DM_BTN_A, 0, 0.935f, 0.55f, 0.065f, "A");
    add(t, NXT_BUTTON, DM_BTN_B, 0, 0.87f, 0.69f, 0.065f, "B");
    add(t, NXT_BUTTON, DM_BTN_X, 0, 0.87f, 0.41f, 0.065f, "X");
    add(t, NXT_BUTTON, DM_BTN_Y, 0, 0.805f, 0.55f, 0.065f, "Y");
    add(t, NXT_STICK, 0, 1, 0.72f, 0.83f, 0.11f, "R");
    add(t, NXT_BUTTON, DM_BTN_ZL, 0, 0.05f, 0.10f, 0.065f, "ZL");
    add(t, NXT_BUTTON, DM_BTN_L, 0, 0.14f, 0.12f, 0.065f, "L");
    add(t, NXT_BUTTON, DM_BTN_R, 0, 0.86f, 0.12f, 0.065f, "R");
    add(t, NXT_BUTTON, DM_BTN_ZR, 0, 0.95f, 0.10f, 0.065f, "ZR");
    add(t, NXT_BUTTON, DM_BTN_MINUS, 0, 0.40f, 0.08f, 0.045f, "-");
    add(t, NXT_BUTTON, DM_BTN_PLUS, 0, 0.60f, 0.08f, 0.045f, "+");
}
int nxin_touch_set_layout(nxin_touch *t, const nxhost_touch_control *c, int n, int *kept) {
    int r = 0; for (int i = 0; i < t->np; i++) r |= t->p[i].ctl >= 0 ? 1 : t->p[i].ctl == -1 ? 2 : 0;
    t->np = 0;
    if (!c || n <= 0) nxin_touch_default_layout(t);
    else {
        t->n = n < NXT_MAX ? n : NXT_MAX;
        for (int i = 0; i < t->n; i++) { t->c[i] = c[i]; t->c[i].label[sizeof t->c[i].label - 1] = 0; if (t->c[i].stick != 1) t->c[i].stick = 0; }
    }
    memset(t->pressed, 0, sizeof t->pressed); t->sx[0] = t->sy[0] = t->sx[1] = t->sy[1] = 0;
    memset(t->wide, 0, sizeof t->wide); memset(t->tall, 0, sizeof t->tall); memset(t->centre, 0, sizeof t->centre);
    if (kept) *kept = t->n;
    return r;
}
void nxin_touch_init(nxin_touch *t) {
    memset(t, 0, sizeof *t);
    t->enabled = 1; t->sw = 16; t->sh = 9; t->gw = t->gh = 1;
    nxin_touch_tune(t, 50, 80, 1, NXT_FINGER_POINT, 100);
    nxin_touch_default_layout(t);
}
static int clampi(int v, int lo, int hi) { return v < lo ? lo : v > hi ? hi : v; }
void nxin_touch_tune(nxin_touch *t, int pair, int diagonal, int dpad_slide, int method, int contact) {
    t->pair = clampi(pair, 0, 100); t->diagonal = clampi(diagonal, 0, 100); t->dpad_slide = dpad_slide != 0;
    t->method = clampi(method, NXT_FINGER_POINT, NXT_BOTH); t->contact = clampi(contact, 50, 300);
}
int nxin_touch_dpad_shape(nxin_touch *t, int i, float wide, float tall, int centre) {
    if (i < 0 || i >= t->n || t->c[i].kind != NXT_DPAD) return 0;
    t->wide[i] = !(wide >= 0.5f) ? 0.5f : wide > 1.5f ? 1.5f : wide; t->tall[i] = !(tall >= 0.5f) ? 0.5f : tall > 1.5f ? 1.5f : tall; t->centre[i] = centre != 0;
    return 1;
}
static float aspect(const nxin_touch *t) { return t->sh > 0 && t->sw > 0 ? t->sw / t->sh : 1; }
// Distance from a control's centre in units of the screen height
static float dist(const nxin_touch *t, const nxhost_touch_control *c, float x, float y, float *dx, float *dy) {
    *dx = (x - c->x) * aspect(t); *dy = y - c->y;
    return sqrtf(*dx * *dx + *dy * *dy);
}
// The same in control i's own radii (dx, dy too); a D-pad's across and up and down by its shape, so its reach and its directions follow the arms
static float span(const nxin_touch *t, int i, float x, float y, float *dx, float *dy) {
    const nxhost_touch_control *c = &t->c[i]; dist(t, c, x, y, dx, dy);
    float w = c->kind == NXT_DPAD && t->wide[i] > 0 ? t->wide[i] : 1, h = c->kind == NXT_DPAD && t->tall[i] > 0 ? t->tall[i] : 1;
    *dx /= c->r * w; *dy /= c->r * h;
    return sqrtf(*dx * *dx + *dy * *dy);
}
static float grab(const nxhost_touch_control *c) { return c->kind == NXT_STICK ? STICK_GRAB : c->kind == NXT_DPAD ? DPAD_GRAB : BUTTON_GRAB; }
// Each button and D-pad's distance from a point in its own radii (held ones count their hold larger), or 1e9 when it is out of reach. A button reaches 1.0 radius; the
// ring out to BUTTON_GRAB is only for the middle between two buttons that can be pressed together, so a touch just outside one button still goes to the game
static int chordable(const nxhost_touch_control *a, const nxhost_touch_control *b) {
    const uint64_t face = DM_BTN_A | DM_BTN_B | DM_BTN_X | DM_BTN_Y, pad = DM_BTN_UP | DM_BTN_DOWN | DM_BTN_LEFT | DM_BTN_RIGHT;
    uint64_t u = a->buttons | b->buttons;
    if (a->kind != NXT_BUTTON || b->kind != NXT_BUTTON || !a->buttons || !b->buttons) return 0;
    if (!(u & ~face)) return 1;   // face buttons
    return !(u & ~pad) && !((u & DM_BTN_UP) && (u & DM_BTN_DOWN)) && !((u & DM_BTN_LEFT) && (u & DM_BTN_RIGHT));   // D-pad neighbours, not opposites
}
static void reach(const nxin_touch *t, const nxin_pointer *p, float x, float y, float *s) {
    for (int i = 0; i < t->n; i++) {
        const nxhost_touch_control *c = &t->c[i]; float dx, dy; s[i] = 1e9f;
        if (c->kind == NXT_STICK) continue;
        float v = span(t, i, x, y, &dx, &dy) / (p && p->on >> i & 1 ? c->kind == NXT_DPAD ? DPAD_HOLD : BUTTON_HOLD : 1);
        if (v <= grab(c)) s[i] = v;
    }
    float keep[NXT_MAX];
    for (int i = 0; i < t->n; i++) {
        keep[i] = s[i];
        if (t->c[i].kind != NXT_BUTTON || !(s[i] > 1 && s[i] < 1e9f) || (p && p->on >> i & 1)) continue;
        int pair = 0; for (int j = 0; j < t->n && !pair; j++) pair = j != i && s[j] < 1e9f && chordable(&t->c[i], &t->c[j]);
        if (!pair) keep[i] = 1e9f;
    }
    memcpy(s, keep, sizeof(float) * (size_t)t->n);
}
static int hit(const nxin_touch *t, float x, float y) {
    int best = -1; float bd = 0, s[NXT_MAX];
    reach(t, 0, x, y, s);
    for (int i = 0; i < t->n; i++) {
        const nxhost_touch_control *c = &t->c[i]; float dx, dy, v = s[i];
        if (c->kind == NXT_STICK) { v = dist(t, c, x, y, &dx, &dy) / c->r; if (!(v <= STICK_GRAB)) continue; }
        else if (v >= 1e9f) continue;
        if (best < 0 || v < bd) { best = i; bd = v; }
    }
    return best;
}
// A share (0-100 %) as the tangent of the angle where a diagonal or a pair starts: 45° - 22.5° × 2s / (1 + s), so 100 % is 22.5° (even eight ways) and 0 % 45° (none)
static float slope(int pct) { float f = 2 * pct / (100.f + pct); return tanf((45 - 22.5f * f) * 0.017453292f); }
static uint64_t dpad_dir(float dx, float dy, float dead, float k) {   // straight or diagonal by the slope k (dx, dy in radii), a centre dead spot out to dead
    if (sqrtf(dx * dx + dy * dy) < dead) return 0;
    uint64_t b = 0;
    if (dx > fabsf(dy) * k) b |= DM_BTN_RIGHT; if (-dx > fabsf(dy) * k) b |= DM_BTN_LEFT;
    if (dy > fabsf(dx) * k) b |= DM_BTN_DOWN; if (-dy > fabsf(dx) * k) b |= DM_BTN_UP;
    return b;
}
// What a finger on the buttons and the D-pad presses at one point: the nearest control in reach relative to its size (one the finger pressed at its last event counts
// its hold larger), and the next nearest button too when the point lies between the two by the slope k (0: never two); the D-pad's directions go to dir by kd.
// Sticks are left out: a finger slides onto buttons and the D-pad only
static uint32_t at_point(const nxin_touch *t, const nxin_pointer *p, float x, float y, float k, float kd, uint64_t *dir) {
    int best = -1, next = -1; float bs = 0, ns = 0, s[NXT_MAX];
    reach(t, p, x, y, s);
    for (int i = 0; i < t->n; i++) if (s[i] < 1e9f && (best < 0 || s[i] < bs)) { best = i; bs = s[i]; }
    if (best < 0) return 0;
    const nxhost_touch_control *c = &t->c[best];
    if (c->kind == NXT_DPAD) { float dx, dy; span(t, best, x, y, &dx, &dy); *dir |= dpad_dir(dx, dy, t->centre[best] ? 0 : DPAD_DEAD, kd); return 1u << best; }
    for (int i = 0; i < t->n; i++) if (i != best && s[i] < 1e9f && chordable(c, &t->c[i]) && (next < 0 || s[i] < ns)) { next = i; ns = s[i]; }
    return 1u << best | (next >= 0 && k > 0 && bs >= ns * k ? 1u << next : 0);   // bs / ns: as near to one as to the other
}
static void feel(const nxin_touch *t, nxin_pointer *p) {   // a finger on the buttons and the D-pad: what it presses now
    if (!t->dpad_slide && p->dir) return;   // D-pad slide off: the first direction stays until the finger lifts
    uint32_t on = 0; uint64_t dir = 0;
    if (t->method != NXT_CONTACT_AREA) on = at_point(t, p, p->x, p->y, t->pair > 0 ? slope(t->pair) : 0, slope(t->diagonal), &dir);
    if (t->method != NXT_FINGER_POINT) {   // the contact's centre and its four tips (none reported: the centre), each the one button or straight direction it lies on
        static const float o[5][2] = {{0, 0}, {1, 0}, {-1, 0}, {0, 1}, {0, -1}};
        float r = p->size * (float)t->contact / 200, a = aspect(t);
        for (int i = 0; i < 5; i++) on |= at_point(t, p, p->x + o[i][0] * r / a, p->y + o[i][1] * r, 0, 1, &dir);
    }
    p->on = on; p->dir = dir;
}
static void tilt(nxin_touch *t, const nxin_pointer *p) {   // how far a finger tilts its stick
    const nxhost_touch_control *c = &t->c[p->ctl]; float dx, dy; dist(t, c, p->x, p->y, &dx, &dy);
    float sx = dx / (c->r * STICK_FULL), sy = -dy / (c->r * STICK_FULL), m = sqrtf(sx * sx + sy * sy);
    if (m > 1) { sx /= m; sy /= m; }
    if (m < STICK_DEAD) sx = sy = 0;
    t->sx[c->stick] = sx; t->sy[c->stick] = sy;
}
static void update(nxin_touch *t) {   // every control's state from the fingers on the controls
    memset(t->pressed, 0, sizeof t->pressed); t->sx[0] = t->sy[0] = t->sx[1] = t->sy[1] = 0;
    for (int k = 0; k < t->np; k++) {
        const nxin_pointer *p = &t->p[k]; if (p->ctl < 0) continue;
        if (t->c[p->ctl].kind == NXT_STICK) { tilt(t, p); continue; }
        for (int i = 0; i < t->n; i++) if (p->on >> i & 1) t->pressed[i] |= t->c[i].kind == NXT_DPAD ? p->dir : t->c[i].buttons;
    }
}
static int in_game(const nxin_touch *t, float x, float y) { return x >= t->gx && y >= t->gy && x < t->gx + t->gw && y < t->gy + t->gh; }
int nxin_touch_event(nxin_touch *t, int action, int id, float x, float y) { return nxin_touch_event2(t, action, id, x, y, 0); }
int nxin_touch_event2(nxin_touch *t, int action, int id, float x, float y, float size) {
    size = !(size > 0) ? 0 : size > 1 ? 1 : size;
    int k = -1; for (int i = 0; i < t->np; i++) if (t->p[i].id == id) k = i;
    if (action == AM_CANCEL) {   // the whole gesture is gone
        int r = 0; for (int i = 0; i < t->np; i++) r |= t->p[i].ctl >= 0 ? 1 : t->p[i].ctl == -1 ? 2 : 0;
        t->np = 0; update(t); return r;
    }
    if (action == AM_DOWN || action == AM_POINTER_DOWN) {
        if (k >= 0 || t->np >= 16) return 0;
        nxin_pointer *p = &t->p[t->np++];
        *p = (nxin_pointer){.id = id, .ctl = t->enabled ? hit(t, x, y) : -1, .slot = -1, .x = x, .y = y, .size = size};
        if (p->ctl >= 0 && t->c[p->ctl].kind == NXT_STICK) {   // a stick has one finger
            for (int i = 0; i < t->np - 1; i++) if (t->p[i].ctl == p->ctl) { p->ctl = -2; return 0; }
        }
        if (p->ctl >= 0) { if (t->c[p->ctl].kind != NXT_STICK) feel(t, p); update(t); return 1; }
        if (!in_game(t, x, y)) { p->ctl = -2; return 0; }
        p->ctl = -1;
        uint32_t used = 0; for (int i = 0; i < t->np - 1; i++) if (t->p[i].ctl == -1) used |= 1u << t->p[i].slot;
        for (int s = 0; s < 16; s++) if (!(used & 1u << s)) { p->slot = s; break; }   // the lowest free finger slot
        return 2;
    }
    if (k < 0) return 0;
    nxin_pointer *p = &t->p[k]; p->x = x; p->y = y; p->size = size;
    int r = p->ctl >= 0 ? 1 : p->ctl == -1 ? 2 : 0;
    if (action == AM_MOVE) { if (r & 1) { if (t->c[p->ctl].kind != NXT_STICK) feel(t, p); update(t); } return r; }
    if (action == AM_UP || action == AM_POINTER_UP) { t->p[k] = t->p[--t->np]; if (r & 1) update(t); return r; }
    return 0;
}
static int32_t axis(float v) { return (int32_t)lrintf(v * DM_STICK_MAX); }
void nxin_touch_pad(const nxin_touch *t, uint64_t *buttons, int32_t *lx, int32_t *ly, int32_t *rx, int32_t *ry) {
    uint64_t b = 0; for (int i = 0; i < t->n; i++) b |= t->pressed[i];
    *buttons = b; *lx = axis(t->sx[0]); *ly = axis(t->sy[0]); *rx = axis(t->sx[1]); *ry = axis(t->sy[1]);
    if (t->invert & NXIN_INVERT_RX) *rx = -*rx;
    if (t->invert & NXIN_INVERT_RY) *ry = -*ry;
}
int nxin_touch_fingers(const nxin_touch *t, nxin_finger *out, int max) {
    int n = 0;
    for (int i = 0; i < t->np && n < max; i++) {
        const nxin_pointer *p = &t->p[i]; if (p->ctl != -1) continue;
        float fx = (p->x - t->gx) / (t->gw > 0 ? t->gw : 1), fy = (p->y - t->gy) / (t->gh > 0 ? t->gh : 1);   // a finger that slides off the picture stays on its edge
        fx = fx < 0 ? 0 : fx > 0.9999f ? 0.9999f : fx; fy = fy < 0 ? 0 : fy > 0.9999f ? 0.9999f : fy;
        out[n++] = (nxin_finger){(uint32_t)p->slot, fx, fy};
    }
    return n;
}

// ---------- Motion ----------
void nxin_motion_to_switch(int rotation, const float a[3], const float w[3], float acc[3], float rot[3]) {
    static const int orient[4] = {1, 3, 2, 4};   // Surface.ROTATION_0 / 90 (the phone's top to the left) / 180 / 270 → motion_phone_to_switch's UIInterfaceOrientation
    float g[3] = {-a[0] / 9.80665f, -a[1] / 9.80665f, -a[2] / 9.80665f};   // specific force → gravity's direction
    int o = orient[rotation & 3];
    motion_phone_to_switch(o, g, acc); motion_phone_to_switch(o, w, rot);
}
int nxin_shake_feed(nxin_shake *s, const float a[3], uint64_t t) {
    if (!s->init) { memcpy(s->g, a, sizeof s->g); s->init = 1; s->last_ns = t; }
    float dt = (float)((double)(t - s->last_ns) / 1e9); s->last_ns = t;
    float k = dt > 0 ? dt / 0.8f : 0; if (k > 1) k = 1;
    float dx = a[0] - s->g[0], dy = a[1] - s->g[1], dz = a[2] - s->g[2];
    for (int i = 0; i < 3; i++) s->g[i] += (a[i] - s->g[i]) * k;
    if (sqrtf(dx * dx + dy * dy + dz * dz) > (s->thr > 0 ? s->thr : 1.5f)) s->hit_ns = t ? t : 1;
    return s->hit_ns && t - s->hit_ns < 120000000ull;
}
int64_t nxin_sensor_skew_feed(nxin_sensor_skew *s, uint64_t now, int64_t lag) {
    if (!s->have_cur || now - s->t0 >= NXIN_SENSOR_WINDOW_NS) {   // a new window; the one before counts only if it ended just now (not before a sleep)
        s->have_prev = s->have_cur && now - s->t0 < 2ull * NXIN_SENSOR_WINDOW_NS; s->prev = s->cur;
        s->cur = lag; s->have_cur = 1; s->t0 = now;
    } else if (lag < s->cur) s->cur = lag;
    int64_t m = s->have_prev && s->prev < s->cur ? s->prev : s->cur;
    return m > NXIN_SENSOR_LAG_OK_NS ? m - NXIN_SENSOR_LAG_OK_NS : 0;
}
