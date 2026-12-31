// SPDX-License-Identifier: GPL-3.0-only
// Vulkan 1.3 smoke test, run by tests/test_fsr3.py: once per process, optionally
// with "wave", "limited" or "fail".
// Exit 77 without a driver and for missing push descriptors, graphics + compute queue or requested wave support.
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan_core.h>
#include "pn_vk_backend.h"
typedef struct {
    int xoffset, yoffset, z, width, height, d;
} NVNcopyRegion;
typedef struct {
    uint8_t pad[52];
    NVNcopyRegion sr, dr;
    uint32_t flags;
} p_copy_t2t;
typedef struct {
    p_copy_t2t c;
    void *depth, *motion;
    float jitter[2], mv[2];
    uint32_t reset;
} p_dlss_t2t;
_Static_assert(sizeof(p_dlss_t2t) == 144, "layout");
struct {
    VkDevice dev;
    VkPhysicalDevice pd;
    VkInstance inst;
    VkPhysicalDeviceProperties props;
} V;
#define CHECK(x)                                                                                                       \
    do {                                                                                                               \
        VkResult r = (x);                                                                                              \
        if (r) {                                                                                                       \
            printf("error %d at %d\n", r, __LINE__);                                                                   \
            exit(1);                                                                                                   \
        }                                                                                                              \
    } while (0)
static uint32_t memtype(uint32_t bits, int need) {
    VkPhysicalDeviceMemoryProperties p;
    vkGetPhysicalDeviceMemoryProperties(V.pd, &p);
    for (int i = 0; i < p.memoryTypeCount; i++)
        if ((bits >> i & 1) && (p.memoryTypes[i].propertyFlags & need) == need)
            return i;
    abort();
}
void vka_img_barrier(VkCommandBuffer cb, VkImage im, VkImageAspectFlags a, VkImageLayout from, VkImageLayout to) {
    VkImageMemoryBarrier b = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
                              .oldLayout = from,
                              .newLayout = to,
                              .image = im,
                              .srcQueueFamilyIndex = ~0u,
                              .dstQueueFamilyIndex = ~0u,
                              .subresourceRange = {a, 0, VK_REMAINING_MIP_LEVELS, 0, 1},
                              .dstAccessMask = 0x18000};
    vkCmdPipelineBarrier(cb, 0x10000, 0x10000, 0, 0, NULL, 0, NULL, 1, &b);
}
void vka_barrier_at(void *cb, const char *f, int l) {
    VkMemoryBarrier b = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = 0x18000, .dstAccessMask = 0x18000};
    vkCmdPipelineBarrier(cb, 0x10000, 0x10000, 0, 1, &b, 0, NULL, 0, NULL);
}

int vka_static(VkDeviceSize n, VkDeviceSize align, PnVkbScratch *out) {
    // A nonzero offset, as in the replay's shared block.
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = align + n, .usage = 0x11};
    VkBuffer buffer;
    CHECK(vkCreateBuffer(V.dev, &bi, NULL, &buffer));
    VkMemoryRequirements mr;
    vkGetBufferMemoryRequirements(V.dev, buffer, &mr);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size,
                               .memoryTypeIndex = memtype(mr.memoryTypeBits, 6)};
    VkDeviceMemory memory;
    void *bytes;
    CHECK(vkAllocateMemory(V.dev, &ai, NULL, &memory));
    CHECK(vkBindBufferMemory(V.dev, buffer, memory, 0));
    CHECK(vkMapMemory(V.dev, memory, 0, VK_WHOLE_SIZE, 0, &bytes));
    *out = (PnVkbScratch){(uint64_t)buffer, (uint8_t *)bytes + align, align};
    return 1;
}
uint32_t vka_mem_type(uint32_t bits, int need, int avoid) { return memtype(bits, need); }
int vka_dlss_ready(void) { return 0; }
int vka_dlss_scale(VkCommandBuffer cb, VkImageView v, int x, int y, int w, int h, uint32_t tw, uint32_t th, vka_img *d,
                   uint32_t dl, int dx, int dy, int ow, int oh, int enc) {
    abort();
}
static int marks, retired;
void vka_dyn_invalidate(void) { marks++; }
uint64_t vka_retire_fence(void) { return 1; }
void vka_after(uint64_t f, void (*run)(void *), void *p) {
    // Each submission below waits for the queue before recording the next frame.
    run(p);
    retired++;
}
uint64_t now_ns(void) { return 1000000000ull; }
PnBackendDefaults defaults;
const PnBackendDefaults *vka_hal_defaults(void) { return &defaults; }
PnVkbReplayDevice vka_replay_device(void) {
    return (PnVkbReplayDevice){.device = V.dev, .physical = V.pd, .push_descriptors = 1};
}
static int fail, limited, samplers, attempts, quad_modules;
static void limited_properties(VkPhysicalDevice pd, VkPhysicalDeviceProperties2 *props) {
    vkGetPhysicalDeviceProperties2(pd, props);
    props->properties.limits.maxDescriptorSetStorageImages = 8;
}
static VkResult make_shader(VkDevice d, const VkShaderModuleCreateInfo *info, const VkAllocationCallbacks *a,
                            VkShaderModule *out) {
    // Count the two SPD pyramids by their actual OpGroupNonUniformQuadSwap instruction.
    for (size_t i = 5; i < info->codeSize / 4; i += info->pCode[i] >> 16) {
        assert(info->pCode[i] >> 16);
        if ((info->pCode[i] & 0xffff) == 366) {
            quad_modules++;
            break;
        }
    }
    return vkCreateShaderModule(d, info, a, out);
}
static VkResult make_sampler(VkDevice d, const VkSamplerCreateInfo *info, const VkAllocationCallbacks *a,
                             VkSampler *out) {
    if (++attempts == 2)
        return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    VkResult rc = vkCreateSampler(d, info, a, out);
    if (!rc)
        samplers++;
    return rc;
}
static void drop_sampler(VkDevice d, VkSampler sampler, const VkAllocationCallbacks *a) {
    if (sampler)
        samplers--;
    vkDestroySampler(d, sampler, a);
}
void *vka_fn(const char *n) {
    if (limited && !strcmp(n, "vkGetPhysicalDeviceProperties2"))
        return limited_properties;
    if (!strcmp(n, "vkCreateShaderModule"))
        return make_shader;
    if ((fail || limited) && !strcmp(n, "vkCreateSampler"))
        return make_sampler;
    if (fail && !strcmp(n, "vkDestroySampler"))
        return drop_sampler;
    void *p = vkGetDeviceProcAddr(V.dev, n);
    if (!p)
        p = vkGetInstanceProcAddr(V.inst, n);
    assert(p);
    return p;
}
VkImageView vka_view(vka_img *i, int fmt, int kind, int aspect, int l, int nl, int a, int na, void *sw) {
    VkImageViewCreateInfo vi = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = i->img, .viewType = kind,
                                .format = fmt, .subresourceRange = {aspect, l, nl, a, na}};
    VkImageView v;
    CHECK(vkCreateImageView(V.dev, &vi, 0, &v));
    return v;
}
int vka_dlss_fsr3(VkCommandBuffer, vka_img *, VkFormat, vka_img *, int, vka_img *, vka_img *, const p_dlss_t2t *);
int main(int argc, char **argv) {
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstanceCreateInfo ins = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
    VkResult instance = vkCreateInstance(&ins, NULL, &V.inst);
    if (instance == VK_ERROR_INCOMPATIBLE_DRIVER)
        return 77;
    CHECK(instance);
    uint32_t n = 1;
    // Only the first physical device is used, including on multi-GPU systems.
    VkResult enumeration = vkEnumeratePhysicalDevices(V.inst, &n, &V.pd);
    if (enumeration != VK_INCOMPLETE)
        CHECK(enumeration);
    if (!n)
        return 77;
    vkGetPhysicalDeviceProperties(V.pd, &V.props);
    puts(V.props.deviceName);
    if (V.props.apiVersion < VK_API_VERSION_1_3)
        return 77;
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES};
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, .pNext = &f13};
    VkPhysicalDeviceFeatures2 f2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &f12};
    vkGetPhysicalDeviceFeatures2(V.pd, &f2);
    defaults.fsr3_wave = argc > 1 && !strcmp(argv[1], "wave");
    if (defaults.fsr3_wave) {
        VkPhysicalDeviceSubgroupProperties sg = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SUBGROUP_PROPERTIES};
        VkPhysicalDeviceProperties2 props = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &sg};
        vkGetPhysicalDeviceProperties2(V.pd, &props);
        if (!(sg.supportedOperations & VK_SUBGROUP_FEATURE_QUAD_BIT) ||
            !(sg.supportedStages & VK_SHADER_STAGE_COMPUTE_BIT))
            return 77;
    }
    uint32_t count, family = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(V.pd, &count, NULL);
    VkQueueFamilyProperties *queues = calloc(count, sizeof *queues);
    assert(queues);
    vkGetPhysicalDeviceQueueFamilyProperties(V.pd, &count, queues);
    const VkQueueFlags need = VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT;
    while (family < count && (queues[family].queueFlags & need) != need)
        family++;
    free(queues);
    if (family == count)
        return 77;
    float prio = 1;
    VkDeviceQueueCreateInfo q = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = family,
                                 .queueCount = 1, .pQueuePriorities = &prio};
    VkDeviceCreateInfo dc = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
                             .pNext = &f2,
                             .enabledExtensionCount = 1,
                             .ppEnabledExtensionNames = (const char *[]){"VK_KHR_push_descriptor"},
                             .queueCreateInfoCount = 1,
                             .pQueueCreateInfos = &q};
    VkResult created = vkCreateDevice(V.pd, &dc, NULL, &V.dev);
    if (created == VK_ERROR_EXTENSION_NOT_PRESENT)
        return 77;
    CHECK(created);
    VkQueue queue;
    vkGetDeviceQueue(V.dev, family, 0, &queue);
    VkCommandPool pool;
    VkCommandPoolCreateInfo pc = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = family,
                                  .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT};
    CHECK(vkCreateCommandPool(V.dev, &pc, NULL, &pool));
    VkCommandBuffer cb;
    VkCommandBufferAllocateInfo ca = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool,
                                      .commandBufferCount = 1};
    CHECK(vkAllocateCommandBuffers(V.dev, &ca, &cb));
    enum { W = 320, H = 240, B = W * H * 4 };
    VkBuffer buf;
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = B, .usage = 3};
    CHECK(vkCreateBuffer(V.dev, &bi, NULL, &buf));
    VkMemoryRequirements mr;
    vkGetBufferMemoryRequirements(V.dev, buf, &mr);
    VkDeviceMemory mem;
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size,
                               .memoryTypeIndex = memtype(mr.memoryTypeBits, 6)};
    CHECK(vkAllocateMemory(V.dev, &ai, NULL, &mem));
    CHECK(vkBindBufferMemory(V.dev, buf, mem, 0));
    unsigned char *bytes;
    CHECK(vkMapMemory(V.dev, mem, 0, B, 0, (void **)&bytes));
    limited = argc > 1 && !strcmp(argv[1], "limited");
    fail = argc > 1 && !strcmp(argv[1], "fail");
    vka_img in[4] = {0};
    VkFormat fmt[] = {VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_D32_SFLOAT, VK_FORMAT_R16G16_SFLOAT,
                      VK_FORMAT_R8G8B8A8_UNORM};
    for (int j = 0; j < 4; j++) {
        vka_img *i = in + j;
        i->w = j == 3 ? W : 160;
        i->h = j == 3 ? H : 120;
        i->samples = 1;
        i->aspect = j == 1 ? 2 : 1;
        i->f.vk = fmt[j];
        i->usage = j == 3 ? 15 : 6;
        VkImageCreateInfo ci = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
                                .imageType = 1,
                                .format = fmt[j],
                                .extent = {i->w, i->h, 1},
                                .mipLevels = 1,
                                .arrayLayers = 1,
                                .samples = 1,
                                .usage = i->usage};
        CHECK(vkCreateImage(V.dev, &ci, NULL, &i->img));
        vkGetImageMemoryRequirements(V.dev, i->img, &mr);
        ai.allocationSize = mr.size;
        ai.memoryTypeIndex = memtype(mr.memoryTypeBits, 1);
        VkDeviceMemory dm;
        CHECK(vkAllocateMemory(V.dev, &ai, NULL, &dm));
        CHECK(vkBindImageMemory(V.dev, i->img, dm, 0));
    }
    p_dlss_t2t o = {.c = {.sr = {0, 0, 0, 160, 120, 1}, .dr = {0, 0, 0, W, H, 1}}, .mv = {160, 120}};

    for (int k = 0; k < 5; k++) {
        VkCommandBufferBeginInfo bi2 = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
        CHECK(vkBeginCommandBuffer(cb, &bi2));
        for (int j = 0; j < 4; j++) {
            vka_img *i = in + j;
            if (!k)
                vka_img_barrier(cb, i->img, i->aspect, 0, 1);
            VkImageSubresourceRange range = {i->aspect, 0, 1, 0, 1};
            VkClearColorValue cc = {.float32 = {0, 0, 0, 0}};
            if (!j) {
                cc.float32[0] = 0.15f * (k + 1);
                cc.float32[1] = 0.5;
                cc.float32[3] = 1;
            }
            if (j == 1) {
                VkClearDepthStencilValue z = {.depth = 0.5};
                vkCmdClearDepthStencilImage(cb, i->img, 1, &z, 1, &range);
            } else
                vkCmdClearColorImage(cb, i->img, 1, &cc, 1, &range);
        }
        o.reset = k == 2;
        o.jitter[0] = k % 2 ? 0.25 : -0.25;
        if (k >= 3) {
            o.c.dr.width = 300;
            o.c.dr.height = 220;
            o.c.dr.xoffset = 8;
        }
        int ok = vka_dlss_fsr3(cb, in, 0, in + 3, 0, in + 1, in + 2, &o);
        if (limited) {
            assert(!ok && !attempts && !marks);
            return 0;
        }
        if (fail) {
            assert(!ok && attempts == 2 && !samplers && !marks);
            return 0;
        }
        assert(ok && marks == (k + 1) * 8);
        VkBufferImageCopy cp = {.imageSubresource = {1, 0, 0, 1}, .imageExtent = {W, H, 1}};
        vkCmdCopyImageToBuffer(cb, in[3].img, 1, buf, 1, &cp);
        VkMemoryBarrier readback = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
                                    .dstAccessMask = VK_ACCESS_HOST_READ_BIT};
        vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &readback, 0, NULL,
                             0, NULL);
        CHECK(vkEndCommandBuffer(cb));
        VkSubmitInfo sub = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cb};
        CHECK(vkQueueSubmit(queue, 1, &sub, NULL));
        CHECK(vkQueueWaitIdle(queue));

        // Check the changing colour across the interior, including the offset copy after resize.
        for (int y = 20; y < 200; y += 30) {
            for (int x = 20; x < 290; x += 30) {
                const unsigned char *pixel = bytes + 4 * (y * W + x);
                assert(abs((int)pixel[0] - 38 * (k + 1)) <= 5);
                assert(abs((int)pixel[1] - 128) <= 2);
                assert(pixel[2] <= 2);
            }
        }
    }
    assert(retired == 1 && quad_modules == (defaults.fsr3_wave ? 2 : 0));
    return 0;
}
// Unrelated Android host callbacks pulled into the test archive.
void dm_thread_id_self(void) { __builtin_trap(); }
void dm_thread_native_wait(void) { __builtin_trap(); }
void dm_core_excl_set(void) { __builtin_trap(); }
void dm_thread_describe(void) { __builtin_trap(); }
void *dm_fontll_enter;
void *dm_fontll_leave;
void *dm_core_excl_release;
void dm_thread_core_excl_wait(void) { __builtin_trap(); }
void dm_module_base(void) { __builtin_trap(); }
void module_of(void) { __builtin_trap(); }
void module_sym(void) { __builtin_trap(); }
