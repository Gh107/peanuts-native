// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Stand-ins for what the transform feedback bookkeeping of vka_tf.c used, and the inputs tests/tf_state.rs repeats (generate.py)
#include <stdint.h>
#include <stdio.h>
#include <string.h>
typedef uint64_t VkDeviceSize;
typedef struct { uint64_t srcOffset, dstOffset, size; } VkBufferCopy;
typedef int VkBuffer, VkCommandBuffer;
typedef struct { uint64_t key; } vka_shader;
typedef struct { uint16_t stride[4]; } vka_tf_layout;
typedef struct { int prim, count, instances; uint64_t ind, mdi_cnt; } p_draw, p_draw_idx;
typedef struct { struct { uint64_t addr, size; } tf[4]; } vka_dstate;
typedef struct { int what; uint64_t ctl; } p_tf_state;
typedef struct { VkBuffer buf; uint64_t off; void *ptr; } vka_span;
enum { VKA_NSTAGE = 8, NPEND = 64, PN_RG_END_TF = 0 };
enum { NVN_DRAW_PRIMITIVE_POINTS = 1, NVN_DRAW_PRIMITIVE_LINES, NVN_DRAW_PRIMITIVE_TRIANGLES };
#define VRED_ONCE(...) ((void)0)
#define VLOG(...) ((void)0)
static struct { int xfb; } V = {1};
static struct { int buf; uint64_t size, used; } g_ch[1];
static struct { int ch; uint64_t off, len, dst; } g_pend[NPEND];
static int g_npend;
static uint64_t g_max_size;
static vka_tf_layout g_layout;
static uint8_t g_words[32];
static int g_control;
static vka_shader *variant(vka_shader *s, const vka_tf_layout **l) { *l = &g_layout; return s; }
static int stage_fits(uint64_t n) { (void)n; return 0; }
static int stage_get(uint64_t n) { (void)n; return 0; }
static void vka_rp_end_why(int why) { (void)why; }
static int vka_rp_cb(void) { return 1; }
static int end_run(const void *a) { (void)a; return 1; }
static int vka_enc_call(int (*f)(const void *), const void *a, size_t n) { (void)n; return f(a); }
static uint64_t vka_gpu_addr_run(uint64_t a, uint64_t n, VkBuffer *b, uint64_t *o) { (void)a; *b = 0; *o = 0; return n; }
static int vka_scratch(uint64_t n, int align, vka_span *s) { (void)n; (void)align; *s = (vka_span){0, 0, g_words}; return 1; }
static void copied(VkCommandBuffer cb, VkBuffer s, VkBuffer d, int n, const VkBufferCopy *c) { (void)cb; (void)s; (void)d; (void)n; (void)c; g_control = 1; }
static struct { void (*vkCmdCopyBuffer)(VkCommandBuffer, VkBuffer, VkBuffer, int, const VkBufferCopy *); } vk = {copied};
static void vka_shadow_note_write(uint64_t a, uint64_t n) { (void)a; (void)n; }
static int g_tf_defer_bar, g_tf_bar_owed;
static void tf_copy_barrier(VkCommandBuffer cb) { (void)cb; }
// THE C OF BASE
static uint64_t g_seed = 0x9e3779b97f4a7c15u, g_sum = 0xcbf29ce484222325u;
static uint64_t below(uint64_t n) { g_seed ^= g_seed << 13; g_seed ^= g_seed >> 7; g_seed ^= g_seed << 17; return g_seed % n; }
static void add(uint64_t v) { g_sum = (g_sum ^ v) * 0x100000001b3u; }
int main(void) {
    for (int line = 0; line < 64; line++) {
        for (int i = 0; i < 4096; i++) {
            uint64_t op = below(8);
            if (op < 4) {
                p_tf_state s = {(int)op, below(20) * 32};
                g_control = 0;
                vka_tf_state(&s, 1);
                add((uint64_t)g_control);
                if (g_control) for (int k = 0; k < 8; k++) { uint32_t w; memcpy(&w, g_words + 4 * k, 4); add(w); }
                continue;
            }
            vka_dstate d;
            for (int b = 0; b < 4; b++) {
                g_layout.stride[b] = (uint16_t)(below(2) ? 1 + below(600) : 0);
                d.tf[b].addr = below(64) ? 0x1000 + below(1u << 30) : 0;
                d.tf[b].size = below(64) ? below(1u << (8 + below(24))) : 0;
            }
            p_draw w = {.prim = 1 + (int)below(3), .count = (int)(below(16) ? below(5000) : 0x7fffffff - below(8)), .instances = (int)(below(16) ? below(4) : 0x7fffffff) - 1};
            g_max_size = below(8) ? 1u << 28 : 1u << 14;
            vka_shader sh = {7}, *stages[VKA_NSTAGE] = {&sh};
            g_ch[0].used = 0;
            g_npend = 0;
            int made = vka_tf_capture(stages, &d, &w, NULL) != NULL;
            add((uint64_t)made);
            if (!made) continue;
            A.on = 2;
            add(A.verts);
            add(A.end);
            for (int b = 0; b < 4; b++) if (A.mask >> b & 1) { add(A.off[b]); add(A.len[b]); add(A.dst[b]); }
            vka_tf_end(1);
        }
        printf("%016llx\n", (unsigned long long)g_sum);
    }
}
