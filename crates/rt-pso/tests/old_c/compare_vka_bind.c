// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-pso/src/bind_walk.rs against the C it was ported from (old_vka_bind.h):
// identical walk results, refusal messages, tabpool rewrites/IDs, driver segments, and support buffers.
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "old_vka_bind.h"
#include "pn_pso.h"

_Static_assert(sizeof(vka_range) == sizeof(PnVkaRange), "vka_range size");
_Static_assert(sizeof(vka_bstate) == sizeof(PnVkaBstate), "vka_bstate size");
_Static_assert(sizeof(vka_res) == sizeof(PnVkaRes), "vka_res size");
_Static_assert(sizeof(dmsh_vk_entry) == sizeof(PnVkaEntry), "dmsh_vk_entry size");
_Static_assert(sizeof(dmsh_vk_bind) == sizeof(PnVkaBind), "dmsh_vk_bind size");

static uint64_t rng_state = 0x243f6a8885a308d3ull;
static uint64_t rnd(void) {
    rng_state ^= rng_state << 13;
    rng_state ^= rng_state >> 7;
    rng_state ^= rng_state << 17;
    return rng_state >> 5;
}

static long nf, n_checks;
#define CHECK(c, ...) do { \
    n_checks++; \
    if (!(c) && nf++ < 16) { \
        printf("FAIL line %d: ", __LINE__); \
        printf(__VA_ARGS__); \
        printf("\n"); \
    } \
} while (0)

typedef struct {
    uint64_t base;
    uint8_t *data;
    size_t len;
    size_t fail_gt;
} mem_ctx;

static int rd_mem(void *ctx, uint64_t addr, void *out, size_t n) {
    const mem_ctx *m = (const mem_ctx *)ctx;
    if (!m || !m->data) {
        return 0;
    }
    if (m->fail_gt && n > m->fail_gt) {
        return 0;
    }
    if (addr < m->base) {
        return 0;
    }
    uint64_t off = addr - m->base;
    if (off > m->len || n > m->len - (size_t)off) {
        return 0;
    }
    memcpy(out, m->data + off, n);
    return 1;
}

static int res_eq(const vka_res *a, const PnVkaRes *b) {
    return a->what == b->what && a->desc == b->desc && a->flags == b->flags && a->dim == b->dim
        && a->binding == b->binding && a->elem == b->elem && a->bank == b->bank
        && a->tid == b->tid && a->sid == b->sid && a->addr == b->addr && a->size == b->size;
}

static int bind_eq(const dmsh_vk_bind *a, const PnVkaBind *b) {
    return a->kind == b->kind && a->desc == b->desc && a->binding == b->binding
        && a->set == b->set && a->flags == b->flags && a->count == b->count
        && a->reg == b->reg && a->off == b->off && a->skind == b->skind
        && a->dim == b->dim && a->sreg == b->sreg && a->soff == b->soff
        && a->step == b->step && a->bytes == b->bytes;
}

static void fill_state(vka_bstate *s, uint64_t mem_base) {
    memset(s, 0, sizeof *s);
    for (int st = 0; st < VKA_NSTAGE; st++) {
        for (int r = 0; r < 16; r++) {
            if (rnd() & 3) {
                s->ubo[st][r].addr = mem_base + (rnd() % 512) * 4;
                s->ubo[st][r].size = (rnd() & 3) ? (64 + (rnd() % 1024)) : 0;
            }
            if (rnd() & 3) {
                s->ssbo[st][r].addr = 0x200000ull + (rnd() % 4096) * 4;
                s->ssbo[st][r].size = (rnd() & 3) ? (16 + (rnd() % 4096)) : 0;
            }
        }
        for (int r = 0; r < VKA_NTEX; r++) {
            if (rnd() & 1) {
                uint64_t hi = (rnd() & 7) == 0 ? (1ull << 33) : 0;
                s->tex[st][r] = hi | (rnd() & 0x3ff) | ((rnd() & 0x7f) << 20);
            }
        }
        for (int r = 0; r < 128; r++) {
            if (rnd() & 1) {
                s->samp[st][r] = ((rnd() & 0x7f) << 20) | (rnd() & 0xff);
            }
        }
        for (int r = 0; r < 32; r++) {
            if (rnd() & 1) {
                s->img[st][r] = (rnd() & 0x3ff) | ((rnd() & 0x1f) << 20);
            }
        }
    }
    for (int p = 0; p < 2; p++) {
        for (size_t i = 0; i < DMSH_PUSH_SIZE; i++) {
            s->push[p][i] = (uint8_t)rnd();
        }
    }
    s->tex_base = (int)(rnd() % 10000);
    s->samp_base = (int)(rnd() % 4000);
    s->tex_first = (rnd() & 3) == 0 ? 256 : 0;
    s->samp_first = (rnd() & 3) == 0 ? 256 : 0;
    s->base_instance = (uint32_t)rnd();
    s->dispatch[0] = 1 + (uint32_t)(rnd() % 64);
    s->dispatch[1] = 1 + (uint32_t)(rnd() % 64);
    s->dispatch[2] = 1 + (uint32_t)(rnd() % 64);
    s->nvn2 = (uint32_t)(rnd() & 1);
    static const uint32_t smps[] = {0, 1, 2, 3, 4, 5, 8, 12, 16, 32};
    s->samples = smps[rnd() % (sizeof smps / sizeof smps[0])];
}

static void test_tex_slot_and_c2(void) {
    static vka_bstate s;
    fill_state(&s, 0x100000);
    for (int st = 0; st < VKA_NSTAGE; st++) {
        for (unsigned reg = 0; reg < VKA_NTEX + 8; reg++) {
            uint64_t a = old_vbind_tex_slot(&s, st, reg);
            uint64_t b = pn_pso_vka_tex_slot((const PnVkaBstate *)&s, st, reg);
            CHECK(a == b, "tex_slot st=%d reg=%u: %#llx != %#llx", st, reg,
                  (unsigned long long)a, (unsigned long long)b);
        }
        for (unsigned off = 0; off < DMSH_DRV_SIZE + 32; off += 4) {
            uint64_t a = old_vbind_c2_handle(&s, st, off);
            uint64_t b = pn_pso_vka_c2_handle((const PnVkaBstate *)&s, st, off);
            CHECK(a == b, "c2_handle st=%d off=%#x: %#llx != %#llx", st, off,
                  (unsigned long long)a, (unsigned long long)b);
        }
    }
}

static void compare_walk_case(const vka_bstate *s, int st, const dmsh_vk_entry *e, const dmsh_vk_bind *bs,
                              uint32_t ssbo_align, uint64_t dev_align, int texu_elem, vka_read_fn rd,
                              void *ctx, int max, int init_pool, int use_pool_ptr, size_t whyn) {
    vka_res oa[128];
    PnVkaRes ob[128];
    memset(oa, 0xA5, sizeof oa);
    memset(ob, 0x5A, sizeof ob);
    char wa[256], wb[256];
    memset(wa, 0xCC, sizeof wa);
    memset(wb, 0xCC, sizeof wb);
    int pa = init_pool, pb = init_pool;

    int ra = old_vbind_walk(s, st, e, bs, ssbo_align, dev_align, texu_elem, rd, ctx,
                            oa, max, use_pool_ptr ? &pa : NULL, whyn ? wa : NULL, whyn);
    int rb = pn_pso_vka_walk((const PnVkaBstate *)s, st, (const PnVkaEntry *)e, (const PnVkaBind *)bs,
                             ssbo_align, dev_align, texu_elem, rd, ctx,
                             ob, max, use_pool_ptr ? &pb : NULL, whyn ? wb : NULL, whyn);
    CHECK(ra == rb, "walk ret mismatch: %d != %d (st=%d max=%d)", ra, rb, st, max);
    if (use_pool_ptr) {
        CHECK(pa == pb, "walk uses_pool mismatch: %d != %d", pa, pb);
    }
    if (ra == VKA_WALK_REFUSE && whyn > 0) {
        CHECK(!strcmp(wa, wb), "walk why mismatch: '%s' != '%s'", wa, wb);
    }
    if (ra > 0 && ra == rb) {
        for (int i = 0; i < ra; i++) {
            CHECK(res_eq(&oa[i], &ob[i]), "walk res[%d] mismatch: what %u/%u bank %d/%d tid %d/%d sid %d/%d addr %#llx/%#llx size %llu/%llu",
                  i, oa[i].what, ob[i].what, oa[i].bank, ob[i].bank, oa[i].tid, ob[i].tid, oa[i].sid, ob[i].sid,
                  (unsigned long long)oa[i].addr, (unsigned long long)ob[i].addr,
                  (unsigned long long)oa[i].size, (unsigned long long)ob[i].size);
            if (oa[i].what == VKA_R_BUF || oa[i].what == VKA_R_DRV) {
                CHECK(oa[i].bank == ob[i].bank, "walk res[%d] bank mismatch on what=%u: %d != %d",
                      i, oa[i].what, oa[i].bank, ob[i].bank);
            }
        }
    }
}

static void test_walk_targeted_and_random(void) {
    uint8_t mem_buf[4096];
    for (size_t i = 0; i < sizeof mem_buf; i++) {
        mem_buf[i] = (uint8_t)rnd();
    }
    mem_ctx mc = {0x100000ull, mem_buf, sizeof mem_buf, 0};

    static vka_bstate s;
    fill_state(&s, mc.base);
    s.ubo[1][0] = (vka_range){mc.base, 1024};
    s.ubo[1][2] = (vka_range){mc.base + 0x100, 256};
    s.ubo[1][15] = (vka_range){0, 0};
    s.ssbo[1][3] = (vka_range){0x200040, 128};
    s.ssbo[1][4] = (vka_range){0x200010, 16};
    s.tex_first = 0;
    s.samp_first = 0;

    // Targeted reversed OR, standard OR, both sampler bits, two full handles, SAMP_RAW, NOSLOT.
    uint32_t w;
    w = 6u << 20; memcpy(mem_buf + 0x50, &w, 4);
    w = 5u; memcpy(mem_buf + 0x108, &w, 4);
    w = 5u; memcpy(mem_buf + 0x58, &w, 4);
    w = 6u << 20; memcpy(mem_buf + 0x110, &w, 4);
    w = 5u | (4u << 20); memcpy(mem_buf + 0x60, &w, 4);
    w = 2u << 20; memcpy(mem_buf + 0x118, &w, 4);
    w = 5u; memcpy(mem_buf + 0x68, &w, 4);
    w = 9u; memcpy(mem_buf + 0x120, &w, 4);
    w = 5u | (6u << 20); memcpy(mem_buf + 0x78, &w, 4);
    w = 12u | (2u << 20); memcpy(mem_buf + 0x130, &w, 4);

    dmsh_vk_bind edge_bs[] = {
        {.kind = DMSH_VK_KIND_CBUF, .desc = 6, .binding = 0, .count = 1, .reg = 2},
        {.kind = DMSH_VK_KIND_CBUF, .desc = 6, .binding = 20, .count = 1, .reg = 15},
        {.kind = DMSH_VK_KIND_DRVCB, .desc = 6, .binding = 21, .count = 1, .reg = 2},
        {.kind = DMSH_VK_KIND_SBUF, .desc = 7, .binding = 22, .count = 1, .reg = 3},
        {.kind = DMSH_VK_KIND_UBO_PTR, .desc = 7, .binding = 23, .count = 1, .reg = 0},
        {.kind = DMSH_VK_KIND_TEX_UBO, .desc = 1, .binding = 1, .count = 1, .reg = 0, .off = 0x50, .skind = DMSH_VK_KIND_SAMP_UBO, .sreg = 2, .soff = 8},
        {.kind = DMSH_VK_KIND_TEX_UBO, .desc = 1, .binding = 2, .count = 1, .reg = 0, .off = 0x58, .skind = DMSH_VK_KIND_SAMP_UBO, .sreg = 2, .soff = 0x10},
        {.kind = DMSH_VK_KIND_TEX_UBO, .desc = 1, .binding = 3, .count = 1, .reg = 0, .off = 0x60, .skind = DMSH_VK_KIND_SAMP_UBO, .sreg = 2, .soff = 0x18},
        {.kind = DMSH_VK_KIND_TEX_UBO, .desc = 1, .binding = 4, .count = 1, .reg = 0, .off = 0x68, .skind = DMSH_VK_KIND_SAMP_UBO, .sreg = 2, .soff = 0x20, .flags = DMSH_VK_BF_SAMP_RAW},
        {.kind = DMSH_VK_KIND_TEX_UBO, .desc = 1, .binding = 5, .count = 1, .reg = 0, .off = 0x78, .skind = DMSH_VK_KIND_SAMP_UBO, .sreg = 2, .soff = 0x30},
        {.kind = DMSH_VK_KIND_TEX_UBO, .desc = 1, .binding = 6, .count = 1, .reg = DMSH_PUSH_BANK - 3, .off = 12, .skind = DMSH_VK_KIND_SAMP_UBO, .sreg = DMSH_PUSH_BANK - 3, .soff = 12},
        {.kind = DMSH_VK_KIND_SAMP_C2A, .desc = 0, .binding = 7, .count = 3, .reg = -1, .off = DMSH_C2_TEX, .soff = DMSH_C2_SAMP, .flags = DMSH_VK_BF_NOSLOT},
        {.kind = DMSH_VK_KIND_TEX_DYN, .desc = 4, .binding = 8, .count = 4, .reg = -1},
        {.kind = DMSH_VK_KIND_TEX_DYN, .desc = 2, .binding = 9, .count = 4, .reg = -1},
        {.kind = DMSH_VK_KIND_SAMP_DYN, .desc = 0, .binding = 10, .count = 4, .reg = -1},
        {.kind = DMSH_VK_KIND_IMG_UBO, .desc = 3, .binding = 11, .count = 3, .reg = 0, .off = 0x40, .step = 16},
        {.kind = DMSH_VK_KIND_GMEM_MAP, .desc = 7, .binding = 12, .count = 1, .reg = -1},
        {.kind = DMSH_VK_KIND_GMEM_LOG, .desc = 7, .binding = 13, .count = 1, .reg = -1},
        {.kind = DMSH_VK_KIND_SHARED_SPILL, .desc = 7, .binding = 14, .count = 1, .reg = -1, .bytes = 4096},
        {.kind = DMSH_VK_KIND_TEX_POOL, .desc = 2, .binding = 0, .set = 1},
    };
    dmsh_vk_entry ee = {.stage = DMSH_VK_STAGE_FS, .bind_count = (uint16_t)(sizeof edge_bs / sizeof edge_bs[0])};
    compare_walk_case(&s, 1, &ee, edge_bs, 0, 64, 1, rd_mem, &mc, 128, 0, 1, 200);
    compare_walk_case(&s, 1, &ee, edge_bs, 64, 64, 0, rd_mem, &mc, 128, 0, 1, 200);
    compare_walk_case(&s, 1, &ee, edge_bs, 0, 64, 1, rd_mem, &mc, 5, 0, 1, 200);
    compare_walk_case(&s, 1, &ee, edge_bs, 0, 64, 1, rd_mem, &mc, 5, 0, 1, 10);
    compare_walk_case(&s, 1, &ee, edge_bs, 0, 64, 1, rd_mem, &mc, 5, 0, 1, 1);
    compare_walk_case(&s, 1, &ee, edge_bs, 0, 64, 1, rd_mem, &mc, 5, 0, 1, 0);
    compare_walk_case(&s, -1, &ee, edge_bs, 0, 64, 1, rd_mem, &mc, 128, 0, 1, 200);
    compare_walk_case(&s, 8, &ee, edge_bs, 0, 64, 1, rd_mem, &mc, 128, 0, 1, 200);

    // Refusal edge cases: unaligned SSBO, unknown kind, bad kind, bad shared spill.
    dmsh_vk_bind ref_ssbo = {.kind = DMSH_VK_KIND_SBUF, .desc = 7, .binding = 256, .count = 1, .reg = 4};
    dmsh_vk_bind ref_unk = {.kind = DMSH_VK_KIND_UNKNOWN, .binding = 77};
    dmsh_vk_bind ref_bad = {.kind = 123, .binding = 88, .count = 1};
    dmsh_vk_bind ref_sp0 = {.kind = DMSH_VK_KIND_SHARED_SPILL, .desc = 7, .binding = 99, .count = 1, .bytes = 0};
    dmsh_vk_bind ref_sp3 = {.kind = DMSH_VK_KIND_SHARED_SPILL, .desc = 7, .binding = 99, .count = 1, .bytes = 3};
    dmsh_vk_entry e1 = {.stage = DMSH_VK_STAGE_FS, .bind_count = 1};
    compare_walk_case(&s, 1, &e1, &ref_ssbo, 0, 64, 1, rd_mem, &mc, 16, 0, 1, 200);
    compare_walk_case(&s, 1, &e1, &ref_ssbo, 0, 64, 1, rd_mem, &mc, 16, 0, 1, 25);
    compare_walk_case(&s, 1, &e1, &ref_ssbo, 64, 64, 1, rd_mem, &mc, 16, 0, 1, 200);
    compare_walk_case(&s, 1, &e1, &ref_unk, 0, 64, 1, rd_mem, &mc, 16, 0, 1, 200);
    compare_walk_case(&s, 1, &e1, &ref_bad, 0, 64, 1, rd_mem, &mc, 16, 0, 1, 200);
    compare_walk_case(&s, 5, &e1, &ref_sp0, 64, 64, 1, rd_mem, &mc, 16, 0, 1, 200);
    compare_walk_case(&s, 5, &e1, &ref_sp3, 64, 64, 1, rd_mem, &mc, 16, 0, 1, 200);

    // Randomized multi-binding walks across all stages and kinds.
    static const uint8_t kinds[] = {
        DMSH_VK_KIND_CBUF, DMSH_VK_KIND_C1, DMSH_VK_KIND_DRVCB, DMSH_VK_KIND_SUPPORT,
        DMSH_VK_KIND_SBUF, DMSH_VK_KIND_SBUF_UBO, DMSH_VK_KIND_UBO_PTR, DMSH_VK_KIND_TEX,
        DMSH_VK_KIND_TBUF, DMSH_VK_KIND_IMG, DMSH_VK_KIND_SAMP, DMSH_VK_KIND_SAMP_TEX,
        DMSH_VK_KIND_SAMP_ID, DMSH_VK_KIND_TEX_UBO, DMSH_VK_KIND_SAMP_UBO, DMSH_VK_KIND_TEX_C2A,
        DMSH_VK_KIND_SAMP_C2A, DMSH_VK_KIND_TEX_POOL, DMSH_VK_KIND_SAMP_POOL, DMSH_VK_KIND_GMEM_MAP,
        DMSH_VK_KIND_GMEM_LOG, DMSH_VK_KIND_SHARED_SPILL, DMSH_VK_KIND_TEX_DYN, DMSH_VK_KIND_SAMP_DYN,
        DMSH_VK_KIND_IMG_UBO, DMSH_VK_KIND_UNKNOWN, 77,
    };
    static const uint8_t skinds[] = {
        0, DMSH_VK_KIND_SAMP, DMSH_VK_KIND_SAMP_TEX, DMSH_VK_KIND_SAMP_ID, DMSH_VK_KIND_SAMP_UBO, DMSH_VK_KIND_SAMP_C2A
    };
    static const int16_t regs[] = {-1, 0, 1, 2, 5, 15, 16, DMSH_PUSH_BANK - 3, 31, 32, 35, 40, 128, 255, 256};

    for (int trial = 0; trial < 400; trial++) {
        if ((trial & 15) == 0) {
            fill_state(&s, mc.base);
        }
        int st = (int)(rnd() % 10) - 1; // includes -1 and 8
        unsigned nb = (unsigned)(rnd() % 12);
        dmsh_vk_bind bs[12];
        memset(bs, 0, sizeof bs);
        for (unsigned i = 0; i < nb; i++) {
            bs[i].kind = kinds[rnd() % (sizeof kinds / sizeof kinds[0])];
            bs[i].desc = (uint8_t)(rnd() % 10);
            bs[i].binding = (uint16_t)(rnd() % 384);
            bs[i].set = (rnd() & 15) == 0 ? 1 : 0;
            bs[i].flags = (uint8_t)((rnd() & 3) ? 0 : (rnd() & 0xff));
            bs[i].count = (uint16_t)(rnd() % 5);
            bs[i].reg = regs[rnd() % (sizeof regs / sizeof regs[0])];
            bs[i].off = (uint16_t)((rnd() % 64) * 4);
            bs[i].skind = skinds[rnd() % (sizeof skinds / sizeof skinds[0])];
            bs[i].dim = (uint8_t)(rnd() & 0xff);
            bs[i].sreg = regs[rnd() % (sizeof regs / sizeof regs[0])];
            bs[i].soff = (rnd() & 3) == 0 ? 0xFFFF : (uint16_t)((rnd() % 64) * 4);
            bs[i].step = (rnd() & 3) ? 0 : (uint16_t)((1 + (rnd() % 8)) * 4);
            bs[i].bytes = (rnd() & 3) ? (uint32_t)((1 + (rnd() % 64)) * 4) : (uint32_t)(rnd() % 6);
        }
        dmsh_vk_entry e = {.bind_count = (uint16_t)nb};
        uint32_t ssbo_align = (rnd() & 1) ? 64 : 0;
        uint64_t dev_align = (rnd() & 1) ? 64 : 16;
        int texu_elem = (int)(rnd() & 1);
        int max = (rnd() & 7) == 0 ? (int)(rnd() % 8) : 128;
        compare_walk_case(&s, st, &e, bs, ssbo_align, dev_align, texu_elem,
                          (rnd() & 7) ? rd_mem : NULL, &mc, max, (int)(rnd() & 3), (int)(rnd() & 1), 200);
    }
}

static void test_tabpool(void) {
    static const uint8_t skinds[] = {
        DMSH_VK_KIND_SAMP, DMSH_VK_KIND_SAMP_TEX, DMSH_VK_KIND_SAMP_ID, DMSH_VK_KIND_SAMP_UBO, DMSH_VK_KIND_SAMP_C2A
    };
    for (int trial = 0; trial < 200; trial++) {
        dmsh_vk_bind a = {0};
        a.kind = DMSH_VK_KIND_TEX_UBO;
        a.desc = 1;
        a.binding = (uint16_t)(rnd() % 300);
        a.flags = (uint8_t)(rnd() & 0x3f);
        a.count = (uint16_t)(1 + (rnd() % 200));
        a.reg = (int16_t)((int)(rnd() % 18) - 1);
        a.off = (uint16_t)((rnd() % 128) * 4);
        a.skind = skinds[rnd() % (sizeof skinds / sizeof skinds[0])];
        a.dim = (uint8_t)(rnd() & 0xff);
        a.sreg = (int16_t)((int)(rnd() % 64) - 1);
        a.soff = (rnd() & 1) ? 0xFFFF : (uint16_t)((rnd() % 128) * 4);
        PnVkaBind b;
        memcpy(&b, &a, sizeof b);
        old_vbind_tabpool_record(&a);
        pn_pso_vka_tabpool_record(&b);
        CHECK(bind_eq(&a, &b), "tabpool_record mismatch trial %d", trial);
    }

    uint8_t mem_buf[4096];
    for (size_t i = 0; i < sizeof mem_buf; i += 4) {
        uint32_t v = (rnd() & 3) == 0 ? 0 : (uint32_t)((rnd() & 0x7ff) | ((rnd() & 0x3f) << 20));
        memcpy(mem_buf + i, &v, 4);
    }
    mem_ctx mc = {0x500000ull, mem_buf, sizeof mem_buf, 0};
    static vka_bstate s;
    fill_state(&s, mc.base);
    s.ubo[1][0] = (vka_range){mc.base, 2048};
    s.ubo[1][1] = (vka_range){mc.base + 512, 0};
    s.ubo[1][2] = (vka_range){mc.base + 1024, 24};

    for (int mode = 0; mode < 4; mode++) {
        mc.fail_gt = (mode & 1) ? 4 : 0; // force chunk fallback on odd modes
        s.tex_first = (mode & 2) ? 256 : 0;
        dmsh_vk_bind bs[5] = {
            {.kind = DMSH_VK_KIND_TEX_UBO, .desc = 1, .binding = 1, .count = 130, .reg = 0, .off = 0x20, .skind = DMSH_VK_KIND_SAMP, .sreg = 2, .soff = 0xFFFF, .dim = 1},
            {.kind = DMSH_VK_KIND_TEX_UBO, .desc = 1, .binding = 2, .count = 130, .reg = 0, .off = 0x20, .skind = DMSH_VK_KIND_SAMP_UBO, .sreg = 0, .soff = 0x20, .dim = 2},
            {.kind = DMSH_VK_KIND_TEX_UBO, .desc = 1, .binding = 3, .count = 10, .reg = 2, .off = 0x08, .skind = DMSH_VK_KIND_SAMP_ID, .sreg = 5, .soff = 0xFFFF, .dim = 3},
            {.kind = DMSH_VK_KIND_TEX_UBO, .desc = 1, .binding = 4, .count = 70, .reg = 1, .off = 0x10, .skind = DMSH_VK_KIND_SAMP, .sreg = 1, .soff = 0xFFFF, .dim = 5},
            {.kind = DMSH_VK_KIND_CBUF, .desc = 6, .binding = 5, .count = 1, .reg = 0},
        };
        for (int i = 0; i < 4; i++) {
            old_vbind_tabpool_record(&bs[i]);
        }
        dmsh_vk_entry e = {.bind_count = 5};
        static const int caps[] = {0, 1, 10, 64, 256};
        for (size_t ci = 0; ci < sizeof caps / sizeof caps[0]; ci++) {
            int max = caps[ci];
            int ia[256], ib[256];
            memset(ia, 0x11, sizeof ia);
            memset(ib, 0x22, sizeof ib);
            uint8_t da = 0x77, db = 0x77;
            int na = old_vbind_tabpool_ids(&s, 1, &e, bs, rd_mem, &mc, ia, max, &da);
            int nb = pn_pso_vka_tabpool_ids((const PnVkaBstate *)&s, 1, (const PnVkaEntry *)&e,
                                            (const PnVkaBind *)bs, rd_mem, &mc, ib, max, &db);
            CHECK(na == nb && da == db, "tabpool_ids mode=%d max=%d: n %d/%d dim %u/%u", mode, max, na, nb, da, db);
            if (na == nb && na > 0) {
                CHECK(!memcmp(ia, ib, (size_t)na * sizeof(int)), "tabpool_ids content mode=%d max=%d", mode, max);
            }
        }
    }
}

static void test_drv_and_support(void) {
    static const int banks[] = {-1, 0, 1, 2, DMSH_PUSH_BANK, 30};
    for (size_t bi = 0; bi < sizeof banks / sizeof banks[0]; bi++) {
        CHECK(old_vbind_drv_size(banks[bi]) == pn_pso_vka_drv_size(banks[bi]), "drv_size bank=%d", banks[bi]);
    }
    static vka_bstate s;
    uint8_t da[DMSH_DRV_SIZE], db[DMSH_DRV_SIZE];
    for (int trial = 0; trial < 40; trial++) {
        fill_state(&s, 0x100000);
        for (int st = 0; st < VKA_NSTAGE; st++) {
            for (size_t bi = 0; bi < sizeof banks / sizeof banks[0]; bi++) {
                int bank = banks[bi];
                size_t sz = old_vbind_drv_size(bank);
                for (int pool = 0; pool < 4; pool++) {
                    memset(da, 0xAA, sizeof da);
                    memset(db, 0x55, sizeof db);
                    old_vbind_drv_fill(&s, st, bank, pool, da);
                    pn_pso_vka_drv_fill((const PnVkaBstate *)&s, st, bank, pool, db);
                    if (bank == 0 && st == 1) {
                        pn_vkb_sample_rows(db + DMSH_C0_SAMPLE_TABLE, s.samples, s.nvn2 != 0);
                    }
                    CHECK(!memcmp(da, db, sz), "drv_fill trial=%d st=%d bank=%d pool=%d nvn2=%u samples=%u",
                          trial, st, bank, pool, s.nvn2, s.samples);
                }
            }
        }
    }
    // Explicitly check pixel-stage bank 0 sample rows for both NVN (nvn2=0) and NVN2 (nvn2=1).
    static const uint32_t sample_counts[] = {0, 1, 2, 4, 8, 16};
    for (size_t si = 0; si < sizeof sample_counts / sizeof sample_counts[0]; si++) {
        uint8_t d0[DMSH_DRV_SIZE] = {0}, d1[DMSH_DRV_SIZE] = {0};
        s.samples = sample_counts[si];
        for (uint32_t nvn2 = 0; nvn2 <= 1; nvn2++) {
            s.nvn2 = nvn2;
            memset(da, 0xAA, sizeof da);
            memset(db, 0x55, sizeof db);
            old_vbind_drv_fill(&s, 1, 0, 0, da);
            pn_pso_vka_drv_fill((const PnVkaBstate *)&s, 1, 0, 0, db);
            uint8_t zeros[32] = {0};
            CHECK(!memcmp(db + DMSH_C0_SAMPLE_TABLE, zeros, sizeof zeros),
                  "pn_pso_vka_drv_fill left non-zero sample block (samples=%u nvn2=%u)", s.samples, nvn2);
            pn_vkb_sample_rows(db + DMSH_C0_SAMPLE_TABLE, s.samples, s.nvn2 != 0);
            CHECK(!memcmp(da, db, DMSH_DRV_SIZE),
                  "drv_fill sample rows mismatch (samples=%u nvn2=%u)", s.samples, nvn2);
            memcpy(nvn2 ? d1 : d0, db, DMSH_DRV_SIZE);
        }
        uint32_t eff = s.samples >= 1 && s.samples <= 16 && (s.samples & (s.samples - 1)) == 0 ? s.samples : 1;
        for (uint32_t k = 0; k < eff; k++) {
            CHECK((d0[DMSH_C0_SAMPLE_TABLE + k] ^ 0x88u) == d1[DMSH_C0_SAMPLE_TABLE + k],
                  "nvn2 sample[%u] flip mismatch (samples=%u)", k, s.samples);
        }
        CHECK(!memcmp(d0 + DMSH_C0_SAMPLE_INFO, d1 + DMSH_C0_SAMPLE_INFO, 16),
              "nvn2 sample info mismatch (samples=%u)", s.samples);
    }
    static const size_t sizes[] = {0, 1, 191, 192, 195, 196, 200, 1344, 1348, 1392, 2048, 4096};
    uint8_t sa[4096], sb[4096];
    for (size_t si = 0; si < sizeof sizes / sizeof sizes[0]; si++) {
        size_t n = sizes[si];
        memset(sa, 0xEE, sizeof sa);
        memset(sb, 0x33, sizeof sb);
        old_vbind_support_fill(sa, n);
        pn_pso_vka_support_fill(sb, n);
        if (n > 0) {
            CHECK(!memcmp(sa, sb, n), "support_fill n=%zu", n);
        }
    }
}

int main(void) {
    test_tex_slot_and_c2();
    test_walk_targeted_and_random();
    test_tabpool();
    test_drv_and_support();
    if (nf) {
        printf("compare_vka_bind: %ld failures out of %ld checks\n", nf, n_checks);
        return 1;
    }
    printf("compare_vka_bind: ok (%ld checks)\n", n_checks);
    return 0;
}
