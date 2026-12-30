// The stand-ins nvn_cmdmem.c is built with. What the host lends lies at the same addresses in every run (__wrap_malloc): the records name them
// link: -Wl,--wrap=malloc
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <ucontext.h>
#include "nvn_obj.h"
#ifdef NEW
#include "rust_calls.h"
#else
#include "old_nvn_cmdarena.h"
typedef nvn_cmdarena PnCmdRooms;
static uint8_t *pn_mem_cmd_room(PnCmdRooms *r, size_t size) { return nvn_cmdarena_take(r, nvn_cmdarena_lane_pick(r), size); }
static uint8_t *pn_mem_cmd_room_in(PnCmdRooms *r, uint8_t *chunk, size_t len, size_t size) { int lane = nvn_cmdarena_lane_pick(r); nvn_cmdarena_add(r, lane, chunk, len); return nvn_cmdarena_take(r, lane, size); }
#define pn_mem_cmd_room_end nvn_cmdarena_end
static uint8_t *pn_mem_cmd_room_reopen(PnCmdRooms *r, uint8_t *at, size_t size) { int lane = nvn_cmdarena_lane_at(r, at); return lane < 0 ? NULL : nvn_cmdarena_take(r, lane, size); }
#endif

#define GUEST 0x200000000000ull
#define LENT 0x300000000000ull
#define GAME 0x210000000000ull
enum { GUEST_SIZE = 4 << 20, SEGMENT = 256 << 10 };
static uint64_t sum = 0xcbf29ce484222325ull, lent_bytes, steps, frame;
static void num(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 0xff)) * 0x100000001b3ull; }
static void at(const void *p) { num((uint64_t)(uintptr_t)p); }
static void finish(void);
static _Noreturn void die(const char *fmt, unsigned mb) { fprintf(stderr, "[dm] FATAL "); fprintf(stderr, fmt, mb); fputc('\n', stderr); finish(); exit(0); }   // a run may end at the cap
#ifdef NEW
void abort(void) { finish(); exit(0); }
#endif
void *__real_malloc(size_t n);
void *__wrap_malloc(size_t n) {
    if (n < SEGMENT) return __real_malloc(n);
    void *p = (void *)(LENT + lent_bytes); lent_bytes += (n + 0xffff) & ~(size_t)0xffff; num(n); return p;
}
#define LOG(fmt, ...) fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__)   // as dm.h: the Rust part writes its lines there itself
#define NVN(name, ret, ...) static ret h_##name(__VA_ARGS__)
#define NVN_NOPROTO NVN
#define B(x) ((x) & 0xff)
#define CB(c) ((cmd_t *)(c))
#define OP_RESERVE 16
static const char *stat_env, *log_env;
#define pn_env_get switch_of
static const char *switch_of(const char *name) { return !strcmp(name, "DM_NVN_CMDSTAT") ? stat_env : !strcmp(name, "DM_NVN_CBLOG") ? log_env : NULL; }
static int ue4_20;
static int dm_ue_malloc_ue4_20(void) { return ue4_20; }
static uint64_t dm_guest_unmapped(uintptr_t a, size_t n) { return a < GUEST + GUEST_SIZE && a + n > GUEST + GUEST_SIZE - 0x1000; }   // the guest's last page
static void dm_guest_write_prepare(const void *p, size_t n) { num(1); at(p); num(n); }
#ifdef NEW
#define cs_dump() test_frame(frame)
#else
uint64_t dm_nvn_frame_count(void) { return frame; }
extern int g_cs_on;
void cs_op(uint32_t op, uint32_t size);
uint8_t *cmd_alloc_keep(cmd_t *o, uint32_t size, uint32_t keep);
#define shp_bind(...) ((void)0)
static inline void put_hdr(uint8_t *p, uint32_t op, uint32_t size) { op_hdr h = {op, size}; memcpy(p, &h, sizeof h); if (op && g_cs_on) cs_op(op, size); }   // both as nvn_internal.h has them
static inline uint8_t *cmd_alloc(cmd_t *o, uint32_t size) { return cmd_alloc_keep(o, size, OP_RESERVE); }
#endif

typedef struct { char name[16]; uint8_t *base; } module_t;
static module_t *module_of(const void *p) { static module_t m = {"main"}; m.base = (uint8_t *)p - 0x40; return &m; }
#define PLAT_UC_PC(uc) (*(uint64_t *)&(uc)->uc_mcontext)
#define PLAT_UC_LR(uc) PLAT_UC_PC(uc)
static int plat_mem_read(uint64_t a, void *out, size_t n) { (void)a; (void)out; (void)n; return 1; }
static void dm_fault_hook_register(int (*hook)(void *, int, void *)) { (void)hook; }   // a callback that calls a null function: cmd_memory.rs' own tests
