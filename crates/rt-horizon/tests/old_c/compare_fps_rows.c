// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/fps_rows.rs against the C it was ported from (old_fps_rows.h): specs of all three rows, whole and damaged, to both. Built and run by
// tests/test_fps_rows_old_c.py.
#include <stdarg.h>
#include <stdio.h>
#include "old_fps_rows.h"
#include "pn_horizon.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
#define PICK(list) (list)[R(sizeof(list) / sizeof *(list))]
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

static char spec[3 * FPW_SPEC_SIZE]; static size_t len;
__attribute__((format(printf, 1, 2))) static void put(const char *f, ...) {
    va_list a; va_start(a, f);
    int n = vsnprintf(spec + len, sizeof spec - len, f, a);
    va_end(a);
    if (n > 0 && (size_t)n < sizeof spec - len) len += (size_t)n;
    spec[len] = 0;
}
static const char *const builds[] = {"feae83dc9e9fb34c77d0a62f1fa9ae9f", "0123456789abcdef0123456789abcdef", "9fe60a212cff9b9a3656ab63d4f882e5", "0123456789abcdef0123456789ab"};
static void place(unsigned align) { put("0x%llx", (unsigned long long)((R(30) ? R(0x2000000) : rnd() >> R(57)) & ~(uint64_t)(R(40) ? align - 1 : 0))); }
static void name(void) { static const char *const some[] = {"x", "Unity targetFrameRate", "a/b (c) +1: it's", "0123456789012345678901234567890123456789012345", "01234567890123456789012345678901234567890123456", "012345678901234567890123456789012345678901234567"}; put("%s", PICK(some)); }

static void memory_row(void) {
    static const char *const kinds[] = {"zero_i32", "target_f32", "frame_ms_f32", "frame_ms2_f32", "vsync_u32", "inverse_f32", "frame_scaled_f32", "target_scaled_f32", "time_ratio_f32", "flag_cap_u8",
        "target_i32", "zero_u16", "time_step_pair_f32", "constant_i32", "elapsed_fps_f32", "flag_cap_u32_gt", "step_ticks_u32", "target_offset_f32", "frame_offset_ms_f32", "vsync_index_u32", "vsync_floor_u32", "zero_u8"};
    static const char *const as[] = {"0", "1", "30", "0.97", "1.95", "2", "16777215", "16777216", "1000", "1000.5", "60", "1e3", "-1", ".5", "5.", "-0"}, *const bs[] = {"1", "0.0666666667", "30", "15", "120", "121", "14", "15.5", "0", "0.001"};
    unsigned k = R(22), number = k + 1; int one = number == 13 && R(20), direct = R(2);
    put("%s,%s,", PICK(builds), kinds[k]);
    if (direct) put("%s", R(3) ? "@" : "%");
    place(!direct || number == 13 ? 8 : number == 22 ? 1 : 4);
    for (unsigned n = direct ? !R(60) : R(20) ? R(5) : 5; n; n--) { put("/"); place(1); }
    put(",%d,", one ? 1 : R(40) ? 1 + (int)R(2) : (int)R(4));
    int factors = (number >= 6 && number <= 10) || (number >= 13 && number < 20);
    if (number == 17 && R(20)) { unsigned t = R(4) ? 120 + R(200000000) : R(240); put("%u:%u", t, R(3) ? R(2) ? 1 : t / 15 + R(t + 1) : R(t + 2)); }
    else if (R(30) ? factors : !factors) put("%s:%s", PICK(as), PICK(bs));
    else put("0");
}
static void lock_row(void) {
    static const char *const kinds[] = {"fps_f32", "vsyncs_i32", "ms_f32", "fps_i32", "ticks_u32", "secs_f32", "mode_u32", "fps_f64", "min_vsyncs_i32", "extra_vsyncs_u8", "interval_i32", "interval_mode_u32", "steps_i32"};
    unsigned k = R(20) ? R(12) : R(13), width = k == 7 ? 8 : k == 9 ? 2 : 4;
    put("%s,%s,", PICK(builds), kinds[k]);
    if (R(2)) { put("@"); place(width); }
    else { place(8); for (unsigned n = R(20) ? R(4) : R(6); n; n--) put("/0x%x", R(R(40) ? 0x10000 : 0x20000)); if (R(40)) { put("/"); place(width); } }
    put(",%u,", k >= 9 && R(20) ? 1 : 1 + R(R(40) ? 2 : 3));
    if (R(30) ? k == 4 : k != 4) put("%llu", R(10) ? 120ull + R(200000000) : (unsigned long long)rnd() >> R(57)); else put("0");
    put(","); name();
}
static void floor_row(void) {
    static const char *const floors[] = {"0x3f333333", "0x3f000000", "0x3F19999a", "0x3f7fffff", "0x3f800000", "0x00000000", "0x00000001", "0x7fc00000", "0xbf000000", "0x3f3333"};
    static unsigned other;
    if (R(3)) put("%028x", other++); else put("%s", PICK(builds));
    put(",@"); place(4); put(",%s,", R(12) ? floors[R(4)] : PICK(floors));
    for (unsigned n = R(20) ? 1 + R(4) : R(11); n; n--) {
        put("@"); place(4);
        if (R(2)) put("=0x%08x", R(UINT32_MAX)); else put("=0x%016llx", (unsigned long long)rnd());
        if (n > 1) put("/");
    }
    put(","); name();
}
static void make(void (*row)(void)) {   // mostly up to four rows, then up to two bytes changed, taken out or put in
    len = 0; spec[0] = 0;
    for (unsigned n = R(R(20) ? 5 : 60); n; n--) { row(); if (n > 1) put(R(40) ? ";" : ";;"); }
    for (unsigned k = R(4) ? 0 : 1 + R(2); k && len > 1; k--) {
        static const char some[] = "0x,;/@%:=aFg 9_.\x80";
        size_t i = R((unsigned)len);
        switch (R(3)) {
            case 0: spec[i] = some[R(sizeof some - 1)]; break;
            case 1: memmove(spec + i, spec + i + 1, len - i); len--; break;
            default: if (len + 2 < sizeof spec) { memmove(spec + i + 1, spec + i, len - i + 1); spec[i] = some[R(sizeof some - 1)]; len++; }
        }
    }
}
// strtof reads what no profile holds: a blank or `0x` before a number, and nothing at all as 0. Rust's side takes plain decimals only
static int decimal(void) {
    for (const char *c = strchr(spec, ':'); c; c = strchr(c + 1, ':')) {
        const char *a = c;
        while (a > spec && a[-1] != ',') a--;
        if (*a == ':' || *a == ' ' || c[1] == ' ' || strcspn(a, "x") < strcspn(a, ",;")) return 0;
    }
    return 1;
}
enum { MANY = 200000 };

int main(void) {
    static long got[3][3], skipped; const char *build;
    for (int i = 0; i < MANY; i++) {
        make(memory_row); build = PICK(builds);
        if (!decimal()) { skipped++; continue; }
        struct fpw_rows a; PnFpwRows b;
        memset(&a, 0x5a, sizeof a); memset(&b, 0x5a, sizeof b);
        int n = fpw_parse(spec, build, &a), m = pn_hz_fpw_rows(spec, build, &b);
        SAME(n == m && a.n == b.n, "%d %d: %s", n, m, spec);
        got[0][n < 0 ? 0 : n ? 2 : 1]++;
        for (int k = 0; k < n && n == m; k++) {
            struct fpw_row *x = &a.row[k]; PnFpwRow *y = &b.row[k];
            SAME(x->offset == y->offset && !memcmp(x->chain, y->chain, sizeof x->chain) && x->nchain == y->nchain && x->kind == y->kind && x->copies == y->copies && x->direct == y->direct &&
                 x->aux == y->aux, "row %d: %s", k, spec);
            SAME(x->kind == 17 ? x->ticks == y->ticks && x->ticks_max == y->ticks_max : !memcmp(&x->a, &y->a, 4) && !memcmp(&x->b, &y->b, 4), "the value of row %d: %s", k, spec);
        }
    }
    for (int i = 0; i < MANY; i++) {
        make(lock_row); build = PICK(builds);
        struct fpl_rows a; PnFpsLockRows b;
        memset(&a, 0x5a, sizeof a); memset(&b, 0x5a, sizeof b);
        int n = fpl_parse(spec, build, &a), m = pn_hz_fps_lock_rows(spec, build, &b);
        SAME(n == m && a.n == b.n, "%d %d: %s", n, m, spec);
        got[1][n < 0 ? 0 : n ? 2 : 1]++;
        for (int k = 0; k < n && n == m; k++) {
            struct fpl_row *x = &a.row[k]; PnFpsLockRow *y = &b.row[k];
            SAME(!strcmp(x->what, y->what) && x->ptr_off == y->ptr_off && x->field == y->field && x->scale == y->scale && x->kind == y->kind && x->copies == y->copies && x->nderef == y->nderef &&
                 !memcmp(x->deref, y->deref, sizeof x->deref), "row %d: %s", k, spec);
        }
    }
    for (int i = 0; i < MANY; i++) {
        make(floor_row); build = PICK(builds);
        struct dfl_row a; PnDrsFloor b;
        memset(&a, 0x5a, sizeof a); memset(&b, 0x5a, sizeof b);
        int n = dfl_parse(spec, build, &a), m = pn_hz_drs_floor(spec, build, &b);
        SAME(n == m, "%d %d: %s", n, m, spec);
        got[2][n + 1]++;
        SAME(!memcmp(a.what, b.what, sizeof a.what) && a.place == b.place && a.floor_bits == b.floor_bits && a.nchecks == b.nchecks, "the floor: %s", spec);
        for (unsigned k = 0; n > 0 && k < a.nchecks; k++)
            SAME(a.check[k].off == b.check[k].off && a.check[k].width == b.check[k].width && a.check[k].want == b.check[k].want, "check %u: %s", k, spec);
    }
    struct fpw_rows a; PnFpwRows b; struct fpl_rows c; PnFpsLockRows d; struct dfl_row e; PnDrsFloor f;
    SAME(fpw_parse(NULL, builds[0], &a) == 0 && pn_hz_fpw_rows(NULL, builds[0], &b) == 0 && fpl_parse(NULL, builds[0], &c) == 0 && pn_hz_fps_lock_rows(NULL, builds[0], &d) == 0 &&
         dfl_parse(NULL, builds[0], &e) == 0 && pn_hz_drs_floor(NULL, builds[0], &f) == 0 && !b.n && !d.n && !f.place, "no spec");
    for (int k = 0; k < 9; k++) SAME(got[k / 3][k % 3] > MANY / 50, "too few of kind %d: %ld", k, got[k / 3][k % 3]);
    SAME(skipped < MANY / 20, "%ld skipped", skipped);
    if (failed) { printf("%d differences\n", failed); return 1; }
    puts("fps_rows: as the old C");
    return 0;
}
