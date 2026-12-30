// The stand-ins nvn_texture.c's writes are built with. The old C was linked with the block-linear copies of rt-texture; here they are written out plainly
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn.h"
#include "nvn_tex.h"
#ifdef NEW
#include "nvn_obj.h"
#include "rust_calls.h"
#endif

static uint64_t sum = 0xcbf29ce484222325ull;
static void num(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 0xff)) * 0x100000001b3ull; }
static void mix(const void *p, size_t n) { const uint8_t *b = p; uint64_t w; for (; n >= 8; b += 8, n -= 8) { memcpy(&w, b, 8); sum = (sum ^ w) * 0x100000001b3ull; sum ^= sum >> 29; } while (n--) num(*b++); }
static _Noreturn void die(const char *why) { puts(why); exit(1); }
#define LOG(fmt, ...) fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__)   // as dm.h: the Rust part writes its lines there itself
#define ONCE_LOG(...) do { static int once_; if (!once_++) LOG("[nvn] " __VA_ARGS__); } while (0)
#define CTX(t) ((const tex_t *)(t))
#ifndef NEW
typedef struct { uint32_t magic; nvn_texdesc d; nvn_texlayout L; uint8_t *mem; } tex_t;
typedef struct { uint8_t set_levels : 1, set_layers : 1; uint8_t base_level; uint16_t min_layer; } view_t;
#endif
static uint8_t *storage, *source; enum { STORAGE = 1 << 20 };
static void dm_guest_write_prepare(void *p, size_t n) { num(1); num((uint64_t)((uint8_t *)p - storage)); num(n); }
static void gpb_tex_cpu_written(const tex_t *t) { (void)t; num(2); }
static void gpb_tex_write_region(const tex_t *t, unsigned level, unsigned layer0, const NVNcopyRegion *r, const uint8_t *src, size_t row, size_t img) {
    (void)t; num(3); num(level); num(layer0); mix(r, sizeof *r); num((uint64_t)(src - source)); num(row); num(img);
}
static int is_switch2;
#ifdef NEW
#define LAYOUT(d, l) pn_tex_layout(d, is_switch2, l)
#define write_texels(t, v, region, from, row, image) RUST(nvnTextureWriteTexelsStrided)((const NVNtexture *)(t), (const NVNtextureView *)(v), region, from, (ptrdiff_t)(row), (ptrdiff_t)(image))
#else
static const char *pn_env_get(const char *name) { (void)name; return NULL; }
#define LAYOUT(d, l) nvn_tex_layout(d, l)
typedef struct { uint64_t base; uint32_t bpb, row_bytes, rows, slices, gobs, th, td; } PnTiledLevel;
static uint64_t nvn_bl_offset(uint32_t x, uint32_t y, uint32_t z, uint32_t row_bytes, uint32_t rows, uint32_t th, uint32_t td) {
    uint64_t gobs = (row_bytes + 63) / 64, block = 512ull << (th + td), across = (rows + (8u << th) - 1) / (8u << th);
    uint64_t in = (x & 15) + (x >> 4 & 1) * (is_switch2 ? 64 : 32) + (x >> 5 & 1) * 256 + (y & 1) * 16 + (y >> 1 & 1) * (is_switch2 ? 32 : 64) + (y >> 2 & 1) * 128;
    return (z >> td) * gobs * across * block + ((uint64_t)(z & ((1u << td) - 1)) << th) * 512 + (y >> (3 + th)) * gobs * block + (y >> 3 & ((1u << th) - 1)) * 512 + x / 64 * block + in;
}
static PnTiledLevel pn_tex_tiled_level(PnTiledLevel l, int target, uint32_t w, uint32_t h, uint32_t depth, uint32_t level, int bw, int bh) {
    w = w >> level ? w >> level : 1; h = h >> level ? h >> level : 1; depth = depth >> level ? depth >> level : 1;
    l.row_bytes = (w + (uint32_t)bw - 1) / (uint32_t)bw * l.bpb; l.rows = target == 0 || target == 3 ? 1 : (h + (uint32_t)bh - 1) / (uint32_t)bh; l.slices = target == 2 ? depth : 1;
    if (l.gobs < (l.row_bytes + 63) / 64) l.gobs = (l.row_bytes + 63) / 64;
    return l;
}
static int pn_tex_move_tiled(PnTiledLevel l, uint8_t *tiled, uint8_t *linear, size_t pitch, bool decode, uint32_t first, uint32_t end) {
    if (!l.bpb || !tiled || pitch < l.row_bytes) return -1;
    for (uint32_t z = 0; z < l.slices; z++) for (uint32_t y = first; y < l.rows && y < end; y++) for (uint32_t x = 0; x < l.row_bytes; x++) {
        uint8_t *a = tiled + l.base + nvn_bl_offset(x, y, z, l.gobs * 64, l.rows, l.th, l.td), *b = linear + ((size_t)z * l.rows + y) * pitch + x;
        if (decode) *b = *a; else *a = *b;
    }
    return 0;
}
static int pn_tex_tiled_bands(PnTiledLevel l, uint32_t *rows, uint64_t *bytes) { (void)l; (void)rows; (void)bytes; return -1; }
#endif
