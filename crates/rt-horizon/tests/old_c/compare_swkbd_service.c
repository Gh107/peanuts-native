// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/swkbd.rs against the C it was ported from (services.h): random keyboards (texts, limits, encodings, layouts of several SDKs, text checks that refuse,
// ask or accept) with a player who types, cancels or has no window, or with DM_KBD; and random calls of four and more inline keyboards whose callbacks call them again. On both
// sides, what a game reads back. Built and run by tests/test_services_old_c.py.
#include "services.h"
static int of_the_profile, word_guard;
#undef DM_GAME_IKB_APPEAR_DELAY
#undef DM_GAME_IKB_WORD_GUARD
#define DM_GAME_IKB_APPEAR_DELAY of_the_profile
#define DM_GAME_IKB_WORD_GUARD word_guard
#define g_swkbd_min_chars old_g_swkbd_min_chars
#include "../../../../archive/c-reference/engine/host/hle_swkbd.c"
#undef g_swkbd_min_chars
extern _Atomic int g_swkbd_min_chars;   // (front_android.rs reads it)
extern const hle_force_ent pn_hle_swkbd_force[35];

// ---------- The player, the SDK and the rest of the host ----------
static const char *const typed[] = {"Hero", "", "Bad", "Ask", "\xC3\x9Cn\xC3\xAF\xE5\x90\x8D", "a\xF0\x9F\x98\x80", "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789", "\xEF\xBF\xBD!"};   // (a text that is no UTF-8 is logged otherwise: Rust writes U+FFFD, C the bytes)
static int answers;   // -1: no window; 0: cancels now and then; 1: always types
int front_text_input(const char *title, const char *sub, const char *guide, const char *initial, int max, char *out, int cap) {
    TRACE("<box '%s' '%s' '%s' '%s' %d %d, %d at least>", title, sub, guide, initial, max, cap, is_rust ? g_swkbd_min_chars : old_g_swkbd_min_chars);
    if (answers < 0 || (!answers && !R(4))) return answers < 0 ? -1 : 0;
    if (!R(12)) { memset(out, 'x', (size_t)cap - 1); out[cap - 1] = 0; } else snprintf(out, (size_t)cap, "%s", PICK(typed));
    return 1;
}
void guest_clock_freeze_for(int reason, int on) { TRACE("<freeze %d %d>", reason, on); }
void dm_applet_enter(const char *name) { TRACE("<%s opens>", name); }
void dm_applet_leave(void) { TRACE("<closes>"); }
// AArch64 code of the shapes of the SDK's setters (str / strb / ldr with an unsigned offset, mov x<d>, x0, ret)
#define STR(t, n, off) (0xF9000000u | (off) / 8u << 10 | (n) << 5 | (t))
#define LDR(t, n, off) (0xF9400000u | (off) / 8u << 10 | (n) << 5 | (t))
#define STRB(t, n, off) (0x39000000u | (off) << 10 | (n) << 5 | (t))
#define MOV0(d) (0xAA0003E0u | (d))
#define RET 0xD65F03C0u
#define NOP 0xD503201Fu
static const uint32_t set_text[64] = {NOP, MOV0(20u), NOP, 0xB983C288u, LDR(9u, 20u, 0x518u), RET}, set_check[] = {NOP, 0x52800028u, STR(1u, 0u, 0x3d8u), STRB(8u, 0u, 0x3d0u), RET, 0, 0, 0},
    set_check_data[] = {NOP, 0x52800028u, STR(1u, 0u, 0x4c8u), STR(2u, 0u, 0x4d0u), STRB(8u, 0u, 0x3d0u), RET, 0, 0};
static int sdk;   // which setters it has: 1 the UTF-8 text, 2 the UTF-16 text, 4 the check, 8 the check with data
void *guest_sym(const char *name) {
    TRACE("<sym %.40s>", name);
    if (strstr(name, "SetInitialTextUtf8")) return sdk & 1 ? (void *)set_text : NULL;
    if (strstr(name, "SetInitialText")) return sdk & 2 ? (void *)set_text : NULL;
    return strstr(name, "S4_ES4_") ? sdk & 8 ? (void *)set_check_data : NULL : sdk & 4 ? (void *)set_check : NULL;
}

// ---------- ShowKeyboard ----------
typedef struct { int sdk, answers, delay, guard; const char *kbd, *inline_delay, *hold, *says; } setup;
static struct { uint8_t *p; uint64_t n; } string; static uint8_t arg_[0x600], work[0x1000], buffer[0x7d4 + 8];
static int kept(const void *p) { static const void *last; int same = last == p; last = p; return same; }   // a game may keep what a callback gave it: the same memory each time
static uint32_t check(void *dialog, uint64_t *len, void *text) {   // the game's: refuses "Bad" with a message, asks about "Ask", takes the rest
    struct { uint8_t *p; uint64_t n; } s; memcpy(&s, text, 16); int utf8 = arg_[0x3bd]; TRACE("<check %llu", (unsigned long long)s.n); dump(":", s.p, !s.p ? 0 : s.n < 12 ? s.n : 12); if (!s.p) return 0;
    static const uint8_t bad8[] = "Bad", bad16[] = {'B', 0, 'a', 0, 'd', 0, 0, 0}, ask8[] = "Ask", ask16[] = {'A', 0, 's', 0, 'k', 0, 0, 0};
    int bad = s.n >= 8 && !memcmp(s.p, utf8 ? bad8 : bad16, utf8 ? 4 : 8), ask = s.n >= 8 && !memcmp(s.p, utf8 ? ask8 : ask16, utf8 ? 4 : 8);
    if ((bad || ask) && R(3)) memcpy(dialog, utf8 ? (const void *)"No\0" : (const void *)"N\0o\0\0", utf8 ? 3 : 6);
    TRACE("<kept %d>", kept(dialog)); *len = 2; return bad ? 1 : ask ? 2 : 0;
}
static uint32_t check_data(void *dialog, uint64_t *len, void *text, void *user) { TRACE("<user %d>", (int)((uint8_t *)user - work)); return check(dialog, len, text); }
static void begin(int rust, const void *a) {
    const setup *s = a; is_rust = rust; sdk = s->sdk; answers = s->answers; of_the_profile = s->delay; word_guard = s->guard; pn_hz_ikb_profile(s->delay, s->guard);
    env("DM_KBD", s->kbd); env("DM_SWKBD_INLINE_DELAY", s->inline_delay); env("DM_TEST_SWKBD_HOLD_MS", s->hold); env("DM_TEST_SWKBD_LAG_MS", s->hold);
}
static void text16(uint8_t *to, int units) { int n = R(units + 1); for (int i = 0; i < n; i++) { uint16_t c = R(5) ? (uint16_t)('a' + R(26)) : R(2) ? 0x540D : (uint16_t)rnd(); if (!c || (c & 0xF800) == 0xD800) c = 1; memcpy(to + 2 * i, &c, 2); } }
static void argument(int utf8, int max, int min, int text_check) {
    memset(arg_, 0, sizeof arg_); memset(work, 0, sizeof work); memset(buffer, 0xAA, sizeof buffer); string.p = buffer; string.n = sizeof buffer - 8;
    memcpy(arg_ + 0x3ac, &max, 4); memcpy(arg_ + 0x3b0, &min, 4); arg_[0x3bd] = (uint8_t)utf8; void *w = work, *f;
    if (sdk & 4 && text_check & 1) { f = (void *)check; memcpy(arg_ + 0x3d8, &f, 8); arg_[0x3d0] = 1; }
    if (sdk & 8 && text_check & 2) { f = (void *)check_data; memcpy(arg_ + 0x4c8, &f, 8); f = work + 8; memcpy(arg_ + 0x4d0, &f, 8); arg_[0x3d0] = 1; }
    memcpy(arg_ + (sdk & 3 ? 0x518 : 0x4d0), &w, 8);
}
static void initial(const char *t) { int off = 0x14, n = (int)strlen(t); memcpy(arg_ + 0x3c0, &off, 4); memcpy(arg_ + 0x3c4, &n, 4); for (int i = 0; i < n; i++) work[off + 2 * i] = (uint8_t)t[i]; }
#define SHOW() ((Result (*)(void *, const void *))hook("_ZN2nn5swkbd12ShowKeyboardEPNS0_6StringERKNS0_15ShowKeyboardArgE"))(&string, arg_)
static void keyboards(int rust, const void *a) {
    begin(rust, a); const setup *s = a;
    for (int step = 0; step < (s->hold ? 5 : 1200); step++) {
        static const int limits[] = {16, 3, 2, 0, -1, 500, 1}; argument(R(2), PICK(limits), R(4) - 1, R(4)); text16(arg_ + 0x24, 70); text16(arg_ + 0xa6, 130); text16(arg_ + 0x1a8, 200); if (R(3)) initial(PICK(typed));
        if (!R(8)) string.n = (uint64_t)R(9);
        if (!R(30)) string.p = NULL;
        Result r = SHOW(); TRACE("%x %llu, %d now", r, (unsigned long long)string.n, is_rust ? g_swkbd_min_chars : old_g_swkbd_min_chars); dump("", buffer, 0x60); int rest = 0; for (size_t i = 0x60; i < sizeof buffer; i++) rest = rest * 31 + buffer[i]; TRACE("%x\n", (unsigned)rest);
    }
}
static void what_a_game_reads(int rust, const void *a) {
    begin(rust, a); env("DM_KBD", "\xC3\x9Cn\xC3\xAF\xE5\x90\x8D"); argument(1, 16, 0, 0);
    CHECK(SHOW() == 0 && !memcmp(buffer, "\xC3\x9Cn\xC3\xAF\xE5\x90\x8D\0\0", 11) && string.n == 0x7d4, "the text in UTF-8, the capacity as it was");
    argument(0, 16, 0, 0); CHECK(SHOW() == 0 && !memcmp(buffer, "\xDC\0n\0\xEF\0\x0D\x54\0\0", 10), "and in UTF-16");
    env("DM_KBD", "a\xF0\x9F\x98\x80"); argument(1, 2, 0, 0); CHECK(SHOW() == 0 && !memcmp(buffer, "a\0\0", 3), "no surrogate pair is split");
    env("DM_KBD", "Bad"); argument(1, 16, 0, 1); CHECK(SHOW() == 0x29F, "a refused text that nobody can type again is a cancel");
    env("DM_KBD", NULL); answers = -1; argument(1, 16, 0, 0); CHECK(SHOW() == 0x29F && buffer[0] == 0xAA, "without a window a cancel, the String untouched");
}

// ---------- InlineKeyboard ----------
static uint8_t kb[6][16]; static int depth;
#define IKB "_ZN2nn5swkbd14InlineKeyboard"
typedef uint64_t (*call)(void *, const void *, const void *);
static uint64_t ask(const char *name, void *k, const void *a) { return ((call)hook(name))(k, a, NULL); }
static const char *const setters[] = {IKB "24SetDecidedCancelCallbackEPFvvE", IKB "27SetFinishedKeyboardCallbackEPFvvE", IKB "29SetFinishedInitializeCallbackEPFvvE", IKB "31SetReleasedUserWordInfoCallbackEPFvvE",
    IKB "23SetDecidedEnterCallbackEPFvPKNS0_15DecidedEnterArgEE", IKB "24SetChangedStringCallbackEPFvPKNS0_16ChangedStringArgEE", IKB "27SetDecidedEnterCallbackUtf8EPFvPKNS0_19DecidedEnterArgUtf8EE", IKB "28SetChangedStringCallbackUtf8EPFvPKNS0_20ChangedStringArgUtf8EE"};
static void again(void) { if (depth++ < 2 && !R(3)) ask(R(2) ? IKB "9DisappearEv" : IKB "17UnsetUserWordInfoEv", kb[R(6)], NULL); depth--; }   // a callback that calls a keyboard: the lock is free
static void told0(void) { TRACE("<cancel>"); again(); } static void told1(void) { TRACE("<finished>"); again(); } static void told2(void) { TRACE("<initialized>"); again(); } static void told3(void) { TRACE("<released>"); again(); }
static void told4(const void *t) { TRACE("<kept %d>", kept(t)); dump("<enter", t, 0x3fc); again(); } static void told5(const void *t) { TRACE("<kept %d>", kept(t)); dump("<changed", t, 0x3fc); again(); } static void told6(const void *t) { TRACE("<kept %d>", kept(t)); dump("<enter utf8", t, 0x7e4); again(); } static void told7(const void *t) { TRACE("<kept %d>", kept(t)); dump("<changed utf8", t, 0x7e4); again(); }
static const void *const callbacks[] = {told0, told1, told2, told3, told4, told5, told6, told7};
static void inline_keyboards(int rust, const void *a) {
    begin(rust, a); const setup *s = a; if (s->kbd) env("DM_KBD", s->kbd); static uint8_t in[0x400];
    static const char *const quiet[] = {IKB "22SetMovedCursorCallbackEPFvPKNS0_14MovedCursorArgEE", IKB "26SetMovedCursorCallbackUtf8EPFvPKNS0_18MovedCursorArgUtf8EE", IKB "25SetCustomizedDictionariesERKNS0_23CustomizedDictionarySetE", IKB "27UnsetCustomizedDictionariesEv",
        IKB "13SetWindowModeENS1_10WindowModeE", IKB "14SetFooterAlphaEf", IKB "14SetKeytopAlphaEf", IKB "14SetKeytopScaleEf", IKB "18SetKeytopTranslateEff", IKB "15SetTouchEnabledEb", IKB "26SetHardwareKeyboardEnabledEb", IKB "12SetCursorPosEi"};
    for (int step = 0; step < 6000; step++) {
        void *k = kb[R(6)]; int what = R(24); TRACE("%d %d: ", what, (int)(((uint8_t *)k - kb[0]) / 16));
        switch (what) {
            case 0: TRACE("%x", (unsigned)ask(IKB "10InitializeEPv", k, in)); break;
            case 1: ask(R(2) ? IKB "8FinalizeEv" : IKB "D1Ev", k, NULL); break;
            case 2: case 3: case 4: { int c = R(8); ask(setters[c], k, R(8) ? callbacks[c] : NULL); } break;
            case 5: case 6: case 7: { int32_t max = R(4) ? R(40) : R(600) - 50; memcpy(in + 0x20, &max, 4); ask(IKB "6AppearERKNS0_9AppearArgE", k, R(12) ? in : NULL); } break;
            case 8: ask(IKB "9DisappearEv", k, NULL); break;
            case 9: { int64_t words = R(3) ? 5 : 0; int32_t n = R(3); memcpy(in + 8, &words, 8); memcpy(in + 0x10, &n, 4); TRACE("%x", (unsigned)ask(IKB "15SetUserWordInfoERKNS0_12UserWordInfoE", k, R(8) ? in : NULL)); } break;
            case 10: TRACE("%x", (unsigned)ask(IKB "17UnsetUserWordInfoEv", k, NULL)); break;
            case 11: memset(in, 0, sizeof in); text16(in, 500); ask(IKB "12SetInputTextERKNS0_9InputTextE", k, R(8) ? in : NULL); break;
            case 12: ask(IKB "11SetUtf8ModeEb", k, (void *)(uintptr_t)R(3)); break;
            case 13: { const char *name = PICK(quiet); uint64_t r = ask(name, k, NULL); if (strstr(name, "Dictionar")) TRACE("%x", (unsigned)r); } break;
            case 14: { int w = -1, h = -1; ((void (*)(void *, int *, int *))hook("_ZNK2nn5swkbd14InlineKeyboard13GetWindowSizeEPiS2_"))(k, R(5) ? &w : NULL, R(5) ? &h : NULL); TRACE("%d %d %d %x %x", w, h, (int)ask(IKB "12GetMaxHeightEv", k, NULL), (unsigned)ask(IKB "26IsUsedTouchPointByKeyboardEii", k, NULL), (unsigned)ask(IKB "8GetImageEPvm", k, in)); } break;
            default: TRACE("state %d", (int)ask(IKB "4CalcEv", k, NULL));
        }
        TRACE("\n");
    }
}

int main(void) {
    same_table(pn_hle_swkbd_force, sizeof pn_hle_swkbd_force);
    static const setup ways[] = {{.sdk = 15, .says = "work buffer at +0x518; text check called (flag +0x3d0, callback +0x3d8, with user data +0x4c8 / +0x4d0)"}, {.sdk = 0, .says = "(no SetInitialText in the SDK: the default); text check not found in the SDK (flag +0xffffffff"},
        {.sdk = 6, .answers = 1, .delay = 25, .guard = 1, .says = ", asking again"}, {.sdk = 9, .answers = -1, .guard = 1, .says = "no window, treated as cancel"}, {.sdk = 15, .kbd = "Bad", .delay = 1, .says = "; DM_KBD cannot type another, treated as cancel"},
        {.sdk = 15, .kbd = "Ask", .inline_delay = "3", .says = "taken as confirmed"}, {.sdk = 15, .kbd = "", .inline_delay = "", .delay = 4}, {.sdk = 5, .kbd = "Caf\xC3\xA9", .inline_delay = "500", .hold = "2"}, {.sdk = 15, .answers = 1, .inline_delay = "x"}};
    for (size_t i = 0; i < sizeof ways / sizeof *ways; i++) {
        rng = 88172645463325252ull + i * 977; same_trace("keyboards", keyboards, &ways[i], ways[i].says ? ways[i].says : "", 0);
        same_trace("inline keyboards", inline_keyboards, &ways[i], "[RED] registration table full", 0);
    }
    same_trace("what a game reads", what_a_game_reads, &ways[0], "swkbd: ", 0);
    return done("swkbd");
}
