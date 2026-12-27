// SPDX-License-Identifier: GPL-3.0-only
// engine/host/hle_count.c as it was in C: compare_hle_count.c holds rt-horizon's hle_count to it. The host's own functions it called are the ones below.
#ifndef OLD_HLE_COUNT_H
#define OLD_HLE_COUNT_H
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#define LOG(fmt, ...) ((void)fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__))
#define die(...) do { LOG("FATAL " __VA_ARGS__); abort(); } while (0)
static const char *pn_env_get(const char *key);
static uint64_t now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000u + (uint64_t)t.tv_nsec; }
static void plat_icache_invalidate(void *p, size_t len) { __builtin___clear_cache((char *)p, (char *)p + len); }
#define HC_MAX 8192
static struct { const char *kind, *name; void *fn; _Atomic uint64_t n; } g_hc[HC_MAX];
static unsigned g_nhc; static uint32_t *g_hcode; static int g_hon = -1, g_hsealed; static const char *g_hpath;
static _Atomic uint64_t g_hsvc[256];
static int hc_on(void) { if (g_hon < 0) { g_hpath = pn_env_get("DM_HLECOUNT"); g_hon = g_hpath != NULL; } return g_hon; }
static void hc_write_to(const char *suffix) {
    char pth[1024]; int n = snprintf(pth, sizeof pth, g_hpath, (int)getpid());   // %d in the path is replaced with the process id (parallel runs each write their own copy)
    if (suffix && n > 0 && n < (int)sizeof pth) snprintf(pth + n, sizeof pth - (size_t)n, "%s", suffix);
    FILE *f = fopen(pth, "w"); if (!f) { LOG("[RED] DM_HLECOUNT cannot write %s", pth); return; }
    fprintf(f, "kind\tname\tcount\n");
    for (unsigned i = 0; i < g_nhc; i++) fprintf(f, "%s\t%s\t%llu\n", g_hc[i].kind, g_hc[i].name, (unsigned long long)atomic_load(&g_hc[i].n));
    for (int k = 0; k < 256; k++) if (atomic_load(&g_hsvc[k])) fprintf(f, "SVC\t%#x\t%llu\n", k, (unsigned long long)atomic_load(&g_hsvc[k]));
    fclose(f); LOG("DM_HLECOUNT: %u entries → %s", g_nhc, pth);
}
static void hc_write(void) { hc_write_to(NULL); }
// DM_HLECOUNT_AT=<s>[,<s>…]: also a snapshot at those seconds from process start, as <file>.<s>: the difference of two shows what the guest calls in between (where the exit
// never comes, as on Android, where the launcher kills the game process; or to see what a game polls while it waits, Donkey Kong Bananza's boot screen)
static uint64_t g_t0_ns;
static void *hc_at_main(void *arg) {
    char *list = arg, *save = NULL;
    for (char *t = strtok_r(list, ",", &save); t; t = strtok_r(NULL, ",", &save)) {
        double at = atof(t); while ((now_ns() - g_t0_ns) / 1e9 < at) usleep(20000);
        char suf[32]; snprintf(suf, sizeof suf, ".%s", t); hc_write_to(suf);
    }
    free(list); return NULL;
}
static void *hlecount_wrap(const char *kind, const char *name, void *fn) {
    if (!hc_on() || !fn) return fn;
    if (g_hsealed) { static int once; if (!once++) LOG("[RED] DM_HLECOUNT: resolution after the pages were sealed (%s), later entries are not counted", name); return fn; }
    for (unsigned i = 0; i < g_nhc; i++) if (g_hc[i].fn == fn && !strcmp(g_hc[i].name, name)) return g_hcode + 12 * i;   // Same name and same implementation reuse one stub
    if (g_nhc == HC_MAX) die("DM_HLECOUNT more than %d entries", HC_MAX);
    if (!g_hcode) { g_hcode = mmap(NULL, HC_MAX * 48, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0); if (g_hcode == MAP_FAILED) die("DM_HLECOUNT mmap"); atexit(hc_write); }
    unsigned i = g_nhc++; g_hc[i].kind = kind; g_hc[i].name = name; g_hc[i].fn = fn;
    uint32_t *w = g_hcode + 12 * i;                                  // 48 bytes: 5 instructions + 1 empty + two 8-byte literals (offsets 0x18 / 0x20)
    w[0] = 0x58000000 | ((0x18 / 4) << 5) | 16;                      // ldr x16, [pc+0x18]   → &count
    w[1] = 0xD2800031;                                                // movz x17, #1
    w[2] = 0xF8200000 | (17u << 16) | (16u << 5) | 31;               // stadd x17, [x16] (ldadd with destination xzr)
    w[3] = 0x58000000 | (((0x20 - 0xc) / 4) << 5) | 16;              // ldr x16, [pc+0x14]   → implementation
    w[4] = 0xD61F0200;                                                // br x16
    w[5] = 0xD503201F;                                                // nop
    uint64_t a = (uint64_t)&g_hc[i].n, b = (uint64_t)fn; memcpy(w + 6, &a, 8); memcpy(w + 8, &b, 8);
    return w;
}
static void hlecount_seal(void) {
    if (!hc_on() || !g_hcode) return;
    if (mprotect(g_hcode, HC_MAX * 48, PROT_READ | PROT_EXEC)) die("DM_HLECOUNT mprotect");
    g_hsealed = 1;
    plat_icache_invalidate(g_hcode, HC_MAX * 48);
    LOG("DM_HLECOUNT: %u counting stubs sealed", g_nhc);
    const char *at = pn_env_get("DM_HLECOUNT_AT"); pthread_t th;
    if (at && *at && !pthread_create(&th, NULL, hc_at_main, strdup(at))) pthread_detach(th);
}
static void hlecount_svc(int num) { if (g_hon > 0 && num >= 0 && num < 256) atomic_fetch_add(&g_hsvc[num], 1); }
static void hlecount_flush(void) { if (hc_on() && g_hcode) hc_write(); }   // Also write a copy on the graceful exit path (SIGTERM / scene disconnect)
#endif
