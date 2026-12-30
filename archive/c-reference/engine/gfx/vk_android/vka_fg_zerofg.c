// ZeroFG as a frame generation backend (vka_fg_backend.h): no Lossless.dll, ZeroFG ships its own shaders. Built when CMake has NX_ZEROFG; it rides on the LSFG path's
// pacing, so it needs NX_LSFG too. ZeroFG only records into the command buffer it is given (zerofg/zerofg_c.h): vka_framegen.c keeps the copy, slots, submit and present.
#include "vka.h"
#include <stdio.h>
#if defined(NX_LSFG) && defined(NX_ZEROFG)
#include "vka_fg_backend.h"
#include "zerofg/zerofg_c.h"   // ZeroFG (Apache-2.0 OR GPL-2.0-or-later)

vka_img *vka_fg_image_new(VkExtent2D e, int i, VkImageView *view);   // vka_framegen.c: an RGBA8 storage image as the outputs are

// command buffer slots with ZeroFG: each phase of a pair needs its own frame context, and ZeroFG allows 8 (VKA_FG_ZFG_SLOTS 2 x 3 generated frames = 6). One slot was
// always enough in the x2, x3 and x4 runs of #3048
enum { ZFG_SLOTS = VKA_FG_ZFG_SLOTS };
_Static_assert(VKA_FG_ZFG_GENS == LSFG_MAX_GENERATIONS && VKA_FG_ZFG_CONTEXTS <= VKA_FG_ZFG_MAX_CONTEXTS, "ZeroFG frame contexts");
static struct {
    zfg *zfg; vka_img *zin[2]; VkImageView zin_view[2]; int zinit;   // ZeroFG's engine, the ring of the last two game frames (frame c in zin[c & 1]), and whether the images have their first layout
    vka_img *out[LSFG_MAX_GENERATIONS]; VkImageView out_view[LSFG_MAX_GENERATIONS]; VkExtent2D ext;
} Z;

// What the logical device has enabled: vka_dev.c enables every feature the GPU reports, so these are the GPU's. api: the effective version (the instance's and the
// device's lower, not the device's alone); the subgroup properties feed ZeroFG's subgroup fast paths (zeros turned them off)
static struct { int sync2, extfmt, f16; uint32_t api, sg_size, sg_min, sg_max, sg_stages, sg_ops; } ZC;
static int zfg_load(char *why, int n) {
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES};
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, .pNext = &f13};
    VkPhysicalDeviceFeatures2 f2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &f12};
    vk.vkGetPhysicalDeviceFeatures2(V.pd, &f2);
    VkPhysicalDeviceVulkan13Properties p13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_PROPERTIES};
    VkPhysicalDeviceVulkan11Properties p11 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_PROPERTIES, .pNext = &p13};
    VkPhysicalDeviceProperties2 p2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &p11};
    vk.vkGetPhysicalDeviceProperties2(V.pd, &p2);
    uint32_t inst = VK_API_VERSION_1_0; if (vk.vkEnumerateInstanceVersion) vk.vkEnumerateInstanceVersion(&inst);
    ZC.api = pn_fg_backend_effective_api(inst, V.props.apiVersion);
    ZC.sync2 = f13.synchronization2; ZC.extfmt = f2.features.shaderStorageImageExtendedFormats; ZC.f16 = f12.shaderFloat16;
    ZC.sg_size = p11.subgroupSize; ZC.sg_stages = p11.subgroupSupportedStages; ZC.sg_ops = p11.subgroupSupportedOperations;
    ZC.sg_min = f13.subgroupSizeControl ? p13.minSubgroupSize : p11.subgroupSize; ZC.sg_max = f13.subgroupSizeControl ? p13.maxSubgroupSize : p11.subgroupSize;
    const char *miss = ZC.api < VK_API_VERSION_1_3 ? "Vulkan 1.3" : !ZC.sync2 ? "synchronization2" : !ZC.extfmt ? "shaderStorageImageExtendedFormats" : NULL;
    if (miss) { snprintf(why, (size_t)n, "the GPU lacks %s (ZeroFG)", miss); return 0; }
    VLOG("frame generation: ZeroFG on Vulkan %u.%u, subgroups %u (%u..%u), operations %#x, float16 %d", VK_API_VERSION_MAJOR(ZC.api), VK_API_VERSION_MINOR(ZC.api),
         ZC.sg_size, ZC.sg_min, ZC.sg_max, ZC.sg_ops, ZC.f16);
    return 1;
}

static void zfg_free(void) {
    if (Z.zfg) { zfg_destroy(Z.zfg); Z.zfg = NULL; }
    for (int i = 0; i < 2; i++) {
        if (Z.zin_view[i]) vk.vkDestroyImageView(V.dev, Z.zin_view[i], NULL);
        Z.zin_view[i] = VK_NULL_HANDLE;
        if (Z.zin[i]) vka_tex_drop(Z.zin[i]);
        Z.zin[i] = NULL;
    }
    Z.zinit = 0;
}

static int zfg_build(VkExtent2D e, int flow, vka_img *const outs[LSFG_MAX_GENERATIONS], VkImageView views[LSFG_MAX_GENERATIONS]) {
    (void)flow;
    for (int i = 0; i < LSFG_MAX_GENERATIONS; i++) { Z.out[i] = outs[i]; Z.out_view[i] = views[i]; }
    for (int i = 0; i < 2; i++) if (!(Z.zin[i] = vka_fg_image_new(e, LSFG_MAX_GENERATIONS + i, &Z.zin_view[i]))) { zfg_free(); return 0; }
    zfg_config c = {.instance = V.inst, .physical_device = V.pd, .device = V.dev, .get_instance_proc_addr = vk.vkGetInstanceProcAddr, .api_version = ZC.api,
                    .synchronization2 = ZC.sync2, .extended_formats = ZC.extfmt, .shader_float16 = ZC.f16, .frame_contexts = VKA_FG_ZFG_CONTEXTS,
                    .subgroup_size = ZC.sg_size, .subgroup_min_size = ZC.sg_min, .subgroup_max_size = ZC.sg_max, .subgroup_stages = ZC.sg_stages, .subgroup_operations = ZC.sg_ops,
                    .economy = 1};   // ReallyZero: the economy engine, for the Adreno 740 class (ZeroFG's own numbers are from an Adreno 840)
    int st = 0; uint64_t t0 = now_ns();
    Z.zfg = zfg_create(&c, &st);
    if (!Z.zfg) { VRED("frame generation: ZeroFG could not be made (status %d)", st); zfg_free(); return 0; }
    st = zfg_resize(Z.zfg, e.width, e.height, VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_UNORM);
    if (st) { VRED("frame generation: ZeroFG could not be sized %ux%u (status %d)", e.width, e.height, st); zfg_free(); return 0; }
    Z.ext = e;
    VLOG("frame generation: ZeroFG for %ux%u made in %.1f ms", e.width, e.height, (now_ns() - t0) / 1e6);
    return 1;
}

static VkImage zfg_input(uint64_t count) { return Z.zin[pn_fg_backend_zfg_ring(count)]->img; }

static size_t zfg_record(VkCommandBuffer cb, unsigned k, uint64_t count, int warm, size_t ng) {
    (void)warm;
    VkExtent2D e = Z.ext;
    vka_barrier(cb);   // the copy into the ring, before ZeroFG samples it
    // Frame c is in zin[c & 1] with sequence c + 1 (strictly increasing, never 0), so the pair (c - 1, c) continues the last one. Each phase has its own context: slot * 3 + g
    unsigned rp = pn_fg_backend_zfg_ring(count + 1), rc = pn_fg_backend_zfg_ring(count);   // (count + 1) & 1 is (count - 1) & 1: the previous game frame
    zfg_image prev = {Z.zin[rp]->img, Z.zin_view[rp], VK_IMAGE_LAYOUT_GENERAL, VK_FORMAT_R8G8B8A8_UNORM, e.width, e.height, Z.zin[0]->usage, pn_fg_backend_zfg_sequence(count - 1)};
    zfg_image cur = {Z.zin[rc]->img, Z.zin_view[rc], VK_IMAGE_LAYOUT_GENERAL, VK_FORMAT_R8G8B8A8_UNORM, e.width, e.height, Z.zin[0]->usage, pn_fg_backend_zfg_sequence(count)};
    int bad = 0;
    for (size_t g = 0; g < ng; g++) {
        zfg_image out = {Z.out[g]->img, Z.out_view[g], VK_IMAGE_LAYOUT_GENERAL, VK_FORMAT_R8G8B8A8_UNORM, e.width, e.height, Z.out[g]->usage, 0};
        int zr = zfg_interpolate(Z.zfg, cb, pn_fg_backend_zfg_context(k, g), &prev, &cur, pn_fg_backend_zfg_phase(g, ng), &out);
        if (zr) { bad = zr; break; }
    }
    if (bad) { VRED_ONCE("frame generation: ZeroFG failed to record (status %d): not generating", bad); ng = 0; }
    return ng;
}

// The ring's and the outputs' first layout: GENERAL, as the chain's images are (lsfg_chain.c). Before the first copy into the ring (vka_framegen.c)
static void zfg_begin(VkCommandBuffer cb) {
    if (Z.zinit || !Z.zfg) return;
    for (int i = 0; i < 2; i++) vka_img_barrier(cb, Z.zin[i]->img, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
    for (int i = 0; i < LSFG_MAX_GENERATIONS; i++) vka_img_barrier(cb, Z.out[i]->img, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
    Z.zinit = 1;
}

// no flow (ZeroFG solves its own at half resolution), no debug images: DM_LSFG_DUMP writes the generated frames only
const vka_fg_backend vka_fg_zerofg = {"zerofg", ZFG_SLOTS, 0, zfg_load, NULL, zfg_build, zfg_begin, zfg_input, zfg_record, zfg_free, NULL};
#endif
