// The stand-ins nvn_vpool.c is built with. The address ranges it reserves lie at the same addresses in every run: the log names them. The dirty tracker is the real one of the side
// link: -Wl,--wrap=mprotect
#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>
#include "nvn_obj.h"
#ifdef NEW
#include "pn_nvn.h"
#include "pn_memory.h"
#endif

#define DM_GAME_APP_POOL 0x4000000ull
#define STORAGE 0x200000000000ull
#define GAME 0x210000000000ull
#define RANGES 0x300000000000ull
enum { SLOTS = 180 };   // a reserved range is 64 GB at most
static uint8_t taken[SLOTS];
static uint64_t sum = 0xcbf29ce484222325ull;
static void num(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 0xff)) * 0x100000001b3ull; }
static void at(const void *p) { num((uint64_t)(uintptr_t)p); }
static void die(const char *why, ...) { puts(why); exit(1); }
static uint64_t below(uint64_t n);
typedef struct { const void *phys; int64_t poff, voff; uint64_t size; int32_t storage_class, reserved; } request_t; _Static_assert(sizeof(request_t) == 0x28, "NVNmappingRequest");
// A range with no access is one of the slots, free ones used again; nothing is ever mapped there. One in fifty fails
void *mmap(void *addr, size_t len, int prot, int flags, int fd, off_t offset) {
    if (addr || prot != PROT_NONE || !(flags & MAP_ANONYMOUS)) return (void *)syscall(SYS_mmap, addr, len, prot, flags, fd, offset);
    int slot = (int)below(SLOTS), tries = 0; while (taken[slot] && ++tries < SLOTS) slot = (slot + 1) % SLOTS;
    num(1); num(len);
    if (!len || taken[slot] || below(50) == 0) { errno = len ? ENOMEM : EINVAL; return MAP_FAILED; }
    taken[slot] = 1; return (void *)(RANGES + ((uint64_t)slot << 36));
}
int munmap(void *addr, size_t len) {
    uint64_t slot = ((uint64_t)(uintptr_t)addr - RANGES) >> 36;
    if ((uint64_t)(uintptr_t)addr < RANGES || slot >= SLOTS) return (int)syscall(SYS_munmap, addr, len);
    num(2); at(addr); num(len); taken[slot] = 0; return 0;
}
#define LOG(fmt, ...) fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__)   // as dm.h: the Rust part writes its lines there itself
#define NVN(name, ret, ...) static ret h_##name(__VA_ARGS__)
enum { SHK_MAP = 3 };
static void shp_bind(int k, uint64_t a, uint64_t n) { num(3); num((uint64_t)k); num(a); num(n); }
#include "tracker.h"
static void used(const void *pool, int64_t off, uint64_t n) { num(6); at(pool); num((uint64_t)off); num(n); }

#ifdef NEW
static void mapping_used(const PnNvnMemoryPool *p, enum PnNvnPoolUse kind, int64_t off, uint64_t n) {
    if (kind != PnNvnPoolUse_Mapping) abort();
    used(p, off, n);
}
#define pn_nvn_pool_used mapping_used
#define RESERVE(o) pn_mem_vp_reserve(o, DM_GAME_APP_POOL)
#define RELEASE(o) pn_mem_vp_release(o)
#else
uint8_t *vpool_reserve(pool_t *o);
void vpool_release(pool_t *o);
#define pc_use(p, kind, off, n) used(p, off, n)
#define RESERVE(o) do { uint8_t *range = vpool_reserve(o); if (range) (o)->mem = range; } while (0)   // as nvn_pool.c did
#define RELEASE(o) do { if ((o)->vp) vpool_release(o); } while (0)
#endif
