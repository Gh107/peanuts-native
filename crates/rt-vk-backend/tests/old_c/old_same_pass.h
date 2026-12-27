// SPDX-License-Identifier: GPL-3.0-only
// The same-pass rules of engine/gfx/vk_android/vka_draw.c as they were in C, for compare_same_pass.c. Not built into any host. The open pass (R) and the switch are the
// comparison's own, and the scissor comes with its edges made (rs_sc stays in C).
#pragma once
#include <stdbool.h>
#include "../../../../engine/gfx/nvn/nvn_obj.h"
#include "../../../../engine/gfx/nvn/ir/nvn_ir_gen.h"
#include "pn_rendergraph.h"
static int g_rules;
static struct { struct { struct { uint32_t width, height; } extent; } area; uint32_t full_w, full_h; int area_cut; } R;
static int view_same(const view_t *a, const view_t *b) {
    return a->set_levels == b->set_levels && a->set_layers == b->set_layers && a->set_format == b->set_format && (!a->set_levels || (a->base_level == b->base_level && a->nlevels == b->nlevels)) &&
           (!a->set_layers || (a->min_layer == b->min_layer && a->nlayers == b->nlayers)) && (!a->set_format || a->format == b->format);
}
static int tex_same(const tex_t *a, const tex_t *b, bool ser) {
    uint64_t sa = ser && a && a->magic == MAGIC('T', 'E', 'X', 0) ? a->serial : 0;
    uint64_t sb = ser && b && b->magic == MAGIC('T', 'E', 'X', 0) ? b->serial : 0;
    return pn_rg_tex_same((uint64_t)(uintptr_t)a, sa, (uint64_t)(uintptr_t)b, sb, ser);
}
static int rt_same(const p_set_rt *a, int ha, const p_set_rt *b, int hb) {
    if (!ha || !hb) return !ha && !hb;
    bool ser = pn_rg_rule_on(g_rules, PN_RG_RULE_RT_SERIAL_KEEP);
    if (a->n != b->n || !tex_same(a->depth, b->depth, ser) || !!a->has_dview != !!b->has_dview || (a->has_dview && !view_same(&a->dview, &b->dview))) return 0;
    for (int i = 0; i < a->n && i < 8; i++) {
        if (!tex_same(a->color[i], b->color[i], ser) || !!a->has_cview[i] != !!b->has_cview[i]) return 0;
        if (a->color[i] && a->has_cview[i] && !view_same(&a->cview[i], &b->cview[i])) return 0;
    }
    return 1;
}
static p_set_rt g_miss_rt; static int g_miss_n;
static void rp_miss_reset(void) { g_miss_n = 0; }
static int area_fits(int64_t x1, int64_t y1, const p_set_rt *rt, int has_rt) {
    if (x1 > R.full_w) x1 = R.full_w; if (y1 > R.full_h) y1 = R.full_h;
    if (x1 <= (int64_t)R.area.extent.width && y1 <= (int64_t)R.area.extent.height) return 1;
    if (rt && has_rt) { if (g_miss_n && rt_same(rt, 1, &g_miss_rt, 1)) g_miss_n++; else { g_miss_rt = *rt; g_miss_n = 1; } }
    return 0;
}
static void area_narrow(uint32_t w, uint32_t h, int64_t x0, int64_t y0, int64_t x1, int64_t y1, const p_set_rt *rt, int has_rt) {
    R.full_w = w; R.full_h = h; R.area_cut = 0;
    uint32_t aw = w, ah = h;
    if ((uint64_t)w * h >= (16ull << 20) && !(g_miss_n >= 2 && has_rt && rt_same(rt, 1, &g_miss_rt, 1))) {
        if (x1 > w) x1 = w; if (y1 > h) y1 = h;
        if (x1 > x0 && y1 > y0 && (uint64_t)x1 * y1 * 2 <= (uint64_t)w * h && ((uint32_t)x1 < w || (uint32_t)y1 < h)) {
            aw = (uint32_t)x1; ah = (uint32_t)y1; R.area_cut = 1;
        }
    }
    R.area.extent.width = aw; R.area.extent.height = ah;
}
