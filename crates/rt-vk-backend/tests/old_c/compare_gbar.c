// SPDX-License-Identifier: GPL-3.0-only
// The game's barriers in Rust (src/exec/gbar.rs) against the C they were (vka_gbar.c): random commands into three command buffers over a made-up driver, and a check sum of every
// call it gets with its values, of every answer and of the statistics lines, for 48 sets of switches and drivers. gbar_sums.txt has what the C made.
// Built and run by tests/test_gbar_old_c.py, which puts in how vka.h and vka_dev.c call the Rust (GBAR_CALLS, GBAR_INSTALL). The C called parts of rt-rendergraph that went with
// it: to make the sums again, take both from the commit before the move and build this with -DOLD_C='"<its vka_gbar.c>"', an empty vka.h beside that file, and its librt_host.a.
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan_core.h>
#include "pn_engine_config.h"
#include "pn_rendergraph.h"
#include "pn_vk_backend.h"

#define COMMANDS(X) X(vkCmdPipelineBarrier) X(vkCmdCopyBuffer) X(vkCmdUpdateBuffer) X(vkCmdFillBuffer) X(vkCmdCopyBufferToImage) X(vkCmdCopyImageToBuffer) \
    X(vkCmdCopyImage) X(vkCmdBlitImage) X(vkCmdResolveImage) X(vkCmdClearColorImage) X(vkCmdClearDepthStencilImage) X(vkCmdBeginRendering) X(vkCmdBeginRenderPass) \
    X(vkCmdDispatch) X(vkCmdDispatchIndirect) X(vkCmdDispatchBase)
#define FIELD(f) PFN_##f f;
static struct { COMMANDS(FIELD) } vk;

static uint64_t seed;
static uint32_t rnd(uint32_t n) { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; return (uint32_t)(seed >> 33) % n; }
static uint64_t sum = 0xcbf29ce484222325ull, calls, barriers, asked;   // barriers: those the driver got, asked: those made here
static void hash(uint64_t v) { sum = (sum ^ v) * 0x100000001b3ull; sum ^= sum >> 29; }
static void a_call(int what, void *cb, int n, const uint64_t *v) { calls++; hash(0xe0000 + what); hash((uintptr_t)cb); for (int i = 0; i < n; i++) hash(v[i]); }
#define CALL(what, ...) do { const uint64_t v_[] = {__VA_ARGS__}; a_call(what, cb, sizeof v_ / sizeof *v_, v_); } while (0)
#define P(p) (uint64_t)(uintptr_t)(p)

// ---------- the driver
static void VKAPI_CALL d_vkCmdPipelineBarrier(VkCommandBuffer cb, VkPipelineStageFlags s, VkPipelineStageFlags d, VkDependencyFlags f, uint32_t nm, const VkMemoryBarrier *m, uint32_t nb,
                                              const VkBufferMemoryBarrier *b, uint32_t ni, const VkImageMemoryBarrier *i) {
    barriers++;
    CALL(1, s, d, f, nm, nb, P(b), ni, P(i));
    for (uint32_t k = 0; k < nm; k++) CALL(2, m[k].sType, P(m[k].pNext), m[k].srcAccessMask, m[k].dstAccessMask);
}
static void VKAPI_CALL d_vkCmdCopyBuffer(VkCommandBuffer cb, VkBuffer s, VkBuffer d, uint32_t n, const VkBufferCopy *r) { CALL(3, P(s), P(d), n, P(r)); }
static void VKAPI_CALL d_vkCmdUpdateBuffer(VkCommandBuffer cb, VkBuffer d, VkDeviceSize o, VkDeviceSize n, const void *p) { CALL(4, P(d), o, n, P(p)); }
static void VKAPI_CALL d_vkCmdFillBuffer(VkCommandBuffer cb, VkBuffer d, VkDeviceSize o, VkDeviceSize n, uint32_t v) { CALL(5, P(d), o, n, v); }
static void VKAPI_CALL d_vkCmdCopyBufferToImage(VkCommandBuffer cb, VkBuffer b, VkImage i, VkImageLayout l, uint32_t n, const VkBufferImageCopy *r) { CALL(6, P(b), P(i), l, n, P(r)); }
static void VKAPI_CALL d_vkCmdCopyImageToBuffer(VkCommandBuffer cb, VkImage i, VkImageLayout l, VkBuffer b, uint32_t n, const VkBufferImageCopy *r) { CALL(7, P(i), l, P(b), n, P(r)); }
static void VKAPI_CALL d_vkCmdCopyImage(VkCommandBuffer cb, VkImage s, VkImageLayout sl, VkImage d, VkImageLayout dl, uint32_t n, const VkImageCopy *r) { CALL(8, P(s), sl, P(d), dl, n, P(r)); }
static void VKAPI_CALL d_vkCmdBlitImage(VkCommandBuffer cb, VkImage s, VkImageLayout sl, VkImage d, VkImageLayout dl, uint32_t n, const VkImageBlit *r, VkFilter f) {
    CALL(9, P(s), sl, P(d), dl, n, P(r), f);
}
static void VKAPI_CALL d_vkCmdResolveImage(VkCommandBuffer cb, VkImage s, VkImageLayout sl, VkImage d, VkImageLayout dl, uint32_t n, const VkImageResolve *r) {
    CALL(10, P(s), sl, P(d), dl, n, P(r));
}
static void VKAPI_CALL d_vkCmdClearColorImage(VkCommandBuffer cb, VkImage i, VkImageLayout l, const VkClearColorValue *v, uint32_t n, const VkImageSubresourceRange *r) {
    CALL(11, P(i), l, P(v), n, P(r));
}
static void VKAPI_CALL d_vkCmdClearDepthStencilImage(VkCommandBuffer cb, VkImage i, VkImageLayout l, const VkClearDepthStencilValue *v, uint32_t n, const VkImageSubresourceRange *r) {
    CALL(12, P(i), l, P(v), n, P(r));
}
static void VKAPI_CALL d_vkCmdBeginRendering(VkCommandBuffer cb, const VkRenderingInfo *i) { CALL(13, P(i)); }
static void VKAPI_CALL d_vkCmdBeginRenderPass(VkCommandBuffer cb, const VkRenderPassBeginInfo *i, VkSubpassContents c) { CALL(14, P(i), c); }
static void VKAPI_CALL d_vkCmdDispatch(VkCommandBuffer cb, uint32_t x, uint32_t y, uint32_t z) { CALL(15, x, y, z); }
static void VKAPI_CALL d_vkCmdDispatchIndirect(VkCommandBuffer cb, VkBuffer b, VkDeviceSize o) { CALL(16, P(b), o); }
static void VKAPI_CALL d_vkCmdDispatchBase(VkCommandBuffer cb, uint32_t a, uint32_t b, uint32_t c, uint32_t x, uint32_t y, uint32_t z) { CALL(17, a, b, c, x, y, z); }

// ---------- the replay
static struct PnLiveControls live; static int no_live, pass_open, quiet;
struct PnLiveControls *vka_rt_live(void) { return no_live ? NULL : &live; }
int vka_rp_is_open(void) { return pass_open; }
int vka_rg_quiet(void) { a_call(20, NULL, 0, NULL); return quiet; }
int vka_bar_scoped(void) { return no_live || atomic_load_explicit(&live.bar_scoped, memory_order_relaxed); }
_Atomic(VkCommandBuffer) vka_disp_pend; uint64_t vka_disp_cleared;
static void settled(VkCommandBuffer cb) { VkCommandBuffer p = cb; if (cb && atomic_compare_exchange_strong(&vka_disp_pend, &p, VK_NULL_HANDLE)) vka_disp_cleared++; }
static void barrier_of(VkCommandBuffer cb, uint32_t s, uint32_t sa, uint32_t d, uint32_t da) {   // (through the table, as every barrier)
    VkMemoryBarrier m = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = sa, .dstAccessMask = da};
    asked++;
    vk.vkCmdPipelineBarrier(cb, s, d, 0, 1, &m, 0, NULL, 0, NULL);
}
static const uint32_t ALL = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, COMPUTE = VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, READ = VK_ACCESS_MEMORY_READ_BIT, WRITE = VK_ACCESS_MEMORY_WRITE_BIT;
static void full_barrier(VkCommandBuffer cb) { settled(cb); barrier_of(cb, ALL, WRITE, ALL, READ | WRITE); }
void vka_barrier_stages_at(VkCommandBuffer cb, VkPipelineStageFlags s, VkAccessFlags sa, VkPipelineStageFlags d, VkAccessFlags da, const char *file, int line) {
    hash(file != NULL && line > 0);
    if (!vka_bar_scoped()) { full_barrier(cb); return; }
    if ((s & COMPUTE) && (sa & VK_ACCESS_SHADER_WRITE_BIT) && d == ALL) settled(cb);
    barrier_of(cb, s, sa, d, da);
}
#ifdef OLD_C
#define vka_barrier_stages(cb, s, sa, d, da) vka_barrier_stages_at(cb, s, sa, d, da, "vka_gbar.c", __LINE__)
void vka_gbar_pass_end_imgs(VkCommandBuffer cb, uint32_t src, uint32_t src_acc, uint32_t dst, uint32_t dst_acc, int rules, vka_img *const *ims, int n);
#include OLD_C
#else
#include GBAR_CALLS
static void vka_gbar_install(void) {
#include GBAR_INSTALL
}
#endif

// ---------- random commands
enum { IMAGES = 24 };
static vka_img images[IMAGES];
static void make_images(void) {
    for (int i = 0; i < IMAGES; i++) {
        vka_img *im = &images[i];
        memset(im, 0, sizeof *im);
        im->serial = rnd(12) ? 1 + rnd(40) : 0;
        im->mem = (void *)(uintptr_t)(rnd(12) ? 0x1000 * (uint64_t)rnd(48) : UINT64_MAX - 0x1800);
        im->L.size = rnd(12) ? 0x800 * (uint64_t)(1 + rnd(8)) : 0;
        if (!rnd(12)) im->vpool = im;
        if (!rnd(12)) im->par = im;
        im->gl_ahb = !rnd(12);
        im->m.z = !rnd(12);
        im->m.fam = !rnd(12);
    }
}
static VkCommandBuffer buffers[4];   // the last is none
static VkCommandBuffer current;
static VkCommandBuffer any_buffer(void) { return rnd(8) ? current : buffers[rnd(4)]; }
#define H(type) ((type)(uintptr_t)(0x100 + rnd(4096)))
// the handles of a call that takes more than one, drawn before it: compilers evaluate a call's arguments in different orders, and the sums need one
static uintptr_t handles[3];
#define DRAW(n) for (int h_ = 0; h_ < (n); h_++) handles[h_] = H(uintptr_t)
#define D(i, type) ((type)handles[i])
static void switches(int set) {
    static const int32_t rules[] = {-1, 0, PN_RG_RULE_B3_END_NARROW, PN_RG_RULE_B3_CLEAR_ONLY, PN_RG_RULE_B3_END_NARROW | PN_RG_RULE_B3_CLEAR_ONLY, PN_RG_RULES_DEFAULT | PN_RG_RULE_B3_CLEAR_ONLY};
    int s = set < 24 ? set : (int)rnd(24);   // the second half changes them as it goes
    atomic_store(&live.rg_rules, rules[s % 6]);
    atomic_store(&live.bar_narrow, !(s / 6 & 1));
    atomic_store(&live.bar_scoped, !(s / 12 & 1));
    no_live = set >= 24 && !rnd(8);
}
static void pass_end(VkCommandBuffer cb) {
    static const uint32_t from[][2] = {{0x400, 0x100}, {0x700, 0x500}, {0x408, 0x140}, {0x8400, 0x140}, {0x10000, 0x8000}, {0, 0}};
    int k = rnd(8) ? (int)rnd(3) : (int)rnd(6), n = rnd(20) ? (int)rnd(10) : (int)rnd(20) - 1;
    int32_t r = no_live ? -1 : atomic_load(&live.rg_rules);
    vka_img *ims[20];
    for (int i = 0; i < 20; i++) ims[i] = rnd(16) ? &images[rnd(IMAGES)] : NULL;
    vka_gbar_pass_end_imgs(cb, from[k][0], from[k][1], ALL, READ | WRITE, r, rnd(6) ? ims : NULL, n);
}
static void barrier_any(VkCommandBuffer cb) {
    static const uint32_t stages[] = {0x10000, 0x800, 0x1000, 0x4000, 0x8000, 0x480, 0x10800}, accesses[] = {0, 0x8000, 0x10000, 0x18000, 0x40, 0x60, 0x1000, 0x100};
    VkMemoryBarrier m[3];
    uint32_t n = rnd(4), images_too = !rnd(5), buffers_too = !rnd(5), s = rnd(3) ? stages[rnd(7)] : ALL, d = rnd(3) ? ALL : stages[rnd(7)];
    for (int i = 0; i < 3; i++) m[i] = (VkMemoryBarrier){VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = accesses[rnd(8)], .dstAccessMask = rnd(3) ? READ | WRITE : accesses[rnd(8)]};
    VkDependencyFlags f = rnd(4);
    asked++;
    DRAW(2);
    vk.vkCmdPipelineBarrier(cb, s, d, f, n, n ? m : NULL, buffers_too, D(0, void *), images_too, D(1, void *));
}
static void step(int set) {
    char line[600];
    VkCommandBuffer cb = any_buffer();
    uint32_t a = rnd(9), b = rnd(9), c = rnd(9), n = 1 + rnd(3);
    quiet = rnd(2);
    switch (rnd(30)) {
    case 0: if (!rnd(6)) { vka_gbar_settle(current); current = buffers[rnd(3)]; vka_gbar_cb(current); pass_open = 0; } break;
    case 1: vka_gbar_settle(cb); break;
    case 2: case 3: case 4: case 5: case 6: {
        pass_open = !rnd(12);
        int taken = vka_gbar_game(cb, rnd(3) ? rnd(8) : rnd(64));
        hash(taken);
        if (!taken) full_barrier(cb);
    } break;
    case 7: case 8: case 9: case 10: case 11: vk.vkCmdDispatch(cb, a, b, c); atomic_exchange(&vka_disp_pend, cb); break;
    case 12: vk.vkCmdDispatchIndirect(cb, H(VkBuffer), a); break;
    case 13: if (vk.vkCmdDispatchBase) vk.vkCmdDispatchBase(cb, a, b, c, n, a + 1, b + 1); break;
    case 14: full_barrier(cb); break;
    case 15: barrier_any(cb); break;
    case 16: DRAW(3); vk.vkCmdCopyBuffer(cb, D(0, VkBuffer), D(1, VkBuffer), n, D(2, void *)); break;
    case 17: DRAW(2); vk.vkCmdUpdateBuffer(cb, D(0, VkBuffer), a, b, D(1, void *)); break;
    case 18: vk.vkCmdFillBuffer(cb, H(VkBuffer), a, (uint64_t)b << 33, c); break;
    case 19:
        DRAW(3); vk.vkCmdCopyBufferToImage(cb, D(0, VkBuffer), D(1, VkImage), a, n, D(2, void *));
        DRAW(3); vk.vkCmdCopyImageToBuffer(cb, D(0, VkImage), b, D(1, VkBuffer), n, D(2, void *));
        break;
    case 20:
        DRAW(3); vk.vkCmdCopyImage(cb, D(0, VkImage), a, D(1, VkImage), b, n, D(2, void *));
        if (vk.vkCmdResolveImage) { DRAW(3); vk.vkCmdResolveImage(cb, D(0, VkImage), b, D(1, VkImage), c, n, D(2, void *)); }
        break;
    case 21: DRAW(3); vk.vkCmdBlitImage(cb, D(0, VkImage), a, D(1, VkImage), b, n, D(2, void *), c); break;
    case 22: DRAW(3); vk.vkCmdClearColorImage(cb, D(0, VkImage), a, D(1, void *), n, D(2, void *)); break;
    case 23: DRAW(3); vk.vkCmdClearDepthStencilImage(cb, D(0, VkImage), a, D(1, void *), n, D(2, void *)); break;
    case 24: if (vk.vkCmdBeginRenderPass) { DRAW(1); vk.vkCmdBeginRenderPass(cb, D(0, void *), rnd(2)); pass_end(cb); } break;
    case 25: case 26: if (!vk.vkCmdBeginRendering) break; vk.vkCmdBeginRendering(cb, H(void *)); if (!rnd(5)) barrier_any(cb); pass_end(cb); break;
    case 27: case 28: {   // passes that only clear; now and then the begin does not come
        for (uint32_t i = 0; i < n; i++) {
            const vka_img *im = rnd(16) ? &images[rnd(IMAGES)] : NULL;
            vka_gbar_try_clear_only(cb, im);
            if (vk.vkCmdBeginRendering && rnd(12)) vk.vkCmdBeginRendering(cb, H(void *));
            vka_gbar_clear_end(cb, 0x400, 0x100, ALL, READ | WRITE, im);
        }
    } break;
    case 29:
        if (!rnd(40)) make_images();
        if (!rnd(8)) switches(set);
        if (rnd(60)) break;
        a = rnd(4) ? sizeof line : 1 + rnd(200);
        vka_gbar_stats(line, a, rnd(12) ? 1 + rnd(300) : 0);
        for (const char *p = line; *p; p++) hash((uint8_t)*p);
        calls += line[0] != 0;
        break;
    }
    hash(vka_disp_cleared); hash((uintptr_t)atomic_load(&vka_disp_pend));
}
static void run(int set) {
    seed = 88172645463325252ull + 977 * (uint64_t)set;
#define DRIVER(f) vk.f = d_##f;
    COMMANDS(DRIVER)
    if (set % 5 == 1) vk.vkCmdDispatchBase = NULL;   // what the driver lacks stays NULL
    if (set % 5 == 2) vk.vkCmdBeginRendering = NULL;
    if (set % 5 == 3) vk.vkCmdBeginRenderPass = NULL, vk.vkCmdResolveImage = NULL;
    vka_gbar_install();
    vka_gbar_install();
#define THERE(f) hash(vk.f != NULL); hash(vk.f != d_##f);
    COMMANDS(THERE)
    for (int i = 0; i < 3; i++) buffers[i] = (VkCommandBuffer)(uintptr_t)(0x1000 * (i + 1));
    make_images();
    switches(set);
    for (int i = 0; i < 100; i++) step(set);   // (before there is a command buffer of the replay's)
    current = buffers[0];
    vka_gbar_cb(current);
    for (int i = 0; i < 60000; i++) step(set);
    printf("%d %016llx %llu calls, %llu barriers put in\n", set, (unsigned long long)sum, (unsigned long long)calls, (unsigned long long)(barriers - asked));
}
static void VKAPI_CALL nothing(VkCommandBuffer cb, uint32_t x, uint32_t y, uint32_t z) { atomic_signal_fence(memory_order_seq_cst); }
static void time_it(void) {   // --time: what a dispatch costs, into another command buffer and into the replay's, alone and after a game barrier
    vk.vkCmdDispatch = nothing;
    vk.vkCmdPipelineBarrier = (PFN_vkCmdPipelineBarrier)nothing;
    vka_gbar_install();
    atomic_store(&live.rg_rules, -1); atomic_store(&live.bar_narrow, true); atomic_store(&live.bar_scoped, true);
    for (int how = 0; how < 3; how++) {
        double best = 1e9;
        for (int k = 0; k < 7; k++) {
            VkCommandBuffer cb = (VkCommandBuffer)(uintptr_t)0x1000;
            vka_gbar_cb(cb);
            full_barrier(cb);
            if (!how) cb = (VkCommandBuffer)(uintptr_t)0x2000;
            struct timespec a, b;
            clock_gettime(CLOCK_MONOTONIC, &a);
            for (int i = 0; i < 5000000; i++) { vk.vkCmdDispatch(cb, i, 1, 1); if (how == 2) vka_gbar_game(cb, 0); }
            clock_gettime(CLOCK_MONOTONIC, &b);
            double ns = ((double)(b.tv_sec - a.tv_sec) * 1e9 + (double)(b.tv_nsec - a.tv_nsec)) / 5e6;
            if (ns < best) best = ns;
        }
        printf("%s: %.2f ns\n", how == 0 ? "another command buffer" : how == 1 ? "the replay's" : "with a game barrier each", best);
    }
}
int main(int argc, char **argv) {
    if (argc > 1 && !strcmp(argv[1], "--time")) { time_it(); return 0; }
    for (int set = 0; set < 48; set++) {   // a process each: the table is filled once
        int st;
        fflush(stdout);
        pid_t p = fork();
        if (!p) { run(set); fflush(stdout); _exit(0); }
        if (p < 0 || waitpid(p, &st, 0) != p || !WIFEXITED(st) || WEXITSTATUS(st)) { printf("set %d failed\n", set); return 1; }
    }
    return 0;
}
