// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What vka_shader.c uses of the replay, small enough to run without a device (generate.py): a driver that takes every module and notes its
// words, the configuration, the driver's defaults and the profile, and a check sum of all that happens in order.
#include "vka.h"
#include "vka_hal.h"
#include "vka_memu_spv.h"
#include "game_profile.h"
#include "pn_engine_config.h"
#include "pn_gpu_hal.h"
#include <stdarg.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>
#include <pthread.h>
#ifndef PROG_MAGIC
#define PROG_MAGIC PN_NVN_PROG_MAGIC
#define PROG_SNAP_MAGIC PN_NVN_PROG_COPY_MAGIC
#endif

static uint64_t sum;
static unsigned long events;
static int trace;
static void put(const void *p, size_t n) {
    for (const uint8_t *b = p; n; n--) sum = (sum ^ *b++) * 0x100000001b3;
}
static void put64(uint64_t v) { put(&v, sizeof v); }
static int timed;   // compiles take time (rt-vk-backend/tests/c_pipeline)
static uint64_t saves;   // then a save follows the compile that asked for it, before or after that one's line: those lines as a sum without order
static int unbound;   // every thread runs as it likes (rt-vk-backend/tests/c_pipeline): events have no order to compare, and the stand-ins are one thread's at a time
static pthread_mutex_t stand_ins = PTHREAD_RECURSIVE_MUTEX_INITIALIZER_NP;
static void left(int *held) { if (*held) pthread_mutex_unlock(&stand_ins); }
static int taken(void) { if (unbound) pthread_mutex_lock(&stand_ins); return unbound; }
#define ALONE __attribute__((cleanup(left))) int held_ = taken(); (void)held_
#ifdef PIPELINES
static void heard(const char *line);   // (rt-vk-backend/tests/c_pipeline)
#endif
static uint64_t gone_sum;
static unsigned gone;   // modules destroyed since the last event: in which order a table names its shaders is no matter
static void reworded(char *text, int *n, const char *now, const char *was) {
    char *at = strstr(text, now);
    if (!at) return;
    size_t a = strlen(now), b = strlen(was);
    memmove(at + b, at + a, strlen(at + a) + 1); memcpy(at, was, b); *n -= (int)a - (int)b;
}
static void said(const char *format, ...) {   // an event: its text
    ALONE;
    if (gone) {
        unsigned n = gone;
        gone = 0;
        said("%u modules gone %016llx", n, (unsigned long long)gone_sum);
        gone_sum = 0;
    }
    char text[2048];
    va_list a;
    va_start(a, format);
    int n = vsnprintf(text, sizeof text, format, a);
    va_end(a);
    static const char was[] = "graphics pipeline (no cache) of shader", now[] = "linked graphics pipeline of shader";   // the link's name in the list of builds
    char *at = timed ? strstr(text, was) : NULL;
    if (at) { memcpy(at, now, sizeof now - 1); memmove(at + sizeof now - 1, at + sizeof was - 1, strlen(at + sizeof was - 1) + 1); n -= (int)(sizeof was - sizeof now); }
#ifdef NEW
    if (strstr(text, "pipeline cache: ")) {
        reworded(text, &n, " and 0 ms of rests", "");   // the saver thread's rests (a cache as small as these has none)
        reworded(text, &n, " bytes, nothing new for ", " bytes written to ");   // a file that has them all is left: the same file after it
    }
#endif
    events++;
    if (trace) puts(text);
#ifdef PIPELINES
    heard(text);
#endif
    if (timed && (strstr(text, " bytes written to ") || strstr(text, " not written"))) {
        uint64_t before = sum;
        sum = 0xcbf29ce484222325;
        put(text, (size_t)n);
        saves += sum;
        sum = before;
        return;
    }
    put(text, n < (int)sizeof text ? (size_t)n + 1 : sizeof text);
}
#undef LOG
#define LOG(...) said(__VA_ARGS__)

// The driver
vka_dev V;
vka_fns vk;
static uint64_t handles, module_words[4096];   // (by module)
static uint8_t leaves_constants[4096];   // specialization constants that can be set: none is computed from another (no translated module has one that is)
static int open_constants(const uint32_t *w, size_t n) {
    int some = 0;
    for (size_t i = 5; i < n && w[i] >> 16; i += w[i] >> 16) {
        uint32_t op = w[i] & 0xffff;
        if (op == 51 || op == 52) return 0;
        some |= op >= 48 && op <= 50;
    }
    return some;
}
static VkResult VKAPI_CALL make_module(VkDevice d, const VkShaderModuleCreateInfo *ci, const VkAllocationCallbacks *a, VkShaderModule *m) {
    ALONE;
    (void)d; (void)a;
    uint64_t was = sum;
    sum = 0xcbf29ce484222325;
    put(ci->pCode, ci->codeSize);
    uint64_t words = sum;
    sum = was;
    int refused = words % 61 == 0;
    *m = refused ? VK_NULL_HANDLE : (VkShaderModule)(uintptr_t)++handles;
    if (*m) { module_words[handles % 4096] = words; leaves_constants[handles % 4096] = (uint8_t)open_constants(ci->pCode, ci->codeSize / 4); }
    said("module %llu: %zu bytes %016llx", (unsigned long long)(uintptr_t)*m, ci->codeSize, (unsigned long long)words);
    return refused ? VK_ERROR_INVALID_SHADER_NV : VK_SUCCESS;
}
static void VKAPI_CALL drop_module(VkDevice d, VkShaderModule m, const VkAllocationCallbacks *a) {
    (void)d; (void)a;
    ALONE;
    gone++; gone_sum += (uint64_t)(uintptr_t)m * 0x9E3779B97F4A7C15;
}
static VkResult VKAPI_CALL make_buffer(VkDevice d, const VkBufferCreateInfo *ci, const VkAllocationCallbacks *a, VkBuffer *b) {
    (void)d; (void)a;
    *b = (VkBuffer)(uintptr_t)++handles;
    said("buffer of %llu bytes", (unsigned long long)ci->size);
    return VK_SUCCESS;
}
static void VKAPI_CALL buffer_needs(VkDevice d, VkBuffer b, VkMemoryRequirements *mr) { (void)d; (void)b; *mr = (VkMemoryRequirements){8u << 20, 16, 1}; }
static VkResult VKAPI_CALL allocate(VkDevice d, const VkMemoryAllocateInfo *ai, const VkAllocationCallbacks *a, VkDeviceMemory *m) { (void)d; (void)ai; (void)a; *m = (VkDeviceMemory)(uintptr_t)1; return VK_SUCCESS; }
static VkResult VKAPI_CALL bind_memory(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize o) { (void)d; (void)b; (void)m; (void)o; return VK_SUCCESS; }
static VkResult VKAPI_CALL map(VkDevice d, VkDeviceMemory m, VkDeviceSize o, VkDeviceSize n, VkMemoryMapFlags f, void **p) { (void)d; (void)m; (void)o; (void)n; (void)f; *p = calloc(1, 8u << 20); return VK_SUCCESS; }
#ifdef NEW   // what the Rust asks the replay for (rt-vk-backend diag/host/replay_shaders.rs), and its log lines
void *vka_fn(const char *name) { VKA_DEVICE_FNS(VKA_NAMED) return NULL; }
PnVkbReplayDevice vka_replay_device(void) { return (PnVkbReplayDevice){.device = V.dev, .storage_align = V.sb_align, .game = DM_GAME_ID}; }
ssize_t write(int f, const void *p, size_t n) {
    const char *line = p;
    if (f == 2 && ((n > 10 && !memcmp(line, "[dm] [vk] ", 10)) || (n > 15 && !memcmp(line, "[dm] [RED] vk: ", 15)))) {
        said("%.*s", (int)n - 6, line + 5);
        return (ssize_t)n;
    }
    return syscall(SYS_write, f, p, n);
}
#endif
uint32_t vka_mem_type(uint32_t bits, VkMemoryPropertyFlags want, VkMemoryPropertyFlags avoid) { (void)bits; (void)want; (void)avoid; return 0; }

// The configuration, the defaults and the profile
dm_game_profile_t g_profile;
static struct PnEngineConfig cfg;
static int has_cfg;
static const char *str_lib, *str_mods, *str_saved, *str_temp, *str_cache, *str_prewarm, *str_lists[3];   // (the last: the programs of the profile, rt-vk-backend/tests/c_pipeline)
const struct PnEngineConfig *vka_rt_cfg(void) {
#ifdef NEW
    if (!has_cfg) {
        static struct PnEngineConfig def;
        def = pn_engine_config_default();
        def.shader.memu_sink = false;
        def.shader.half_bcast = 0;
        return &def;
    }
#endif
    return has_cfg ? &cfg : NULL;
}
const char *vka_rt_str(uint32_t id) { return id == PnConfigStrId_Shlib ? str_lib : id == PnConfigStrId_ShlibMods ? str_mods : id == PnConfigStrId_NvnShdump ? str_saved : id == PnConfigStrId_Temp ? str_temp : id == PnConfigStrId_Pcache ? str_cache : id == PnConfigStrId_Prewarm ? str_prewarm
    : id == PnConfigStrId_ProfilePairs ? str_lists[0] : id == PnConfigStrId_ProfilePrograms ? str_lists[1] : id == PnConfigStrId_ProfileManifest ? str_lists[2] : NULL; }
int vka_rt_red_repeat(void) { return 2; }
static PnBackendDefaults defaults;
static uint32_t quirks;
const PnBackendDefaults *vka_hal_defaults(void) { return &defaults; }
uint32_t vka_hal_quirks(void) { return quirks; }

// The rest of the replay
static uint32_t pool_slots, pool_flags;
static int pool_ready;
// (inline calls of the Rust in vka.h by now: the code here takes these)
#define vka_tex_bindless_ready stub_bindless_ready
#define vka_bindless_tex_slots stub_bindless_tex_slots
#define vka_tex_pfb_flags stub_pfb_flags
void vka_tex_bindless_ready(void) { pool_ready = 1; }
uint32_t vka_bindless_tex_slots(void) { return pool_ready ? pool_slots : 0; }
unsigned vka_tex_pfb_flags(void) { return pool_flags; }
uint32_t vka_rs_q = 4;   // 1x
_Atomic uint32_t vka_rs_sh[3];
static const char *pack = "/nowhere";
const char *dm_module_dir(void) { return pack; }
static uint64_t tick = 1000, still = 1000;   // the clock at each look, or 0: it stands still but for what a harness adds
uint64_t now_ns(void) { static uint64_t t; return tick ? t += tick : still; }
#ifndef PIPELINES   // (rt-vk-backend/tests/c_pipeline has vka_pso.c in their place)
vka_shader *vka_memu_by_key(uint64_t key) { (void)key; return NULL; }
int vka_layout_of(vka_shader *const sh[VKA_NSTAGE], int compute, vka_layout *out) { (void)sh; (void)compute; memset(out, 0, sizeof *out); return 1; }
VkPipeline vka_cs_pipeline(vka_shader *cs, const vka_layout *lay) { (void)cs; (void)lay; return VK_NULL_HANDLE; }
void vka_pso_save(int force) { (void)force; }
void vka_pso_prefetch(const uint8_t md[6][8], unsigned n) { said("prefetch of %u stages, first %02x%02x", n, md[0][0], md[0][7]); }
#endif
int vka_addr(uint64_t addr, uint64_t size, VkBuffer *buf, VkDeviceSize *off, uint64_t *bda) { (void)addr; (void)size; (void)buf; (void)off; (void)bda; return 0; }
static uint64_t readable;   // (one address, none in the configurations)
int plat_mem_read(uint64_t addr, void *out, size_t n) { if (!addr || addr != readable) return -1; memcpy(out, (const void *)(uintptr_t)addr, n); return 0; }
int prog_key(const prog_t *p, unsigned stage, uint8_t key[8]) {
    uint64_t k = p->sd[stage].data;
    for (int i = 0; i < 8; i++) key[i] = (uint8_t)(k >> (56 - 8 * i));
    return p->sd[stage].control != NULL;
}
int prog_key_ready(const prog_t *p, unsigned stage) { return p->sd[stage].control != NULL; }
void nvn_ctl_lens(const void *control, uint32_t *control_len, uint32_t *code_len) { (void)control; *control_len = *code_len = 0; }
size_t ZSTD_decompress(void *out, size_t n, const void *in, size_t stored) {   // "DONE" and the bytes
    if (stored < 4 || memcmp(in, "DONE", 4)) return (size_t)-20;
    memcpy(out, (const char *)in + 4, n);
    return n;
}
#ifdef NEW
#include "vka_abi_compat.h"
#include "nvn/dmsh_chain.h"
#include "nvn/dmsh_chain_vk.h"
#include "pn_vk_backend.h"
#ifndef PIPELINES
#define VKA_STUB_SLOT_SH(f) if (!strcmp(name, #f)) return (void *)&vk.f;
void *vka_fn_slot(const char *name) { VKA_INSTANCE_FNS(VKA_STUB_SLOT_SH) VKA_DEVICE_FNS(VKA_STUB_SLOT_SH) return NULL; }
void pn_vkb_pool_ready(void) { pool_ready = 1; }
uint64_t pn_vkb_pool_set(void) { return (pool_ready && pool_slots) ? 7001u : 0u; }
uint32_t pn_vkb_pool_slots(uint32_t binding) { (void)binding; return pool_ready ? pool_slots : 0u; }
uint32_t pn_vkb_pool_reads_flags(void) { return pool_flags; }
#endif
void vka_shader_facts(PnVkbShaderFacts *out) {
    if (!out) return;
    out->flags = (V.geom ? 1u : 0u) | (V.tess ? 2u : 0u) | (V.task ? 4u : 0u) | (V.mesh ? 8u : 0u)
               | (V.memu ? 16u : 0u) | (V.clip_dist ? 32u : 0u) | (V.demote ? 64u : 0u) | (V.multi_vp ? 128u : 0u);
    out->subgroup_size = V.subgroup_size;
    out->subgroup_min = V.subgroup_min;
    out->subgroup_max = V.subgroup_max;
    out->subgroup_stages = V.subgroup_stages;
    out->subgroup_req_stages = V.subgroup_req_stages;
    out->subgroup_ops = V.subgroup_ops;
    out->shared_memory = V.props.limits.maxComputeSharedMemorySize;
    out->compute_invocations = V.props.limits.maxComputeWorkGroupInvocations;
    out->task_invocations = V.task_inv;
    out->mesh_invocations = V.mesh_inv;
    out->max_vertex_out_components = V.props.limits.maxVertexOutputComponents;
    out->max_fragment_in_components = V.props.limits.maxFragmentInputComponents;
    out->one_lane = g_profile.subgroup_one_lane;
    out->centroid = g_profile.centroid_input;
    out->one_lane_count = DM_GAME_NSUBGROUP_ONE_LANE;
    out->centroid_count = DM_GAME_NCENTROID_INPUT;
    out->chain = DMSH_CHAIN;
    out->vk_chain = DMSH_VK_CHAIN;
    out->abi = DMSH_VK_ABI;
    out->ub_align = V.ub_align;
    out->decode = ZSTD_decompress;
    out->compat = vka_abi_compat_of;
}
#endif
