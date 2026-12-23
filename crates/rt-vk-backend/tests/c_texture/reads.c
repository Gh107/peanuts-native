// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What reading texels back uses of the replay (generate.py): one image at a time, some memory of a sparse pool, a queue that now and then fails
#ifndef NEW   // (today it is the Rust's)
struct vka_img {
    VkImage img;
    vka_fmt f;
    nvn_texdesc d;
    int samples, gpu_owned, rsc;
    uint32_t base, levels, layers;
    VkImageAspectFlags aspect;
    const uint8_t *mem;
    nvn_texlayout L;
    uint64_t serial, pgen;
    const void *pool;
    vka_img *par;
    uint32_t w, h;
    int track, tf, tf_key, astc_transcode;
    uint64_t bytes, last_frame, last_fence;
};
#endif
static vka_img image;
static int has_image, held;
static pool_t sparse;
static pthread_mutex_t vka_rs_mu = PTHREAD_MUTEX_INITIALIZER;
static int vka_ok(void) { return 1; }
static vka_img *vka_tex_acquire(uint64_t serial) { put(30); put64(serial); return has_image ? held++, &image : NULL; }
static void vka_tex_drop(vka_img *im) { held--; }
static int vka_img_lv(const vka_img *im, uint32_t *lv) { return *lv < im->base || *lv - im->base >= im->levels ? 0 : (*lv -= im->base, 1); }
static int vka_rs_on(void) { return image.rsc; }
static int vka_rs_rect(const vka_img *im, int32_t *x, int32_t *y, int32_t *w, int32_t *h) {
    if (!im->rsc) return 1;
    *x = *x * 3 / 2, *y = *y * 3 / 2, *w = (*w * 3 + 1) / 2, *h = (*h * 3 + 1) / 2;
    return im->rsc == 1;
}
static uint64_t vka_hang_ns(void) { return 6000000000; }
static int vka_queue_idle(void) { return nreads % 83 != 3; }
static int pool_sparse(const pool_t *p) { return p == &sparse; }
static uint64_t nvn_sparse_copy(const void *pool, void *dst, uint64_t a, uint64_t n) {   // every third page is unmapped
    for (uint64_t i = 0; i < n; i++) ((uint8_t *)dst)[i] = (i >> 12) % 3 == 2 ? 0 : ((const uint8_t *)(uintptr_t)a)[i];
    return 0;
}
