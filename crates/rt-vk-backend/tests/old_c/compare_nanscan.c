// SPDX-License-Identifier: GPL-3.0-only
// The NaN scan and the texture statistics in Rust (src/diag/nanscan.rs) against the C they were (old_nanscan.h): the same random passes, draws, dispatches and submissions on both,
// and the same answers, dispatches, log lines and results. Each configuration has a process of its own, as the switches are read once.
// It also fails when a kind of line did not come. Built and run by tests/test_nanscan_old_c.py.
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>
#include "pn_engine_config.h"
#include "pn_vk_backend.h"
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) (rnd() % (n))
enum { NTEXT = 1 << 19, NIMG = 24, NKIND = 9 };
typedef struct { char text[NTEXT]; size_t n; int barriers; uint64_t scans; } side;   // what one of the two said and recorded since the last comparison
static side g_old, g_new;
static struct PnEngineConfig g_cfg; static struct PnLiveControls g_live; static uint64_t g_frame, g_view_seed; static int push_desc = 1;
static const struct PnEngineConfig *vka_rt_cfg(void) { return &g_cfg; }
static struct PnLiveControls *vka_rt_live(void) { return &g_live; }
static uint64_t vka_frame(void) { return g_frame; }
static uint64_t g_kinds[NKIND];
static const char *const kinds[NKIND] = {"splits in one", "inputs of fragment", "): input binding", " infinite texels in serial", " …", "tex stats: from", "tex stats: frame", "split every", "big="};
static void say(side *s, const char *line) {
    size_t l = strlen(line);
    if (s->n + l + 2 > NTEXT) { printf("too much text\n"); exit(1); }
    memcpy(s->text + s->n, line, l);
    s->n += l;
    s->text[s->n++] = '\n';
    s->text[s->n] = 0;
    if (s == &g_old) for (int i = 0; i < NKIND; i++) g_kinds[i] += strstr(line, kinds[i]) != NULL;
}
static void new_log(const char *line) { say(&g_new, line); }
#define VLOG(...) do { char l_[1200]; snprintf(l_, sizeof l_, __VA_ARGS__); say(&g_old, l_); } while (0)
static int view_fails(const vka_img *im, uint32_t lv, uint32_t l0) { return (im->serial * 31 + lv * 7 + l0 * 3 + g_view_seed) % 23 == 0; }
static void note(side *s, void *cb, const vka_img *im, const uint32_t v[8]) {
    char l[200];
    snprintf(l, sizeof l, "scan %p %p %u %u %ux%ux%u %x slot %u", cb, (const void *)im, v[0], v[1], v[2], v[3], v[4], v[5], v[6]);
    say(s, l);
    s->scans++;
}
static void saw(void *cb, const vka_img *im, uint32_t lv, uint32_t l0, uint32_t w, uint32_t h, uint32_t d, uint32_t big, uint32_t slot) { note(&g_old, cb, im, (uint32_t[8]){lv, l0, w, h, d, big, slot}); }
static int new_scan(void *cb, const PnVkbNanScan *s) {
    if (view_fails(s->image, s->level, s->layer)) return 0;
    note(&g_new, cb, s->image, (uint32_t[8]){s->level, s->layer, s->width, s->height, s->depth, s->big, s->slot});
    return 1;
}
static void barrier(int any) { g_old.barriers += any; }
static PnVkbNanResult g_results[PN_VKB_NAN_BATCHES * PN_VKB_NAN_SCANS];
static int g_after = -1;   // the batch the old commit waits for
static void old_after(int batch, uint64_t fence) { (void)fence; g_after = batch; }
static void done_results(void *res, int batch, int n) { memcpy(res, g_results + (size_t)batch * PN_VKB_NAN_SCANS, (size_t)n * sizeof *g_results); }
#include "old_nanscan.h"
_Static_assert((int)PN_VKB_NAN_BATCHES == NBATCH && (int)PN_VKB_NAN_SCANS == MAXR && sizeof(PnVkbNanResult) == sizeof(res_t), "the same result memory");
static const PnVkbDiagHost host = {.cfg = vka_rt_cfg, .live = vka_rt_live, .frame = vka_frame, .log = new_log};

static void same(const char *what, int a, int b) {
    if (a == b && g_old.n == g_new.n && !memcmp(g_old.text, g_new.text, g_old.n) && g_old.barriers == g_new.barriers) { g_old.n = g_new.n = 0; return; }
    size_t i = 0;   // from the first line that differs
    while (i < g_old.n && i < g_new.n && g_old.text[i] == g_new.text[i]) i++;
    while (i && g_old.text[i - 1] != '\n') i--;
    printf("DIFF: %s: %d %d, barriers %d %d\n--- C\n%.900s\n--- Rust\n%.900s\n", what, a, b, g_old.barriers, g_new.barriers, g_old.n > i ? g_old.text + i : "", g_new.n > i ? g_new.text + i : "");
    exit(1);
}
static float any_float(void) {
    for (;;) {
        uint32_t bits = (uint32_t)rnd() & 0x7fffffff;
        float f;
        char t[32];
        if (bits > 0x7f800000) bits = 0x7f800000;
        memcpy(&f, &bits, 4);
        snprintf(t, sizeof t, "%g", f);
        if (!strstr(t, "0e")) return f;   // macOS prints a few floats with a zero too many (7.71130e+06), glibc and bionic none
    }
}
static void fill_results(int batch) {   // few NaN, and counts that repeat, so that an attachment's count stays, grows and falls
    PnVkbNanResult *r = g_results + (size_t)batch * PN_VKB_NAN_SCANS;
    int clean = 1 + (int)R(12);
    for (int i = 0; i < MAXR; i++) {
        memset(&r[i], 0, sizeof r[i]);
        if (!R(clean)) { r[i].nan = R(2) ? (uint32_t)R(4) : (uint32_t)rnd(); r[i].inf = (uint32_t)R(3); r[i].first = (uint32_t)rnd(); }
        for (int c = 0; c < 4; c++) {
            r[i].above[c] = R(3) ? (uint32_t)R(5000) : 0;
            r[i].largest[c] = R(3) ? (float)R(1000) / 64 : any_float();
        }
    }
}
static void live_change(void) {
    static const uint32_t draws[4] = {1, 1, 3, 0};
    uint32_t n = R(4) ? (uint32_t)R(4) : (uint32_t)R(12);
    if (R(3)) { for (int i = 0; i < 8; i++) atomic_store(&g_live.tex_stats_keys[i], 100 + R(6)); atomic_store(&g_live.tex_stats_count, n); }
    atomic_store(&g_live.tex_stats_lines, R(4) ? (int)R(400) : (int)R(6) - 1);
    atomic_store(&g_live.tex_stats_draws, draws[R(4)]);
    if (R(8)) atomic_fetch_add(&g_live.generation, 1);   // (without it, the old list stays)
}
static vka_img g_img[NIMG];
static void images(void) {
    static const int targets[4] = {1, 1, 2, 5};
    for (int i = 0; i < NIMG; i++) {
        vka_img *im = &g_img[i];
        im->serial = 1 + R(NIMG);
        im->d.target = targets[R(4)];
        im->d.format = R(9) ? (int)R(200) : 0;
        im->f.kind = !R(6);
        im->samples = R(8) ? 1 : 4;
        im->usage = R(8) ? 4 | (uint32_t)R(32) : 3;
        im->w = 1 + (uint32_t)R(R(2) ? 64 : 4096);
        im->h = 1 + (uint32_t)R(R(2) ? 64 : 4096);
        im->depth = 1 + (uint32_t)R(40);
        im->layers = 1 + (uint32_t)R(9);
        im->levels = 1 + (uint32_t)R(16);
    }
}
static int pick(vka_img **ims, int most) {
    int n = (int)R(most + 1);
    for (int i = 0; i < n; i++) ims[i] = R(10) ? &g_img[R(NIMG)] : NULL;
    return n;
}
static void end_pass(vka_img **ims, const uint32_t *lv, const uint32_t *l0, int n) {
    old_nan_pass(&g_cfg, ims, lv, l0, n);
    g_new.barriers += pn_vkb_nan_pass(&host, ims, lv, l0, n, new_scan, &g_cfg);
    same("pass", 0, 0);
}
static void inputs(uint64_t stats) {
    vka_img *ims[64];
    int bs[64], ts[64], n = pick(ims, 20);
    for (int i = 0; i < n; i++) {
        bs[i] = (int)R(40);
        ts[i] = (int)R(500);
        same("described", stats && old_texstats_desc_new(stats, bs[i], ts[i]), stats && pn_vkb_texstats_desc_new(stats, bs[i], ts[i]));
        if (stats) same("new texture", old_texstats_table_new(ts[i]), pn_vkb_texstats_new(&host, ts[i]));
    }
    old_nan_inputs(&g_live, ims, bs, ts, n, stats);
    g_new.barriers += pn_vkb_nan_inputs(&host, ims, bs, ts, n, stats, new_scan, &g_live);
    same("inputs", 0, 0);
}
static void game_pass(int level, int long_pass) {
    vka_img *ims[8];
    uint32_t lv[8], l0[8];
    int n = pick(ims, 8), draws = (int)R(long_pass ? 700 : 40);
    uint64_t shaders = 1 + R(12);
    for (int i = 0; i < 8; i++) { lv[i] = (uint32_t)R(5); l0[i] = (uint32_t)R(3); }
    for (int d = 0; d < draws; d++) {
        uint64_t vs = R(shaders), fs = 100 + R(shaders);
        int a = level >= 2 && old_nan_probe(fs), b = level >= 2 && pn_vkb_nan_probe(&host, fs);
        same("probe", a, b);
        int c = !a && old_texstats_probe(fs), e = !a && pn_vkb_texstats_on(&host) && push_desc && pn_vkb_texstats_probe(&host, fs);
        same("stats probe", c, e);
        if (a || c) { if (level) end_pass(ims, lv, l0, n); inputs(c ? fs : 0); }
        if (!level) continue;
        old_nan_draw(vs, fs);
        pn_vkb_nan_draw(vs, fs);
        if (level < 2) continue;
        int s = old_nan_split(ims, n);
        same("split", s, pn_vkb_nan_split(&host, ims, n));
        if (s) end_pass(ims, lv, l0, n);
    }
    if (level) end_pass(ims, lv, l0, n);
}
static void submission(int level) {
    int parts = (int)R(8), long_pass = !R(12);
    g_view_seed = rnd();
    for (int p = 0; p < parts; p++) {
        if (R(3)) { game_pass(level, long_pass); continue; }
        if (!level) continue;
        vka_img *ims[32];
        int n = pick(ims, 6);
        uint64_t key = rnd();
        same("started", g_frame >= g_from_frame, pn_vkb_nan_started(&host));
        if (g_frame >= g_from_frame) g_new.barriers += pn_vkb_nan_dispatch(&host, key, ims, n, new_scan, &g_img);   // (vka_nan_dispatch asks first)
        old_nan_dispatch(&g_img, key, ims, n);
        same("dispatch", 0, 0);
    }
}
static int run(int k) {
    static const int levels[8] = {0, 1, 2, 2, 2, 2, 1, 2};
    int waiting[4], nw = 0;
    rs += (uint64_t)k * 0x9E3779B97F4A7C15ull;
    g_cfg = pn_engine_config_default();
    pn_live_controls_init(&g_live);
    struct PnExecConfig *x = &g_cfg.exec;
    x->nanscan_level = levels[k % 8];
    x->nanscan_step = (uint32_t)R(k % 2 ? 3 : 70);
    x->nanscan_draws_from = R(2) ? 0 : (uint32_t)R(30);
    x->nanscan_draws_to = R(3) ? UINT32_MAX : 30 + (uint32_t)R(200);
    x->nanscan_serial = R(4) ? 0 : 1 + R(NIMG);
    x->nanscan_fs = R(4) ? 100 + R(4) : 0;
    x->nanscan_lines = R(2) ? 1000000 : (int)R(900);
    x->nanscan_from_frame = R(3) ? -1 : (int64_t)R(40);
    float big = R(2) ? 0 : (float)R(100000) / 8 - 100;
    memcpy(&x->nanscan_big_bits, &big, 4);
    push_desc = k % 16 != 15;
    int level = old_nan_on();
    same("on", level, pn_vkb_nan_read(&host, push_desc));
    for (int s = 0; s < 400; s++) {
        if (!R(4)) g_frame++;
        if (!R(5)) images();
        if (!R(6)) live_change();
        same("stats on", old_texstats_on(), pn_vkb_texstats_on(&host) && push_desc);
        submission(level);
        g_after = -1;
        old_nan_commit((uint64_t)s);
        same("commit", g_after, pn_vkb_nan_commit());
        if (!R(20)) same("room", old_texstats_room(), pn_vkb_texstats_room(&host));
        if (g_after >= 0) { fill_results(g_after); waiting[nw++] = g_after; }
        while (nw && (nw == 4 || R(2))) {   // done later, in order
            report(&g_b[waiting[0]]);
            pn_vkb_nan_report(&host, waiting[0], g_results);
            same("report", 0, 0);
            memmove(waiting, waiting + 1, (size_t)--nw * sizeof *waiting);
        }
    }
    return 0;
}
int main(void) {
    uint64_t kinds_all[NKIND] = {0}, scans = 0;
    enum { RUNS = 64 };
    for (int k = 0; k < RUNS; k++) {
        int fd[2], st;
        if (pipe(fd)) return 1;
        fflush(stdout);
        pid_t p = fork();
        if (p < 0) return 1;
        if (!p) {
            for (int i = 0; i < NIMG; i++) memset(&g_img[i], 0, sizeof g_img[i]);
            images();
            for (int i = 0; i < NBATCH; i++) g_b[i].res = calloc(MAXR, sizeof(res_t));
            run(k);
            if (write(fd[1], g_kinds, sizeof g_kinds) != sizeof g_kinds || write(fd[1], &g_old.scans, 8) != 8) exit(1);
            exit(0);
        }
        uint64_t got[NKIND + 1] = {0};
        close(fd[1]);
        for (size_t at = 0; at < sizeof got;) { ssize_t n = read(fd[0], (char *)got + at, sizeof got - at); if (n <= 0) break; at += (size_t)n; }
        close(fd[0]);
        if (waitpid(p, &st, 0) != p || st) { printf("configuration %d failed\n", k); return 1; }
        for (int i = 0; i < NKIND; i++) kinds_all[i] += got[i];
        scans += got[NKIND];
    }
    for (int i = 0; i < NKIND; i++) if (!kinds_all[i]) { printf("a kind of line never came: %s\n", kinds[i]); return 1; }
    printf("PASS: old C and Rust agree on %d configurations, %llu scans; %llu attachment, %llu input and %llu statistics lines\n", RUNS, (unsigned long long)scans, (unsigned long long)kinds_all[3],
           (unsigned long long)kinds_all[2], (unsigned long long)kinds_all[6]);
    return 0;
}
