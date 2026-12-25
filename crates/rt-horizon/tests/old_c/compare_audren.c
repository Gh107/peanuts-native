// SPDX-License-Identifier: GPL-3.0-only
// rt-horizon's audio renderer rules against the C they were (old_audren.h): the same random parameters and command lists, intact and damaged, to both, and the same answers,
// state and log lines from each, but for a DeviceSink too short for its fields, which the old C read past its end and now is none, and
// but for a sink the old C never found: behind another command with the ID it was looked for by, or after a first full list without one. It also fails when a state was never reached. Built and run by tests/test_audren_old_c.py.
#include <stdlib.h>
#include "old_audren.h"
#include "pn_horizon.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
static long failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)
enum { SIZED, UNSIZED, EFFECTS, NO_EFFECTS, HDR8, HDR6, HDR21, NONE, SEVERAL, MALFORMED, COUNTED, CUT, BY_SIZE, SDK4, SDK5, NO_SINK, SINK, SINK_ID8, OUTSIDE, HIDDEN, STATES };
static const char *const names[] = {"service size", "no service size", "effects", "no effect count", "SDK 8 header", "SDK 6 header", "SDK 21 header", "no layout", "several layouts",
    "malformed", "counted", "cut ID text", "sink by size", "SDK 4 sink", "SDK 5 sink", "no sink", "sink", "negative input", "short sink", "sink hidden by another command"};
static uint64_t reached[STATES];

static void params(void) {
    for (int k = 0; k < 400000; k++) {
        _Alignas(8) uint8_t p[0x40]; uint32_t *w = (uint32_t *)p;
        static const uint32_t top[] = {4, 40, 300, 2000, 0x100001};
        for (int i = 0; i < 16; i++) w[i] = R(top[R(60) ? R(4) : 4]);
        if (!R(20)) w[R(11)] = (uint32_t)rnd();
        if (R(12)) w[R(4) ? 13 : 14] = (R(9) ? 0x30 + R(18) : R(256)) << 24 | 0x564552;
        size_t a = ar_service_work_size(p), b = pn_hz_audren_work_size(p); int e = ar_effects(p), f = pn_hz_audren_effects(p);
        SAME(a == b, "work size %#zx %#zx", a, b); SAME(e == f, "effects %d %d", e, f);
        reached[a ? SIZED : UNSIZED]++; reached[e >= 0 ? EFFECTS : NO_EFFECTS]++;
    }
}

enum { ROOM = 0x180000 };
static uint8_t *mem;   // the list, with room after it: the old C reads a sink's fields past a command too short for them
static int put(uint8_t *q, int hdr, int id, int size) {
    for (int i = 0; i < size; i++) q[i] = R(3) ? 0 : (uint8_t)rnd();
    int16_t n = (int16_t)size, d = (int16_t)id; uint32_t magic = 0xcafebabeu; int on = R(8) != 0;
    if (hdr == 21) { q[0] = (uint8_t)on; q[1] = (uint8_t)id; memcpy(q + 2, &n, 2); return size; }
    memcpy(q, &magic, 4);
    if (hdr == 6) { memcpy(q + 4, &n, 2); memcpy(q + 6, &d, 2); q[0x10] = (uint8_t)on; }
    else { q[4] = (uint8_t)on; q[5] = (uint8_t)id; memcpy(q + 6, &n, 2); }
    return size;
}
static size_t build(int hdr) {
    static const int sinks[] = {0x130, 0x138, 0x140, 0x148}, ids[] = {0xf, 0x10, 0x13, 0x14};
    int many = !R(1500), n = many ? 64000 + (int)R(500) : R(5) ? (int)R(14) : (int)R(3); size_t at = 0x20; uint32_t head[8];
    for (int i = 0; i < 8; i++) head[i] = (uint32_t)rnd();
    head[1] = (uint32_t)n; memcpy(mem, head, sizeof head);
    for (int i = 0; i < n; i++) {
        if (!many && !R(6)) {
            int size = sinks[R(4)]; uint32_t count = R(8); uint8_t *q = mem + at; at += (size_t)put(q, hdr, ids[R(4)], size);
            memcpy(q + (size < 0x140 ? 0x120 : size == 0x140 ? 0x128 : 0x130), &count, 4);
        } else at += (size_t)put(mem + at, hdr, many ? i & 63 : R(30) ? 1 + (int)R(12) : (int)R(0x200) - 0x100, many ? 0x14 : 0x11 + (int)R(0x40));
    }
    if (!R(6)) mem[0x20 + R((unsigned)(at - 0x20) + 1)] = (uint8_t)rnd();   // a damaged byte
    if (!R(12)) { head[1] += 1 + R(3); memcpy(mem, head, sizeof head); }   // more commands than the list has
    if (!R(12)) at -= R((unsigned)(at < 0x200 ? at : 0x200));   // cut short
    if (!R(30) && hdr == 6) { int n = 2; memcpy(mem + 4, &n, 4); at = 0x20; at += (size_t)put(mem + at, 6, 0x14, 0x14); at += (size_t)put(mem + at, 6, 0xa, 0x28); }   // Bastion's
    return at;
}
// The command the old C took as the sink (its state is what it was then), switched off if it is too short for DeviceSink's fields: 1 = it was. The new rules never take such a one
static int short_sink_off(void) {
    int needed = (g_sink4 ? g_sink5 ? 0x130 : 0x12a : 0x140) + sink_body();
    for (uint8_t *c = mem + 0x20;; c += cmd_size(c)) if (cmd_id(c) == g_sink_id && cmd_on(c)) {
        if (cmd_size(c) >= needed) return 0;
        c[g_hdr21 ? 0 : g_hdr6 ? 0x10 : 4] = 0;
        return 1;
    }
}
// Whether the list has a command with this ID that can be a sink: the old C kept the ID for any command that had it, the new rules only for such a one
static int kept(uint32_t commands, int id) {
    const uint8_t *c = mem + 0x20;
    for (uint32_t i = 0; i < commands; i++, c += cmd_size(c)) if (cmd_id(c) == id && cmd_size(c) >= 0x140 + sink_body() && *(const uint32_t *)(c + 0x130 + sink_body()) - 1 < 6) return 1;
    return 0;
}
static char new_log[2048];
#define NOTE(...) snprintf(new_log + strlen(new_log), sizeof new_log - strlen(new_log), __VA_ARGS__)
static void lists(void) {
    static const int hdrs[] = {8, 6, 21};
    for (int run = 0; run < 12000; run++) {
        int hdr = hdrs[R(3)], n_logged = 0, n_skipped = 0; uint32_t none = 0; PnAudrenLists l = {.sink_id = R(2) ? 0x13 : 0x14};
        g_sink_id = l.sink_id; g_hdr6 = g_hdr21 = g_sink4 = g_sink5 = logged = hist_logged = layout_done = skipped = 0;
        for (int k = 0; k < 12; k++) {
            size_t len = build(R(40) ? hdr : hdrs[R(3)]); old_frame a = {0}; PnAudrenFrame b; old_log[0] = new_log[0] = 0;
            uint32_t s = pn_hz_audren_list(&l, mem, len, &b);
            int found = old_capture(mem, len, &a), shorts = 0;
            if (s & PN_AUDREN_COUNTED && !strstr(old_log, "no ID") && !strstr(old_log, "no DeviceSink") && !kept(b.commands, l.sink_was)) {   // the old C is silent from here on
                SAME(strstr(old_log, l.ids) != NULL, "ids\n%s%s", old_log, l.ids);
                SAME(s & (PN_AUDREN_SINK_BY_SIZE | PN_AUDREN_SINK_SDK4 | PN_AUDREN_NO_SINK), "hidden %#x", s);
                reached[HIDDEN]++; reached[CUT] += strlen(l.ids) > 495;
                break;
            }
            if (none && (l.sink_id != g_sink_id || l.sink4 != g_sink4)) { SAME(!kept(b.commands, l.sink_was), "the start ID passed over"); break; }   // a sink found in a later list, where the old C does not look any more
            while (found && short_sink_off()) { shorts++; found = old_capture(mem, len, &a); }
            if (s & PN_AUDREN_HEADER_SDK6) NOTE("SDK 6 layout\n");
            if (s & PN_AUDREN_HEADER_SDK21) NOTE("SDK 21 layout\n");
            if (s & (PN_AUDREN_WALKS_IN_NONE | PN_AUDREN_WALKS_IN_SEVERAL) && !n_skipped++) NOTE("%u commands walk in %s\n", b.commands, s & PN_AUDREN_WALKS_IN_SEVERAL ? "more than one" : "no");
            if (s & PN_AUDREN_MALFORMED && !n_logged++) NOTE("command %u malformed (offset %#zx, list %#zx)\n", l.bad_command, l.bad_offset, len);
            if (s & PN_AUDREN_COUNTED) NOTE("commands %u: %s\n", b.commands, l.ids);
            if (s & PN_AUDREN_SINK_BY_SIZE) NOTE("no ID %#x, by size %#x\n", l.sink_was, l.sink_id);
            if (s & PN_AUDREN_SINK_SDK4) NOTE("no ID %#x, %#x bytes, ID %#x, SDK %d\n", l.sink_was, l.sink5 ? 0x138 : 0x130, l.sink_id, l.sink5 ? 5 : 4);
            if (s & PN_AUDREN_NO_SINK) NOTE("no DeviceSink (ID %#x), %d of %#x bytes\n", l.sink_was, l.sink_sized, l.sink_size);
            SAME(!strcmp(old_log, new_log), "log\n%s%s", old_log, new_log);
            SAME(found == !!(s & PN_AUDREN_SINK), "sink %d %#x", found, s);
            SAME(l.sink_id == g_sink_id && (l.header == PnAudrenHeader_Sdk6) == g_hdr6 && (l.header == PnAudrenHeader_Sdk21) == g_hdr21 && (l.header != PnAudrenHeader_Unknown) == layout_done
                 && l.sink4 == g_sink4 && (!l.sink4 || l.sink5 == g_sink5) && l.listed == hist_logged, "state");
            if (found) SAME(a.samples == b.samples && a.rate == b.rate && a.nin == b.inputs && a.mix == b.mix && a.up == b.upsampled && !memcmp(a.in, b.input, sizeof a.in), "frame");
            reached[HDR8] += l.header == PnAudrenHeader_Sdk8; reached[HDR6] += g_hdr6; reached[HDR21] += g_hdr21; reached[NONE] += !!(s & PN_AUDREN_WALKS_IN_NONE);
            reached[SEVERAL] += !!(s & PN_AUDREN_WALKS_IN_SEVERAL); reached[MALFORMED] += !!(s & PN_AUDREN_MALFORMED); reached[COUNTED] += !!(s & PN_AUDREN_COUNTED);
            reached[CUT] += s & PN_AUDREN_COUNTED && strlen(l.ids) > 495; reached[BY_SIZE] += !!(s & PN_AUDREN_SINK_BY_SIZE); reached[SDK4] += s & PN_AUDREN_SINK_SDK4 && !l.sink5;
            reached[SDK5] += s & PN_AUDREN_SINK_SDK4 && l.sink5; reached[NO_SINK] += !!(s & PN_AUDREN_NO_SINK); reached[SINK] += found; reached[SINK_ID8] += found && a.in[0] < 0;
            reached[OUTSIDE] += shorts != 0;
            none |= s & PN_AUDREN_NO_SINK;
        }
    }
}
int main(void) {
    mem = calloc(1, ROOM);
    params(); lists();
    for (int i = 0; i < STATES; i++) if (!reached[i]) { printf("never reached: %s\n", names[i]); failed++; }
    if (getenv("COUNTS")) for (int i = 0; i < STATES; i++) printf("%s: %llu\n", names[i], (unsigned long long)reached[i]);
    if (failed) { printf("audio renderer rules: %ld FAILED\n", failed); return 1; }
    puts("audio renderer rules: as the old C");
    return 0;
}
