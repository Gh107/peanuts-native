// SPDX-License-Identifier: GPL-3.0-only
// The draw call in Rust (src/drawcall.rs) against the C it was (old_drawcall.h): the same random draws on both, and the same Vulkan calls, indices, lookups, log lines and
// counts after every draw. It also fails when a kind of draw did not come. Built and run by tests/test_drawcall_old_c.py.
#include <stdarg.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "vulkan/vulkan_core.h"
#include "pn_vk_backend.h"
typedef struct { int32_t first, count; uint64_t ind, mdi_cnt; } p_draw;   // what the draw call reads of these records (engine/gfx/nvn/ir/nvn_ir_gen.h)
typedef struct { int32_t itype, count, base_vertex; uint64_t ibuf, ind, mdi_cnt; } p_draw_idx;
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) (rnd() % (n))
enum { NTEXT = 1 << 16, NMEM = 1 << 15, NSCRATCH = 1 << 16, UNP_INDEX = 0, UNP_INDIRECT = 1, NVN_INDEX_TYPE_UNSIGNED_BYTE = 0 };
typedef struct { char text[NTEXT]; size_t n; _Alignas(16) uint8_t scratch[NSCRATCH]; uint64_t draws, skipped, dev[PN_VKB_SKIP_CAUSES], unp[2], unp_addr; PnVkbIndex ib; } side;   // what one of the two did
static side g_old, g_new, *g_at;
static void say(const char *f, ...) {
    va_list a; va_start(a, f);
    g_at->n += (size_t)vsnprintf(g_at->text + g_at->n, NTEXT - g_at->n, f, a);
    va_end(a);
    if (g_at->n + 1 >= NTEXT) { printf("too much text\n"); exit(1); }
    g_at->text[g_at->n++] = '\n'; g_at->text[g_at->n] = 0;
}
#define VRED(...) say("[RED] " __VA_ARGS__)
#define VRED_ONCE(...) do { static _Atomic int once_; if (atomic_fetch_add(&once_, 1) < 50) VRED(__VA_ARGS__); } while (0)
static void new_red(const char *line) { say("[RED] %s", line); }
static int red_repeat(void) { return 50; }

// ---------- Guest memory, scratch memory and what else the replay has ----------
static uint8_t g_mem[NMEM + 8]; static uint64_t g_lo, g_placed, g_off, g_no_read; static int g_no_scratch;   // at g_lo, its first g_placed bytes placed at g_off of a buffer
static uint64_t vka_gpu_addr_run(uint64_t addr, uint64_t n, VkBuffer *b, VkDeviceSize *o) {
    say("place %llx %llx", (unsigned long long)addr, (unsigned long long)n);
    if (addr < g_lo || addr - g_lo >= g_placed) return 0;
    uint64_t rest = g_placed - (addr - g_lo); *b = (VkBuffer)(uintptr_t)0x101; *o = addr - g_lo + g_off;
    return rest < n ? rest : n;
}
static int vka_gpu_addr(uint64_t a, uint64_t n, VkBuffer *b, VkDeviceSize *o) { return n != 0 && vka_gpu_addr_run(a, n, b, o) == n; }
static int cpu_read(uint64_t addr, void *out, size_t n) {
    say("read %llx %llx", (unsigned long long)addr, (unsigned long long)n);
    if (addr < g_lo || addr - g_lo > NMEM || n > NMEM - (addr - g_lo) || addr == g_no_read) return 0;
    memcpy(out, g_mem + (addr - g_lo), n); return 1;
}
typedef struct { VkBuffer buf; uint8_t *ptr; VkDeviceSize off; } vka_span;
static int vka_scratch(VkDeviceSize n, VkDeviceSize align, vka_span *s) {
    say("scratch %llx %llx", (unsigned long long)n, (unsigned long long)align);
    if (g_no_scratch || n > NSCRATCH) return 0;
    memset(g_at->scratch, 0xa5, (size_t)n); *s = (vka_span){(VkBuffer)(uintptr_t)0x202, g_at->scratch, 0x1000}; return 1;
}
static void ub_trk_add(uint32_t cls, uint64_t addr, uint64_t n) { say("reads %u %llx %llx", cls, (unsigned long long)addr, (unsigned long long)n); }
static int tail_bind(uint32_t cls, uint64_t addr, uint64_t *len, uint64_t declared, uint64_t align, VkBuffer *b, VkDeviceSize *o) { return 0; }   // (DM_NVN_TAIL_RELEASE, off)
static void vka_tf_begin(VkCommandBuffer cb) { say("capture %p", (void *)cb); }
static void vka_tf_end(VkCommandBuffer cb) { say("captured %p", (void *)cb); }

// ---------- Vulkan ----------
#define X8(v) (unsigned long long)(uintptr_t)(v)
static VkIndexType g_ty; static VkBuffer g_buf;   // bound last
static void bind_index(VkCommandBuffer c, VkBuffer b, VkDeviceSize o, VkIndexType t) { say("bind %llx %llx %llx %d", X8(c), X8(b), X8(o), t); g_ty = t; g_buf = b; }
static void bind_range(VkCommandBuffer c, VkBuffer b, VkDeviceSize o, VkDeviceSize s, VkIndexType t) { say("bind %llx %llx %llx+%llx %d", X8(c), X8(b), X8(o), X8(s), t); g_ty = t; g_buf = b; }
static void draw(VkCommandBuffer c, uint32_t n, uint32_t i, uint32_t f, uint32_t b) { say("draw %llx %u %u %u %u", X8(c), n, i, f, b); }
static void indexed(const char *what, VkCommandBuffer c, uint32_t n, uint32_t i, uint32_t f, int32_t v, uint32_t b) {
    uint64_t sum = 0;
    if (g_buf == (VkBuffer)(uintptr_t)0x202) for (size_t k = 0; k < n * (size_t)(g_ty == VK_INDEX_TYPE_UINT32 ? 4 : 2); k++) sum = (sum ^ g_at->scratch[k]) * 0x100000001b3ull;   // the indices made
    say("%s %llx %u %u %u %d %u: %llx", what, X8(c), n, i, f, v, b, (unsigned long long)sum);
}
static void draw_indexed(VkCommandBuffer c, uint32_t n, uint32_t i, uint32_t f, int32_t v, uint32_t b) { indexed("indexed", c, n, i, f, v, b); }
static void draw_wrapped(VkCommandBuffer c, uint32_t n, uint32_t i, uint32_t f, int32_t v, uint32_t b) { indexed("wrapped", c, n, i, f, v, b); }
static void indirect(VkCommandBuffer c, VkBuffer b, VkDeviceSize o, uint32_t n, uint32_t s) { say("indirect %llx %llx %llx %u %u", X8(c), X8(b), X8(o), n, s); }
static void indexed_indirect(VkCommandBuffer c, VkBuffer b, VkDeviceSize o, uint32_t n, uint32_t s) { say("indexed indirect %llx %llx %llx %u %u", X8(c), X8(b), X8(o), n, s); }
static void counted(VkCommandBuffer c, VkBuffer b, VkDeviceSize o, VkBuffer cb, VkDeviceSize co, uint32_t n, uint32_t s) { say("counted %llx %llx %llx %llx %llx %u %u", X8(c), X8(b), X8(o), X8(cb), X8(co), n, s); }
static void indexed_counted(VkCommandBuffer c, VkBuffer b, VkDeviceSize o, VkBuffer cb, VkDeviceSize co, uint32_t n, uint32_t s) { say("indexed counted %llx %llx %llx %llx %llx %u %u", X8(c), X8(b), X8(o), X8(cb), X8(co), n, s); }
static struct {
    PFN_vkCmdBindIndexBuffer vkCmdBindIndexBuffer; PFN_vkCmdBindIndexBuffer2KHR vkCmdBindIndexBuffer2KHR; PFN_vkCmdDraw vkCmdDraw; PFN_vkCmdDrawIndexed vkCmdDrawIndexed;
    PFN_vkCmdDrawIndirect vkCmdDrawIndirect; PFN_vkCmdDrawIndexedIndirect vkCmdDrawIndexedIndirect; PFN_vkCmdDrawIndirectCount vkCmdDrawIndirectCount;
    PFN_vkCmdDrawIndexedIndirectCount vkCmdDrawIndexedIndirectCount;
} vk = {bind_index, bind_range, draw, draw_indexed, indirect, indexed_indirect, counted, indexed_counted};

// ---------- The old C ----------
static VkCommandBuffer g_cb = (VkCommandBuffer)(uintptr_t)0xcb; static uint32_t g_draw_caps; static PnVkbFacts DF; static struct { int idx8; } V; static struct { uint32_t pr; } DY;
uint32_t g_diag; int g_vattr_clear;
#define g_draws (g_at->draws)
#define g_skipped (g_at->skipped)
#define UNPLACED(k, a) do { g_at->unp[k]++; g_at->unp_addr = (a); } while (0)
#define SKIP(...) do { g_skipped++; static _Atomic int n_; if (atomic_fetch_add(&n_, 1) < 4) VRED(__VA_ARGS__); return; } while (0)
#define SKIPD(c, ...) do { g_at->dev[c]++; SKIP(__VA_ARGS__); } while (0)
#define SKIPU(k, a, ...) do { UNPLACED(k, a); SKIP(__VA_ARGS__); } while (0)
#include "old_drawcall.h"

// ---------- As vka_draw.c calls the new one ----------
static uint64_t call_place(uint64_t a, uint64_t n, void **b, uint64_t *o) { return vka_gpu_addr_run(a, n, (VkBuffer *)b, (VkDeviceSize *)o); }
static int call_scratch(uint64_t n, uint64_t align, PnVkbScratch *out) { return vka_scratch(n, align, (vka_span *)out); }
static void call_capture(void *cb) { vka_tf_begin(cb); }
static void call_captured(void *cb) { vka_tf_end(cb); }
#define CALL(f) (const PnVkbFn *)&vk.f
static const PnVkbCallHost g_call_host = {
    CALL(vkCmdBindIndexBuffer), CALL(vkCmdBindIndexBuffer2KHR), CALL(vkCmdDraw), CALL(vkCmdDrawIndexed), CALL(vkCmdDrawIndirect), CALL(vkCmdDrawIndexedIndirect),
    CALL(vkCmdDrawIndirectCount), CALL(vkCmdDrawIndexedIndirectCount), call_place, cpu_read, call_scratch, ub_trk_add, call_capture, call_captured};
static uint32_t new_draw(int expand, const p_draw *dw, const p_draw_idx *di, uint64_t ind, uint64_t mdi, uint32_t mdi_n, uint32_t mdi_st, uint32_t inst, uint32_t binst, int l6, int tfc) {
    PnVkbCall c = {.cmd = g_cb, .args = ind, .draws = mdi, .most = mdi_n, .stride = mdi_st, .count = (uint32_t)(dw ? dw->count : di->count), .instances = inst, .base_instance = binst,
                   .expand = expand, .bytes = V.idx8, .restarts = DY.pr, .proof = l6 == 1, .capture = tfc, .part = mdi != 0};
    if (dw) c.first = (uint32_t)dw->first; else c.indices = di->ibuf, c.base_vertex = di->base_vertex;
    uint32_t how = pn_vkb_draw_call(&g_call_host, &g_new.ib, &DF, &c, g_diag);
    if (how > PN_VKB_CALL_NOTHING) g_skipped++;
    if (how == PN_VKB_CALL_NO_FEATURE) g_at->dev[PN_VKB_SKIP_FEATURE]++;
    if (how == PN_VKB_CALL_NO_INDICES) UNPLACED(UNP_INDEX, c.indices);
    if (how == PN_VKB_CALL_NO_ARGUMENTS) UNPLACED(UNP_INDIRECT, ind);
    if (how == PN_VKB_CALL_DRAWN) g_draws++;
    return how;
}

static const char *const kinds[] = {"\nindexed ", "\nwrapped ", "\ndraw ", "\nindirect ", "\nindexed indirect ", "\ncounted ", "\nindexed counted ", "\ncapture ", "no aligned, fully placed",
    "arguments at", "are not readable", "8-bit indices at", "an indirect draw of 8-bit", "exceeds the Vulkan", "widened 8-bit", "count read on the CPU at replay", "with transform feedback",
    "does not restart here", "driver segment's base"};
enum { NKIND = sizeof kinds / sizeof *kinds, NDRAW = 1000000 };
int main(void) {
    static PnVkbState st; static uint64_t seen[NKIND], how[8], restarted, in_place, arena;
    pn_vkb_diag_init(&(PnVkbDiagHost){.red = new_red, .log = new_red, .red_repeat = red_repeat});
    for (int i = 0; i < NDRAW; i++) {
        if (!(i % 64)) {   // the game's memory: small indices, with restart indices of every type among them
            for (int k = 0; k < NMEM; k++) g_mem[k] = R(4) ? (uint8_t)R(40) : 0;
            for (int k = 0; k < 1500; k++) memset(g_mem + R(NMEM - 4), 0xff, 1 + R(4));
            g_lo = 0x10000 + (R(4) ? 0 : R(8)); g_placed = R(8) ? NMEM : R(NMEM); g_off = R(6) ? 0x100 : R(16);
        }
        if (!R(8)) V.idx8 = (int)R(2);
        if (!R(8)) vk.vkCmdDrawIndexed = R(2) ? draw_indexed : draw_wrapped;   // (the replay's table changes while a game runs)
        if (!R(8)) g_draw_caps = (R(2) ? PN_VKB_DRAW_INDEX_RANGE : 0) | (R(4) ? PN_VKB_DRAW_BUFFER_FILTER : 0) | (R(2) ? PN_VKB_DRAW_LIST_RESTART : 0);
        int idx = R(4) != 0, topo = R(3) ? VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST : (int)R(6), expand = R(4) ? 0 : 1 + (int)R(2), type = (int)R(3);
        uint64_t at = g_lo + (R(8) ? R(512) << type : R(NMEM + 64)), ind = !expand && !R(4) ? g_lo + (R(8) ? R(2000) * 4 : R(NMEM + 64)) : 0, mdi = ind && R(2) ? g_lo + (R(8) ? R(2000) * 4 : R(NMEM + 64)) : 0;
        if (!R(64)) at = 0;
        uint32_t most = mdi && R(3) ? 1 + (uint32_t)R(40) : 0, stride = most ? (uint32_t)(20 + 4 * R(4)) : 0, inst = 1 + (uint32_t)R(3), binst = (uint32_t)R(3);
        int32_t count = 1 + (int32_t)(R(8) ? R(60) : R(6000)); if (!idx && !R(50)) count = -1 - (int32_t)R(3);   // (an indirect record's count is any)
        g_no_read = R(16) ? 0 : at; g_no_scratch = !R(32);
        st.restart[0] = R(3) != 0; st.restart[1] = R(8) ? (type == 0 ? 0xffu : type == 1 ? 0xffffu : R(3) ? 0xffffffffu : 0xffffu) : (uint32_t)R(40); st.tf_on = !R(12);
        DY.pr = (uint32_t)R(2);
        p_draw dw = {.count = count, .first = (int32_t)R(9), .ind = ind, .mdi_cnt = mdi}; p_draw_idx di = {.itype = type, .count = count, .base_vertex = (int32_t)R(9) - 4, .ibuf = at, .ind = ind, .mdi_cnt = mdi};
        DF.state = &st; DF.topology = topo; DF.index_type = idx ? type : -1; DF.index_count = (uint32_t)count; DF.flags = g_draw_caps | (ind ? PN_VKB_DRAW_INDIRECT : 0);
        int tfc = !ind && !expand && st.tf_on && R(2);
        if (!R(50)) g_old.ib.valid = g_new.ib.valid = 0;   // a new command buffer
        g_old.n = g_new.n = 0; g_old.text[0] = g_new.text[0] = 0;
        g_at = &g_old; say("draw %d", i); IB = g_old.ib; old_draw(&st, topo, expand, idx ? NULL : &dw, idx ? &di : NULL, ind, mdi, most, stride, inst, binst, 0, tfc); g_old.ib = IB;
        g_at = &g_new; say("draw %d", i); uint32_t h = new_draw(expand, idx ? NULL : &dw, idx ? &di : NULL, ind, mdi, most, stride, inst, binst, 0, tfc); how[h]++;
        if (!R(32)) {   // a mesh draw made through compute
            VkBuffer a = (VkBuffer)(uintptr_t)0x303, r = (VkBuffer)(uintptr_t)0x304; int x = (int)R(2); arena++;
            g_at = &g_old; IB = g_old.ib;
            if (x) { ib_bind(a, 0, VK_WHOLE_SIZE, VK_INDEX_TYPE_UINT32); vk.vkCmdDrawIndexedIndirect(g_cb, r, 64, 1, 20); } else vk.vkCmdDrawIndirect(g_cb, r, 64, 1, 16);
            g_old.ib = IB; g_at = &g_new; pn_vkb_draw_arena(&g_call_host, &g_new.ib, g_cb, g_draw_caps, x ? a : NULL, r, 64);
        }
        if (strcmp(g_old.text, g_new.text) || memcmp(&g_old.ib, &g_new.ib, sizeof g_old.ib) || g_old.draws != g_new.draws || g_old.skipped != g_new.skipped ||
            memcmp(g_old.dev, g_new.dev, sizeof g_old.dev) || memcmp(g_old.unp, g_new.unp, sizeof g_old.unp) || g_old.unp_addr != g_new.unp_addr) {
            printf("DIFF: type %d topology %d expand %d count %d, draws %llu %llu skipped %llu %llu\nold:\n%s\nnew:\n%s\n", idx ? type : -1, topo, expand, count, (unsigned long long)g_old.draws,
                   (unsigned long long)g_new.draws, (unsigned long long)g_old.skipped, (unsigned long long)g_new.skipped, g_old.text, g_new.text);
            return 1;
        }
        restarted += idx && !expand && strstr(g_new.text, "\nscratch ") && type && h == PN_VKB_CALL_DRAWN;
        in_place += idx && !expand && !strstr(g_new.text, "\nscratch ") && strstr(g_new.text, "\nread ") && strstr(g_new.text, "\nplace ") && !ind && h == PN_VKB_CALL_DRAWN;
        for (int k = 0; k < NKIND; k++) seen[k] += strstr(g_new.text, kinds[k]) != NULL;
    }
    for (int k = 0; k < NKIND; k++) if (!seen[k]) { printf("no draw with '%s'\n", kinds[k]); return 1; }
    for (uint32_t k = 0; k <= PN_VKB_CALL_NO_ARGUMENTS; k++) if (!how[k]) { printf("no draw ended with %u\n", k); return 1; }
    if (!restarted || !in_place || !arena) { printf("no list was restarted, none of those without the index was drawn in place, or no arena drawn\n"); return 1; }
    printf("%d draws the same: %llu drawn, %llu nothing, %llu skipped, %llu lists restarted on the CPU, %llu drawn in place, %llu arenas\n", NDRAW, (unsigned long long)how[0], (unsigned long long)how[1],
           (unsigned long long)(how[2] + how[3] + how[4] + how[5]), (unsigned long long)restarted, (unsigned long long)in_place, (unsigned long long)arena);
    return 0;
}
