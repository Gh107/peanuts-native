// SPDX-License-Identifier: GPL-3.0-only
// Exercise the actual C table and ZeroFG wrapper types. The callbacks only count and check.
#include <assert.h>
#include <stdlib.h>
#include <string.h>
#include "zerofg/zerofg_c.h"
#include "pn_vk_backend.h"
#define NX_LSFG 1
#include "vka_fg_backend.h"

extern const vka_fg_backend vka_fg_zerofg;
static int fail, alive, barriers, calls, copies;
static unsigned slot, phases;
static uint64_t count;
static vka_img images[5];

static void unused(void) { abort(); }
static void log_line(const char *s) { assert(*s); }
static int repeat(void) { return 1; }
static void drop(void *im) { assert(im == images + 3 || im == images + 4); alive--; }
static void destroy_view(VkDevice d, VkImageView v, const VkAllocationCallbacks *a) {
    assert((uintptr_t)v == 13 || (uintptr_t)v == 14);
    alive--;
}
static vka_img *allocate(VkExtent2D e, int i, VkImageView *view) {
    assert(i == 3 || i == 4);
    if (fail == i) {
        *view = (VkImageView)99; // Undefined output on failure. Never destroy it.
        return NULL;
    }
    *view = (VkImageView)(uintptr_t)(10 + i);
    alive += 2;
    return images + i;
}
static void layout(VkCommandBuffer cb, VkImage im, VkImageAspectFlags aspect, VkImageLayout from, VkImageLayout to) {
    assert(aspect == VK_IMAGE_ASPECT_COLOR_BIT && !from && to == VK_IMAGE_LAYOUT_GENERAL);
    barriers++;
}
static void copy_done(void *cb, const char *file, int line) { copies++; }
zfg *zfg_create(const zfg_config *c, int *status) {
    assert(c->api_version == VK_API_VERSION_1_3 && c->frame_contexts == 6 && c->economy);
    assert(c->subgroup_size == 32 && c->subgroup_max_size == 64);
    if (fail == 5) { *status = 2; return NULL; }
    alive++;
    return (zfg *)images;
}
void zfg_destroy(zfg *z) { assert(z == (zfg *)images); alive--; }
int zfg_resize(zfg *z, uint32_t w, uint32_t h, VkFormat in, VkFormat out) {
    assert(w == 320 && h == 240 && in == VK_FORMAT_R8G8B8A8_UNORM && out == in);
    return fail == 6;
}
int zfg_interpolate(zfg *z, VkCommandBuffer cb, uint32_t ctx, const zfg_image *a, const zfg_image *b, float phase, const zfg_image *out) {
    assert(ctx == 3 * slot + calls && phase == (float)(calls + 1) / (phases + 1));
    assert(a->sequence == count && b->sequence == count + 1 && !out->sequence);
    assert(a->image == images[3 + ((count + 1) & 1)].img && b->image == images[3 + (count & 1)].img);
    assert(out->image == images[calls].img && (uintptr_t)out->view == 10 + calls);
    assert(out->format == VK_FORMAT_R8G8B8A8_UNORM && out->layout == VK_IMAGE_LAYOUT_GENERAL);
    assert(out->width == 320 && out->height == 240 && out->usage == 15);
    calls++;
    return fail == 7 && calls == 2;
}

int main(void) {
    PnVkbTexHost host;
    PnVkbTexDevice device = {0};
    for (size_t i = 0; i < sizeof host; i += sizeof(PnVkbFn))
        memcpy((char *)&host + i, &(PnVkbFn){unused}, sizeof(PnVkbFn));
    for (size_t i = 0; i < sizeof device.fns; i += sizeof(PnVkbFn))
        memcpy((char *)&device.fns + i, &(PnVkbFn){unused}, sizeof(PnVkbFn));
    host.log = host.red = log_line;
    host.red_repeat = repeat;
    host.drop_image = drop;
    host.barrier = copy_done;
    device.fns.destroy_image_view = (PnVkbFn)destroy_view;
    assert(pn_vkb_tex_init(&host, &device));
    const vka_fg_backend *be = &vka_fg_zerofg;
    assert(!strcmp(be->name, "zerofg") && be->slots == 2 && !be->ready && !be->debug_images && !be->uses_flow);
    char why[160];
    zfg_config cfg = {.subgroup_size = 32, .subgroup_max_size = 64};
    const char *missing[] = {"Vulkan 1.3", "synchronization2", "shaderStorageImageExtendedFormats"};
    for (int step = 0; step <= 3; step++) {
        cfg.api_version = step ? VK_API_VERSION_1_3 : VK_API_VERSION_1_2;
        cfg.synchronization2 = step >= 2;
        cfg.extended_formats = step >= 3;
        pn_vkb_zfg_device(&cfg, VK_API_VERSION_1_3, (PnVkbFn)zfg_create, (PnVkbFn)zfg_resize, (PnVkbFn)zfg_interpolate,
                          (PnVkbFn)zfg_destroy, (PnVkbFn)allocate, (PnVkbFn)layout);
        assert(be->load(why, sizeof why) == (step == 3));
        if (step < 3) assert(strstr(why, missing[step]));
    }
    vka_img *outs[] = {images, images + 1, images + 2};
    VkImageView views[] = {(VkImageView)10, (VkImageView)11, (VkImageView)12};
    for (uintptr_t i = 0; i < 5; i++) {
        images[i].img = (VkImage)(i + 1);
        images[i].usage = 15;
    }
    VkExtent2D size = {320, 240};
    for (fail = 3; fail <= 6; fail++) {
        assert(!be->build(size, 0, outs, views));
        be->free();
        assert(!alive);
    }
    fail = 0;
    assert(be->build(size, 0, outs, views));
    be->begin(NULL);
    be->begin(NULL);
    assert(barriers == 5);
    for (count = 1; count <= 6; count++) {
        phases = (count + 1) % 3 + 1;
        slot = count % 2;
        calls = 0;
        assert(be->input(count) == images[3 + slot].img);
        assert(be->record(NULL, slot, count, 0, phases) == phases);
        assert(calls == phases && copies == count);
    }
    fail = 7;
    calls = 0;
    phases = 3;
    assert(!be->record(NULL, slot, count, 0, phases) && calls == 2);
    be->free();
    assert(!alive);
    PnVkbFgDevice d = {.float16 = true, .extended_formats = true, .any_format_writes = true,
                       .group_threads = 1024, .shared_bytes = 12288, .formats = VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT};
    pn_vkb_fg_device(&d);
    assert(!pn_vkb_lsfg31_check(why, sizeof why) && strstr(why, "filtered"));
    d.formats |= VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT;
    pn_vkb_fg_device(&d);
    assert(pn_vkb_lsfg31_check(why, sizeof why));
}
