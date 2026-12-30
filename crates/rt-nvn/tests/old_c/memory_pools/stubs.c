// The stand-ins nvn_pool.c and nvn_shpool.c are built with. What the crate calls inside (the textures that wait for a flush, the dirty pages) is in sets of its own. The pool objects and their storage lie at the same addresses in every run: the log names them
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>
#include "nvn_obj.h"
#ifdef NEW
#include "rust_calls.h"
#include "pn_memory.h"
#else
#include "nvn_shpcache.h"
#endif

enum { OBJECTS = 1400 };
#define STORAGE 0x200000000000ull
#define GAME 0x210000000000ull
static uint64_t storage_size;
static uint64_t sum = 0xcbf29ce484222325ull;
static void num(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 0xff)) * 0x100000001b3ull; }
static void at(const void *p) { num((uint64_t)(uintptr_t)p); }
static void die(const char *why) { puts(why); exit(1); }
#define LOG(fmt, ...) fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__)   // as dm.h: the Rust part writes its lines there itself
#define OLOG(...) ((void)0)
#define ONCE_LOG(...) do { static int once_; if (!once_++) LOG("[nvn] " __VA_ARGS__); } while (0)
#define NVN(name, ret, ...) static ret h_##name(__VA_ARGS__)
#define NVN_NOPROTO NVN
#define NVN_SHARED NVN
static const char *place, *log_uses, *census;
#define pn_env_get switch_of
static const char *switch_of(const char *name) { return !strcmp(name, "DM_VK_PLACE_SHADER_POOLS") ? place : !strcmp(name, "DM_VK_SHPOOL_LOG") ? log_uses : !strcmp(name, "DM_NVN_POOLS") ? census : NULL; }
void gpb_pool_add(const void *mem, uint64_t size) { num(1); at(mem); num(size); }
#ifdef NEW
// a pool ends in this order: its pages are no longer watched, the replay lets its memory go, its textures wait for no flush, its aliases go
int nvn_ft_tracked(uint64_t serial);
static const NVNmemoryPool *ending; static uint8_t tracked[OBJECTS];
static uint64_t serial_of(const void *pool) { return 1 + ((uint64_t)(uintptr_t)pool - GAME) / sizeof(NVNmemoryPool); }
static void track(const pool_t *o) {   // a texture the CPU fills in place
    tex_t t = {.magic = MAGIC('T', 'E', 'X', 0), .serial = serial_of(o), .mem = o->mem, .pool = o}; t.d.target = NVN_TEXTURE_TARGET_2D; t.L.size = 512;
    test_flush_track(&t); tracked[t.serial - 1] = (uint8_t)nvn_ft_tracked(t.serial);
}
void gpb_pool_del(const void *mem, uint64_t size) {
    (void)size; num(2); at(mem);
    if (pn_mem_dirty_span(mem, 1) || nvn_ft_tracked(serial_of(ending)) != tracked[serial_of(ending) - 1]) die("a pool ended in another order");
}
#else
void gpb_pool_del(const void *mem) { num(2); at(mem); }
#endif
void gpb_pool_need(const void *addr, uint64_t len, const char *why) { num(3); at(addr); num(len); num(strlen(why)); }
void gpb_alias_drop_pool(const void *pool) {
    num(4); at(pool);
#ifdef NEW
    if (nvn_ft_tracked(serial_of(pool))) die("a pool ended and its texture still waits for a flush");
#endif
}
static void dm_gfx_pool_fileback(const void *mem, uint64_t size, int kind) { num(5); at(mem); num(size); num((uint64_t)kind); }
static void nvn_dirty_add_range(const void *mem, size_t size) { (void)mem; (void)size; }
#define nvn_dirty_remove_range(mem, ...) ((void)0)
static void ft_del_range(const void *mem, size_t size) { (void)mem; (void)size; }
static void ft_flush(const uint8_t *a, uint64_t n) { (void)a; (void)n; }
static int vka_mem_bounds_insert(uint64_t handle, uint64_t addr, uint64_t len, uint64_t base) { num(10); num(handle); num(addr); num(len); num(base); return 0; }
static int vka_mem_bounds_remove(uint64_t handle) { num(11); num(handle); return 0; }
static int dm_gfx_fileback_line(char *b, size_t n) { snprintf(b, n, "a line"); return 1; }
static uint64_t dm_guest_unmapped(uintptr_t a, size_t n) { (void)n; return (a >> 12) % 97 == 0; }
void dm_backtrace(uint64_t frame) { (void)frame; }
#ifdef NEW
// a virtual pool's range: only its address is used (the set virtual_pools has what lies in it)
void *mmap(void *addr, size_t len, int prot, int flags, int fd, off_t offset) { return addr || prot != PROT_NONE ? (void *)syscall(SYS_mmap, addr, len, prot, flags, fd, offset) : (void *)0x220000000000ull; }
int munmap(void *addr, size_t len) { return (uint64_t)(uintptr_t)addr >> 40 == 0x22 ? 0 : (int)syscall(SYS_munmap, addr, len); }
int nvn_tex_follow(void) { return 1; } void gpb_tex_flushed(const tex_t *t) { tracked[t->serial - 1] = 0; }
void dm_fault_hook_register(void *hook) {} void dm_guest_write_prep_register(void *prepare) {} void dm_fault_explain_register(void *explain) {}
#define USED_BY_TEXTURE(p, off, n) test_pool_used(p, 0, off, n)
#define MAPPED(p, off, n) test_pool_used(p, 1, off, n)
enum { SHK_TEX = 2, SHK_N = 15 };
#define TEXTURE_PLACED(a, n) test_is_data(SHK_TEX, a, n)
#define nvn_shader_code_readable test_code_readable
#define shp_report test_pool_report
#define shp_bind test_name
#define shp_skip test_names_code
#define pc_log test_pool_census
#else
static uint8_t *vpool_reserve(pool_t *o) { o->vp = (void *)&storage_size; return (uint8_t *)0x220000000000ull; }   // only its address is used
static void vpool_release(pool_t *o) { o->vp = NULL; }
#define USED_BY_TEXTURE(p, off, n) pc_use(p, 't', off, n)
#define MAPPED(p, off, n) pc_use(p, 'm', off, n)
#define TEXTURE_PLACED(a, n) (shp_use(SHK_TEX, a, n, NULL, NULL) == 2 && !g_shp_place)
#endif
