// SPDX-License-Identifier: GPL-3.0-only
// The keyboard rules of engine/host/hle_swkbd.c as they were before crates/rt-horizon/src/swkbd.rs, for compare_swkbd.c: copied as they stood, only swkbd_show's reading of
// the argument and swkbd_text_check's of the dialog are functions of their own.
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>

enum { ARG_HEADER = 0x24, ARG_SUB = 0xa6, ARG_GUIDE = 0x1a8, ARG_MAXLEN = 0x3ac, ARG_MINLEN = 0x3b0, ARG_UTF8 = 0x3bd,
       ARG_INIT_OFF = 0x3c0, ARG_INIT_LEN = 0x3c4, ARG_WORKBUF = 0x4d0,
       HEADER_N = 65, SUB_N = 129, GUIDE_N = 257, TC_DIALOG = 0x7d4 };   // TC_DIALOG
typedef struct { int work, tc_flag, tc_cb, tc_cb_ud, tc_ud; } swkbd_layout_t;   // t_swkbd.c declares the same
swkbd_layout_t g_swkbd_layout = {ARG_WORKBUF, -1, -1, -1, -1};
static int a64_is_ret(uint32_t c) { return c == 0xD65F03C0u; }
// Offset of the first "str x<rt>, [x0, #imm]" (64-bit, unsigned offset) before the first ret, -1 if none
int swkbd_a64_str_x0(const uint32_t *c, int n, int rt) {
    for (int i = 0; i < n && !a64_is_ret(c[i]); i++)
        if ((c[i] & 0xFFC00000u) == 0xF9000000u && ((c[i] >> 5) & 31) == 0 && (int)(c[i] & 31) == rt) return (int)((c[i] >> 10) & 0xFFF) * 8;
    return -1;
}
// Offset of the first "strb w<any>, [x0, #imm]" (unsigned offset) before the first ret, -1 if none
int swkbd_a64_strb_x0(const uint32_t *c, int n) {
    for (int i = 0; i < n && !a64_is_ret(c[i]); i++)
        if ((c[i] & 0xFFC00000u) == 0x39000000u && ((c[i] >> 5) & 31) == 0) return (int)((c[i] >> 10) & 0xFFF);
    return -1;
}
// Offset of the first "ldr x<any>, [x<base>, #imm]" whose base is x0 or a copy of it ("mov x<n>, x0"), -1 if none (the setter's work buffer load)
int swkbd_a64_ldr_arg(const uint32_t *c, int n) {
    uint32_t bases = 1;   // bit r: x<r> holds the argument
    for (int i = 0; i < n; i++) {
        if ((c[i] & 0xFFFFFFE0u) == 0xAA0003E0u) { bases |= 1u << (c[i] & 31); continue; }   // mov x<d>, x0 (orr x<d>, xzr, x0)
        if ((c[i] & 0xFFC00000u) == 0xF9400000u && (bases >> ((c[i] >> 5) & 31) & 1)) return (int)((c[i] >> 10) & 0xFFF) * 8;
    }
    return -1;
}
// Reads the layout off the setters' code (NULL = the SDK has no such function); offsets beyond the argument area the host knows are refused
void swkbd_layout_read(const uint32_t *init_utf8, const uint32_t *tc_cb, const uint32_t *tc_cb_ud) {
    swkbd_layout_t l = {ARG_WORKBUF, -1, -1, -1, -1};
    int w = init_utf8 ? swkbd_a64_ldr_arg(init_utf8, 64) : -1;
    if (w > ARG_INIT_LEN && w < 0x1000) l.work = w;
    if (tc_cb) { int f = swkbd_a64_strb_x0(tc_cb, 8), cb = swkbd_a64_str_x0(tc_cb, 8, 1); if (f > ARG_UTF8 && f < 0x1000 && cb > 0 && cb < 0x1000) { l.tc_flag = f; l.tc_cb = cb; } }
    if (tc_cb_ud) {
        int f = swkbd_a64_strb_x0(tc_cb_ud, 8), cb = swkbd_a64_str_x0(tc_cb_ud, 8, 1), ud = swkbd_a64_str_x0(tc_cb_ud, 8, 2);
        if (f > ARG_UTF8 && f < 0x1000 && cb > 0 && cb < 0x1000 && ud > 0 && ud < 0x1000 && (l.tc_flag < 0 || l.tc_flag == f)) { l.tc_flag = f; l.tc_cb_ud = cb; l.tc_ud = ud; }
    }
    g_swkbd_layout = l;
}


// UTF-16 (at most n units, stops at 0) → UTF-8, written to out (cap includes the terminating 0), returns the number of bytes written
size_t swkbd_u16_to_u8(const uint16_t *s, size_t n, char *out, size_t cap) {
    size_t o = 0;
    for (size_t i = 0; i < n && s[i]; i++) {
        uint32_t c = s[i];
        if (c >= 0xD800 && c < 0xDC00 && i + 1 < n && s[i + 1] >= 0xDC00 && s[i + 1] < 0xE000) c = 0x10000 + ((c - 0xD800) << 10) + (s[++i] - 0xDC00);
        char b[4]; int k = c < 0x80 ? (b[0] = (char)c, 1) : c < 0x800 ? (b[0] = (char)(0xC0 | c >> 6), b[1] = (char)(0x80 | (c & 63)), 2)
                 : c < 0x10000 ? (b[0] = (char)(0xE0 | c >> 12), b[1] = (char)(0x80 | (c >> 6 & 63)), b[2] = (char)(0x80 | (c & 63)), 3)
                 : (b[0] = (char)(0xF0 | c >> 18), b[1] = (char)(0x80 | (c >> 12 & 63)), b[2] = (char)(0x80 | (c >> 6 & 63)), b[3] = (char)(0x80 | (c & 63)), 4);
        if (o + k + 1 > cap) break;
        memcpy(out + o, b, k); o += k;
    }
    if (cap) out[o] = 0;
    return o;
}
// UTF-8 → UTF-16, at most max_units units (surrogate pairs are not split), written to out (cap units including the terminating 0), returns the unit count
size_t swkbd_u8_to_u16(const char *s, size_t max_units, uint16_t *out, size_t cap) {
    size_t o = 0; const uint8_t *p = (const uint8_t *)s;
    while (*p) {
        uint32_t c; int k = *p < 0x80 ? 1 : *p < 0xE0 ? 2 : *p < 0xF0 ? 3 : 4;
        c = k == 1 ? *p : k == 2 ? *p & 31 : k == 3 ? *p & 15 : *p & 7;
        for (int j = 1; j < k; j++) { if ((p[j] & 0xC0) != 0x80) { k = j; break; } c = c << 6 | (p[j] & 63); }
        size_t need = c >= 0x10000 ? 2 : 1;
        if (o + need > max_units || o + need + 1 > cap) break;
        if (need == 2) { c -= 0x10000; out[o++] = (uint16_t)(0xD800 | c >> 10); out[o++] = (uint16_t)(0xDC00 | (c & 0x3FF)); }
        else out[o++] = (uint16_t)c;
        p += k;
    }
    if (cap) out[o] = 0;
    return o;
}

static void swkbd_put(void *out, const uint8_t *arg, int32_t maxlen, const char *text) {
    uint8_t *buf; uint64_t cap; memcpy(&buf, (uint8_t *)out, 8); memcpy(&cap, (uint8_t *)out + 8, 8);
    if (!buf || !cap) return;                                // same as the SDK: if String has no buffer, the text is not read
    memset(buf, 0, cap);
    uint16_t u16[1003]; size_t n = swkbd_u8_to_u16(text, maxlen > 0 ? (size_t)maxlen : 1002, u16, 1003);
    if (arg[ARG_UTF8]) swkbd_u16_to_u8(u16, n, (char *)buf, cap);   // String's +8 stays the game's capacity: ReadCloseResultAndString only reads it (Pikmin 4's sdk+0x39b81c)
    else { size_t u = cap / 2, k = n < u ? n : (u ? u - 1 : 0); memcpy(buf, u16, k * 2); }   // whole units with room for the terminator; a 1-byte String takes none
}
typedef struct { int32_t maxlen, minlen; char title[HEADER_N * 3 + 1], sub[SUB_N * 3 + 1], guide[GUIDE_N * 3 + 1], init[1002 * 3 + 1]; } old_request;
static void old_read(const uint8_t *arg, old_request *r) {
    r->init[0] = 0;
    swkbd_u16_to_u8((const uint16_t *)(arg + ARG_HEADER), HEADER_N, r->title, sizeof r->title);
    swkbd_u16_to_u8((const uint16_t *)(arg + ARG_SUB), SUB_N, r->sub, sizeof r->sub);
    swkbd_u16_to_u8((const uint16_t *)(arg + ARG_GUIDE), GUIDE_N, r->guide, sizeof r->guide);
    int32_t ilen, ioff; memcpy(&r->maxlen, arg + ARG_MAXLEN, 4); memcpy(&r->minlen, arg + ARG_MINLEN, 4); memcpy(&ilen, arg + ARG_INIT_LEN, 4); memcpy(&ioff, arg + ARG_INIT_OFF, 4);
    const uint8_t *work; memcpy(&work, arg + g_swkbd_layout.work, 8);
    if (ilen > 0 && work) swkbd_u16_to_u8((const uint16_t *)(work + ioff), (size_t)ilen, r->init, sizeof r->init);
}
static void old_dialog(const uint8_t *arg, const uint8_t *dialog, char *msg, size_t msg_cap) {
    if (arg[ARG_UTF8]) { size_t k = strnlen((const char *)dialog, TC_DIALOG); if (k >= msg_cap) k = msg_cap - 1; memcpy(msg, dialog, k); msg[k] = 0; }
    else swkbd_u16_to_u8((const uint16_t *)dialog, TC_DIALOG / 2, msg, msg_cap);
}
