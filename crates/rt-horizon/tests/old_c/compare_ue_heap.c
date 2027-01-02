// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/ue_malloc/heap.rs against the C it was ported from (old_ue_heap.h). The same calls go to both, one after the other, over the same made-up platform,
// modules and memory: what each asks of the platform, gives back, writes into main and logs must be equal. Built and run by tests/test_ue_malloc_old_c.py.
#ifndef _GNU_SOURCE
#define _GNU_SOURCE 1
#endif
#define PN_HAS_RT_CONFIG 1
#include <fcntl.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#ifdef __linux__
#include <sys/prctl.h>
#else
#include <sys/resource.h>
#endif
#include <sys/wait.h>
#include <unistd.h>
#include "pn_horizon.h"
#include "pn_rt_env.h"
#if defined(__aarch64__) && defined(__linux__)
__asm__(".text\n.weak dm_bigstack_enter\ndm_bigstack_enter: br x16\n");
#endif
#ifdef __APPLE__
#include <mach-o/getsect.h>
#include <mach-o/ldsyms.h>
#endif

#define U(x) ((unsigned long long)(x))
static uint64_t rs;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
#define PICK(list) (list)[R(sizeof(list) / sizeof *(list))]

// what a side did, word by word
enum { WORDS = 24 << 20 };
static uint64_t *g_trace, *g_first; static size_t g_n;
static void t(uint64_t v) { if (g_n < WORDS) g_trace[g_n++] = v; }

// ---- the platform: a zone that hands out one address range from its start
typedef struct plat_zone plat_zone_t;
#define ARENA ((size_t)32 << 30)
static uint8_t *g_arena; static size_t g_bump; static int g_fail, g_zone_word;
static uint64_t g_sum, g_top;   // the usable bytes of the live blocks, and the most there were
struct head { uint64_t usable, live; };
#define HEAD(p) ((struct head *)(p) - 1)
static void *place(size_t align, size_t n) {
    if (g_fail || n > ARENA / 8) return NULL;
    size_t at = ((g_bump + sizeof(struct head) + align - 1) / align * align + 15) / 16 * 16, usable = (n + 15) / 16 * 16 + (n % 48 ? 0 : 16);
    if (at + usable > ARENA) return NULL;
    g_bump = at + usable; g_sum += usable; if (g_sum > g_top) g_top = g_sum;
    uint8_t *p = g_arena + at;
    *HEAD(p) = (struct head){usable, 1}; memset(p, (int)(at >> 4), usable < 32 ? usable : 32);
    return p;
}
static plat_zone_t *plat_zone_create(const char *name) { t(1); t(strlen(name)); t((uint8_t)name[6]); return (plat_zone_t *)(void *)&g_zone_word; }
static void *plat_zone_malloc(plat_zone_t *z, size_t n) { t(2); t(z == (void *)&g_zone_word); t(n); return place(16, n); }
static void *plat_zone_memalign(plat_zone_t *z, size_t align, size_t n) { t(3); t(z == (void *)&g_zone_word); t(align); t(n); return place(align, n); }
static void plat_zone_free(plat_zone_t *z, void *p) { t(4); t(z == (void *)&g_zone_word); t((uintptr_t)p); t(HEAD(p)->live--); g_sum -= HEAD(p)->usable; }
static void *plat_zone_realloc(plat_zone_t *z, void *p, size_t n) {
    t(5); t(z == (void *)&g_zone_word); t((uintptr_t)p); t(n); t(HEAD(p)->live);
    if (n <= HEAD(p)->usable) { g_sum -= HEAD(p)->usable - (n + 15) / 16 * 16; HEAD(p)->usable = (n + 15) / 16 * 16; return p; }
    void *q = place(16, n); if (!q) return NULL;
    memcpy(q, p, HEAD(p)->usable < 4096 ? HEAD(p)->usable : 4096); HEAD(p)->live--; g_sum -= HEAD(p)->usable;
    return q;
}
static size_t plat_malloc_size(const void *p) { return HEAD(p)->usable; }
static size_t plat_malloc_good_size(size_t n) { t(6); t(n); return (n + 15) & ~(size_t)15; }
static struct { uint64_t start, size; int prot; } const g_maps[] = {{0x10000, 0x4000, 3}, {0x14000, 0x4000, 7}, {0x18000, 0x1000, 1}, {0x19000, 0x3000, 3}, {0x20000, 0x8000, 3}, {0x28000, 0x1000, 2},
    {0x29000, 0x1000, 0}, {0x70000, 0x10000, 3}, {0x90000, 0x1000, 3}, {0x7ffff0000, 0x1000, 3}, {UINT64_MAX - 0xfff, 0x1000, 3}};
static int plat_mem_region(uint64_t at, uint64_t *start, uint64_t *size, int *prot) {
    for (size_t i = 0; i < sizeof g_maps / sizeof *g_maps; i++) if (at <= g_maps[i].start + (g_maps[i].size - 1)) {
        *start = g_maps[i].start; *size = at == 0x90008 ? 0 : g_maps[i].size; *prot = g_maps[i].prot; return 0;
    }
    return -1;
}
int dm_guest_as_contains(uintptr_t a);
int dm_guest_as_contains(uintptr_t a) { return a >= 0x78000 && a < 0x90000; }
int dm_map_source_overlap(uint64_t addr, uint64_t size, uint64_t *s, uint64_t *n);
int dm_map_source_overlap(uint64_t addr, uint64_t size, uint64_t *s, uint64_t *n) { t(7); t(addr); t(size); *s = addr & 0x1f00; *n = size & 0xf0; return addr % 0x300 == 0; }

// ---- the modules
typedef struct {
    char name[16], build_id[33]; uint8_t *base; size_t size; uint64_t text_end, ro_off, data_off, ue_malloc_vt; unsigned ue_malloc_slot;
    uint64_t ue_malloc_self, ue_malloc_self_ptr, ue_tls_alloc, ue_tls_free, ue3_gmalloc_obj, ue3_gmalloc_vt, ue3_gmalloc_cut;
} module_t;
static module_t g_mod[2]; static int g_nmod;
enum { OBS_UE_MALLOC = 21 };
typedef void (*gate_fn)(uint64_t *regs, int param);
static int g_gate; static gate_fn g_made;
static int gate_obs_present(int id) { return g_gate && id == OBS_UE_MALLOC; }
static void gate_obs_set(int id, gate_fn fn) { t(8); t((uint64_t)id); g_made = fn; }
#define TLS_NAME "_ZN2nn2os32SetMemoryAllocatorForThreadLocalEPFPvmmEPFvS1_mE"
typedef void *(*tls_alloc_fn)(size_t, size_t); typedef void (*tls_free_fn)(void *, size_t);
static tls_alloc_fn g_given_alloc; static tls_free_fn g_given_free; static int g_no_sdk;
static void sdk_set(tls_alloc_fn a, tls_free_fn f) { g_given_alloc = a; g_given_free = f; }
static void *guest_sym(const char *name) { t(9); t(!strcmp(name, TLS_NAME)); return g_no_sdk ? NULL : (void *)sdk_set; }

// ---- the old side
#define LOG(fmt, ...) ((void)fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__))
#define die(...) do { LOG("FATAL " __VA_ARGS__); abort(); } while (0)
typedef struct { const char *name; void *fn; const char *why; } hle_force_ent;
#define HLE_FORCE(mangled, why, ret, cname, ...) static ret cname(__VA_ARGS__); static const hle_force_ent old_entry = {mangled, (void *)cname, why}; static ret cname(__VA_ARGS__)
#include "old_ue_heap.h"

// ---- the new side
static const PnUeHost g_host = {plat_zone_create, plat_zone_malloc, plat_zone_memalign, plat_zone_realloc, plat_zone_free, plat_malloc_size, plat_malloc_good_size, plat_mem_region,
                                dm_guest_as_contains, dm_map_source_overlap, guest_sym, gate_obs_present, gate_obs_set, OBS_UE_MALLOC};
static void new_install(void) {   // as engine/host/main.c
    const module_t *m = g_mod, *end = g_mod + g_nmod; while (m < end && strcmp(m->name, "main")) m++;
    dm_ue_malloc_install(m == end ? NULL : &(PnUeModule){m->base, m->build_id, {m->text_end, m->ro_off, m->data_off, m->size}, m->ue_malloc_vt, m->ue_malloc_slot, m->ue_malloc_self,
                         m->ue_malloc_self_ptr, m->ue_tls_alloc, m->ue_tls_free, m->ue3_gmalloc_obj, m->ue3_gmalloc_vt, m->ue3_gmalloc_cut}, &g_host);
}
#ifdef __APPLE__
static const void *plat_table(const char *name, unsigned long *size) { return getsectiondata(&_mh_execute_header, "__DATA", name, size); }
#else   // as plat_android.c, for the one table here
extern const hle_force_ent __start_swforce[] __attribute__((visibility("hidden"))), __stop_swforce[] __attribute__((visibility("hidden")));
static const void *plat_table(const char *name, unsigned long *size) { (void)name; *size = (unsigned long)((const char *)__stop_swforce - (const char *)__start_swforce); return __start_swforce; }
#endif
static const hle_force_ent *new_entry(void) {   // what loader.c finds
    unsigned long size = 0; const hle_force_ent *e = plat_table("swforce", &size), *found = NULL; int n = 0;
    for (size_t i = 0; e && i < size / sizeof *e; i++) if (!strcmp(e[i].name, TLS_NAME)) { found = &e[i]; n++; }
    return size % sizeof *e == 0 && n == 1 ? found : NULL;
}

struct side { const char *name; void (*install)(void); int (*owns)(uint64_t, uint64_t), (*live)(void); void (*why)(uint64_t, uint64_t, char *, size_t); int (*ue4_20)(void); const hle_force_ent *entry; };
static const struct side *S;

// ---- the calls
enum { TEXT = 0x10000, RO = 0x10000, DATA = 0x20000, SIZE = 0x40000, VT = 0x10100, OBJ = 0x20040, OBJ3 = 0x20080, GMALLOC = 0x20100, GOT = 0x20108, VAR = 0x20110, CUT = 0x800 };
static uint8_t *g_image; static void **g_vtable;   // the side's vtable, once an object has it
static const char *const g_builds[] = {"00112233445566778899aabbccddeeff", "0123456789abcdef0123456789abcdef"};
static long g_took, g_ops, g_moved;
#define WORD(at) (*(uint64_t *)(void *)(g_image + (at)))
static void image_reset(void) {
    for (size_t i = 0; i < SIZE; i += 8) WORD(i) = 0x1111111111111111ull + i;
    *(uint32_t *)(void *)(g_image + CUT) = 0x14000123; WORD(VT - 16) = 0; WORD(GOT) = 0; WORD(VAR) = 0;
}
static void image_trace(void) {   // the words that changed; the side's vtable and main's own addresses as names
    for (size_t i = 0; i < SIZE; i += 8) if (WORD(i) != 0x1111111111111111ull + i) { t(i); t(g_vtable && WORD(i) == (uintptr_t)g_vtable ? 77 : WORD(i)); }
}
static void main_reset(void) {
    memset(g_mod, 0, sizeof g_mod); strcpy(g_mod[0].name, "sdk"); g_nmod = 2; g_gate = 1; g_made = NULL;
    module_t *m = &g_mod[1]; strcpy(m->name, "main"); strcpy(m->build_id, g_builds[0]);
    m->base = g_image; m->size = SIZE; m->text_end = TEXT; m->ro_off = RO; m->data_off = DATA;
}
static void vtable_trace(int slots, int at) {   // which slots the host took, and the words before the first
    uint64_t taken = 0; for (int i = 0; i < slots; i++) if ((uintptr_t)g_vtable[i] != WORD(at + 8 * i)) taken |= 1ull << i;
    t(taken); t((uintptr_t)g_vtable[-1]); t((uintptr_t)g_vtable[-2]);
}
static void queries(int n) {
    static const uint64_t edges[] = {0, 1, 0x10000, 0x14000, 0x18000, 0x19000, 0x1c000, 0x20000, 0x28000, 0x70000, 0x78000, 0x90000, 0x90008, 0x91000, 0x7ffff0000, 0x7ffff1000, UINT64_MAX - 0xfff, UINT64_MAX};
    static const size_t lens[] = {160, 160, 160, 0, 1, 2, 20};
    t((uint64_t)S->live()); t((uint64_t)S->ue4_20());
    while (n--) {
        uint64_t a = PICK(edges) + (R(2) ? 0 : R(0x2000)) - (R(4) ? 0 : R(0x100)), len = R(12) ? R(0x9000) : R(2) ? 0 : rnd() << R(8);
        char b[176]; memset(b, 0x5a, sizeof b);
        t((uint64_t)S->owns(a, len)); S->why(a, len, b, PICK(lens));
        for (size_t i = 0; i < sizeof b; i += 8) { uint64_t w; memcpy(&w, b + i, 8); t(w); }
    }
}
static void tls(void *a, void *f) {
    void (*set)(void *, void *) = (void (*)(void *, void *))S->entry->fn;
    g_given_alloc = NULL; set(a, f);
    int same = (void *)g_given_alloc == a && (void *)g_given_free == f; t((uint64_t)same);
    if (same) return;
    static const size_t aligns[] = {0, 8, 16, 17, 64, 4096, 4097, 65536, (size_t)1 << 32};
    for (int i = 0; i < 40; i++) { size_t n = R(3000); void *p = g_given_alloc(n, PICK(aligns)); t((uintptr_t)p); g_given_free(p, n); }
    g_given_free(NULL, 8); g_fail = 1; t((uintptr_t)g_given_alloc(64, 16)); g_fail = 0;
}
static int in_child(void (*what)(void)) {   // a call that ends the process
    fflush(NULL); pid_t pid = fork();
    if (!pid) { signal(SIGABRT, SIG_DFL); what(); _exit(3); }
    int status = 0; waitpid(pid, &status, 0); return status;
}

// The allocator as a game of this layout calls it: through the object's vtable, with other bits above a 32-bit argument, which Switch code leaves there
static const struct { int slots, malloc_, try_malloc, realloc_, try_realloc, free_, quantize, get_size, nothing, narrow; } k_layout[] = {
    [PN_UE5] = {26, 6, 7, 8, 9, 10, 11, 12, 13, 0}, [PN_UE4_27] = {21, 3, 4, 5, 6, 7, 8, 9, 10, 0}, [PN_UE5_6] = {32, 6, 7, 8, 9, 10, 13, 14, 18, 0},
    [PN_UE3] = {25, 4, 0, 5, 0, 6, 3, 20, 22, 1}, [PN_UE4_20] = {18, 3, 0, 4, 0, 5, 6, 7, 14, 0}};
static int L; static uint64_t *g_object;
#define SLOT(name) ((void **)(uintptr_t)*g_object)[k_layout[L].name]
static uint64_t high(uint64_t n) { return (uint32_t)n | rnd() << 32; }
static uint64_t size_arg(uint64_t n) { return k_layout[L].narrow ? high(n) : n; }
static void *do_malloc(int try_, uint64_t n, uint32_t a) { return ((void *(*)(void *, uint64_t, uint64_t))(try_ ? SLOT(try_malloc) : SLOT(malloc_)))(g_object, size_arg(n), high(a)); }
static void *do_realloc(int try_, void *p, uint64_t n, uint32_t a) { return ((void *(*)(void *, void *, uint64_t, uint64_t))(try_ ? SLOT(try_realloc) : SLOT(realloc_)))(g_object, p, size_arg(n), high(a)); }
static void do_free(void *p) { ((void (*)(void *, void *))SLOT(free_))(g_object, p); }
static void *g_block;
static void dies_malloc(void) { g_fail = 1; do_malloc(0, 12345, 64); }
static void dies_malloc_0(void) { g_fail = 1; do_malloc(0, 0, 0); }
static void dies_realloc(void) { g_fail = 1; do_realloc(0, g_block, 123456, 16); }
static void dies_realloc_aligned(void) { g_fail = 1; do_realloc(0, g_block, 123456, 256); }
static void dies_tls(void) { g_no_sdk = 1; tls((void *)0x1000, (void *)0x2000); }

// The count of the bytes in use, to the byte: the log has a line at each new 256 MB, so the block that reaches the next of them must be the one of 16 bytes
static uint64_t unlike48(uint64_t n) { return n % 48 ? n : n - 16; }   // a size that place() gives as it is
static void counted(void) {
    uint64_t to = ((g_top >> 28) + 1) << 28; void *p[5]; int n = 0;
    p[n++] = do_malloc(0, unlike48((to - g_sum) / 32 * 16), 16);
    uint64_t rest = to - g_sum - 16; if (rest % 48 == 0) { p[n++] = do_malloc(0, 32, 16); rest -= 32; }
    p[n++] = do_malloc(0, rest, 16); LOG("16 bytes to go (%d)", g_sum == to - 16);
    p[n++] = do_malloc(0, 16, 16); LOG("there"); p[n++] = do_malloc(0, 16, 16);
    while (n) do_free(p[--n]);
}

static void heap(int layout, uint64_t *object, int ops) {
    enum { LIVE = 300 };
    static void *live[LIVE];
    static const uint32_t aligns[] = {0, 0, 1, 8, 15, 16, 16, 16, 17, 32, 64, 128, 2048, 4095, 4096, 4096, 8192, 16384, 32768, 65535, 65536, 131072};
    static const uint64_t sizes[] = {0, 1, 7, 8, 15, 16, 17, 48, 128, 4095, 4096, 0xf000, 0xffff, 0x10000, 0x10001, 128 * 1024 - 1, 128 * 1024, 128 * 1024 + 1};
    L = layout; g_object = object; int has_try = k_layout[L].try_malloc != 0;
    memset(live, 0, sizeof live); g_bump = 0; g_ops += ops;
    g_block = do_malloc(0, 40, 16); t((uintptr_t)g_block);
    t((uint64_t)in_child(dies_malloc)); t((uint64_t)in_child(dies_malloc_0)); t((uint64_t)in_child(dies_realloc)); t((uint64_t)in_child(dies_realloc_aligned));
    do_free(g_block);
    for (int k = 0; k < ops; k++) {
        void **b = &PICK(live); uint32_t a = PICK(aligns);
        uint64_t n = R(3) ? R(9000) : PICK(sizes); if (!R(150)) n = 0x400000 + R(9); if (!R(150)) n = 300000000 + R(9);
        int op = R(10), try_ = has_try && R(2); if (try_) g_fail = !R(20);
        if (*b && HEAD(*b)->usable > 0x1000000 && op < 6) op = 9;   // no copy of 300 MB
        if (op < 6) {   // a move, a block that did not fit (kept), a first one from NULL, a free by size 0
            void *was = *b, *p = was || R(2) ? do_realloc(try_, was, n, a) : do_malloc(try_, n, a);
            t((uintptr_t)p); if (was && p && p != was) g_moved++;
            if (p) { uint64_t w; memcpy(&w, p, 8); t(HEAD(p)->usable < 8 ? 0 : w); }
            if (p || (was && !n)) *b = p;
        } else if (op == 6) {
            uint64_t q = R(5) ? n : UINT32_MAX - R(20), g = ((uint64_t (*)(void *, uint64_t, uint64_t))SLOT(quantize))(object, size_arg(q), high(a)); t(k_layout[L].narrow ? (uint32_t)g : g);
        } else if (op == 7) {
            uint64_t out = 0x5a5a5a5a5a5a5a5aull; t(((bool (*)(void *, void *, uint64_t *))SLOT(get_size))(object, *b, &out)); t(out);
            ((void (*)(void *, uint64_t))SLOT(nothing))(object, rnd());
        } else { do_free(*b); *b = NULL; }
        g_fail = 0;
        if (g_bump > ARENA - ((size_t)4 << 30)) { for (int i = 0; i < LIVE; i++) { do_free(live[i]); live[i] = NULL; } g_bump = 0; }
    }
    for (int i = 0; i < LIVE; i++) do_free(live[i]);
    t(g_bump); g_bump = 0; counted();
}

static void spec(const char *s) { pn_env_set_override("DM_UE_MALLOC", s); }
static void installed(uint64_t at) { if (WORD(at) != 0x1111111111111111ull + at) { g_vtable = (void **)(uintptr_t)WORD(at); g_took++; } }
static void any_main(void) {   // fixups and rows of every kind, right and wrong
    static const char *const layouts[] = {"UE5", "UE4_27", "UE5_6", "UE3", "UE4_20", "UE9"};
    image_reset(); main_reset(); module_t *m = &g_mod[1];
    if (!R(4)) { m->ue_malloc_vt = VT; static const unsigned slots[] = {17, 19, 22, 26, 20}; m->ue_malloc_slot = PICK(slots); g_gate = R(4) != 0; }
    if (R(2)) { m->ue3_gmalloc_obj = R(8) ? OBJ3 : OBJ3 + 4; m->ue3_gmalloc_vt = R(8) ? VT : 0x100; m->ue3_gmalloc_cut = R(6) ? CUT : R(2) ? CUT + 8 : TEXT; }
    if (!R(20)) m->build_id[0] = 0;
    if (!R(20)) m->text_end = m->ro_off = m->data_off = 0;
    char s[400] = ""; int n = 0;
    for (unsigned k = R(3); k; k--)
        n += snprintf(s + n, sizeof s - (size_t)n, "%s,%s,0x%x,0x%x,0x%x,0x%x%s", g_builds[R(3) ? k & 1 : R(2)], R(20) ? PICK(layouts) : "", R(9) ? OBJ : 0x100, R(9) ? VT : DATA * 4, R(9) ? CUT : TEXT,
                      R(6) ? 0x14000123 : 0xd503201f, k > 1 ? ";" : "");
    spec(R(5) ? s : NULL); S->install(); installed(OBJ); if (!m->ue_malloc_vt) installed(OBJ3);
    image_trace(); t(g_made != NULL); t((uint64_t)S->live()); t((uint64_t)S->ue4_20());
}
static void run(const struct side *side) {
    S = side; rs = 88172645463325252ull; g_n = g_bump = g_sum = g_top = 0; g_vtable = NULL; g_took = g_ops = g_moved = 0;
    t(strcmp(S->entry->name, old_entry.name) == 0); t(strcmp(S->entry->why, old_entry.why) == 0);
    void *a = g_image + 0x300, *f = g_image + 0x340;   // the pair the rewriter names
    image_reset(); main_reset(); spec(NULL); queries(20); t((uint64_t)in_child(dies_tls));
    g_nmod = 1; S->install(); queries(20);             // no main at all
    main_reset(); S->install(); queries(20);           // a main without Unreal
    module_t *m = &g_mod[1]; m->ue_tls_alloc = 0x300; m->ue_tls_free = 0x340;
    t((uint64_t)in_child(dies_tls)); tls(a, f); tls(NULL, NULL);
    static const struct { int layout, slot; } k_gate[] = {{PN_UE4_27, 19}, {PN_UE5, 22}, {PN_UE5_6, 26}, {PN_UE4_20, 17}};
    for (int i = 0; i < 4; i++) for (int self = 0; self < 3; self++) {
        image_reset(); main_reset(); m->ue_malloc_vt = VT; m->ue_malloc_slot = (unsigned)k_gate[i].slot; m->ue_tls_alloc = 0x300; m->ue_tls_free = 0x340; WORD(VT - 8) = 0xabcdef00 + (uint64_t)i;
        if (self) { m->ue_malloc_self = GMALLOC; if (self > 1 || i & 1) m->ue_malloc_self_ptr = GOT; if (self > 1) WORD(GOT) = (uintptr_t)&WORD(VAR); }
        S->install(); tls(a, f);                       // the object is not there yet the first time
        uint64_t regs[31]; for (int r = 0; r < 31; r++) regs[r] = rnd();
        int reg = self ? 0 : R(29); regs[reg] = (uintptr_t)&WORD(OBJ); g_made(regs, reg); installed(OBJ);
        image_trace(); vtable_trace(k_layout[k_gate[i].layout].slots, VT); queries(200);
        tls(a, f); tls(a, (uint8_t *)f + 4); tls((uint8_t *)a + 4, f); tls(NULL, NULL);
        heap(k_gate[i].layout, &WORD(OBJ), 12000);
    }
    for (int by_row = 0; by_row < 2; by_row++) {       // Unreal Engine 3
        image_reset(); main_reset(); m->ue3_gmalloc_obj = OBJ3; m->ue3_gmalloc_vt = VT; m->ue3_gmalloc_cut = CUT;
        char s[200]; snprintf(s, sizeof s, "%s,UE3,0x%x,0x%x,0x%x,0x14000123", g_builds[0], OBJ, VT, CUT);
        spec(by_row ? s : NULL); S->install(); installed(by_row ? OBJ : OBJ3); image_trace(); vtable_trace(25, VT); queries(200); heap(PN_UE3, &WORD(by_row ? OBJ : OBJ3), 40000);
    }
    for (int i = 0; i < 6000; i++) any_main();
}

static char *lines_of(const char *side, const char *folder, void (*call)(const struct side *), const struct side *s, size_t *n) {   // what the side writes to stderr
    char path[1024]; snprintf(path, sizeof path, "%s/%s.log", folder, side);
    int was = dup(2), to = open(path, O_RDWR | O_CREAT | O_TRUNC | O_APPEND, 0600);
    if (was < 0 || to < 0) { perror(path); exit(2); }
    dup2(to, 2); call(s); fflush(stderr); dup2(was, 2); close(was);
    off_t size = lseek(to, 0, SEEK_END); char *text = calloc((size_t)size + 1, 1);
    if (!text || pread(to, text, (size_t)size, 0) != size) exit(2);
    close(to); *n = (size_t)size; return text;
}
static size_t count(const char *text, const char *what) { size_t n = 0; for (const char *p = text; (p = strstr(p, what)); p++) n++; return n; }

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    int checks = argv[2][0] == '1', bad = 0;           // DM_UE_FREE_CHECK is read once in a process
    pn_env_set_override("DM_UE_FREE_CHECK", argv[2]);
    // Each allocation failure deliberately aborts a child. Linux pipes to crash
    // collectors ignore RLIMIT_CORE, so keep the test arena out of those dumps.
#ifdef __linux__
    if (prctl(PR_SET_DUMPABLE, 0L, 0L, 0L, 0L)) { perror("PR_SET_DUMPABLE"); return 2; }
#else
    setrlimit(RLIMIT_CORE, &(struct rlimit){0, 0});
#endif
    g_arena = mmap(NULL, ARENA, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON | MAP_NORESERVE, -1, 0); g_image = aligned_alloc(4096, SIZE);
    g_trace = malloc(WORDS * sizeof *g_trace); g_first = malloc(WORDS * sizeof *g_first);
    if (g_arena == MAP_FAILED || !g_image || !g_trace || !g_first) { perror("memory"); return 2; }
    const hle_force_ent *entry = new_entry(); if (!entry) { puts("the take-over is not in swforce, or not once"); return 1; }
    const struct side old = {"old", old_malloc_install, old_heap_owns, old_heap_live, old_heap_why, old_malloc_ue4_20, &old_entry};
    const struct side now = {"new", new_install, dm_ue_heap_owns, dm_ue_heap_live, dm_ue_heap_why, dm_ue_malloc_ue4_20, entry};
    size_t na, nb; char *la = lines_of("old", argv[1], run, &old, &na); size_t words = g_n; long took = g_took, ops = g_ops, moved = g_moved;
    uint64_t *x = g_trace; g_trace = g_first; char *lb = lines_of("new", argv[1], run, &now, &nb);
    if (words != g_n || words == WORDS) { printf("%zu words of trace, %zu now\n", words, g_n); bad = 1; }
    for (size_t i = 0; i < words && i < g_n; i++) if (x[i] != g_trace[i]) { printf("the trace differs at word %zu: %#llx, now %#llx\n", i, U(x[i]), U(g_trace[i])); bad = 1; break; }
    if (na != nb || memcmp(la, lb, na)) {
        size_t i = 0; while (la[i] && la[i] == lb[i]) i++;
        while (i && la[i - 1] != '\n') i--;
        printf("another log:\n- %.300s\n+ %.300s\n", la + i, lb + i); bad = 1;
    }
    size_t mem = count(la, "[mem]"), fatal = count(la, "FATAL"), freed = count(la, "UnmapMemory"), red = count(la, "[RED] main");
    if (took < 100 || moved < 1000 || mem < 5 || fatal < 40 || freed != (checks ? 32 : 0) || red < 1000 || count(la, "16 bytes to go (1)") != 14) { printf("too few of a kind: %ld %ld %zu %zu %zu %zu\n", took, moved, mem, fatal, freed, red); bad = 1; }
    if (!bad) printf("ue_heap: as the old C (%ld calls, %ld moves, %ld installs, %zu words, %zu bytes of log)\n", ops, moved, took, words, na);
    return bad;
}
