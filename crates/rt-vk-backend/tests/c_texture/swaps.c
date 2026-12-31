// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What giving an image another VkImage uses of the replay (generate.py): what goes when, and the texture IDs that name it
#define MEM_SH(...) do {} while (0)
#ifdef NEW
#define g_tgen g_tc.views
#define g_soft_n g_tc.soft_n
#define g_img_lim g_tc.budget.limit
#define g_soft_bytes g_tc.soft_bytes
#define img_destroy pn_vkb_tex_image_destroy
#define pn_vkb_tex_read_again redo_add_locked
#define pn_vkb_tex_pool_gone img_pool_dead
#else
static _Atomic uint32_t g_tgen;
static uint64_t g_soft_n, g_soft_bytes, g_img_lim;
#endif
static int pass_open;
static int vka_rp_is_open(void) { return pass_open; }
static VkCommandBuffer vka_up_cur(VkCommandBuffer cb) { put(104); return cb; }
static void vka_up_end(void) { put(105); }
static uint32_t notes;   // that they are called counts, not between which commands
static void vka_imem_zowned(void) { notes += 100; }
static unsigned redirty_ids(vka_img *im) { notes++; return (unsigned)im->serial % 5; }
#define pn_vkb_reg_again redirty_ids
#define pn_vkb_tex_image_take_late(im, n) (pn_vkb_tex_image_take(im, n), redirty_ids(im))   // (no slot is held here, so nothing waits: ../image_content.rs)
static void redo_add_locked(vka_img *im) { notes += 10000; }
static int img_pool_dead(vka_img *im) { return im->serial % 11 == 3; }
static void upload_tracked(vka_img *im, const tex_t *t, VkCommandBuffer cb) { put(109); put64((uintptr_t)im->img); put(t->d.flags); }
static void upload_fill(vka_img *im, const tex_t *t, VkCommandBuffer cb) { put(110); put64((uintptr_t)im->img); put(t->d.flags); }
#ifdef NEW
// Keep the trace of the upload path that soft_harden selected before the two paths were unified.
static int upload_all(vka_img *im, const tex_t *t, VkCommandBuffer cb) {
    if (im->track) upload_tracked(im, t, cb);
    else upload_fill(im, t, cb);
    return 1;
}
#endif
static uint64_t g_soft_whole, g_rebase, g_zown;
#ifdef NEW
static PnTexWhole g_soft_hard;
#else
static vksoft_set g_soft_hard;
#endif
static int storage_able(const vka_img *im, VkFormat need) { return 1; }
static vka_rs_stat vka_rs_st;
static int rs_can_locked(vka_img *im) { return !im->rs_no; }
static int rs_blit_ok(VkFormat f) { VkFormatFeatureFlags ff = feats(f); return (ff & VK_FORMAT_FEATURE_BLIT_SRC_BIT) && (ff & VK_FORMAT_FEATURE_BLIT_DST_BIT); }
#define astc_demote_locked demote_locked   // (not the one of the uploads)
