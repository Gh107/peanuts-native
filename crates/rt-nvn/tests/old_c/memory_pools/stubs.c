// The stand-ins nvn_pool.c and nvn_shpool.c are built with. The pool objects and their storage lie at the same addresses in every run: the log names them
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include "nvn_obj.h"
#ifdef NEW
#include "pn_nvn.h"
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
static const char *pn_env_get(const char *name) { return !strcmp(name, "DM_VK_PLACE_SHADER_POOLS") ? place : !strcmp(name, "DM_VK_SHPOOL_LOG") ? log_uses : !strcmp(name, "DM_NVN_POOLS") ? census : NULL; }
void gpb_pool_add(const void *mem, uint64_t size) { num(1); at(mem); num(size); }
#ifdef NEW
void gpb_pool_del(const void *mem, uint64_t size) { (void)size; num(2); at(mem); }
#else
void gpb_pool_del(const void *mem) { num(2); at(mem); }
#endif
void gpb_pool_need(const void *addr, uint64_t len, const char *why) { num(3); at(addr); num(len); num(strlen(why)); }
void gpb_alias_drop_pool(const void *pool) { num(4); at(pool); }
static void dm_gfx_pool_fileback(const void *mem, uint64_t size, int kind) { num(5); at(mem); num(size); num((uint64_t)kind); }
static void nvn_dirty_add_range(const void *mem, size_t size) { num(6); at(mem); num(size); }
#define nvn_dirty_remove_range(mem, ...) do { num(7); at(mem); } while (0)
static void ft_del_range(const void *mem, size_t size) { num(8); at(mem); num(size); }
static void ft_flush(const uint8_t *a, uint64_t n) { num(9); at(a); num(n); }
static int vka_mem_bounds_insert(uint64_t handle, uint64_t addr, uint64_t len, uint64_t base) { num(10); num(handle); num(addr); num(len); num(base); return 0; }
static int vka_mem_bounds_remove(uint64_t handle) { num(11); num(handle); return 0; }
static int dm_gfx_fileback_line(char *b, size_t n) { snprintf(b, n, "a line"); return 1; }
static uint64_t dm_guest_unmapped(uintptr_t a, size_t n) { (void)n; return (a >> 12) % 97 == 0; }
void dm_backtrace(uint64_t frame) { (void)frame; }
static uint8_t *vpool_reserve(pool_t *o) { num(12); at(o); if (o->size % 3 == 0) return NULL; o->vp = (void *)&storage_size; return (uint8_t *)0x220000000000ull; }   // only its address is used
static void vpool_release(pool_t *o) { num(13); at(o); o->vp = NULL; }

#ifdef NEW
static int shp_data(int k, uint64_t a, uint64_t n);
static const pool_t *forgotten;
#define pn_nvn_ft_forget_pool(o) do { forgotten = (o); if ((o)->mem && !((o)->flags & 0x200)) ft_del_range((o)->mem, (o)->size); } while (0)   // (the old C leaves a virtual pool's)
#define pn_mem_vp_reserve(o, app_pool) do { uint8_t *range = vpool_reserve(o); if (range) (o)->mem = range; } while (0)
#define pn_mem_vp_release(o) do { if ((o)->vp) vpool_release(o); } while (0)
#define USED_BY_TEXTURE(p, off, n) pn_nvn_pool_used(p, PnNvnPoolUse_Texture, off, n)
#define MAPPED(p, off, n) pn_nvn_pool_used(p, PnNvnPoolUse_Mapping, off, n)
#define TEXTURE_PLACED(a, n) shp_data(SHK_TEX, a, n)
#else
#define USED_BY_TEXTURE(p, off, n) pc_use(p, 't', off, n)
#define MAPPED(p, off, n) pc_use(p, 'm', off, n)
#define TEXTURE_PLACED(a, n) (shp_use(SHK_TEX, a, n, NULL, NULL) == 2 && !g_shp_place)
#endif
