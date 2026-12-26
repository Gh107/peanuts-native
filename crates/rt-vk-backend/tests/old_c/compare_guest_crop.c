// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-vk-backend/src/present/guest_crop.rs against the C it was ported from (old_guest_crop.h): the crop of random rectangles, at and around each edge of the image, and
// what a window is told, for stand-in windows of every kind (one that answers, that is no window, too short, without the function). The window's function is a C one with a
// variable argument, as Android's is. Built and run by tests/test_guest_crop_old_c.py. It also fails when a case was never reached.
#include "old_guest_crop.h"
#include <stdarg.h>
#include <stdio.h>

typedef struct { int32_t left, top, right, bottom; } PnVkbGuestCrop;   // as in pn_vk_backend.h, which needs the Vulkan replay's types
PnVkbGuestCrop pn_vkb_guest_crop(const int32_t *xywh, uint32_t width, uint32_t height);
int32_t pn_vkb_guest_crop_set(void *window, const PnVkbGuestCrop *crop);

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static int failed, answer, told, op_of; static void *window_of; static int32_t rect[4];
static long part, whole, taken, reset, refused, bad;
static int perform(struct ANativeWindow *win, int op, ...) {
    va_list ap; va_start(ap, op); const int32_t *r = va_arg(ap, const int32_t *); va_end(ap);
    told = r ? 2 : 1; op_of = op; window_of = win; if (r) memcpy(rect, r, sizeof rect); else memset(rect, 0, sizeof rect);
    return answer;
}
typedef struct { int err, told, op, pad; void *window; int32_t rect[4]; } result;
static result take(int err) { result r = {err, told, op_of, 0, window_of, {rect[0], rect[1], rect[2], rect[3]}}; told = op_of = 0; window_of = NULL; memset(rect, 0, sizeof rect); return r; }

int main(void) {
    static const int edge[] = {0, 1, -1, 2, 719, 720, 1080, 1279, 1280, 1281, 1920, 65535, INT32_MAX, INT32_MIN, INT32_MAX - 1};
    static const uint32_t sizes[] = {0, 1, 720, 1080, 1280, 1920, 65535, 65536, 0x7fffffff, 0x80000000u, 0xffffffffu};
    for (int i = 0; i < 4000000; i++) {
        int c[4]; for (int k = 0; k < 4; k++) c[k] = rnd() % 3 ? edge[rnd() % 15] : (int)(rnd() % 2000) - 20;
        uint32_t w = rnd() % 3 ? sizes[rnd() % 11] : (uint32_t)(rnd() % 2000), h = rnd() % 3 ? sizes[rnd() % 11] : (uint32_t)(rnd() % 2000);
        if (rnd() % 4 == 0) { c[2] = (int)w - c[0]; c[3] = (int)h - c[1]; }
        if ((uint64_t)w > INT32_MAX) w = INT32_MAX;   // (no image is as large: the old C's x + w was no int there)
        if ((uint64_t)h > INT32_MAX) h = INT32_MAX;
        guest_crop_rect a = guest_buffer_crop(c, w, h); PnVkbGuestCrop b = pn_vkb_guest_crop(c, w, h);
        if (memcmp(&a, &b, sizeof a) && failed++ < 10)
            printf("DIFF %d,%d %dx%d of %ux%u: %d,%d..%d,%d, %d,%d..%d,%d\n", c[0], c[1], c[2], c[3], w, h, a.left, a.top, a.right, a.bottom, b.left, b.top, b.right, b.bottom);
        part += a.right != 0; whole += !a.right;
        if (i % 4) continue;
        guest_window_prefix win = {.magic = 0x5f776e64, .version = sizeof win, .perform = perform};
        switch (rnd() % 8) {
        case 0: win.magic ^= 1 << rnd() % 31; break;
        case 1: win.version = (int32_t)sizeof win - 1 + (int)(rnd() % 3); break;
        case 2: win.version = -(int32_t)(rnd() % 1000); break;
        case 3: win.perform = NULL; break;
        }
        answer = rnd() % 4 ? 0 : -(int)(rnd() % 100);
        result x = take(guest_set_buffer_crop((struct ANativeWindow *)&win, &a)), y = take(pn_vkb_guest_crop_set(&win, &b));
        if (memcmp(&x, &y, sizeof x) && failed++ < 10) printf("DIFF window %#x, %d bytes: %d told %d, %d told %d\n", win.magic, win.version, x.err, x.told, y.err, y.told);
        taken += x.told == 2; reset += x.told == 1; bad += !x.told; refused += x.told && x.err;
    }
    printf("%ld parts, %ld whole images; windows: %ld cropped, %ld reset, %ld answered with an error, %ld not asked: %d differ\n", part, whole, taken, reset, refused, bad, failed);
    return failed != 0 || !part || !whole || !taken || !reset || !refused || !bad;
}
