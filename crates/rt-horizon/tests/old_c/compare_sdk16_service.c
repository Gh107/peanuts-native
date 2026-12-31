// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/system.rs, pl.rs, nfp.rs, vsync.rs and game_log.rs against the C they were ported from (services.h): the hooks that only answer with random
// arguments, the shared fonts over real files and switches, the font engine's calls, the vsync event's threads, and the game's log with its aborts. Built and run by
// tests/test_services_old_c.py.
#define OWN_SCHED
#include "services.h"
#include <dlfcn.h>
#include <sys/stat.h>
#include "../include/pn_scheduler.h"
#define diag_flush_repeats old_diag_flush_repeats
#define dm_shared_font_contains old_dm_shared_font_contains
#define dm_fontll_enter old_dm_fontll_enter
#define dm_fontll_leave old_dm_fontll_leave
void diag_flush_repeats(int try_only); extern void *(*dm_fontll_enter)(void *, const char *); extern void (*dm_fontll_leave)(void *);
#include "../../../../archive/c-reference/engine/host/hle_sdk16.c"
#undef diag_flush_repeats
#undef dm_shared_font_contains
#undef dm_fontll_enter
#undef dm_fontll_leave
void diag_flush_repeats(int try_only); int dm_shared_font_contains(uintptr_t addr, size_t len);
extern void *(*dm_fontll_enter)(void *, const char *); extern void (*dm_fontll_leave)(void *);
extern const hle_force_ent pn_hle_system_force[24], pn_hle_pl_force[16], pn_hle_nfp_force[32], pn_hle_vsync_force[2], pn_hle_diag_force[6];

// ---------- The rest of the host ----------
static _Alignas(16) uint8_t memory[8][0x200], code[0x100]; static uint64_t clock_ns = 7000000000ull; static int sdk = 20, ounce, decode, ticks_left, bound, none; static char folder[64];
dm_game_profile_t g_profile = {.ndisplay_versions = 3, .display_versions = {{"0123456789ABCDEF0123456789ABCDEF", "1.2.1"}, {"FEDCBA98", "2.0.0-long-text"}, {"0123456789ABCDEF0123456789ABCDEF", "1.2.2"}}};
static module_t modules[2] = {{.name = "sdk", .build_id = "FEDCBA98"}, {.name = "main"}};
module_t *g_mod = modules; int g_nmod = 2; uint64_t g_t0_ns = 5;
static void arg(const void *p) {
    uintptr_t d = (uintptr_t)p - (uintptr_t)memory;
    if (d < sizeof memory) TRACE(" m%d+%d", (int)(d / 0x200), (int)(d % 0x200)); else if (((uintptr_t)p >> 20) == 0) TRACE(" %llx", (unsigned long long)(uintptr_t)p); else TRACE(" host's");
}
uint64_t now_ns(void) { return __atomic_load_n(&clock_ns, __ATOMIC_RELAXED); }
int dm_sdk_major(void) { return sdk; } int dm_sdk_ounce(void) { return ounce; } int dm_game_imports(const char *prefix) { TRACE("<imports %s>", prefix); return decode; }
// (the C looks at its own return address, which is in this file; the Rust gets the address from its stub on the phone, from here the script)
module_t *module_of(const void *p) { if (none) return NULL; modules[1].base = is_rust ? code : (uint8_t *)(uintptr_t)p - 0x10; return &modules[1]; }
void dm_backtrace(uint64_t fp) { (void)fp; TRACE("<backtrace>\n"); }
void hle_bind_system_event(void *ev, int autoclear) { TRACE("<bind"); arg(ev); TRACE(" %d>", autoclear); bound++; }
void hle_signal_system_event(void *ev) { TRACE("<signal"); arg(ev); TRACE(">"); }
uint64_t hle_system_event_binding(void *ev) { (void)ev; return (uint64_t)bound; }
static _Atomic int ticked; int hle_signal_system_event_binding(uint64_t binding) { (void)binding; __atomic_fetch_add(&clock_ns, 16666666, __ATOMIC_RELAXED); return ticked++ < ticks_left; }
uint32_t hle_hid_connected_npad(void);   // hid.rs's
static int class; void dm_host_helper_qos(plat_qos_t q) { class = (int)q; }
uint64_t vka_panel_tick(uint64_t period) { TRACE("<panel %llu>", (unsigned long long)period); return 1000; }
uint64_t pn_sched_latency_slip(uint64_t *seen) { (void)seen; return 0; }

// The SDK's font engine
static uint32_t load_result; static void *work_seen;
static uint32_t sdk_load(void *self, char *name, const void *data, unsigned index, unsigned room) { TRACE("<load"); arg(self); TRACE(" %s %02x %u %u>", name ? name : "-", data ? *(const uint8_t *)data : 0, index, room); return load_result; }
static void sdk_init(void *self, void *buf, unsigned size) { TRACE("<init"); arg(self); arg(buf); TRACE(" %#x>", size); work_seen = buf; }
static void *sdk_work(void *self) { TRACE("<work"); arg(self); TRACE(">"); return memory[7]; }
void *guest_sym(const char *name) { TRACE("<sym %s>", name); return none ? NULL : strstr(name, "LoadFont") ? (void *)sdk_load : strstr(name, "Initialize") ? (void *)sdk_init : (void *)sdk_work; }
static void *enter_engine(void *engine, const char *what) { TRACE("<enter %s", what); arg(engine); TRACE(">"); return memory[6]; }
static void leave_engine(void *slot) { TRACE("<leave"); arg(slot); TRACE(">\n"); }

// ---------- The scripts ----------
static void begin(int rust) {
    is_rust = rust;
    if (rust) pn_hz_app_profile(&(PnAppProfile){.display_versions = (const void *)g_profile.display_versions, .ndisplay_versions = g_profile.ndisplay_versions});
}
static int is(const char *name, const char *part) { return strstr(name, part) != NULL; }
static void answers(int rust, const void *a) {   // what only answers, with whatever arguments
    begin(rust); snprintf(modules[1].build_id, sizeof modules[1].build_id, "%s", *(const char *const *)a); setenv("TZ", modules[1].build_id[0] == '0' ? "UTC" : "Europe/Berlin", 1);
    if (rust) {   // what the online account's token gets: the version GetDisplayVersion shows, but none for an unknown build
        const char *dm_main_display_version(void), *v = dm_main_display_version(), *want = NULL; char shown[17] = {0};
        for (unsigned j = 0; j < g_profile.ndisplay_versions; j++) if (!strcmp(modules[1].build_id, g_profile.display_versions[j].build)) want = g_profile.display_versions[j].ver;
        ((void (*)(char *))hook("_ZN2nn2oe17GetDisplayVersionEPNS0_14DisplayVersionE"))(shown);
        CHECK(!v == !want && (!v || !strcmp(v, want)) && !strncmp(shown, v ? v : "1.0.0", 15), "the version of %s: %s, shown as %s", modules[1].build_id, v ? v : "none", shown);
    }
    for (int step = 0; step < 20000; step++) {
        int k = R(old_count); const char *name = old_hooks[k].name;
        if (is(name, "fontll") || is(name, "nn2pl") || is(name, "diag") || is(name, "GetDisplayVsyncEvent")) continue;
        for (size_t i = 0; i < sizeof memory; i += 8) { uint64_t v = rnd(); memcpy((uint8_t *)memory + i, &v, 8); }
        uint64_t x[6]; for (int i = 0; i < 6; i++) x[i] = (uint64_t)(uintptr_t)memory[i];
        if (is(name, "ToCalendarTimeInUtc")) *(int64_t *)memory[0] = (int64_t)(rnd() >> R(40)) % 100000000000ll * (R(2) ? 1 : -1);
        if (is(name, "LanguageCodeE") || is(name, "LanguageE")) {   // two pointers, or the language itself
            static const char *const codes[] = {"ja", "en-US", "fr", "zh-CN", "zh-TW", "zh-Hans", "zh-Hant", "zh-HansX", "zh", "", "pt-BR", "es-419"}; int reversed = is(name, "12LanguageCodeERK");
            *(int32_t *)memory[reversed] = R(9) ? R(22) - 1 : (int32_t)rnd(); memset(memory[!reversed], 0, 8); const char *c = PICK(codes); memcpy(memory[!reversed], c, strlen(c)); if (is(name, "Make")) x[0] = (uint64_t)(int64_t)(R(23) - 2);
        }
        if (is(name, "GetAvailableLanguageCodesE")) x[1] = (uint64_t)(int64_t)(R(26) - 2);
        if (is(name, "UpgradeE")) x[0] = (uint64_t)R(9);
        if (is(name, "IndirectImage")) x[2] = (uint64_t)(int64_t)(R(4000) - 9), x[3] = (uint64_t)(int64_t)(R(4000) - 9);
        if (is(name, "ListDevices")) x[2] = (uint64_t)(int64_t)(R(4) - 1);
        if (is(name, "GetApplicationArea") || is(name, "NicknameAndOwner")) x[1] = R(3) ? x[1] : 0;
        TRACE("%s:", name); uint64_t r = ((uint64_t (*)(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t))hook(name))(x[0], x[1], x[2], x[3], x[4], x[5]);
        if (is(name, "GetFinishEvent")) arg((void *)(uintptr_t)r); else if (is(name, "Utc") || is(name, "Make") || is(name, "ActiveTime")) TRACE(" = %llx", (unsigned long long)r); else if (!old_hooks[k].nothing) TRACE(" = %x", (unsigned)r);
        uint64_t h = 14695981039346656037ull; for (size_t j = 0; j < sizeof memory; j++) h = (h ^ ((uint8_t *)memory)[j]) * 1099511628211ull; TRACE(" %llx\n", (unsigned long long)h);
    }
}
#define CALL(ret, name, params) ((ret (*) params)hook(name))
#define ENGINE "_ZN2nn6fontll18ScalableFontEngine"
typedef struct { const char *standard, *extension, *folder, *files; int sdk, decode, ounce; const char *says; } setup;
static size_t sfnt(uint8_t *o, const char *tag, int kind, uint8_t mark) {   // kind 1: no glyf table; 2: a table outside the file; 3: an fvar table too
    static const char *const names[] = {"head", "cmap", "glyf", "loca", "maxp", "fvar"}; int n = 0, count = kind == 1 ? 4 : kind == 3 ? 6 : 5; size_t at = 12 + 16 * (size_t)count; memset(o, 0, 400); memcpy(o, tag, 4); o[5] = (uint8_t)count;
    for (int i = 0; n < count; i++) { if (kind == 1 && i == 2) continue; uint8_t *r = o + 12 + 16 * n++; memcpy(r, names[i], 4); r[11] = (uint8_t)at; if (kind == 2 && n == count) r[10] = 9; r[15] = 8; o[at] = mark; at += 8; }
    return at;
}
static const char *in(char *p, size_t n, const char *name) { if (!name) return NULL; snprintf(p, n, *name ? "%s/%s" : "%s%s", *name ? folder : "", name); return p; }
static void fonts(int rust, const void *a) {
    const setup *s = a; begin(rust); sdk = s->sdk, decode = s->decode, ounce = s->ounce; char p[200], q[200], d[200]; uint8_t o[400];
    env("DM_SHARED_FONT", in(p, sizeof p, s->standard)); env("DM_SHARED_FONT_EXT", in(q, sizeof q, s->extension)); env("DM_FONT_DIR", in(d, sizeof d, s->folder));
    mkdir(folder, 0755); mkdir(in(d, sizeof d, "fw"), 0755); mkdir(in(d, sizeof d, "dir"), 0755);
    char files[300]; snprintf(files, sizeof files, "%s", s->files);   // <path>=<how>: t a TrueType font, o CFF, c a collection, g no glyf, x a table outside, v a variable one, s too short
    for (char *t = strtok(files, " "); t; t = strtok(NULL, " ")) {
        char *how = strchr(t, '='); *how++ = 0; size_t n = sfnt(o, *how == 'o' ? "OTTO" : *how == 'c' ? "ttcf" : "\0\1\0\0", *how == 'g' ? 1 : *how == 'x' ? 2 : *how == 'v' ? 3 : 0, (uint8_t)t[strlen(t) - 5]);
        char path[200]; FILE *f = fopen(in(path, sizeof path, t), "wb"); fwrite(o, 1, *how == 's' ? 10 : *how == 'e' ? 0 : n, f); fclose(f);
    }
    static const int order[2][8] = {{0, 1, 2, 3, 4, 5, 9, -1}, {5, 2, 4, -3, 1, 6, 3, 0}}; const uint8_t *at[8]; rng = 5; int o1 = s->says[0] == '[';
    CALL(void, "_ZN2nn2pl21RequestSharedFontLoadENS0_14SharedFontTypeE", (int))(3); CALL(void, "_ZN2nn2pl17RequestLoadNxFontEPvm", (void *, size_t))(memory[0], 9);
    for (int i = 0; i < 8; i++) {
        int t = order[o1][i]; at[i] = CALL(const uint8_t *, "_ZN2nn2pl20GetSharedFontAddressENS0_14SharedFontTypeE", (int))(t); size_t n = CALL(size_t, "_ZN2nn2pl17GetSharedFontSizeENS0_14SharedFontTypeE", (int))(t);
        TRACE("type %d: state %d size %zu", t, CALL(int, "_ZN2nn2pl22GetSharedFontLoadStateENS0_14SharedFontTypeE", (int))(t), n); if (at[i]) dump(" is", at[i], n > 60 ? 60 : n); int same = i; for (int k = 0; k < i; k++) if (at[k] == at[i]) { same = k; break; } TRACE(" as %d\n", same);
    }
    pl_font_data_t all[7]; memset(all, 0x55, sizeof all); int count = 77; for (int room = -1; room < 8; room += 4) { unsigned r = CALL(unsigned, "_ZN2nn2pl13GetSharedFontEPiPNS0_14SharedFontDataEiNS_8settings12LanguageCodeE", (int *, pl_font_data_t *, int, uint64_t))(&count, all, room, 3); TRACE("all %u %d", r, count); }
    for (int i = 0; i < count && i < 7; i++) TRACE(" %u %u %02x %zu", all[i].type, all[i].pad, all[i].address ? *(const uint8_t *)all[i].address : 0, all[i].size); TRACE("\n");
    static const char *const one[] = {"_ZN2nn2pl18GetBuiltInFontDataEPNS0_17BuiltInFontDataNxENS0_17BuiltInFontTypeNxEb", "_ZN2nn2pl18GetBuiltInFontDataEPNS0_20BuiltInFontDataOunceENS0_20BuiltInFontTypeOunceEb"};
    for (int i = 0; i < 16; i++) { pl_builtin_font_t f; memset(&f, 0x66, sizeof f); unsigned r = CALL(unsigned, one[i & 1], (void *, int, unsigned))(&f, i / 2 - 1, 1); TRACE("one %u %u", r, f.type); dump("", f.pad, 6); TRACE(" %llu %d\n", (unsigned long long)f.size, r && f.address ? *((const uint8_t *)f.address + 5) : -1); }
    static const uint8_t kinds[8] = {4, 0, 9, 5, 2, 1, 3, 0};
    for (int n = -1; n < 9; n++) { pl_builtin_font_t f[8]; memset(f, 0x66, sizeof f); unsigned r = CALL(unsigned, "_ZN2nn2pl21GetBuiltInFontDataSetEPiPNS0_20BuiltInFontDataOunceEPKNS0_20BuiltInFontTypeOunceEiNS_8settings12LanguageCodeEb", (int *, void *, const uint8_t *, int, uint64_t, unsigned))(&count, f, kinds, n, 1, 0); TRACE("set %d: %u %d", n, r, count); for (int i = 0; i < 8; i++) TRACE(" %u/%llu", f[i].type, (unsigned long long)f[i].size); TRACE("\n"); }
    TRACE("ounce %u vr %u %x\n", CALL(unsigned, "_ZN2nn2pl16IsRunningOnOunceEv", (void))(), CALL(unsigned, "_ZN2nn2pl8IsVrModeEv", (void))(), CALL(Result, "_ZN2nn2pl11BeginVrModeEv", (void))()); CALL(void, "_ZN2nn2pl9EndVrModeEv", (void))();
    // the engine: the header of the host's own fonts is left out, whatever the address is that the game got
    if (!count) all[0].address = NULL;
    char name[8] = "font"; int (*contains)(uintptr_t, size_t) = rust ? dm_shared_font_contains : old_dm_shared_font_contains;
    if (R(2)) { if (rust) dm_fontll_enter = enter_engine, dm_fontll_leave = leave_engine; else old_dm_fontll_enter = enter_engine, old_dm_fontll_leave = leave_engine; }
    const void *given[] = {all[0].address ? (const uint8_t *)all[0].address - 8 : NULL, all[0].address, all[0].address ? (const uint8_t *)all[0].address + 4 : NULL, memory[2], NULL};
    for (int i = 0; i < 10; i++) { load_result = i > 2 ? 403 : 0; TRACE(" %u\n", CALL(uint32_t, ENGINE "8LoadFontEPcPKvjj", (void *, char *, const void *, unsigned, unsigned))(memory[1], i & 1 ? name : NULL, given[i % 5], (unsigned)i, 50)); }
    if (count > 0) { uintptr_t b = (uintptr_t)all[0].address - 8; size_t n = all[0].size + 8; TRACE("in %d %d %d %d %d %d\n", contains(b, n), contains(b + 8, n - 8), contains(b, n + 1), contains(b - 1, 2), contains(b, 0), contains(~0ull - 3, 9)); }
    void (*init)(void *, void *, unsigned) = CALL(void, ENGINE "10InitializeEPvj", (void *, void *, unsigned)); void *(*work)(void *) = CALL(void *, ENGINE "22GetPointerToWorkBufferEv", (void *));
    for (int i = 0; i < 90; i++) { void *engine = &memory[3][i % 70]; unsigned size = i % 7 == 6 ? 0x80000 : i % 7 == 5 ? 0x7ffff : 50000; init(engine, &memory[4][i], size); arg(work(engine)); arg(work(&memory[3][i % 11])); TRACE(" in %d %d\n", contains((uintptr_t)work_seen, 0x80000), contains((uintptr_t)work_seen, 0x80001)); }
}
static void no_engine(int rust, const void *a) { begin(rust); none = 1; static const char *const names[] = {ENGINE "8LoadFontEPcPKvjj", ENGINE "10InitializeEPvj", ENGINE "22GetPointerToWorkBufferEv"}; CALL(void, names[*(const int *)a], (void *, void *, unsigned, unsigned, unsigned))(memory[0], memory[1], 1, 1, 1); }
static void vsync(int rust, const void *a) {   // one thread for a binding, until its event is gone
    begin(rust); env("DM_VSYNC_HZ", *(const char *const *)a); ticks_left = 5; const char *name = "_ZN2nn2vi20GetDisplayVsyncEventEPNS_2os15SystemEventTypeEPNS0_7DisplayE";
    CALL(Result, name, (void *, void *))((void *)0x123, memory[1]); while (ticked < 6) usleep(1000); usleep(50000); int before = bound; TRACE("%d\n", CALL(Result, name, (void *, void *))((void *)0x456, NULL)); usleep(50000); TRACE("ticks %d, bound %d, class %d\n", ticked, bound - before, class);
}
static void twice(int rust, const void *a) {   // asked for again while its thread runs: no second one
    (void)a; begin(rust); ticks_left = 1 << 30; clock_ns = 1; const char *name = "_ZN2nn2vi20GetDisplayVsyncEventEPNS_2os15SystemEventTypeEPNS0_7DisplayE"; env("DM_VSYNC_HZ", "0.0001"); CALL(Result, name, (void *, void *))((void *)0x123, NULL); usleep(20000); bound = 0; CALL(Result, name, (void *, void *))((void *)0x123, NULL); usleep(20000); TRACE("ticks %d\n", ticked);
}
static void game_log(int rust, const void *a) {
    begin(rust); void (*put)(const void *, const char *, size_t) = CALL(void, "_ZN2nn4diag6detail7PutImplERKNS0_11LogMetaDataEPKcm", (const void *, const char *, size_t)); void (*flush)(int) = rust ? diag_flush_repeats : old_diag_flush_repeats;
    static char longer[700]; memset(longer, 'x', sizeof longer); static const char *const lines[] = {"msgA", "msgA\n", "msgA\0", "msgB", "", "\n", "caf\xe9 \x82\xa0", "a\0b", "two\nlines\n"}; static const size_t sizes[] = {4, 5, 5, 4, 0, 1, 7, 3, 10};
    for (int i = 0; i < 4000; i++) { int k = R(3) ? R(3) : R(9); clock_ns += (uint64_t)R(R(20) ? 300000000 : 2000000000); if (!R(200)) put(NULL, longer, (size_t)(500 + R(200))); else put(NULL, lines[k], sizes[k]); if (!R(60)) flush(R(2)); if (!R(50)) put(NULL, NULL, 4); }
    char name[4] = "xyz"; int out = CALL(int, "_ZN2nn4diag12GetBacktraceEPmi", (void *, int))(memory[0], 4); TRACE("%d %llu", out, (unsigned long long)CALL(uint64_t, "_ZN2nn4diag13GetSymbolNameEPcmm", (char *, size_t, uint64_t))(name, 0, 5)); TRACE(" %s", name); CALL(uint64_t, "_ZN2nn4diag13GetSymbolNameEPcmm", (char *, size_t, uint64_t))(name, 3, 5); CALL(uint64_t, "_ZN2nn4diag13GetSymbolNameEPcmm", (char *, size_t, uint64_t))(NULL, 3, 5); TRACE(" '%s'\n", name);
    put(NULL, "last", 4); put(NULL, "last", 4); put(NULL, "last", 4); if (*(const int *)a) exit(0);   // the pending count is written at exit()
    CALL(void, "_ZN2nn4diag6detail10VAbortImplEPKcS3_S3_iPKNS_6ResultEPKNS_2os17UserExceptionInfoES3_RSt9__va_list", (const char *, const char *, const char *, int, const uint32_t *, const void *, const char *, void *))("fn", NULL, "file.cpp", 12, &(uint32_t){0xe15}, code + 0x10, "why %s", NULL);
}
static void aborted(int rust, const void *a) {
    begin(rust); uint32_t result = 0x2a2; const uint32_t *r = *(const int *)a == 1 ? &result : NULL;
    if (*(const int *)a == 2) CALL(void, "_ZN2nn4diag6detail9AbortImplEv", (const void *, const void *, uint64_t))(NULL, code + 0x10, 0); CALL(void, "_ZN2nn4diag6detail9AbortImplEPKNS_6ResultE", (const uint32_t *, const void *, uint64_t))(r, code + 0x10, 0);
}
int main(void) {
    const force_table tables[] = {TABLE(pn_hle_system_force), TABLE(pn_hle_pl_force), TABLE(pn_hle_nfp_force), TABLE(pn_hle_vsync_force), TABLE(pn_hle_diag_force)}; same_tables(tables, 5);
    snprintf(folder, sizeof folder, "/tmp/compare_sdk16.XXXXXX"); if (!mkdtemp(folder)) return 2;
    static const char *const builds[] = {"0123456789ABCDEF0123456789ABCDEF", "nobody's", "FEDCBA98"}; for (int i = 0; i < 3; i++) same_trace("answers", answers, &builds[i], "nfp: ", 0), rng += 99;
#define ALL "fw/standard.ttf=t fw/cjk_sc.ttf=t fw/cjk_sc_ext.ttf=t fw/cjk_tc.ttf=t fw/cjk_kr.ttf=t dir/standard.ttf=v dir/cjk_sc.ttf=t dir/cjk_tc.ttf=o dir/cjk_kr.ttf=t dir/nintendo_ext.ttf=t"
    static const setup every[] = {
        {NULL, NULL, NULL, "", 20, 1, 0, "[RED] cannot open"}, {NULL, NULL, "dir", "dir/standard.ttf=t dir/cjk_kr.ttf=t", 20, 1, 1, "shared font type 4 (Korean)"}, {NULL, NULL, "dir", ALL, 20, 1, 0, "; a variable font"}, {NULL, NULL, "dir", ALL, 10, 1, 0, "[YELLOW]"},
        {"fw/standard.ttf", NULL, "dir", ALL, 21, 0, 1, "cjk_sc_ext.ttf"}, {"fw/standard.ttf", "dir/cjk_kr.ttf", NULL, ALL, 0, 1, 0, "shared font type 5"}, {"fw/standard.ttf", "", "", "fw/standard.ttf=t fw/cjk_sc.ttf=t fw/cjk_sc_ext.ttf=c fw/cjk_tc.ttf=g fw/cjk_kr.ttf=x", 20, 1, 0, "[YELLOW]"},
        {"fw/standard.ttf", NULL, "dir", "fw/standard.ttf=o dir/standard.ttf=t dir/nintendo_ext.ttf=s", 20, 1, 0, "not used"}, {"fw/none.ttf", "fw/none.ttf", "dir", "dir/standard.ttf=e dir/nintendo_ext.ttf=t", 11, 1, 0, "[RED]"}, {"", "", "dir", ALL, 20, 0, 0, "the TTF itself"}, {"dir/cjk_sc.ttf", NULL, "dir", ALL, 20, 1, 0, "cjk_kr.ttf"}};
    for (size_t i = 0; i < sizeof every / sizeof *every; i++) {
        char cmd[200]; snprintf(cmd, sizeof cmd, "rm -rf '%s'", folder); if (system(cmd)) return 2; mkdir(folder, 0755); same_trace(every[i].says, fonts, &every[i], strstr(every[i].says, "YELLOW") && i == 3 ? "SDK 10" : i == 0 ? "[RED] cannot open" : i == 8 ? "not used" : every[i].says, 0);
    }
    for (int i = 0; i < 3; i++) { static const char *const what[] = {"LoadFont not found", "Initialize not found", "WorkBuffer not found"}; same_trace(what[i], no_engine, &i, what[i], 1); }
    static const char *const rates[] = {NULL, "120", "-3", ""}; for (int i = 0; i < 4; i++) same_trace("vsync", vsync, &rates[i], "destroyed by the game", 0); same_trace("asked twice", twice, NULL, "(its thread already runs)", 0);
    for (int i = 0; i < 2; i++) same_trace("game log", game_log, &i, "(last message repeated 2 times)", !i); for (int i = 0; i < 3; i++) same_trace("abort", aborted, &i, "game aborted", 1);
    char cmd[200]; snprintf(cmd, sizeof cmd, "rm -rf '%s'", folder); if (system(cmd)) return 2;
    return done("sdk16");
}
