// SPDX-License-Identifier: GPL-3.0-only
// engine/host/hle_hooks.c, the hook guard, as it was in C (its long comment is now at the top of crates/rt-horizon/src/hook_guard.rs), with stand-ins for what it used of the
// host: main's folder, its build ID, module_t's text_end, and a log kept in a buffer. compare_hook_guard.c holds rt-horizon's to it.
//
// One more stand-in: where a run ends inside its last word, the C could read up to 3 bytes past the file bytes it kept. Here they are there and hold OLD_PAST.
#ifndef OLD_HOOK_GUARD_H
#define OLD_HOOK_GUARD_H
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <unistd.h>

typedef struct { uint64_t text_end; } module_t;
static char g_dir[256], g_build[40];
static const char *dm_main_dir(void) { return g_dir; }
static const char *dm_main_build(void) { return g_build; }
static char old_log[1 << 18]; static size_t old_logn;
#define LOG(fmt, ...) do { if (old_logn < sizeof old_log) old_logn += (size_t)snprintf(old_log + old_logn, sizeof old_log - old_logn, "[dm] " fmt "\n", ##__VA_ARGS__); } while (0)
enum { OLD_PAST = 0xA5 };
static void *old_malloc(size_t n) { uint8_t *p = malloc(n + 3); if (p) memset(p + n, OLD_PAST, 3); return p; }
#define malloc old_malloc

typedef struct { uint32_t off, len, pos; } run_t;   // a changed run of main's text, and where its file bytes start in main.orig.bin
static run_t *g_run; static int g_nrun; static uint8_t *g_orig; static int g_state;   // 0 not read, 1 read, -1 not there

static void tables_load(void) {
    g_state = -1;
    char p[1100], line[128], bid[40] = ""; snprintf(p, sizeof p, "%s/main.changed.tsv", dm_main_dir());
    FILE *f = fopen(p, "r");
    if (!f) { LOG("[RED] hooks: no %s: what a hook module writes into main is not checked", p); return; }
    int cap = 0; uint32_t pos = 0; unsigned long off, len;
    while (fgets(line, sizeof line, f)) {
        if (sscanf(line, "# BUILD_ID %39s", bid) == 1 || sscanf(line, "%lx %lx", &off, &len) != 2 || !len || len > (1u << 24)) continue;
        if (g_nrun == cap) { cap = cap ? 2 * cap : 1024; run_t *r = realloc(g_run, (size_t)cap * sizeof *r); if (!r) { fclose(f); g_nrun = 0; return; } g_run = r; }
        g_run[g_nrun++] = (run_t){(uint32_t)off, (uint32_t)len, pos}; pos += (uint32_t)len;
    }
    fclose(f);
    if (strcasecmp(bid, dm_main_build())) { LOG("[RED] hooks: %s is for build %s, not main's %s: hooks into main are not checked", p, bid, dm_main_build()); g_nrun = 0; return; }
    snprintf(p, sizeof p, "%s/main.orig.bin", dm_main_dir());
    int fd = open(p, O_RDONLY); char more;
    if (fd < 0 || !(g_orig = malloc(pos ? pos : 1)) || read(fd, g_orig, pos) != (ssize_t)pos || read(fd, &more, 1) != 0) {
        LOG("[RED] hooks: %s is missing or not the size main.changed.tsv says: hooks into main are not checked (build the game again)", p);
        if (fd >= 0) close(fd);
        g_nrun = 0; return;
    }
    close(fd);
    g_state = 1;
}
static int run_at(uint64_t off) {   // the changed run holding the word at off, or -1
    int lo = 0, hi = g_nrun;
    while (lo < hi) { int mid = (lo + hi) / 2; if ((uint64_t)g_run[mid].off + g_run[mid].len <= off) lo = mid + 1; else hi = mid; }
    return lo < g_nrun && g_run[lo].off <= off ? lo : -1;
}

int dm_hook_guard(const module_t *m, uint64_t off, uint8_t *view, const uint8_t *before, size_t n) {
    if (!g_state) tables_load();
    int refused = 0;
    for (size_t i = 0, j; i + 4 <= n; i = j) {
        if (!memcmp(view + i, before + i, 4)) { j = i + 4; continue; }
        for (j = i; j + 4 <= n && memcmp(view + j, before + j, 4); j += 4) {}   // [i, j): words written in one piece
        unsigned long long at = off + i; unsigned words = (unsigned)((j - i) / 4);
        if (at >= m->text_end) { LOG("hooks: main+%#llx: %u word%s of data written", at, words, words == 1 ? "" : "s"); continue; }
        if (g_state < 0) { LOG("[RED] hooks: main+%#llx: %u word%s written, not checked", at, words, words == 1 ? "" : "s"); continue; }
        unsigned changed = 0, copied = 0;
        for (uint64_t w = at; w < off + j; w += 4) {
            int k = run_at(w); if (k < 0) continue;
            changed++;
            if (!memcmp(before + (w - off), g_orig + g_run[k].pos + (w - g_run[k].off), 4)) copied++;   // the file's own word, run from a copy
        }
        uint32_t w[3] = {0}; memcpy(w, view + i, j - i < sizeof w ? j - i : sizeof w);
        int far = (w[0] == 0x58000051u && w[1] == 0xd61f0220u) || (w[0] == 0xd503201fu && w[1] == 0x58000051u && w[2] == 0xd61f0220u);   // ldr x17, #8; br x17 (after a nop)
        if (changed && far) {
            memcpy(view + i, before + i, j - i); refused += (int)words;
            LOG("[RED] hooks: main+%#llx refused: a %u-word hook over %u word(s) the rewriter changed, whose stub or copy would return into it (main+%#llx stays as rewritten)", at, words, changed, at);
        } else if (copied) LOG("[RED] hooks: main+%#llx (%u word%s): %u run from a copy the rewriter made (a moved sequence or a spin wait), so what was written there does not run", at, words, words == 1 ? "" : "s", copied);
        else if (changed) LOG("hooks: main+%#llx (%u word%s): on %u word(s) the rewriter changed in place, which keep working through the rewritten word", at, words, words == 1 ? "" : "s", changed);
        else LOG("hooks: main+%#llx (%u word%s) written", at, words, words == 1 ? "" : "s");
    }
    return refused;
}
#undef malloc
#endif
