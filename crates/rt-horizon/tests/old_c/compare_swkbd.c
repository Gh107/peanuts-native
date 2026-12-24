// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/swkbd.rs against the C it was ported from (old_swkbd.h): random setters, arguments, texts and Strings to both. Built and run by
// tests/test_swkbd_old_c.py.
#include "old_swkbd.h"
#include "pn_horizon.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
#define PICK(list) (list)[R(sizeof(list) / sizeof *(list))]
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

static uint32_t instruction(void) {
    static const uint32_t ops[] = {0xF9000000u, 0xF9000000u, 0xF9400000u, 0x39000000u, 0x39400000u, 0xB9000000u}, at[] = {0, 0x3bd, 0x3be, 0x3d0, 0x3d8, 0x3c4, 0x3c8, 0x4c8, 0x4d0, 0x518, 0xff8};
    if (!R(8)) return 0xAA0003E0u | R(32);    // mov x<d>, x0
    if (!R(12)) return 0xD65F03C0u;           // ret
    if (!R(12)) return (uint32_t)rnd();
    uint32_t op = PICK(ops), off = R(8) ? PICK(at) : R(0x1000);
    return op | ((op >> 24) == 0xF9 && R(8) ? off / 8 : off & 0xfff) << 10 | (R(3) ? 0 : R(32)) << 5 | R(4);
}

static uint16_t unit(void) {
    static const uint16_t edges[] = {0x7f, 0x80, 0x7ff, 0x800, 0xd7ff, 0xd800, 0xdbff, 0xdc00, 0xdfff, 0xe000, 0xffff};
    return R(60) ? R(3) ? (uint16_t)('a' + R(26)) : R(2) ? PICK(edges) : (uint16_t)rnd() : 0;
}
static void text(char *out, unsigned n) {   // n bytes, most of them whole characters
    unsigned i = 0;
    while (i < n) {
        static const char *const some[] = {"a", "\xc3\xa9", "\xe5\x90\x8d", "\xf0\x9f\x98\x80"};
        const char *c = PICK(some); unsigned k = (unsigned)strlen(c);
        if (!R(20)) { out[i++] = (char)(1 + R(255)); continue; }
        if (i + k > n) k = n - i;
        memcpy(out + i, c, k); i += k;
    }
    out[n] = 0;
}

int main(void) {
    static uint32_t code[3][64]; static long callbacks, moved, wide, cut;
    for (int run = 0; run < 300000; run++) {
        const uint32_t *set[3];
        for (int i = 0; i < 3; i++) { set[i] = R(12) ? code[i] : NULL; for (int k = 0; k < (i ? 8 : 64); k++) code[i][k] = instruction(); }
        if (!R(3)) { code[1][0] = 0xF9000000u | 0x3d8 / 8 << 10 | 1; code[1][1] = 0x39000000u | 0x3d0 << 10; }
        swkbd_layout_read(set[0], set[1], set[2]);
        PnSwkbdLayout l = pn_hz_swkbd_layout(set[0], set[1], set[2]);
        SAME(sizeof l == sizeof g_swkbd_layout && !memcmp(&l, &g_swkbd_layout, sizeof l), "run %d: layout %#x %#x %#x %#x %#x", run, l.work, l.tc_flag, l.tc_cb, l.tc_cb_ud, l.tc_ud);
        callbacks += l.tc_cb_ud > 0 && l.tc_cb > 0; moved += l.work != ARG_WORKBUF;
    }
    static const int works[] = {0x4d0, 0x518};
    for (int run = 0; run < 4000; run++) {
        static uint8_t arg[0x600]; static uint16_t work[1300]; static old_request a; static PnSwkbdRequest b;
        for (size_t i = 0; i < sizeof arg / 2; i++) { uint16_t u = unit(); memcpy(arg + 2 * i, &u, 2); }
        for (int i = 0; i < 1300; i++) work[i] = (uint16_t)(unit() | (R(9) ? 1 : 0));
        int32_t max = (int32_t)R(40) - 5, min = (int32_t)R(9), at = (int32_t)R(200) * 2 - 100, len = R(4) ? (int32_t)R(40) - 5 : (int32_t)R(1100); const void *w = R(9) ? work + 50 : NULL;
        g_swkbd_layout.work = PICK(works); PnSwkbdLayout l; memcpy(&l, &g_swkbd_layout, sizeof l);
        memcpy(arg + ARG_MAXLEN, &max, 4); memcpy(arg + ARG_MINLEN, &min, 4); memcpy(arg + ARG_INIT_OFF, &at, 4); memcpy(arg + ARG_INIT_LEN, &len, 4); memcpy(arg + l.work, &w, 8);
        arg[ARG_UTF8] = (uint8_t)R(2);
        old_read(arg, &a); pn_hz_swkbd_request(arg, l, &b);
        SAME(a.maxlen == b.max && a.minlen == b.min && !strcmp(a.title, b.title) && !strcmp(a.sub, b.sub) && !strcmp(a.guide, b.guide) && !strcmp(a.init, b.initial), "run %d: the request", run);

        static char typed[3100]; static uint8_t s1[2100], s2[sizeof s1];
        text(typed, R(9) ? R(60) : R(3010));
        uint64_t cap = R(9) ? R(60) : R(2050); uint8_t *p1 = s1, *p2 = s2; struct { uint8_t *p; uint64_t cap; } o1 = {R(30) ? p1 : NULL, cap}, o2 = {o1.p ? p2 : NULL, cap};
        memset(s1, 0xaa, sizeof s1); memset(s2, 0xaa, sizeof s2);
        swkbd_put(&o1, arg, max, typed); pn_hz_swkbd_put(&o2, arg, max, typed);
        SAME(!memcmp(s1, s2, sizeof s1) && o2.cap == cap, "run %d: the String", run);
        wide += !arg[ARG_UTF8] && cap > 4; cut += max > 0 && strlen(typed) > (size_t)max;

        static uint8_t dialog[TC_DIALOG + 4] __attribute__((aligned(8))); char m1[1100], m2[sizeof m1]; memset(m1, 0x55, sizeof m1); memset(m2, 0x55, sizeof m2);
        size_t room = 1 + R(sizeof m1);
        for (size_t i = 0; i < TC_DIALOG / 2; i++) { uint16_t u = unit(); memcpy(dialog + 2 * i, &u, 2); }
        old_dialog(arg, dialog, m1, room); pn_hz_swkbd_dialog(arg, dialog, m2, room);
        SAME(!strcmp(m1, m2) && !memcmp(m1 + room, m2 + room, sizeof m1 - room), "run %d: the message", run);

        uint16_t u1[64], u2[64]; char c1[64], c2[64]; size_t n = R(64), units = R(70);
        size_t k = swkbd_u8_to_u16(typed, units, u1, n);
        SAME(k == pn_hz_swkbd_utf16(typed, units, u2, n) && (!n || !memcmp(u1, u2, 2 * (k + 1))), "run %d: UTF-16", run);
        SAME(swkbd_u16_to_u8(work, units, c1, n) == pn_hz_swkbd_utf8(work, units, c2, n) && (!n || !strcmp(c1, c2)), "run %d: UTF-8", run);
    }
    for (int utf8 = 0; utf8 < 2; utf8++) {   // longer than the applet's text, no limit, all of the String and of the dialog
        static uint8_t arg[0x600], s1[4000], s2[4000], dialog[TC_DIALOG + 4] __attribute__((aligned(8))); static char typed[1101], m1[TC_DIALOG * 2], m2[sizeof m1];
        arg[ARG_UTF8] = (uint8_t)utf8; for (int i = 0; i < 1100; i++) typed[i] = (char)('a' + i % 26);
        struct { uint8_t *p; uint64_t cap; } o1 = {s1, sizeof s1}, o2 = {s2, sizeof s2};
        swkbd_put(&o1, arg, 0, typed); pn_hz_swkbd_put(&o2, arg, 0, typed);
        SAME(!memcmp(s1, s2, sizeof s1) && s1[utf8 ? 1001 : 2002], "a long text, UTF-8 %d", utf8);
        memset(dialog, 'x', TC_DIALOG);
        old_dialog(arg, dialog, m1, sizeof m1); pn_hz_swkbd_dialog(arg, dialog, m2, sizeof m2);
        SAME(!strcmp(m1, m2) && strlen(m1) >= TC_DIALOG, "a full dialog, UTF-8 %d", utf8);
    }
    if (!callbacks || !moved || !wide || !cut) { printf("a state was never reached: %ld %ld %ld %ld\n", callbacks, moved, wide, cut); failed++; }
    printf("software keyboard: %s\n", failed ? "FAILED" : "as the old C");
    return failed != 0;
}
