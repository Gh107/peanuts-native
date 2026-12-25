// The stand-ins nvn_record.c and nvn_cmdmem.c are built with. The game's objects, its command memory and what the host lends (__wrap_malloc) lie at the same addresses in
// every run: the records name them
// link: -Wl,--wrap=malloc
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <ucontext.h>
#include "nvn_protos.h"
#include "nvn_tex.h"
#include "nvn_obj.h"
#ifdef NEW
#include "pn_nvn.h"
#include "pn_scheduler.h"
#else
#include "old_nvn_cmdarena.h"
#include "nvn_progsnap.h"
typedef nvn_cmdarena PnCmdRooms;
// a copied record's pointers into the source's payload, moved to its own; the old C left them (generate.py record)
static void carried(uint32_t op, uint8_t *to, const uint8_t *from, size_t size) {
    size_t at[9] = {0}; int n = 0;
    if (op == OP_SET_RT) { for (; n < 8; n++) at[n] = offsetof(p_set_rt, color) + 8 * (size_t)n; at[n++] = offsetof(p_set_rt, depth); }
    else if (op == OP_COPY_B2T || op == OP_COPY_T2B) at[n++] = offsetof(p_copy_b2t, tex);
    else if (op == OP_COPY_T2T) { at[n++] = offsetof(p_copy_t2t, src); at[n++] = offsetof(p_copy_t2t, dst); }
    else if (op == OP_CLEAR_TEX) at[n++] = offsetof(p_clear_tex, tex);
    else if (op == OP_DLSS) for (; n < DLSS_TEXTURES; n++) at[n] = offsetof(p_dlss, tex) + 8 * (size_t)n;
    for (int i = 0; i < n; i++) { uint64_t *name = (uint64_t *)(to + at[i]), in = *name - (uint64_t)(uintptr_t)from; if (in < size) *name = (uint64_t)(uintptr_t)to + in; }
}
static uint8_t *pn_mem_cmd_room(PnCmdRooms *r, size_t size) { return nvn_cmdarena_take(r, nvn_cmdarena_lane_pick(r), size); }
static uint8_t *pn_mem_cmd_room_in(PnCmdRooms *r, uint8_t *chunk, size_t len, size_t size) { int lane = nvn_cmdarena_lane_pick(r); nvn_cmdarena_add(r, lane, chunk, len); return nvn_cmdarena_take(r, lane, size); }
#define pn_mem_cmd_room_end nvn_cmdarena_end
static uint8_t *pn_mem_cmd_room_reopen(PnCmdRooms *r, uint8_t *at, size_t size) { int lane = nvn_cmdarena_lane_at(r, at); return lane < 0 ? NULL : nvn_cmdarena_take(r, lane, size); }
#endif

#define GUEST 0x200000000000ull
#define LENT 0x300000000000ull
#define GAME 0x210000000000ull
enum { GUEST_SIZE = 8 << 20, SEGMENT = 256 << 10 };
static uint64_t sum = 0xcbf29ce484222325ull, lent_bytes, steps, frame;
static void num(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 0xff)) * 0x100000001b3ull; }
static void at(const void *p) { num((uint64_t)(uintptr_t)p); }
static void mix(const void *p, size_t n) { for (const uint8_t *b = p; n--; b++) sum = (sum ^ *b) * 0x100000001b3ull; }
static _Noreturn void die(const char *fmt, ...) { puts(fmt); exit(1); }
void *__real_malloc(size_t n);
void *__wrap_malloc(size_t n) {
    if (n < SEGMENT) return __real_malloc(n);
    void *p = (void *)(LENT + lent_bytes); lent_bytes += (n + 0xffff) & ~(size_t)0xffff; memset(p, 0xaa, n); num(n); return p;
}
#define LOG(fmt, ...) fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__)   // as dm.h: the Rust part writes its lines there itself
#define ONCE_LOG(...) do { static int once_; if (!once_++) LOG("[nvn] " __VA_ARGS__); } while (0)
typedef struct { const char *name; void *fn; } nvn_impl;
#define PLAT_TABLE(name) __attribute__((used, section(#name)))
#define B(x) ((x) & 0xff)
#define CTX(t) ((const tex_t *)(t))
#define CB(c) ((cmd_t *)(c))
static const char *env[8];   // NAME=value
static const char *pn_env_get(const char *name) { size_t n = strlen(name); for (int i = 0; i < 8; i++) if (env[i] && !strncmp(env[i], name, n) && env[i][n] == '=') return env[i] + n + 1; return NULL; }
static int render_cond;
#define DM_GAME_RENDER_COND render_cond
uint64_t dm_nvn_frame_count(void) { return frame; }
#define dm_ue_malloc_ue4_20() 0
static uint64_t dm_guest_unmapped(uintptr_t a, size_t n) { (void)a; (void)n; return 0; }
static void dm_guest_write_prepare(const void *p, size_t n) { (void)p; (void)n; }
void gpb_pool_need(const void *p, uint64_t n, const char *why) { num(1); at(p); num(n); mix(why, strlen(why)); }

// a code address of the game is its module's start: the two builds have the call at another place
typedef struct { const char *name; uint8_t *base; } module_t;
static module_t *module_of(void *p) { static module_t m = {"main"}; m.base = p; return p ? &m : NULL; }
#define PLAT_UC_PC(uc) (*(uint64_t *)&(uc)->uc_mcontext)
#define PLAT_UC_LR(uc) PLAT_UC_PC(uc)
static int plat_mem_read(uint64_t a, uint32_t *out, size_t n) { (void)a; (void)out; (void)n; return 1; }
static void dm_fault_hook_register(int (*hook)(void *, int, void *)) { (void)hook; }

// the descriptor pools' bases: the odd ones have one
enum { POOLS = 8 };
static int base_of(int k, int texture) { return k & 1 ? 256 * k + 4096 * texture : 0; }
#ifdef NEW
#define NAMED pn_nvn_shp_live
#else
#define NAMED g_shp_n
_Atomic int g_shp_n;
typedef struct { int texture; } PnDescPools;
static PnDescPools g_tpt = {1}, g_spt = {0};
static int dpool_base(PnDescPools *t, const void *pool);
static const prog_snap_t *pk_bind_snap(const prog_t *g, uint8_t key[6][8], uint8_t *ok) { (void)g; (void)key; (void)ok; die("programs has the initialized ones"); }
static bool pn_sched_report_value_ts(const char *e) { return e && atoi(e) != 0; }
#endif
void shp_bind_slow(int k, uint64_t a, uint64_t n) { num(2); num((uint64_t)k); num(a); num(n); }
