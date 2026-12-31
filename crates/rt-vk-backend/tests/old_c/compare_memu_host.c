// SPDX-License-Identifier: GPL-3.0-only
// Mesh draws through compute, the part that is not a draw (src/diag/host/memu.rs), on a made-up Vulkan: prints each Vulkan and replay call with what it is
// given, and what the replay gets. tests/test_memu_host_old_c.py compares their sums with memu_host_sums.txt, which has what the C (archive/c-reference) made.
// Usage: compare_memu_host <n>: the n-th call that creates something fails; 0 = none does, -1 = no push descriptors and the direct payload read, -2 = a device
// with small limits.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan_core.h>
#include "pn_engine_config.h"
#include "pn_pso.h"
#include "pn_vk_backend.h"
#include "../../../../engine/gfx/nvn/dmsh_abi_vk.h"
#include "../../../../engine/host/tests/memu/memu_fixtures.h"
typedef PnVkbReplayShader shader;
const PnMemuLayout *vka_memu_of(shader *s);
shader *vka_memu_cs_of(shader *s, int gl);
shader *vka_memu_vs_of(shader *s);
shader *vka_memu_by_key(uint64_t key);
int vka_memu_vs_feeds(shader *vs, shader *fs);
int vka_memu_arena(VkCommandBuffer cb, VkBuffer *buf, VkBuffer *ctl, uint32_t *cap);
void vka_memu_retire(uint64_t fence);
int vka_memu_helpers(VkPipeline *setup, VkPipeline *dist, VkPipelineLayout *layout, VkDescriptorSetLayout *dsl);
void vka_memu_stats(char *b, size_t n);
extern uint64_t vka_memu_n_batches, vka_memu_n_draws, vka_memu_n_splits, vka_memu_n_skip;
uint64_t vka_memu_n_cross, vka_memu_n_dropped, vka_memu_n_nbar;

#define SAY(...) printf(__VA_ARGS__)
#define N(h) ((unsigned long long)(uintptr_t)(h))
static int fail_at, made;
static uint64_t handles = 0x100;
static VkResult create(const char *what, void *out) {
    if (++made == fail_at) {
        SAY("%s fails\n", what);
        return VK_ERROR_OUT_OF_HOST_MEMORY;
    }
    if (out) {
        *(uint64_t *)out = ++handles;
        SAY("%s = %llx\n", what, (unsigned long long)handles);
    } else
        SAY("%s\n", what);
    return VK_SUCCESS;
}
static uint64_t sum(const void *p, size_t n) {
    uint64_t h = 0xcbf29ce484222325;
    for (size_t i = 0; i < n; i++)
        h = (h ^ ((const uint8_t *)p)[i]) * 0x100000001b3;
    return h;
}
#define DEVICE(d) (N(d) == 1 ? 0 : (abort(), 0))
static VkResult set_layout(VkDevice d, const VkDescriptorSetLayoutCreateInfo *i, const VkAllocationCallbacks *a, VkDescriptorSetLayout *o) {
    DEVICE(d);
    SAY("set layout: flags %x", i->flags);
    for (uint32_t k = 0; k < i->bindingCount; k++)
        SAY(" %u:%d*%u@%x", i->pBindings[k].binding, i->pBindings[k].descriptorType, i->pBindings[k].descriptorCount, i->pBindings[k].stageFlags);
    SAY("\n");
    return create("set layout", o);
}
static VkResult pipeline_layout(VkDevice d, const VkPipelineLayoutCreateInfo *i, const VkAllocationCallbacks *a, VkPipelineLayout *o) {
    DEVICE(d);
    SAY("layout: %u of %llx, %u of %x %u %u\n", i->setLayoutCount, N(*i->pSetLayouts), i->pushConstantRangeCount, i->pPushConstantRanges->stageFlags,
        i->pPushConstantRanges->offset, i->pPushConstantRanges->size);
    return create("layout", o);
}
static VkResult module(VkDevice d, const VkShaderModuleCreateInfo *i, const VkAllocationCallbacks *a, VkShaderModule *o) {
    DEVICE(d);
    static uint64_t seen[32];
    uint64_t own = sum(i->pCode, i->codeSize);
    int k = 0;
    while (k < 31 && seen[k] && seen[k] != own) k++;
    seen[k] = own;
    SAY("module: the words of kind %d\n", k);   // (what they are: rt-pso's tests)
    return create("module", o);
}
static VkResult pipelines(VkDevice d, VkPipelineCache c, uint32_t n, const VkComputePipelineCreateInfo *i, const VkAllocationCallbacks *a, VkPipeline *o) {
    DEVICE(d);
    SAY("pipeline: %u, cache %llx, stage %x %s of %llx, layout %llx\n", n, N(c), i->stage.stage, i->stage.pName, N(i->stage.module), N(i->layout));
    return create("pipeline", o);
}
static VkResult buffer(VkDevice d, const VkBufferCreateInfo *i, const VkAllocationCallbacks *a, VkBuffer *o) {
    DEVICE(d);
    SAY("buffer: flags %x, %llu bytes, usage %x, sharing %d\n", i->flags, (unsigned long long)i->size, i->usage, i->sharingMode);
    return create("buffer", o);
}
static void requirements(VkDevice d, VkBuffer b, VkMemoryRequirements *o) {
    DEVICE(d);
    *o = (VkMemoryRequirements){4096 * (N(b) & 15), 4096, 0x5};
}
static VkResult allocate(VkDevice d, const VkMemoryAllocateInfo *i, const VkAllocationCallbacks *a, VkDeviceMemory *o) {
    DEVICE(d);
    SAY("memory: %llu of type %u\n", (unsigned long long)i->allocationSize, i->memoryTypeIndex);
    return create("memory", o);
}
static VkResult bind(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize at) {
    DEVICE(d);
    SAY("bind: %llx to %llx + %llu\n", N(b), N(m), (unsigned long long)at);
    return create("bind", NULL);
}
static uint32_t mapped[64][16];
static int nmapped;
static VkResult map(VkDevice d, VkDeviceMemory m, VkDeviceSize at, VkDeviceSize n, VkMemoryMapFlags f, void **o) {
    DEVICE(d);
    SAY("map: %llx + %llu, %llx, flags %x\n", N(m), (unsigned long long)at, (unsigned long long)n, f);
    VkResult r = create("map", NULL);
    if (r) return r;
    memset(mapped[nmapped], 0xee, sizeof mapped[0]);
    *o = mapped[nmapped++];
    return r;
}
static void drop_module(VkDevice d, VkShaderModule h, const VkAllocationCallbacks *a) { SAY("drop module %llx\n", N(h)); }
static void drop_buffer(VkDevice d, VkBuffer h, const VkAllocationCallbacks *a) { SAY("drop buffer %llx\n", N(h)); }
static void drop_memory(VkDevice d, VkDeviceMemory h, const VkAllocationCallbacks *a) { SAY("drop memory %llx\n", N(h)); }
static void barrier(VkCommandBuffer cb, VkPipelineStageFlags from, VkPipelineStageFlags to, VkDependencyFlags f, uint32_t n, const VkMemoryBarrier *m, uint32_t nb,
                    const VkBufferMemoryBarrier *b, uint32_t ni, const VkImageMemoryBarrier *i) {
    SAY("barrier: %llx %x to %x, %x, %u: %x to %x, %u, %u\n", N(cb), from, to, f, n, m->srcAccessMask, m->dstAccessMask, nb, ni);
}
static void fill(VkCommandBuffer cb, VkBuffer b, VkDeviceSize at, VkDeviceSize n, uint32_t word) {
    SAY("fill: %llx %llx %llu + %llu with %x\n", N(cb), N(b), (unsigned long long)at, (unsigned long long)n, word);
}
void test_limits(VkPhysicalDeviceLimits *l) {
    int small = fail_at == -2;
    l->maxPerStageDescriptorStorageBuffers = 8;
    l->maxStorageBufferRange = small ? 40u << 20 : 1u << 30;
    l->maxComputeWorkGroupInvocations = small ? 1 : 1024;
    l->maxClipDistances = 8;
}
static void properties(VkPhysicalDevice p, VkPhysicalDeviceProperties2 *o) { test_limits(&o->properties.limits); }
static void device_features(VkPhysicalDevice p, VkPhysicalDeviceFeatures2 *o) { o->features.shaderClipDistance = 1; }
void *vka_fn(const char *name) {
    static const struct {
        const char *name;
        void *f;
    } all[] = {
        {"vkCreateDescriptorSetLayout", set_layout}, {"vkCreatePipelineLayout", pipeline_layout}, {"vkCreateShaderModule", module},
        {"vkDestroyShaderModule", drop_module}, {"vkCreateComputePipelines", pipelines}, {"vkCreateBuffer", buffer}, {"vkDestroyBuffer", drop_buffer},
        {"vkGetBufferMemoryRequirements", requirements}, {"vkAllocateMemory", allocate}, {"vkFreeMemory", drop_memory}, {"vkBindBufferMemory", bind},
        {"vkMapMemory", map}, {"vkCmdPipelineBarrier", barrier}, {"vkCmdFillBuffer", fill}, {"vkGetPhysicalDeviceProperties2", properties},
        {"vkGetPhysicalDeviceFeatures2", device_features},
    };
    for (size_t i = 0; i < sizeof all / sizeof *all; i++)
        if (!strcmp(all[i].name, name))
            return all[i].f;
    abort();
}

// ---------- The replay ----------
PnVkbReplayDevice vka_replay_device(void) {
    return (PnVkbReplayDevice){.physical = (void *)2, .device = (void *)1, .push_descriptors = fail_at != -1};
}
uint32_t vka_mem_type(uint32_t bits, uint32_t want, uint32_t avoid) {
    SAY("memory type of %x: %x, not %x\n", bits, want, avoid);
    return fail_at == -2 && want == 1 ? UINT32_MAX : want;   // no device-local type on the small device
}
static uint64_t done;
uint64_t vka_done(void) { return done; }
void vka_mem_grew(uint64_t n) { SAY("grew %llu\n", (unsigned long long)n); }
const PnEngineConfig *vka_rt_cfg(void) {
    static PnEngineConfig c;
    c.dev.mesh_payload_direct = fail_at == -1;
    return &c;
}
PnLiveControls *vka_rt_live(void) {
    static PnLiveControls l;
    atomic_store(&l.mesh_emu_mb, 100);
    return &l;
}
enum { TRI, PTS, TASK, PIXEL, FULL, MOVED, WORDLESS, NOT, NSHADER };
static const struct {
    uint8_t stage;
    const uint32_t *w;
    size_t n;
} code[NSHADER] = {
    [TRI] = {DMSH_VK_STAGE_MS, MEMU_MESH_TRI, sizeof MEMU_MESH_TRI},  [PTS] = {DMSH_VK_STAGE_MS, MEMU_MESH_PTS, sizeof MEMU_MESH_PTS},
    [TASK] = {DMSH_VK_STAGE_TS, MEMU_TASK, sizeof MEMU_TASK},         [PIXEL] = {DMSH_VK_STAGE_FS, MEMU_FS_PRIM, sizeof MEMU_FS_PRIM},
    [FULL] = {DMSH_VK_STAGE_MS, MEMU_MESH_TRI, sizeof MEMU_MESH_TRI}, [MOVED] = {DMSH_VK_STAGE_MS, MEMU_MESH_TRI, sizeof MEMU_MESH_TRI},
    [WORDLESS] = {DMSH_VK_STAGE_MS},                                  [NOT] = {DMSH_VK_STAGE_MS, MEMU_FS_PRIM, sizeof MEMU_FS_PRIM},
};
static dmsh_vk_entry entries[NSHADER];
static shader shaders[NSHADER];
#define KEY(i) (0x1122334455660000ull + (i))
static int id(const shader *s) { return (int)(s->drawn.shader.key & 0xffff); }
int vka_shader_lib_has(uint64_t key) { return key - KEY(0) < NSHADER; }
shader *vka_shader_by_key(uint64_t key) { return vka_shader_lib_has(key) && key != KEY(WORDLESS) ? &shaders[key - KEY(0)] : NULL; }
uint32_t *vka_shader_memu_words(shader *s, size_t *nb, char *err, size_t errn) {
    int i = id(s);
    SAY("words of %d\n", i);
    if (!code[i].w) {
        snprintf(err, errn, "none");
        return NULL;
    }
    if (i == MOVED) atomic_store(&s->drawn.atomics, 1ull << 3);
    uint32_t *w = malloc(*nb = code[i].n);
    return memcpy(w, code[i].w, code[i].n);
}
static void show(const char *what, const shader *s) {
    if (!s) {
        SAY("%s: none\n", what);
        return;
    }
    const dmsh_vk_entry *e = (const dmsh_vk_entry *)s->drawn.shader.entry;
    PnModuleRecipe base = {0};
    SAY("%s: key %llx, module %llx, form %u, stage %u of %u, flags %x, binds %d of %u, outputs %016llx, c1 %llu, hash %llx, own %d, entry sum %016llx\n", what,
        (unsigned long long)s->drawn.shader.key, (unsigned long long)pn_vkb_module(NULL, s->drawn.modules, &base), s->mesh_form, e->stage, s->atomics_stage,
        e->flags, s->drawn.shader.binds != NULL, e->bind_count, (unsigned long long)*(const uint64_t *)s->drawn.shader.fcomp, (unsigned long long)s->c1_size,
        (unsigned long long)s->hash, s->mesh != NULL, (unsigned long long)sum(e, sizeof *e));
}

static void arena(int asked) {
    VkBuffer b = 0, c = 0;
    uint32_t cap = 0;
    static int last;
    for (int k = 0; k < 2; k++) {   // two batches of a submission
        int r = vka_memu_arena((VkCommandBuffer)3, &b, &c, &cap);
        SAY("arena %d: %llx %llx %u\n", r, N(b), N(c), cap);
    }
    if (asked && nmapped) mapped[last % nmapped][1] = asked;
    last++;
}
static void stats(void) {
    char b[600];
    memset(b, 'x', sizeof b);
    vka_memu_stats(b, sizeof b);
    SAY("stats: %s\n", b);
}
int main(int argc, char **argv) {
    fail_at = argc > 1 ? atoi(argv[1]) : 0;
    static const dmsh_vk_bind binds[4] = {{.desc = 7, .binding = 1, .count = 2}, {.desc = 7, .binding = 2}, {.desc = 6, .binding = 9}, {.desc = 5, .binding = 3, .count = 4}};
    for (int i = 0; i < NSHADER; i++) {
        entries[i] = (dmsh_vk_entry){.key = KEY(i), .stage = code[i].stage, .mod_count = 1, .flags = i == PTS ? 0 : 1024 | 4, .bind_count = i == FULL || i == MOVED ? 4 : 3, .shared = 7};
        shader *s = &shaders[i];
        s->drawn.shader = (PnVkbShader){.key = KEY(i), .entry = (const void *)&entries[i], .binds = binds, .fcomp = {1, 2, 3}};
        s->drawn.modules = pn_vkb_modules_new(0);
        s->c1_size = 48;
        s->hash = 99;
    }
    // Which shaders can be drawn, and their forms, each asked for twice
    for (int round = 0; round < 2; round++)
        for (int i = 0; i < NSHADER; i++) {
            const PnMemuLayout *l = vka_memu_of(&shaders[i]);
            SAY("shader %d: layout %d, task %d, %u invocations\n", i, l != NULL, l ? l->task : 0, l ? l->threads : 0);
            show("compute", vka_memu_cs_of(&shaders[i], 0));
            show("compute, GL depth", vka_memu_cs_of(&shaders[i], 1));
            show("vertex", vka_memu_vs_of(&shaders[i]));
        }
    SAY("nothing: %d\n", vka_memu_of(NULL) != NULL);
    static const uint64_t tags[] = {0x4d454d555f43535full, 0x4d454d555f43535full ^ 0x474c3130ull, 0x4d454d555f56535full, 5};
    for (int i = 0; i < NSHADER; i++)
        for (int t = 0; t < 4; t++) show("by key", vka_memu_by_key(KEY(i) ^ tags[t]));
    for (int i = 0; i < NSHADER; i++)
        for (int f = 0; f <= NSHADER; f++) SAY("%d feeds %d: %d\n", i, f, vka_memu_vs_feeds(vka_memu_vs_of(&shaders[i]), f < NSHADER ? &shaders[f] : NULL));
    SAY("itself: %d, nothing: %d\n", vka_memu_vs_feeds(&shaders[TRI], &shaders[PIXEL]), vka_memu_vs_feeds(NULL, &shaders[PIXEL]));
    // The helper passes, asked for twice
    for (int k = 0; k < 2; k++) {
        VkPipeline s = 0, d = 0;
        VkPipelineLayout l = 0;
        VkDescriptorSetLayout set = 0;
        int r = vka_memu_helpers(&s, &d, &l, k ? NULL : &set);
        SAY("helpers %d: %llx %llx %llx %llx\n", r, N(s), N(d), N(l), N(set));
    }
    // Submissions one after another that ask for more and more, then many in flight, then none
    uint64_t fence = 0;
    for (int i = 0; i < 8; i++) {
        arena(i == 1 ? 5 << 20 : i == 3 ? 9 << 20 : i == 5 ? 40 << 20 : 0);
        vka_memu_retire(++fence);
        if (i != 2 && i != 3) done = fence;
    }
    for (int i = 0; i < 20; i++) {
        arena(0);
        vka_memu_retire(++fence);
    }
    vka_memu_retire(3);   // (an older one)
    done = fence;
    arena(0);
    stats();
    vka_memu_n_batches = 3, vka_memu_n_draws = 10, vka_memu_n_splits = 1, vka_memu_n_skip = 2, vka_memu_n_cross = 4, vka_memu_n_dropped = 5, vka_memu_n_nbar = 6;
    stats();
    vka_memu_n_batches = 4, vka_memu_n_draws = 13, vka_memu_n_nbar = 9;
    stats();
    stats();
    return 0;
}
