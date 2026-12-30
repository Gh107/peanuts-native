// The stand-ins nvn_program.c and nvnCommandBufferBindProgram are built with, for the C before the move and for the crate (NEW).
// Every call that leaves them goes into the check sum.
#include <pthread.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef NEW
#include "nvn_obj.h"
#include "rust_calls.h"
typedef struct { NVNbufferAddress data; const void *control; uint64_t ext; } shader_data_ext;   // both as the old C has them
typedef struct { NVNdevice *dev; const NVNshaderData *sd; int n; } prog_builder_t;
#else
#include "nvn_progsnap.h"
#endif
#ifndef PROG_MAGIC
#define PROG_MAGIC PN_NVN_PROG_MAGIC
#define PROG_SNAP_MAGIC PN_NVN_PROG_COPY_MAGIC
#endif

enum { OBJECTS = 48, SECTIONS = 40, AREAS = 40, AREA = 4096, BIG = (1 << 24) + 64 };
static prog_t objects[OBJECTS];
static uint8_t sections[SECTIONS][0x900], areas[AREAS][AREA], *big;   // control sections, code areas
static uint8_t placed[AREAS + 1], shader_pool[AREAS + 1];
static uint64_t record[64], sum;

static void mix(const void *p, size_t n) { for (const uint8_t *b = p; n--; b++) sum = (sum ^ *b) * 0x100000001b3ull; }
static void num(uint64_t v) { mix(&v, sizeof v); }
static uint64_t object_at(const void *p) { return (const prog_t *)p >= objects && (const prog_t *)p < objects + OBJECTS ? (uint64_t)((const prog_t *)p - objects) : 1000; }
static uint64_t section_at(const void *p) { const uint8_t *b = p; return !p ? 2000 : b >= sections[0] && b < sections[SECTIONS] ? (uint64_t)(b - sections[0]) : 3000; }
static int area_of(uint64_t a) { return a == (uintptr_t)big ? AREAS : a >= (uintptr_t)areas && a < (uintptr_t)(areas + AREAS) ? (int)((a - (uintptr_t)areas) / AREA) : -1; }
static uint64_t data_at(uint64_t a) { return a ? (uint64_t)(int64_t)area_of(a) : 4000; }

#define LOG(fmt, ...) fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__)   // as dm.h: the Rust part writes its lines there itself
#define ONCE_LOG(...) do { static int once_; if (!once_++) LOG("[nvn] " __VA_ARGS__); } while (0)
#define OLOG(...) ((void)0)
#define NVN(name, ret, ...) static ret h_##name(__VA_ARGS__)
#define NVN_NOPROTO NVN
#define DM_GAME_SHADER_KEY_SKIP_OFF skip_off
#define DM_GAME_SHADER_KEY_SKIP_LEN skip_len
static uint64_t skip_off, skip_len;
static pthread_mutex_t g_sub_mu = PTHREAD_MUTEX_INITIALIZER;
static const char *dump, *trace;
static const char *switch_of(const char *name) { return !strcmp(name, "DM_NVN_SHDUMP") ? dump : !strcmp(name, "DM_NVN_PROGTRACE") ? trace : NULL; }
#define pn_env_get switch_of
static void dm_backtrace(uint64_t frame) { (void)frame; num(1); }
#ifndef NEW
uint64_t nvn_new_serial(void) { static uint64_t serial; return ++serial; }
#endif
void gpb_prog_forget(const prog_t *p, uint64_t serial) { num(2); num(object_at(p)); num(serial); }
void gpb_prog_release(prog_t *p) { num(3); num(object_at(p)); num(p->serial); }
void gpb_prog_prefetch(const prog_t *p) { num(4); num(object_at(p)); num(p->serial); num(p->nstage); }
void nvn_tf_ctl_note(const uint8_t key[8], const void *control) { num(5); mix(key, 8); num(section_at(control)); }
int gpb_addr(uint64_t a, uint64_t n, void **buf, uint64_t *off) { (void)buf; (void)off; int i = area_of(a); num(6); num(n); return i >= 0 && placed[i]; }
#ifdef NEW
// an area in a shader-code pool: one of the game's
static uint8_t objects_of[AREAS][0x100];
static void pool_over(int i) {
    NVNmemoryPool *p = (NVNmemoryPool *)objects_of[i]; uint64_t before = sum; shader_pool[i] ^= 1;
    if (shader_pool[i]) {
        NVNmemoryPoolBuilder b; h_nvnMemoryPoolBuilderSetDefaults(&b); h_nvnMemoryPoolBuilderSetStorage(&b, areas[i], AREA);
        h_nvnMemoryPoolBuilderSetFlags(&b, NVN_MEMORY_POOL_FLAGS_CPU_CACHED | NVN_MEMORY_POOL_FLAGS_GPU_CACHED | NVN_MEMORY_POOL_FLAGS_SHADER_CODE); h_nvnMemoryPoolInitialize(p, &b);
    } else h_nvnMemoryPoolFinalize(p);
    sum = before;
}
void gpb_pool_add(const void *mem, uint64_t size) {} void gpb_pool_del(const void *mem, uint64_t size) {} void gpb_alias_drop_pool(const void *pool) {}
void dm_gfx_pool_fileback(const void *mem, uint64_t size, int kind) {} uint64_t dm_guest_unmapped(uintptr_t a, size_t n) { return 0; }
int vka_mem_bounds_insert(uint64_t handle, uint64_t addr, uint64_t len, uint64_t base) { return 0; } int vka_mem_bounds_remove(uint64_t handle) { return 0; }
void dm_fault_hook_register(void *hook) {} void dm_guest_write_prep_register(void *prepare) {} void dm_fault_explain_register(void *explain) {}
#else
static void pool_over(int i) { shader_pool[i] ^= 1; }
#endif
int nvn_shader_code_readable(uint64_t a, uint64_t n) { int i = area_of(a); return i >= 0 && n <= AREA && shader_pool[i]; }

// a command buffer of one record
#ifdef NEW
#define h_nvnCommandBufferBindProgram bind_program
static void bind_program(NVNcommandBuffer *none, const NVNprogram *p, int stages) {
    cmd_t c = {.recording = 1, .cur = (uint8_t *)record, .end = (uint8_t *)(record + 64)}; memset(record, 0xaa, sizeof record);
    RUST(nvnCommandBufferBindProgram)((NVNcommandBuffer *)&c, p, stages); op_hdr h; memcpy(&h, record, sizeof h); num(h.op); num(h.size - 8);
}
#endif
#define SNAP_OFF(T) ((sizeof(T) + 7) & ~(size_t)7)
#define REC(c, OP, T) ((T *)rec((c), (OP), sizeof(T)))
static void *rec(NVNcommandBuffer *c, uint32_t op, size_t payload) { (void)c; num(op); num(payload); memset(record, 0, sizeof record); return record + 1; }

#ifdef NEW
#define KEY_READY(p, st) pn_nvn_prog_key_ready(p, st)
#define KEYS_SET(p, key, ok) pn_nvn_prog_set(p, false, (const uint8_t (*)[8])key, ok)
#define CTL_LENS pn_nvn_ctl_lens
#else
#define KEY_READY(p, st) prog_key_ready(p, st)
#define KEYS_SET(p, key, ok) nvn_prog_keys_set(p, (const uint8_t (*)[8])key, ok)
#define CTL_LENS nvn_ctl_lens
// two rules were Rust already
const void *pn_pso_prog_id(uint64_t serial) { return (const void *)(uintptr_t)(serial + 2); }
_Bool pn_pso_prog_may_drop(const void *owner, const void *p) { return !owner || owner == p; }
typedef struct { uint64_t ctx[16]; } plat_sha256_t;
typedef struct plat_ptrmap plat_ptrmap_t;
void plat_ptrmap_set(plat_ptrmap_t *m, const void *k, void *v);
static void die(const char *why) { puts(why); exit(1); }
#endif
