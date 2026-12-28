// SPDX-License-Identifier: GPL-3.0-only
// The predicate pass of DM_VK_RC_GPU before (old_rcgpu.h) and after (src/exec/predicate.rs, handed over by vka_rcgpu.h): tests/test_rcgpu_old_c.py builds this file once with
// each as RCGPU, runs both and compares every line: each Vulkan call and call into the replay with its arguments, each log line and each answer. Each case has a process of its own,
// as the pass is made once.
#include <sys/wait.h>
#include <unistd.h>
#include <stdio.h>
#include "vka.h"
#undef LOG
#define LOG(fmt, ...) printf("log: " fmt "\n", ##__VA_ARGS__)
#include RCGPU
#define SAY(...) printf(__VA_ARGS__)
#define H(x) ((unsigned long long)(uintptr_t)(x))
#define NEW_HANDLE(type, n) ((type)(uintptr_t)(n))

enum { NO_EXTENSION = 1, NO_ADDRESSES, NO_BEGIN, NO_END, NO_BUFFER, OTHER_TYPE, NO_TYPE, NO_MEMORY, NO_BIND, ADDRESS_0, NO_LAYOUT, NO_MODULE, NO_PIPELINE, CASES };
static int g_case, g_encoder;
static uint32_t g_types = 0xb;
vka_fns vk;
vka_dev V;
uint32_t g_diag;
static VkResult made(int fails, VkResult r) { return g_case == fails ? r : VK_SUCCESS; }

// ---------- The replay ----------
uint32_t vka_mem_type(uint32_t bits, VkMemoryPropertyFlags want, VkMemoryPropertyFlags avoid) {
    SAY("memory type %#x %#x %#x\n", bits, want, avoid);
    return g_case == NO_TYPE || (g_case == OTHER_TYPE && want) ? UINT32_MAX : want ? 3 : 1;
}
// (where a barrier is made is another file and line now, and only names it in DM_VK_GPUPROF's report)
void vka_barrier_at(VkCommandBuffer cb, const char *file, int line) { SAY("barrier %#llx, a site: %d\n", H(cb), file && *file && line > 0); }
void vka_barrier_stages_at(VkCommandBuffer cb, VkPipelineStageFlags s, VkAccessFlags sa, VkPipelineStageFlags d, VkAccessFlags da, const char *file, int line) {
    SAY("barrier %#llx %#x %#x -> %#x %#x, a site: %d\n", H(cb), s, sa, d, da, file && *file && line > 0);
}
void vka_dyn_invalidate(void) { SAY("state again\n"); }
static struct { void (*f)(const void *); _Alignas(16) uint8_t arg[64]; } g_calls[8];
static int g_ncalls;
int vka_enc_call(void (*f)(const void *), const void *arg, size_t n) {   // the caller's argument may go at once: the call is made later, on a copy
    SAY("encoder %s, %zu bytes\n", g_encoder ? "on" : "off", n);
    if (!g_encoder) return 0;
    g_calls[g_ncalls].f = f; memcpy(g_calls[g_ncalls++].arg, arg, n);
    return 1;
}
static void encoder_runs(void) { SAY("the encoder makes %d calls\n", g_ncalls); for (int i = 0; i < g_ncalls; i++) g_calls[i].f(g_calls[i].arg); g_ncalls = 0; }

// ---------- Vulkan ----------
static void info(const char *what, const void *p, const void *next, uint32_t flags, const VkAllocationCallbacks *a) { SAY("%s: type %d next %d flags %#x allocator %d; ", what, *(const VkStructureType *)p, next != NULL, flags, a != NULL); }
static VKAPI_ATTR void VKAPI_CALL f_begin(VkCommandBuffer cb, const VkConditionalRenderingBeginInfoEXT *i) { info("begin", i, i->pNext, i->flags, NULL); SAY("%#llx buffer %#llx offset %llu\n", H(cb), H(i->buffer), (unsigned long long)i->offset); }
static VKAPI_ATTR void VKAPI_CALL f_end(VkCommandBuffer cb) { SAY("end %#llx\n", H(cb)); }
static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL f_proc(VkDevice d, const char *name) {
    SAY("proc %#llx %s\n", H(d), name);
    if (!strcmp(name, "vkCmdBeginConditionalRenderingEXT")) return g_case == NO_BEGIN ? NULL : (PFN_vkVoidFunction)f_begin;
    if (!strcmp(name, "vkCmdEndConditionalRenderingEXT")) return g_case == NO_END ? NULL : (PFN_vkVoidFunction)f_end;
    return NULL;
}
static VKAPI_ATTR VkResult VKAPI_CALL f_buffer(VkDevice d, const VkBufferCreateInfo *i, const VkAllocationCallbacks *a, VkBuffer *o) {
    info("buffer", i, i->pNext, i->flags, a);
    SAY("%#llx size %llu usage %#x sharing %d families %u %d\n", H(d), (unsigned long long)i->size, i->usage, i->sharingMode, i->queueFamilyIndexCount, i->pQueueFamilyIndices != NULL);
    *o = NEW_HANDLE(VkBuffer, 0xb0f);   // (written also where it fails: not a buffer then)
    return made(NO_BUFFER, VK_ERROR_OUT_OF_HOST_MEMORY);
}
static VKAPI_ATTR void VKAPI_CALL f_no_buffer(VkDevice d, VkBuffer b, const VkAllocationCallbacks *a) { SAY("buffer gone %#llx %#llx %d\n", H(d), H(b), a != NULL); }
static VKAPI_ATTR void VKAPI_CALL f_needs(VkDevice d, VkBuffer b, VkMemoryRequirements *r) { SAY("requirements %#llx %#llx\n", H(d), H(b)); *r = (VkMemoryRequirements){0x51000, 256, g_types}; }
static VKAPI_ATTR VkResult VKAPI_CALL f_allocate(VkDevice d, const VkMemoryAllocateInfo *i, const VkAllocationCallbacks *a, VkDeviceMemory *o) {
    const VkMemoryAllocateFlagsInfo *f = i->pNext;
    info("memory", i, NULL, 0, a);
    SAY("%#llx size %llu type %u; next: type %d next %d flags %#x mask %u\n", H(d), (unsigned long long)i->allocationSize, i->memoryTypeIndex, f->sType, f->pNext != NULL, f->flags, f->deviceMask);
    *o = NEW_HANDLE(VkDeviceMemory, 0x3e3);
    return made(NO_MEMORY, VK_ERROR_OUT_OF_DEVICE_MEMORY);
}
static VKAPI_ATTR void VKAPI_CALL f_free(VkDevice d, VkDeviceMemory m, const VkAllocationCallbacks *a) { SAY("memory gone %#llx %#llx %d\n", H(d), H(m), a != NULL); }
static VKAPI_ATTR VkResult VKAPI_CALL f_bind(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize at) { SAY("bind %#llx %#llx %#llx %llu\n", H(d), H(b), H(m), (unsigned long long)at); return made(NO_BIND, VK_ERROR_OUT_OF_DEVICE_MEMORY); }
static VKAPI_ATTR VkDeviceAddress VKAPI_CALL f_address(VkDevice d, const VkBufferDeviceAddressInfo *i) { info("address", i, i->pNext, 0, NULL); SAY("%#llx %#llx\n", H(d), H(i->buffer)); return g_case == ADDRESS_0 ? 0 : 0x7fffff000ull; }
static VKAPI_ATTR VkResult VKAPI_CALL f_layout(VkDevice d, const VkPipelineLayoutCreateInfo *i, const VkAllocationCallbacks *a, VkPipelineLayout *o) {
    info("layout", i, i->pNext, i->flags, a);
    SAY("%#llx sets %u %d ranges %u:", H(d), i->setLayoutCount, i->pSetLayouts != NULL, i->pushConstantRangeCount);
    for (uint32_t k = 0; k < i->pushConstantRangeCount; k++) SAY(" %#x %u %u", i->pPushConstantRanges[k].stageFlags, i->pPushConstantRanges[k].offset, i->pPushConstantRanges[k].size);
    SAY("\n");
    *o = NEW_HANDLE(VkPipelineLayout, 0x1a1);
    return made(NO_LAYOUT, VK_ERROR_OUT_OF_HOST_MEMORY);
}
static VKAPI_ATTR void VKAPI_CALL f_no_layout(VkDevice d, VkPipelineLayout l, const VkAllocationCallbacks *a) { SAY("layout gone %#llx %#llx %d\n", H(d), H(l), a != NULL); }
static VKAPI_ATTR VkResult VKAPI_CALL f_module(VkDevice d, const VkShaderModuleCreateInfo *i, const VkAllocationCallbacks *a, VkShaderModule *o) {
    uint64_t sum = 0xcbf29ce484222325ull;
    for (size_t k = 0; k < i->codeSize / 4; k++) sum = (sum ^ i->pCode[k]) * 0x100000001b3ull;
    info("module", i, i->pNext, i->flags, a);
    SAY("%#llx %zu bytes %016llx\n", H(d), i->codeSize, (unsigned long long)sum);
    *o = NEW_HANDLE(VkShaderModule, 0x50d);
    return made(NO_MODULE, VK_ERROR_INVALID_SHADER_NV);
}
static VKAPI_ATTR void VKAPI_CALL f_no_module(VkDevice d, VkShaderModule m, const VkAllocationCallbacks *a) { SAY("module gone %#llx %#llx %d\n", H(d), H(m), a != NULL); }
static VKAPI_ATTR VkResult VKAPI_CALL f_pipelines(VkDevice d, VkPipelineCache c, uint32_t n, const VkComputePipelineCreateInfo *i, const VkAllocationCallbacks *a, VkPipeline *o) {
    const VkPipelineShaderStageCreateInfo *s = &i->stage;
    info("pipeline", i, i->pNext, i->flags, a);
    SAY("%#llx cache %#llx n %u layout %#llx base %#llx %d; ", H(d), H(c), n, H(i->layout), H(i->basePipelineHandle), i->basePipelineIndex);
    info("stage", s, s->pNext, s->flags, NULL);
    SAY("%#x module %#llx %s constants %d\n", s->stage, H(s->module), s->pName, s->pSpecializationInfo != NULL);
    *o = NEW_HANDLE(VkPipeline, 0x919e);
    return made(NO_PIPELINE, VK_ERROR_OUT_OF_DEVICE_MEMORY);
}
static VKAPI_ATTR void VKAPI_CALL f_no_pipeline(VkDevice d, VkPipeline p, const VkAllocationCallbacks *a) { SAY("pipeline gone %#llx %#llx %d\n", H(d), H(p), a != NULL); }
static VKAPI_ATTR void VKAPI_CALL f_bind_pipeline(VkCommandBuffer cb, VkPipelineBindPoint at, VkPipeline p) { SAY("bind pipeline %#llx %d %#llx\n", H(cb), at, H(p)); }
static VKAPI_ATTR void VKAPI_CALL f_push(VkCommandBuffer cb, VkPipelineLayout l, VkShaderStageFlags s, uint32_t at, uint32_t n, const void *p) {
    SAY("push %#llx %#llx %#x %u %u:", H(cb), H(l), s, at, n);
    for (uint32_t k = 0; k < n / 4; k++) SAY(" %08x", ((const uint32_t *)p)[k]);
    SAY("\n");
}
static VKAPI_ATTR void VKAPI_CALL f_dispatch(VkCommandBuffer cb, uint32_t x, uint32_t y, uint32_t z) { SAY("dispatch %#llx %u %u %u\n", H(cb), x, y, z); }

#ifdef NEW
static void exec_log(const char *line) { VLOG("%s", line); }   // (as in vka_exec.c)
static void exec_red(const char *line) { VRED("%s", line); }
static void not_asked(void) { abort(); }
#endif
static void setup(void) {   // after the library was loaded, as the device is made
    V.dev = NEW_HANDLE(VkDevice, 0xde0); V.cond_render = g_case != NO_EXTENSION; V.bda = g_case != NO_ADDRESSES;
    vk = (vka_fns){.vkGetDeviceProcAddr = f_proc, .vkCreateBuffer = f_buffer, .vkDestroyBuffer = f_no_buffer, .vkGetBufferMemoryRequirements = f_needs, .vkAllocateMemory = f_allocate, .vkFreeMemory = f_free,
                   .vkBindBufferMemory = f_bind, .vkGetBufferDeviceAddress = f_address, .vkCreatePipelineLayout = f_layout, .vkDestroyPipelineLayout = f_no_layout, .vkCreateShaderModule = f_module,
                   .vkDestroyShaderModule = f_no_module, .vkCreateComputePipelines = f_pipelines, .vkDestroyPipeline = f_no_pipeline, .vkCmdBindPipeline = f_bind_pipeline, .vkCmdPushConstants = f_push,
                   .vkCmdDispatch = f_dispatch};
#ifdef NEW
    static union { PnVkbExecHost h; void (*all[sizeof(PnVkbExecHost) / sizeof(void (*)(void))])(void); } u;   // (no callback may be null)
    for (size_t i = 0; i < sizeof u.all / sizeof *u.all; i++) u.all[i] = not_asked;
    u.h.log = exec_log; u.h.red = exec_red;
    pn_vkb_exec_host(&u.h);
#endif
}
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs * 0x2545f4914f6cdd1dull; }
static void predicate(VkCommandBuffer cb, unsigned slot, uint32_t i, uint32_t flags, uint64_t a, uint64_t b, uint64_t ka, uint64_t kb) {
    uint32_t off = 0xdeadbeef;
    SAY("predicate %u %u\n", slot, i);
    int r = vka_rcg_pred(cb, slot, i, flags, a, b, ka, kb, &off);
    SAY("-> %d %#x\n", r, off);
}
static void run(void) {
    const VkCommandBuffer cb = NEW_HANDLE(VkCommandBuffer, 0xcb0), other = NEW_HANDLE(VkCommandBuffer, 0xcb1);
    setup();
    SAY("a submission has %u\n", vka_rcg_per());
    predicate(cb, 0, 0, 7, 1, 2, 3, 4);   // before anyone asked
    for (int i = 0; i < 3; i++) SAY("ready %d\n", vka_rcg_ready());
    uint32_t per = vka_rcg_per();
    predicate(NULL, 0, 0, 7, 1, 2, 3, 4);
    const unsigned slots[] = {0, 1, VKA_RCG_SLOTS - 1, VKA_RCG_SLOTS, VKA_RCG_SLOTS + 1, UINT32_MAX};
    const uint32_t at[] = {0, 1, per - 1, per, per + 1, UINT32_MAX};
    for (int s = 0; s < 6; s++) for (int i = 0; i < 6; i++) predicate(s & 1 ? cb : other, slots[s], at[i], (uint32_t)rnd() & 7, rnd(), rnd(), rnd(), rnd());
    for (int i = 0; i < 200; i++) predicate(cb, (unsigned)(rnd() % VKA_RCG_SLOTS), (uint32_t)(rnd() % per), (uint32_t)(rnd() % 8), rnd(), rnd(), rnd(), rnd());
    if (vka_rcg_ready()) for (g_encoder = 0; g_encoder < 2; g_encoder++) {   // (the replay asks for none where it is not ready)
        vka_rcg_cmd(cb, 0, 0); vka_rcg_cmd(cb, 0, 1);
        vka_rcg_cmd(other, (VKA_RCG_SLOTS * per - 1) * 4, 0); vka_rcg_cmd(other, 16, -1);
        encoder_runs();
    }
}
int main(void) {
    for (g_case = 0; g_case < CASES; g_case++) {
        SAY("== case %d\n", g_case);
        fflush(stdout);
        pid_t p = fork();
        if (!p) { run(); fflush(stdout); _exit(0); }
        int st;
        if (p < 0 || waitpid(p, &st, 0) != p || st) { fprintf(stderr, "case %d failed\n", g_case); return 1; }
    }
    return 0;
}
