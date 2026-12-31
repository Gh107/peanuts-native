// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-memory/src/sa_align/hook.rs against the C it was ported from (old_sa_hook.h): random requests to a made-up SDK allocator that grants, refuses the aligned one or refuses
// both, with the switch and the profile on and off, an SDK without the two size functions, and one without Allocate (both stop). The new side's function is taken from the section the
// loader reads, so a missing registration fails here. Built and run by tests/test_sa_hook_old_c.py.
#include "same_trace.h"
#include "pn_engine_config.h"
#if defined(__APPLE__)
#include <mach-o/dyld.h>
#include <mach-o/getsect.h>
#endif

typedef struct { char name[16]; uint8_t *base; size_t size; } module_t;
typedef struct { const char *name; void *fn; const char *why; } hle_force_ent;
#define LOG(fmt, ...) ((void)fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__))
#define die(...) do { LOG("FATAL " __VA_ARGS__); abort(); } while (0)
#define pn_env_get pn_rt_env_get
typedef struct { const char *env; int profile_mode, lacks, refuses; } setup;   // lacks: 1 the size functions, 2 the aligned Allocate, 4 the module
static const setup *now; static uint8_t image[3][64]; static module_t modules[3];
static module_t *g_mod = modules; static int g_nmod;
#define DM_GAME_ALLOC_BIG_ALIGN now->profile_mode

static void *granted(int refused, size_t size) { return refused ? NULL : (void *)(uintptr_t)(0x4000000000ull + (rnd() % 1000 << 12) + (size & 0xf0)); }
static void *allocate(void *heap, size_t size) { TRACE("a(%p,%zu) ", heap, size); return granted(now->refuses && rnd() % 5 == 0, size); }
static void *allocate_aligned(void *heap, size_t size, size_t align) { TRACE("l(%p,%zu,%zu) ", heap, size, align); return granted(now->refuses && rnd() % 3 == 0, size); }
static size_t total_free(const void *heap) { return (uintptr_t)heap * 1000 + 123456789; }
static size_t largest(const void *heap) { return (uintptr_t)heap * 100 + 2345678; }
void *module_sym(module_t *m, const char *name) {
    TRACE("sym(%s,%s) ", m->name, name);
    if (strcmp(m->name, "sdk")) die("asked %s", m->name);
    if (!strcmp(name, "_ZN2nn3mem17StandardAllocator8AllocateEm")) return (void *)allocate;
    if (!strcmp(name, "_ZN2nn3mem17StandardAllocator8AllocateEmm")) return now->lacks & 2 ? NULL : (void *)allocate_aligned;
    if (now->lacks & 1) return NULL;
    if (!strcmp(name, "_ZNK2nn3mem17StandardAllocator16GetTotalFreeSizeEv")) return (void *)total_free;
    if (!strcmp(name, "_ZNK2nn3mem17StandardAllocator18GetAllocatableSizeEv")) return (void *)largest;
    die("no %s", name);
}
uint8_t *dm_module_base(const char *name, uint64_t *size) {   // rt-horizon host_os/module.rs's
    for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, name)) { if (size) *size = g_mod[i].size; return g_mod[i].base; }
    if (size) *size = 0;
    return NULL;
}
module_t *module_of(const void *p) {   // loader.c's
    for (int i = 0; i < g_nmod; i++) if ((const uint8_t *)p >= g_mod[i].base && (const uint8_t *)p < g_mod[i].base + g_mod[i].size) return &g_mod[i];
    return NULL;
}
#if defined(__APPLE__)
static const void *forced(unsigned long *size) { return getsectiondata((const struct mach_header_64 *)_dyld_get_image_header(0), "__DATA", "swforce", size); }
#else
extern const char __start_swforce[] __attribute__((weak)), __stop_swforce[] __attribute__((weak));   // as plat_android.c
static const void *forced(unsigned long *size) { *size = (unsigned long)(__stop_swforce - __start_swforce); return *size ? __start_swforce : NULL; }
#endif
#define HLE_FORCE(mangled, why, ret, cname, ...) static ret cname(__VA_ARGS__); static const hle_force_ent hle_force_##cname = {mangled, (void *)cname, why}; static ret cname(__VA_ARGS__)
#include "old_sa_hook.h"

static void script(int rust, const void *arg) {
    now = arg; const hle_force_ent *e = &hle_force_h_mem_SAAllocate;
    unsetenv("DM_ALLOC_BIG_ALIGN"); if (now->env) setenv("DM_ALLOC_BIG_ALIGN", now->env, 1);
    static const char *const names[3] = {"main", "subsdk0", "sdk"};
    g_nmod = now->lacks & 4 ? 2 : 3;
    for (int i = 0; i < 3; i++) { strcpy(modules[i].name, names[i]); modules[i].base = image[i]; modules[i].size = sizeof image[i]; }
    if (rust) {
        pn_mem_sa_init(now->profile_mode);
        unsigned long size; const hle_force_ent *t = forced(&size);
        if (!t || size != sizeof *t || strcmp(t->name, e->name) || strcmp(t->why, e->why)) die("Allocate is not registered");
        e = t;
    }
    void *(*f)(void *, size_t) = (void *(*)(void *, size_t))e->fn;
    static const size_t edge[] = {0, 1, 0xffff, 0x10000, 0x10001, 0x11000, 0x1000000, (size_t)1 << 40};
    for (int i = 0; i < 3000; i++) {
        size_t size = i % 3 ? rnd() % 0x40000 : edge[rnd() % 8];
        if (i % 7 == 0) size &= ~(size_t)0xfff;
        TRACE("%zu ", size); TRACE("-> %p\n", f((void *)(uintptr_t)(0x1000 + rnd() % 4 * 16), size));
    }
}
int main(void) {
    static const char *const envs[] = {NULL, "", "0", "1", "off"};
    for (int e = 0; e < 5; e++) for (int p = 0; p < 3; p++) for (int lacks = 0; lacks < 2; lacks++) for (int refuses = 0; refuses < 2; refuses++) {
        setup s = {envs[e], p, lacks, refuses};
        int env_off = e == 2 || e == 4;
        int on = env_off ? 0 : e == 3 ? 1 : p != 2;
        const char *expect = !on ? (env_off ? "keep the SDK's alignment (DM_ALLOC_BIG_ALIGN" : "keep the SDK's alignment (game profile alloc_big_align off")
            : refuses ? "[RED] StandardAllocator::Allocate: refused:" : "[dm] StandardAllocator::Allocate: 64 KB aligned";
        same_trace(envs[e] ? envs[e] : "no switch", script, &s, expect, 0);
    }
    setup s = {NULL, 0, 2, 0}; same_trace("no aligned Allocate", script, &s, "[dm] FATAL StandardAllocator::Allocate not found in the SDK", 1);
    s.lacks = 4; same_trace("no sdk", script, &s, "[dm] FATAL StandardAllocator::Allocate not found in the SDK", 1);
    if (!failures) printf("StandardAllocator::Allocate: %ld bytes of traces the same\n", traced_bytes);
    return failures != 0;
}
