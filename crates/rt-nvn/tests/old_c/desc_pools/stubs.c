// The stand-ins nvn_dpool.c is built with. The old C's tables are the header it had before its ranges were Rust (old_nvn_dpool.h)
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn_obj.h"
#ifdef NEW
#include "rust_calls.h"
#define h_nvnTexturePoolGetSize RUST(nvnTexturePoolGetSize)
#define h_nvnTexturePoolGetMemoryOffset RUST(nvnTexturePoolGetMemoryOffset)
#define h_nvnSamplerPoolGetSize RUST(nvnSamplerPoolGetSize)
#define h_nvnSamplerPoolGetMemoryOffset RUST(nvnSamplerPoolGetMemoryOffset)
#else
#include "old_nvn_dpool.h"
typedef nvn_dpool_tab PnDescPools;
typedef struct { int id, why, small; } PnDescId;
enum { PnDescIdWhy_Placed, PnDescIdWhy_Reserved, PnDescIdWhy_GivenUp, PnDescIdWhy_NeverPlaced };
#define PN_MEM_DP_SLOTS NVN_NDPOOL
#define PN_MEM_DP_TEX_IDS NVN_DPOOL_TEX_IDS
#define PN_MEM_DP_RESERVED NVN_DPOOL_RESERVED
#define pn_mem_dp_add nvn_dpool_add2
#define pn_mem_dp_live nvn_dpool_live
#define pn_mem_dp_slot nvn_dpool_slot
#define pn_mem_dp_release nvn_dpool_release
static PnDescId pn_mem_dp_id(PnDescPools *t, const void *pool, int id) { PnDescId r; r.id = nvn_dpool_id(t, pool, id, &r.why, &r.small); return r; }
static void pn_mem_dp_put(PnDescPools *t, const void *pool, int base) { if (t->n < NVN_NDPOOL) t->e[t->n++] = (nvn_dpool_ent){.pool = pool, .base = base, .lo = base}; }
#endif

static uint64_t sum = 0xcbf29ce484222325ull;
static void num(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 0xff)) * 0x100000001b3ull; }
#define LOG(fmt, ...) fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__)   // as dm.h: the Rust part writes its lines there itself
#define OLOG(...) ((void)0)
#define NVN(name, ret, ...) static ret h_##name(__VA_ARGS__)
static const char *range;
static const char *pn_env_get(const char *name) { (void)name; return range; }
void gpb_set_tex_pool_n(int n) { num(1); num((uint64_t)n); }
static uint64_t registered;
void gpb_reg_tex(int id, const tex_t *t, const view_t *v) { (void)t; (void)v; num(2); num((uint64_t)id); registered++; }
void gpb_reg_image(int id, const tex_t *t, const view_t *v) { (void)t; (void)v; num(3); num((uint64_t)id); registered++; }
void gpb_reg_samp(int id, const samp_par *p) { (void)p; num(4); num((uint64_t)id); registered++; }
