// SPDX-License-Identifier: GPL-3.0-only
// The report of DM_VK_GPUPROF in Rust (src/diag/gpu_profile.rs) against the C it was (old_gpu_profile.h): random frames, from none to more steps, shaders, sites, pass shapes and shader pairs
// than a report has room for, and every line the same. Built and run by tests/test_gpu_profile_old_c.py.
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "pn_engine_config.h"
#include "pn_vk_backend.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
enum { NTEXT = 1 << 22, NKIND = 10 };
typedef struct { char text[NTEXT]; size_t n; } side;
static side g_old, g_new;
static const char *const kinds[NKIND] = {"dispatches", "gpu prof: step #", "; pass ", " +more", "wg);", "by site:", "split:  shape", "vertices", "workgroups): ", "by pixel shader"};
static uint64_t g_kinds[NKIND];
static void say(side *s, const char *line) {
    size_t l = strlen(line);
    if (s->n + l + 2 > NTEXT) { printf("too much text\n"); exit(1); }
    memcpy(s->text + s->n, line, l);
    s->n += l;
    s->text[s->n++] = '\n';
    s->text[s->n] = 0;
}
static void new_log(const char *line) { say(&g_new, line); }
static void VLOG(const char *f, ...) {
    static char l[4096]; va_list a;
    va_start(a, f); vsnprintf(l, sizeof l, f, a); va_end(a);
    say(&g_old, l);
    for (int i = 0; i < NKIND; i++) g_kinds[i] += strstr(l, kinds[i]) != NULL;
}
static char *g_tmp;
static void stable_sort(void *base, size_t n, size_t size, int (*cmp)(const void *, const void *)) {
    if (n < 2) return;
    char *b = base; size_t h = n / 2, i = 0, j = h, k = 0;
    stable_sort(b, h, size, cmp); stable_sort(b + h * size, n - h, size, cmp);
    while (i < h || j < n) { size_t from = j == n || (i < h && cmp(b + i * size, b + j * size) <= 0) ? i++ : j++; memcpy(g_tmp + k++ * size, b + from * size, size); }
    memcpy(b, g_tmp, n * size);
}
#include "old_gpu_profile.h"
static PnVkbGpMark marks[NQ]; static uint64_t times[NQ];
// Field by field: a key has padding after its letter, which neither side sets
static int same_step(const PnVkbGpStep *a, const PnVkbGpStep *b) {
    if (a->nv != b->nv || a->nm != b->nm || a->nc != b->nc || a->nk != b->nk) return 0;
    for (uint32_t i = 0; i < a->nk; i++) {
        const PnVkbGpKey *x = &a->key[i], *y = &b->key[i];
        if (x->k != y->k || x->key != y->key || x->pkey != y->pkey || x->n != y->n || x->work != y->work) return 0;
    }
    return 1;
}

int main(void) {
    static const char *const files[] = {"vka_draw.c", "vka_exec.c", "part end", "fsr3-pass", "vka_tex.c"};
    static const double ticks[] = {1, 52.083333333333336, 38.4, 19.2, 1e6 / 19200};
    g_tmp = malloc(1 << 20);
    long steps = 0; int most_lines = 0;
    for (int frame = 0; frame < 3000; frame++) {
        g_old.n = g_new.n = 0;
        g_n = frame < 4 ? frame : frame % 500 == 0 ? NQ : 1 + (int)R(R(4) ? 60 : 1500);
        g_frame = rnd(); g_tick_ns = ticks[R(5)]; g_split = R(2) ? 0 : 1 + (int)R(8); g_list = !R(3);
        unsigned lines = R(3) ? 20 : 200, keys = R(3) ? 12 : 3000, shapes = R(3) ? 6 : 300, longest = R(3) ? 100000 : 40; uint64_t t = rnd() >> 20, draws = 0, passes = 0, ops = 0;
        for (int i = 0; i < g_n; i++) {
            PnVkbGpStep w = {0}; memset(&g_w, 0, sizeof g_w);
            gp_mark *o = &g_m[i]; PnVkbGpMark *n = &marks[i];
            memset(o, 0, sizeof *o); memset(n, 0, sizeof *n);
            int kind = i == 0 ? 1 : R(12) ? 0 : 1 + (int)R(3), what = (int)R(6), count = what < 4 ? 1 + (int)R(R(3) ? 2 : 9) : 0;
            for (int k = 0; k < count; k++) {
                char c = what < 2 ? 'v' : what == 2 ? 'c' : "vmc"[R(3)]; uint64_t key = R(keys), pkey = R(keys) / 3, work = R(100000);
                old_note(c, key, pkey, work); pn_vkb_gp_note(&w, c, key, pkey, work); if (c != 'c') draws++;
            }
            if (!same_step(&w, &g_w)) { printf("a step differs\n"); return 1; }
            if (!R(3)) { passes++; if (R(8)) snprintf(o->desc, DESC, "%ux%u c%u %s", 64 + R(shapes), 360u, R(2), R(20) ? "" : "a description that is longer than the room a mark has for it, so that it ends early in the log"); }
            ops += !R(4);
            const char *file = files[R(5)]; int line = (int)R(lines);
            memcpy(n->desc, o->desc, DESC);
            *o = (gp_mark){file, line, kind, draws, passes, ops, {0}, g_w}; memcpy(o->desc, n->desc, DESC);
            n->file = file; n->line = line; n->kind = kind; n->draws = draws; n->passes = passes; n->ops = ops; n->w = w;
            t = R(50) ? t + R(longest) : t - R(50);   // some timestamps out of order, many times the same
            times[i] = t;
        }
        old_report(times);
        PnVkbGpFrame f = {.frame = g_frame, .tick_ns = g_tick_ns, .split = g_split, .list = g_list};
        pn_vkb_gp_report(&f, marks, times, (size_t)g_n, new_log);
        if (g_old.n != g_new.n || memcmp(g_old.text, g_new.text, g_old.n)) {
            size_t i = 0, from; while (i < g_old.n && g_old.text[i] == g_new.text[i]) i++;
            for (from = i; from && g_old.text[from - 1] != '\n'; from--) {}
            printf("frame %d (%d marks) differs:\nC:    %.300s\nRust: %.300s\n", frame, g_n, g_old.text + from, g_new.text + from);
            return 1;
        }
        steps += g_n; int l = 0; for (size_t i = 0; i < g_old.n; i++) l += g_old.text[i] == '\n';
        if (l > most_lines) most_lines = l;
    }
    for (int i = 0; i < NKIND; i++) if (!g_kinds[i]) { printf("no line with \"%s\"\n", kinds[i]); return 1; }
    printf("GPU profile: 3000 frames with %ld timestamps, up to %d lines each: as the old C\n", steps, most_lines);
    return 0;
}
