// The stand-ins the flush-tracked textures of nvn_texture.c are built with
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn_obj.h"
#ifdef NEW
#include "rust_calls.h"
#define ft_add test_flush_track
#define ft_flush test_flushed
#define ft_del test_flush_forget
#define END(o) test_flush_forget_pool(o)
#else
#define END(o) ft_del_range((o)->mem, (o)->size)

// The index over them was Rust already: every texture is tested instead, which finds the same, highest position first
typedef struct { uint64_t lo, hi; } span_t;
typedef struct { span_t s[4096]; uint32_t found[4096]; size_t n; } PnNvnFlushIndex;
static PnNvnFlushIndex *pn_mem_fi_new(void) { return calloc(1, sizeof(PnNvnFlushIndex)); }
static void pn_mem_fi_add(PnNvnFlushIndex *x, uint64_t mem, uint64_t size) { x->s[x->n++] = (span_t){mem, mem + size}; }
static void pn_mem_fi_remove(PnNvnFlushIndex *x, size_t i) { x->s[i] = x->s[--x->n]; }
static const uint32_t *pn_mem_fi_find(PnNvnFlushIndex *x, uint64_t a, uint64_t b, size_t *n) {
    *n = 0; if (x) for (size_t i = x->n; i-- > 0;) if (x->s[i].lo < b && a < x->s[i].hi) x->found[(*n)++] = (uint32_t)i;
    return x ? x->found : NULL;
}
typedef PnNvnFlushIndex PnFlushIndex;
#endif

static uint64_t sum = 0xcbf29ce484222325ull;
static void num(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 0xff)) * 0x100000001b3ull; }
static _Noreturn void die(const char *why) { puts(why); exit(1); }
#undef DM_GAME_TEX_FLUSH_UPLOAD
#define DM_GAME_TEX_FLUSH_UPLOAD uploads
static int uploads, follow;
int nvn_tex_follow(void) { return follow; }
static uint64_t seen[4];
void gpb_tex_cpu_written(const tex_t *t) { num(1); num(t->serial); num((uint64_t)(uintptr_t)t->mem); num(t->L.size); seen[0]++; }
void gpb_tex_flushed(const tex_t *t) { num(2); num(t->serial); num((uint64_t)(uintptr_t)t->mem); num(t->L.size); seen[1]++; }
