// SPDX-License-Identifier: GPL-3.0-only
// The host's own guest threads over a made-up SDK that prints each call: built once with the C they were (-DOLD_C) and once with librt_host.a, the program prints
// the same and ends the same way for each argument (tests/test_guest_thread_old_c.py, which lists them).
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define LOG(fmt, ...) ((void)fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__))
#define die(...) do { LOG("FATAL " __VA_ARGS__); abort(); } while (0)
#define SAY(...) ((void)fprintf(stderr, __VA_ARGS__))   // the log's stream, so that the order of both is compared

void *guest_sym(const char *name);
void dm_thread_mark_host(void);
uint32_t thr_cur_handle(void);
#ifdef OLD_C
static const char *pn_env_get(const char *key) { return getenv(key); }
#include "old_guest_thread.h"
#else
void *dm_guest_thread_spawn(void (*fn)(void *), void *arg, int prio, size_t stack_size);
void dm_guest_thread_join(void *tt);
void dm_guest_spawn_selftest(void);
#endif

enum { VAM_AT = 0x40000000 };
static const char *g_case, *g_part;   // "<what goes wrong>:<of which function>"
static int is(const char *what) { return !strcmp(g_case, what); }
static __thread uint32_t g_handle = 0x1001;
static __thread int g_marked;
static _Alignas(4096) uint8_t g_heap[0x40000];
static void *g_owner;

static _Atomic int g_ran;   // the started thread is as far as it gets: one line after the other, in both programs
static size_t g_size;
void dm_thread_mark_host(void) { g_marked = 1; SAY("mark\n"); if (g_size == 16 << 10) g_ran = 1; }   // the resident thread only sleeps after this
uint32_t thr_cur_handle(void) { return is("handle0") ? 0 : is("handle-same") ? 0x1001 : g_handle; }

static void *sdk_malloc(size_t n) {
    SAY("malloc %#zx\n", n);
    if (is("vam") || is("no-malloc") || (is("check-malloc") && n == 4096)) return NULL;
    memset(g_heap, 0, sizeof g_heap);
    return g_heap + (is("aligned") ? 0 : 32);
}
static void sdk_free(void *p) { SAY("free +%#tx, first byte %#x\n", (uint8_t *)p - g_heap, *(uint8_t *)p); }

typedef struct { pthread_t thread; void (*fn)(void *); void *arg; } fake_t;   // in the ThreadType
static void *body(void *p) { fake_t *t = p; g_handle = 0x1002; t->fn(t->arg); g_ran = 1; return NULL; }
static int sdk_create(void *tt, void (*fn)(void *), void *arg, void *stack, size_t size, int prio) {
    int zero = 1; for (int i = 0; i < 0x200; i++) zero &= !((uint8_t *)tt)[i];
    uintptr_t s = (uintptr_t)stack, heap = (uintptr_t)g_heap;
    SAY("CreateThread zeroed %d aligned %d stack %s+%#lx size %#zx prio %d\n", zero, !((uintptr_t)tt & 15), s - heap < sizeof g_heap ? "heap" : "",
        (unsigned long)(s - heap < sizeof g_heap ? s - heap : s), size, prio);
    if (is("create")) return -5;
    memset(tt, 0xee, 0x1c0); fake_t t = {.fn = fn, .arg = arg}; memcpy(tt, &t, sizeof t); g_size = size;
    return 0;
}
static void sdk_start(void *tt) { SAY("StartThread\n"); fake_t *t = tt; g_ran = 0; if (pthread_create(&t->thread, NULL, body, t)) abort(); while (!g_ran) usleep(100); }
static void sdk_wait(void *tt) { pthread_join(((fake_t *)tt)->thread, NULL); SAY("WaitThread\n"); }
static void sdk_destroy(void *tt) { (void)tt; SAY("DestroyThread\n"); }

static int vam_on(void) { return is("vam") && !strcmp(g_part, "off") ? 0x100 : 0x101; }   // a bool: only the low bit counts
static int vam_region(uint64_t *at, size_t n) {
    SAY("AllocateAddressRegion %#lx %#zx\n", (unsigned long)*at, n);
    if (!strcmp(g_part, "region")) return 0xd401;
    *at = !strcmp(g_part, "region0") ? 0 : VAM_AT; return 0;
}
static int vam_pages(uint64_t at, size_t n) { SAY("AllocateMemoryPages %#lx %#zx\n", (unsigned long)at, n); return strcmp(g_part, "pages") ? 0 : -1; }
static int vam_free_pages(uint64_t at, size_t n) { SAY("FreeMemoryPages %#lx %#zx\n", (unsigned long)at, n); return 0; }
static int vam_free_region(uint64_t at) { SAY("FreeAddressRegion %#lx\n", (unsigned long)at); return 0; }

static void mutex_init(void *m, int recursive, int level) {
    int zero = 1; for (int i = 0; i < 0x20; i++) zero &= !((uint8_t *)m)[i];
    SAY("InitializeMutex zeroed %d aligned %d, %d %d\n", zero, !((uintptr_t)m & 15), recursive, level);
}
static void mutex_lock(void *m) { g_owner = m; SAY("LockMutex marked %d\n", g_marked); }
static int mutex_mine(const void *m) { SAY("IsMutexLocked %d\n", g_owner == m); return is("owner") ? 0x100 : 0x101; }
static void mutex_unlock(void *m) { SAY("UnlockMutex %d\n", g_owner == m); g_owner = NULL; }

void *guest_sym(const char *name) {
    static const struct { const char *name; void *fn; } sdk[] = {
        {"malloc", sdk_malloc}, {"free", sdk_free},
        {"_ZN2nn2os12CreateThreadEPNS0_10ThreadTypeEPFvPvES3_S3_mi", sdk_create}, {"_ZN2nn2os11StartThreadEPNS0_10ThreadTypeE", sdk_start},
        {"_ZN2nn2os10WaitThreadEPNS0_10ThreadTypeE", sdk_wait}, {"_ZN2nn2os13DestroyThreadEPNS0_10ThreadTypeE", sdk_destroy},
        {"_ZN2nn2os29IsVirtualAddressMemoryEnabledEv", vam_on}, {"_ZN2nn2os21AllocateAddressRegionEPmm", vam_region},
        {"_ZN2nn2os19AllocateMemoryPagesEmm", vam_pages}, {"_ZN2nn2os15FreeMemoryPagesEmm", vam_free_pages}, {"_ZN2nn2os17FreeAddressRegionEm", vam_free_region},
        {"_ZN2nn2os15InitializeMutexEPNS0_9MutexTypeEbi", mutex_init}, {"_ZN2nn2os9LockMutexEPNS0_9MutexTypeE", mutex_lock},
        {"_ZN2nn2os28IsMutexLockedByCurrentThreadEPKNS0_9MutexTypeE", mutex_mine}, {"_ZN2nn2os11UnlockMutexEPNS0_9MutexTypeE", mutex_unlock},
    };
    if ((is("missing") || is("no-malloc")) && *g_part && strstr(name, g_part)) return NULL;
    for (size_t i = 0; i < sizeof sdk / sizeof *sdk; i++) if (!strcmp(name, sdk[i].name)) return sdk[i].fn;
    SAY("asked for %s\n", name); return NULL;
}

static void work(void *arg) { SAY("work %d marked %d\n", *(int *)arg, g_marked); ++*(int *)arg; }

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    g_case = argv[1]; g_part = argv[2];
    alarm(20);
    if (getenv("DM_GUEST_SPAWN_TEST") || is("no-check")) { dm_guest_spawn_selftest(); SAY("checked\n"); return 0; }
    static const size_t sizes[] = {0x10000, 0x10001, 1, 0x1fffff - 0xfff, 0x200000, 0x200001};
    int n = 7;
    for (size_t i = 0; i < sizeof sizes / sizeof *sizes; i++) {
        if (!is("vam") && sizes[i] > 0x20000) continue;   // more than the heap here
        void *t = dm_guest_thread_spawn(work, &n, 9 + (int)i, sizes[i]);
        dm_guest_thread_join(t);
        SAY("joined, %d\n", n);
    }
    return 0;
}
