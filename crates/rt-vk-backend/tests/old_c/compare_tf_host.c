// SPDX-License-Identifier: GPL-3.0-only
// Transform feedback's recording and its capture variants (src/diag/host/tf.rs), on a made-up Vulkan and replay: prints each call with what it is given, and
// what the replay gets. tests/test_tf_host_old_c.py compares their sums with tf_host_sums.txt, which has what the C (archive/c-reference) made.
// Usage: compare_tf_host <n>: the draws, states and shaders of random order n; the n-th call that creates something fails, the encoder, the pass that goes on
// past an End, virtual pools and small limits come from n. -1: no extension, -2: more shaders than are captured.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan_core.h>
#include "pn_pso.h"
#include "pn_rendergraph.h"
#include "pn_vk_backend.h"
#include "../../../../engine/gfx/nvn/dmsh_abi_vk.h"
#include "../../../../engine/gfx/vk_android/vka_selftest_spv.h"
// The draws' and the state's records (engine/gfx/nvn/ir/nvn_ir_gen.h)
typedef struct { int32_t prim, first, count, instances, base_instance; uint64_t ind, mdi_cnt; int32_t mdi_i; uint16_t mdi_n, mdi_stride; } p_draw;
typedef struct { int32_t prim, itype, count, base_vertex, base_instance, instances; uint64_t ibuf, ind, mdi_cnt; int32_t mdi_i; uint16_t mdi_n, mdi_stride; } p_draw_idx;
typedef struct { int32_t what, pad; uint64_t ctl; } p_tf_state;
typedef PnVkbReplayShader shader;
void nvn_tf_ctl_note(const uint8_t key[8], const void *control);
shader *vka_tf_capture(shader *const sh[8], const PnVkbState *d, const p_draw *dw, const p_draw_idx *di);
void vka_tf_begin(VkCommandBuffer cb);
void vka_tf_end(VkCommandBuffer cb);
void vka_tf_flush(VkCommandBuffer cb);
void vka_tf_state(const p_tf_state *s, VkCommandBuffer cb);
uint32_t *vka_tf_words(uint64_t key, const uint32_t *w, size_t nw, size_t *on);
int vka_tf_is_variant(const shader *v);
int vka_tf_layout_of(const shader *v, PnTfLayout *l);
shader *vka_tf_learned(shader *s, const PnTfLayout *l);
int vka_tf_noted(const shader *s);
int vka_tf_blocked(const PnVkbState *d, const PnVkbRes *r, int n, int pool, const p_draw_idx *di, int written);
extern PnRgTfQueue vka_tf_q;

#define SAY(...) printf(__VA_ARGS__)
#define N(h) ((unsigned long long)(uintptr_t)(h))
#define CMD ((VkCommandBuffer)3)
static int run, made;
static uint64_t seed, handles = 0x100;
static uint64_t below(uint64_t n) {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    return seed % n;
}
static VkResult create(const char *what, uint64_t *out) {
    if (++made == run) {
        SAY("%s fails\n", what);
        return VK_ERROR_OUT_OF_HOST_MEMORY;
    }
    if (out) *out = ++handles;
    SAY("%s %llx\n", what, out ? (unsigned long long)*out : 0);
    return VK_SUCCESS;
}
static VkResult buffer(VkDevice d, const VkBufferCreateInfo *i, const VkAllocationCallbacks *a, VkBuffer *o) {
    SAY("buffer: %llx, flags %x, %llu bytes, usage %x, sharing %d\n", N(d), i->flags, (unsigned long long)i->size, i->usage, i->sharingMode);
    return create("buffer", (uint64_t *)o);
}
static void requirements(VkDevice d, VkBuffer b, VkMemoryRequirements *o) { *o = (VkMemoryRequirements){4096 * (N(b) & 15), 4096, 0x5}; }
static VkResult allocate(VkDevice d, const VkMemoryAllocateInfo *i, const VkAllocationCallbacks *a, VkDeviceMemory *o) {
    SAY("memory: %llu of type %u\n", (unsigned long long)i->allocationSize, i->memoryTypeIndex);
    return create("memory", (uint64_t *)o);
}
static VkResult bind(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize at) {
    SAY("bind: %llx to %llx + %llu\n", N(b), N(m), (unsigned long long)at);
    return create("bind", NULL);
}
static void drop_buffer(VkDevice d, VkBuffer h, const VkAllocationCallbacks *a) { SAY("drop buffer %llx\n", N(h)); }
static void drop_memory(VkDevice d, VkDeviceMemory h, const VkAllocationCallbacks *a) { SAY("drop memory %llx\n", N(h)); }
static void capture_buffers(VkCommandBuffer cb, uint32_t first, uint32_t n, const VkBuffer *b, const VkDeviceSize *at, const VkDeviceSize *len) {
    SAY("capture into %u, %u: %llx + %llu, %llu, cmd %llx\n", first, n, N(*b), (unsigned long long)*at, (unsigned long long)*len, N(cb));
}
static void capture_begin(VkCommandBuffer cb, uint32_t first, uint32_t n, const VkBuffer *b, const VkDeviceSize *at) {
    SAY("begin %llx: %u %u %d %d\n", N(cb), first, n, b != NULL, at != NULL);
}
static void capture_end(VkCommandBuffer cb, uint32_t first, uint32_t n, const VkBuffer *b, const VkDeviceSize *at) {
    SAY("end %llx: %u %u %d %d\n", N(cb), first, n, b != NULL, at != NULL);
}
static void copy(VkCommandBuffer cb, VkBuffer from, VkBuffer to, uint32_t n, const VkBufferCopy *c) {
    SAY("copy %llx: %llx + %llu to %llx + %llu, %llu, %u\n", N(cb), N(from), (unsigned long long)c->srcOffset, N(to), (unsigned long long)c->dstOffset,
        (unsigned long long)c->size, n);
}
static void properties(VkPhysicalDevice p, VkPhysicalDeviceProperties2 *o) {
    int small = run % 7 == 3;
    VkPhysicalDeviceTransformFeedbackPropertiesEXT *t = o->pNext;
    SAY("properties of %llx, then %d\n", N(p), t->sType);
    o->properties.limits.maxVertexOutputComponents = small ? 12 : 128;
    o->properties.limits.maxStorageBufferRange = 1u << 27;
    t->maxTransformFeedbackBuffers = small ? 2 : 4;
    t->maxTransformFeedbackBufferSize = small ? 1u << 16 : 1u << 28;
    t->maxTransformFeedbackBufferDataStride = small ? 64 : 512;
}
void *vka_fn(const char *name) {
    static const struct {
        const char *name;
        void *f;
    } all[] = {
        {"vkCreateBuffer", buffer}, {"vkGetBufferMemoryRequirements", requirements}, {"vkAllocateMemory", allocate}, {"vkBindBufferMemory", bind},
        {"vkDestroyBuffer", drop_buffer}, {"vkFreeMemory", drop_memory}, {"vkCmdBindTransformFeedbackBuffersEXT", capture_buffers},
        {"vkCmdBeginTransformFeedbackEXT", capture_begin}, {"vkCmdEndTransformFeedbackEXT", capture_end}, {"vkCmdCopyBuffer", copy},
        {"vkGetPhysicalDeviceProperties2", properties},
    };
    for (size_t i = 0; i < sizeof all / sizeof *all; i++)
        if (!strcmp(all[i].name, name)) return all[i].f;
    abort();
}

// ---------- The replay ----------
PnVkbReplayDevice vka_replay_device(void) { return (PnVkbReplayDevice){.physical = (void *)2, .device = (void *)1}; }
int vka_xfb(void) { return run != -1; }
uint32_t vka_mem_type(uint32_t bits, uint32_t want, uint32_t avoid) {
    SAY("memory type of %x: %x, not %x\n", bits, want, avoid);
    return run % 4 == 1 && want ? UINT32_MAX : want;   // no device-local type
}
void vka_mem_grew(uint64_t n) { SAY("grew %llu\n", (unsigned long long)n); }
uint64_t vka_frame(void) {
    static uint64_t frame;
    return frame += 40;
}
int nvn_sparse_has(void) { return run % 5 == 4; }
uint64_t vka_rp_bytes(void) { return 1000; }
static int in_pass, lost;
VkCommandBuffer vka_rp_cb(void) { return lost ? NULL : CMD; }
void vka_rp_end_why(uint32_t why) {
    SAY("the pass ends: %u, %d\n", why, in_pass);
    if (in_pass) vka_tf_flush(CMD);
    in_pass = 0;
    lost = below(40) == 0;
}
int vka_enc_call(void (*fn)(const void *), const void *arg, size_t n) {
    if (run % 2 == 0) return 0;
    uint64_t own[16];
    SAY("encoded: %zu\n", n);
    memcpy(own, arg, n);
    fn(own);
    return 1;
}
void vka_barrier_stages_at(VkCommandBuffer cb, uint32_t from, uint32_t written, uint32_t to, uint32_t read, const char *file, int line) {
    SAY("barrier %llx: %x %x to %x %x\n", N(cb), from, written, to, read);
}
// Guest memory in pieces of 64 KiB, the last quarter of it not placed
uint64_t vka_gpu_addr_run(uint64_t at, uint64_t len, VkBuffer *b, VkDeviceSize *o) {
    if ((at >> 20) % 4 == 3) return 0;
    *b = (VkBuffer)(uintptr_t)(0x1000 + (at >> 16));
    *o = at & 0xffff;
    uint64_t left = 0x10000 - *o;
    return len < left ? len : left;
}
static uint32_t scratch[8];
int vka_scratch(uint64_t n, uint64_t align, PnVkbScratch *out) {
    SAY("scratch: %llu, %llu\n", (unsigned long long)n, (unsigned long long)align);
    *out = (PnVkbScratch){.buffer = 0x77, .bytes = (uint8_t *)scratch, .offset = 640};
    return below(16) != 0;
}
void vka_shadow_note_write(uint64_t at, uint64_t n) { SAY("written: %llx, %llu\n", (unsigned long long)at, (unsigned long long)n); }

enum { NSHADER = 300, USED = 16 };
static dmsh_vk_entry entries[NSHADER];
static shader shaders[NSHADER], *variants[NSHADER];
static int nvariant;
#define KEY(i) (0x1122334455660000ull + (i))
uint32_t *vka_shader_memu_words(shader *s, size_t *nb, char *err, size_t errn) {
    int i = (int)(s->drawn.shader.key & 0xffff);
    SAY("words of %d\n", i);
    if (i == 5) {
        snprintf(err, errn, "none");
        return NULL;
    }
    uint32_t *w = malloc(*nb = sizeof SPV_TRI_VERT);
    memcpy(w, SPV_TRI_VERT, sizeof SPV_TRI_VERT);
    if (i == 6) w[0] = 0;   // not a module
    return w;
}
static void show(const char *what, const shader *v) {
    if (!v) {
        SAY("%s: none\n", what);
        return;
    }
    int k = 0;
    while (k < nvariant && variants[k] != v) k++;
    if (k == nvariant && k < NSHADER) variants[nvariant++] = (shader *)v;
    PnTfLayout l = {0};
    int has = vka_tf_layout_of(v, &l);
    SAY("%s: variant %d, key %llx, own modules %d, mesh %d, hash %llx, c1 %llu, is %d, layout %d: %u %u %u %u\n", what, k, (unsigned long long)v->drawn.shader.key,
        v->drawn.modules != shaders[v->drawn.shader.key & 0xff].drawn.modules, v->mesh != NULL, (unsigned long long)v->hash, (unsigned long long)v->c1_size,
        vka_tf_is_variant(v), has, l.stride[0], l.stride[1], l.stride[2], l.stride[3]);
}
static PnTfLayout layout(int i) {
    PnTfLayout l = {.stride = {12}, .n = {1}, .comp = {{3}}};
    if (i & 1) l.stride[1] = 28, l.n[1] = 2, l.loc[1][1] = 5, l.comp[1][0] = 4, l.comp[1][1] = 2;
    if (i == 7) l.stride[2] = 32, l.n[2] = 1, l.comp[2][0] = 1;
    if (i == 8) l.stride[0] = 2000;
    return l;
}
static void note(int i, int other) {
    static uint8_t control[0x760];
    memset(control, 0, sizeof control);
    PnTfLayout l = layout(i + other);
    for (int b = 0; b < 4; b++) {
        memcpy(control + 0x6dc + 2 * b, &l.stride[b], 2);
        control[0x6e8 + b] = l.n[b];
        for (int k = 0; k < l.n[b]; k++) control[0xdc + 0x80 * b + k] = l.loc[b][k] + 0x20, control[0x4dc + 0x80 * b + k] = l.comp[b][k];
    }
    if (i == 4) control[0x6e8] = 40;   // a form not known
    uint8_t key[8];
    for (int b = 0; b < 8; b++) key[b] = (uint8_t)(KEY(i) >> (56 - 8 * b));
    nvn_tf_ctl_note(key, i == 9 ? NULL : control);
}
static PnVkbState state;
static void draw(int i) {
    shader *stages[8] = {below(60) ? &shaders[i] : NULL};
    if (below(60) == 0) stages[2 + below(3)] = &shaders[0];
    static const int prims[] = {0, 1, 4, 4, 4, 4, 4, 5};
    int prim = prims[below(8)], count = (int)(below(8) ? below(3000) : below(400000)), instances = (int)below(3), indirect = below(40) == 0;
    p_draw w = {.prim = prim, .count = count, .instances = instances, .mdi_cnt = indirect ? 16 : 0};
    p_draw_idx x = {.prim = prim, .count = count, .instances = instances, .ind = indirect ? 16 : 0, .itype = (int)below(3), .ibuf = 0x400000 + 0x1000 * below(64)};
    int indexed = (int)below(2);
    shader *v = vka_tf_capture(stages, &state, indexed ? NULL : &w, indexed ? &x : NULL);
    show("capture", v);
    if (v && vka_tf_q.ended) {
        PnVkbRes r = {.what = PN_VKB_RES_BUF, .desc = PN_VKB_DESC_STORAGE_BUFFER, .addr = 0x400000 + 0x1000 * below(1024), .size = 0x100 * below(4)};
        int blocked = vka_tf_blocked(&state, &r, 1, below(16) == 0, indexed ? &x : NULL, below(16) == 0);
        SAY("blocked: %d\n", blocked);
        if (blocked) vka_rp_end_why(PN_RG_END_TF);
    }
    if (below(50) == 0) return;   // the draw is not made after all
    in_pass = 1;
    if (v || below(4) == 0) {
        vka_tf_begin(CMD);
        vka_tf_end(CMD);
    }
    SAY("waiting: %u, ended %u\n", vka_tf_q.n, vka_tf_q.ended);
}
int main(int argc, char **argv) {
    run = argc > 1 ? atoi(argv[1]) : 0;
    seed = 0x9e3779b97f4a7c15u + (uint64_t)run * 0x1000193;
    for (int i = 0; i < NSHADER; i++) {
        entries[i] = (dmsh_vk_entry){.key = i == 3 ? 1 : KEY(i), .flags = i == 2 ? DMSH_VK_F_SUBGROUP : 0};
        shader *s = &shaders[i];
        s->drawn.shader = (PnVkbShader){.key = KEY(i), .entry = (const void *)&entries[i]};
        s->drawn.modules = pn_vkb_modules_new(0);
        s->c1_size = 48;
        s->hash = 99;
    }
    pn_rg_tf_begin(&vka_tf_q, run % 3, run % 2);
    if (run == -2) {   // more of them than are kept, some made ahead with this run's layout, some with another
        for (int i = 10; i < NSHADER; i++) {
            PnTfLayout l = layout(i + (i % 5 == 0));
            note(i, 0);
            if (i % 3 == 0) show("ahead", vka_tf_learned(&shaders[i], &l));
        }
        for (int k = 0; k < 2; k++)
            for (int i = 10; i < NSHADER; i++) {
                for (int b = 0; b < 4; b++) state.tf[b][1] = 0x400000, state.tf[b][2] = 0x100000;
                shader *stages[8] = {&shaders[i]};
                p_draw w = {.prim = 4, .count = 30};
                show("capture", vka_tf_capture(stages, &state, &w, NULL));
                SAY("noted: %d\n", vka_tf_noted(&shaders[i]));
            }
        return 0;
    }
    SAY("nothing: %d %d %d\n", vka_tf_noted(NULL), vka_tf_is_variant(NULL), vka_tf_learned(NULL, &(PnTfLayout){0}) != NULL);
    for (int i = 0; i < USED; i++) {   // some are known from a run before, one of them by another layout
        PnTfLayout l = layout(i + (i == 11));
        if (below(3) == 0) show("ahead", vka_tf_learned(&shaders[i], &l));
        if (below(8)) note(i, 0);
    }
    for (int step = 0; step < 3000; step++) {
        int i = (int)below(USED);
        switch (below(16)) {
        case 0:
            note(i, (int)below(2));   // (the first counts)
            break;
        case 1: {
            PnTfLayout l = layout(i + (below(8) == 0));
            show("ahead", vka_tf_learned(&shaders[i], &l));
            break;
        }
        case 2: SAY("noted: %d\n", vka_tf_noted(&shaders[i])); break;
        case 3: {
            uint64_t key = KEY(i) ^ (below(4) ? 0x5846425f43415054ull : 0);
            size_t n = 0;
            uint32_t *w = vka_tf_words(key, SPV_TRI_VERT, i == 1 ? 7 : sizeof SPV_TRI_VERT / 4, &n);
            SAY("words: %d, more: %d\n", w != NULL, n > sizeof SPV_TRI_VERT / 4);
            free(w);
            break;
        }
        case 4:
            if (in_pass && below(3) == 0) vka_rp_end_why(PN_RG_END_UNKNOWN);
            lost = 0;
            break;
        case 5:
        case 6:
        case 7: {
            p_tf_state s = {.what = (int)below(4), .ctl = below(8) ? 0x500000 + 32 * below(40) + (below(8) ? 0 : 0x20ffe0) : 0};
            SAY("state %d\n", s.what);
            vka_tf_state(&s, below(20) ? CMD : NULL);
            for (int k = 0; k < 8; k++) SAY(" %u", scratch[k]);
            SAY("\n");
            break;
        }
        case 8:
            for (int b = 0; b < 4; b++) {
                state.tf[b][1] = below(64) ? 0x400000 + 0x1000 * below(1024) : 0;
                state.tf[b][2] = below(64) ? below(1u << (8 + below(16))) : 0;
            }
            break;
        default: draw(i);
        }
    }
    return 0;
}
