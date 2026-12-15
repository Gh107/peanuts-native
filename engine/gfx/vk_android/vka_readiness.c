// The readiness check's Vulkan facts (vk_android.h nxhost_vk_readiness): what the device and the driver the game would run on report, for the launcher to compare with
// the host's own needs and the game profile's req rows (app Readiness.java; app/README.md "Readiness check"). Its own instance, made and destroyed here, on the
// same driver the replay loads (DM_VK_DRIVER through vka_driver_open, else the system's libvulkan.so) and the same physical device (the first, as vka_dev.c takes).
// PEANUTS: a temporary device checks guest-buffer mapping and is destroyed before the replay's own vka_init. Nothing here decides: the facts are "key=value" lines
// whose keys the profiles' readiness.tsv rows name (games/README.md "Readiness rows"), and a key the driver does not report is simply absent (it reads as missing)
#if defined(__ANDROID__)
#include "vka.h"
#include <dlfcn.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include "vka_fd_alias.h"
#include "../../peanuts/peanuts_memory_probe.h"   // PEANUTS: probe actual guest-buffer remaps (#47)

typedef struct { char *p; int n, at, truncated; } outbuf;
static void put(outbuf *o, const char *fmt, ...) {
    if (o->truncated || !o->p || o->n <= 0 || o->at >= o->n) {
        o->truncated = 1;
        return;
    }
    va_list ap; va_start(ap, fmt);
    int w = vsnprintf(o->p + o->at, (size_t)(o->n - o->at), fmt, ap);
    va_end(ap);
    if (w < 0) {
        o->truncated = 1;
        return;
    }
    if (w >= o->n - o->at) {
        o->at = o->n - 1;
        o->p[o->at] = 0;
        o->truncated = 1;
    } else {
        o->at += w;
    }
}
static void put_str(outbuf *o, const char *key, const char *s) {   // a driver string on one line: no newline or '=' trouble for the parser (it splits at the first '=')
    char c[512]; size_t i = 0;
    for (; s && s[i] && i + 1 < sizeof c; i++) c[i] = s[i] == '\n' || s[i] == '\r' ? ' ' : s[i];
    c[i] = 0; put(o, "%s=%s\n", key, c);
}
static void put_ver(outbuf *o, const char *key, uint32_t v) { put(o, "%s=%u.%u.%u\n", key, VK_API_VERSION_MAJOR(v), VK_API_VERSION_MINOR(v), VK_API_VERSION_PATCH(v)); }

// The extensions a requirement or the report may name; each one present is "ext.<name>=1"
static const char *const k_exts[] = {
    VK_KHR_SWAPCHAIN_EXTENSION_NAME, VK_KHR_MAP_MEMORY_2_EXTENSION_NAME, VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME, VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME, VK_KHR_PUSH_DESCRIPTOR_EXTENSION_NAME,
    VK_EXT_VERTEX_INPUT_DYNAMIC_STATE_EXTENSION_NAME, VK_KHR_ROBUSTNESS_2_EXTENSION_NAME, VK_EXT_ROBUSTNESS_2_EXTENSION_NAME, VK_KHR_INDEX_TYPE_UINT8_EXTENSION_NAME,
    VK_EXT_INDEX_TYPE_UINT8_EXTENSION_NAME, VK_KHR_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME, VK_EXT_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME,
    VK_EXT_GRAPHICS_PIPELINE_LIBRARY_EXTENSION_NAME, VK_EXT_MESH_SHADER_EXTENSION_NAME, VK_GOOGLE_DISPLAY_TIMING_EXTENSION_NAME, VK_EXT_TRANSFORM_FEEDBACK_EXTENSION_NAME,
    VK_EXT_CUSTOM_BORDER_COLOR_EXTENSION_NAME, VK_EXT_DEPTH_CLIP_ENABLE_EXTENSION_NAME, VK_EXT_PROVOKING_VERTEX_EXTENSION_NAME, "VK_QCOM_queue_perf_hint",
};

// Formats whose sparse residency decides how large sparse texture arrays are made (vka_tex.c: a format without it gets a dense image, capped by DM_VK_SPARSE_RES dense_mb=)
static const struct { const char *name; VkFormat f; } k_sparse_fmt[] = {
    {"rgba8", VK_FORMAT_R8G8B8A8_UNORM}, {"rgba16f", VK_FORMAT_R16G16B16A16_SFLOAT}, {"bc1", VK_FORMAT_BC1_RGBA_UNORM_BLOCK}, {"bc6h", VK_FORMAT_BC6H_UFLOAT_BLOCK},
    {"bc7", VK_FORMAT_BC7_UNORM_BLOCK}, {"astc4x4", VK_FORMAT_ASTC_4x4_UNORM_BLOCK}, {"astc8x8", VK_FORMAT_ASTC_8x8_UNORM_BLOCK},
};

typedef struct {
    int placed_ok;
    int fd_alias;
    int shadow_pool;
    int map2_avail;
    int dev_err;
    char why_placed[160];
    char why_fd[160];
    char why_shadow[160];
} mem_probe_res;

static int peanuts_shadow_probe(const vka_fns *f, VkDevice dev, const VkPhysicalDeviceMemoryProperties *mp,
                                uint32_t pref_type, int bda, char *why, size_t whyn) {
    if (!f->vkCreateBuffer || !f->vkDestroyBuffer || !f->vkGetBufferMemoryRequirements ||
        !f->vkAllocateMemory || !f->vkFreeMemory || !f->vkBindBufferMemory ||
        !f->vkMapMemory || !f->vkUnmapMemory) {
        snprintf(why, whyn, "missing buffer/memory entry points");
        return 0;
    }
    VkBuffer buf = VK_NULL_HANDLE;
    VkDeviceMemory mem = VK_NULL_HANDLE;
    void *mapped = NULL;
    int ok = 0;
    VkResult r = VK_SUCCESS;
    const char *phase = "create buffer";
    const VkDeviceSize probe_bytes = 65536;
    VkBufferCreateInfo bi = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = probe_bytes,
        .usage = vka_guest_usage(bda),
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE,
    };
    if ((r = f->vkCreateBuffer(dev, &bi, NULL, &buf))) goto done;

    VkMemoryRequirements mr = {0};
    f->vkGetBufferMemoryRequirements(dev, buf, &mr);

    uint32_t mtype = UINT32_MAX;
    const VkMemoryPropertyFlags hv = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    if (pref_type != UINT32_MAX && ((mr.memoryTypeBits >> pref_type) & 1u)) {
        mtype = pref_type;
    } else {
        const VkMemoryPropertyFlags want[] = {
            hv | VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT,
            hv | VK_MEMORY_PROPERTY_HOST_CACHED_BIT,
            hv,
        };
        for (size_t w = 0; w < sizeof want / sizeof *want && mtype == UINT32_MAX; w++) {
            for (uint32_t i = 0; i < mp->memoryTypeCount && mtype == UINT32_MAX; i++) {
                if (((mr.memoryTypeBits >> i) & 1u) && (mp->memoryTypes[i].propertyFlags & want[w]) == want[w]) {
                    mtype = i;
                }
            }
        }
    }
    phase = "memory type";
    if (mtype == UINT32_MAX) {
        r = VK_ERROR_FEATURE_NOT_PRESENT;
        goto done;
    }

    VkMemoryAllocateFlagsInfo af = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO,
        .flags = VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT,
    };
    VkMemoryAllocateInfo ai = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .pNext = bda ? &af : NULL,
        .allocationSize = mr.size,
        .memoryTypeIndex = mtype,
    };
    phase = "allocate";
    if ((r = f->vkAllocateMemory(dev, &ai, NULL, &mem))) goto done;
    phase = "bind buffer";
    if ((r = f->vkBindBufferMemory(dev, buf, mem, 0))) goto done;
    phase = "map";
    if ((r = f->vkMapMemory(dev, mem, 0, VK_WHOLE_SIZE, 0, &mapped)) || !mapped) goto done;

    volatile uint64_t *w = (volatile uint64_t *)mapped;
    size_t last = (size_t)(probe_bytes / sizeof *w) - 1u;
    const uint64_t sentinel_lo = 0x504e534841444f57ull;
    const uint64_t sentinel_hi = 0x574f444148534e50ull;
    w[0] = sentinel_lo;
    w[last] = sentinel_hi;
    phase = "verify";
    ok = (w[0] == sentinel_lo && w[last] == sentinel_hi);

done:
    if (mapped) f->vkUnmapMemory(dev, mem);
    if (buf) f->vkDestroyBuffer(dev, buf, NULL);
    if (mem) f->vkFreeMemory(dev, mem, NULL);
    if (ok) snprintf(why, whyn, "coherent host-visible slab probe ok (64 KiB, type %u)", mtype);
    else snprintf(why, whyn, "failed shadow buffer probe (%s, %d)", phase, r);
    return ok;
}

static void probe_memory_impl(PFN_vkGetInstanceProcAddr gipa, VkInstance inst, VkPhysicalDevice pd,
                              int v12, int bda_ext, int map2_ext, int fd_ext, int advertised, int always_probe_fd, mem_probe_res *res) {
    memset(res, 0, sizeof *res);
    snprintf(res->why_placed, sizeof res->why_placed, "placed probe not run");
    snprintf(res->why_fd, sizeof res->why_fd, "fd alias probe not run");
    snprintf(res->why_shadow, sizeof res->why_shadow, "shadow pool probe not run");
#define I(f) PFN_##f f = (PFN_##f)gipa(inst, #f);
    I(vkCreateDevice) I(vkGetDeviceProcAddr) I(vkGetPhysicalDeviceMemoryProperties)
    I(vkGetPhysicalDeviceFeatures2)
#undef I
    if (!vkCreateDevice || !vkGetDeviceProcAddr || !vkGetPhysicalDeviceMemoryProperties) {
        res->dev_err = 1;
        snprintf(res->why_placed, sizeof res->why_placed, "missing device entry points");
        return;
    }
    uint32_t nq = 0;
    PFN_vkGetPhysicalDeviceQueueFamilyProperties qfp_fn = (PFN_vkGetPhysicalDeviceQueueFamilyProperties)gipa(inst, "vkGetPhysicalDeviceQueueFamilyProperties");
    uint32_t qf = 0;
    if (qfp_fn) {
        qfp_fn(pd, &nq, NULL);
        if (nq) {
            VkQueueFamilyProperties *qp = calloc(nq, sizeof *qp);
            if (qp) {
                qfp_fn(pd, &nq, qp);
                for (uint32_t i = 0; i < nq; i++) {
                    if ((qp[i].queueFlags & (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT)) == (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT)) {
                        qf = i; break;
                    }
                }
                free(qp);
            }
        }
    }
    float prio = 1; VkDeviceQueueCreateInfo q = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = qf, .queueCount = 1, .pQueuePriorities = &prio};
    const char *exts[4]; uint32_t next = 0;   // PEANUTS: enable placed maps when advertised
    if (map2_ext) exts[next++] = VK_KHR_MAP_MEMORY_2_EXTENSION_NAME;
    if (fd_ext) exts[next++] = VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME;
    if (advertised) exts[next++] = VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME;   // PEANUTS
    if (!v12 && bda_ext) exts[next++] = VK_KHR_BUFFER_DEVICE_ADDRESS_EXTENSION_NAME;
    VkPhysicalDeviceMapMemoryPlacedFeaturesEXT placed = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAP_MEMORY_PLACED_FEATURES_EXT};   // PEANUTS
    VkPhysicalDeviceBufferDeviceAddressFeatures bda = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_BUFFER_DEVICE_ADDRESS_FEATURES};
    void *feat_next = NULL;
    if (advertised) { placed.pNext = feat_next; feat_next = &placed; }
    if (v12 || bda_ext) { bda.pNext = feat_next; feat_next = &bda; }
    VkPhysicalDeviceFeatures2 features = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = feat_next};
    if (vkGetPhysicalDeviceFeatures2 && feat_next) vkGetPhysicalDeviceFeatures2(pd, &features);
    VkDeviceCreateInfo dci = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = feat_next, .queueCreateInfoCount = 1, .pQueueCreateInfos = &q,
                             .enabledExtensionCount = next, .ppEnabledExtensionNames = exts};
    VkDevice dev = VK_NULL_HANDLE;
    if (vkCreateDevice(pd, &dci, NULL, &dev)) {
        res->dev_err = 1;
        snprintf(res->why_placed, sizeof res->why_placed, "device creation failed");
        return;
    }
#define D(f) PFN_##f f = (PFN_##f)vkGetDeviceProcAddr(dev, #f);
    D(vkDestroyDevice)   // PEANUTS: the shared probe loads allocation functions below
#undef D
    PFN_vkMapMemory2KHR map2 = (PFN_vkMapMemory2KHR)vkGetDeviceProcAddr(dev, "vkMapMemory2KHR");
    if (!map2) map2 = (PFN_vkMapMemory2KHR)vkGetDeviceProcAddr(dev, "vkMapMemory2");
    PFN_vkUnmapMemory2KHR unmap2 = (PFN_vkUnmapMemory2KHR)vkGetDeviceProcAddr(dev, "vkUnmapMemory2KHR");
    if (!unmap2) unmap2 = (PFN_vkUnmapMemory2KHR)vkGetDeviceProcAddr(dev, "vkUnmapMemory2");
    VkPhysicalDeviceMemoryProperties mp; vkGetPhysicalDeviceMemoryProperties(pd, &mp);
    const VkMemoryPropertyFlags hv = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    res->map2_avail = map2 && unmap2 ? 1 : 0;
    // PEANUTS begin: use the same guest buffer usage, memory type and remap/readback as launch.
    vka_fns probe = {.vkMapMemory2KHR = map2, .vkUnmapMemory2KHR = unmap2};
#define PROBE_LOAD(fn) probe.fn = (PFN_##fn)vkGetDeviceProcAddr(dev, #fn);
    PROBE_LOAD(vkCreateBuffer) PROBE_LOAD(vkDestroyBuffer) PROBE_LOAD(vkGetBufferMemoryRequirements) PROBE_LOAD(vkBindBufferMemory)
    PROBE_LOAD(vkAllocateMemory) PROBE_LOAD(vkFreeMemory) PROBE_LOAD(vkMapMemory) PROBE_LOAD(vkUnmapMemory)
#undef PROBE_LOAD
    // Match vka_dev.c's cached/device-local preference instead of taking the first host-visible type.
    const VkMemoryPropertyFlags want[] = {hv | VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, hv | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, hv};
    uint32_t type = ~0u;
    for (size_t w = 0; w < sizeof want / sizeof *want && type == ~0u; w++)
        for (uint32_t i = 0; i < mp.memoryTypeCount && type == ~0u; i++) if ((mp.memoryTypes[i].propertyFlags & want[w]) == want[w]) type = i;
    VkPhysicalDeviceMapMemoryPlacedPropertiesEXT pp = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAP_MEMORY_PLACED_PROPERTIES_EXT};
    PFN_vkGetPhysicalDeviceProperties2 props = (PFN_vkGetPhysicalDeviceProperties2)gipa(inst, "vkGetPhysicalDeviceProperties2");
    if (advertised && props) { VkPhysicalDeviceProperties2 p = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &pp}; props(pd, &p); }
    snprintf(res->why_placed, sizeof res->why_placed, "placed probe disabled");
    if (!advertised || placed.memoryMapPlaced)
        res->placed_ok = peanuts_placed_probe(&probe, dev, type, bda.bufferDeviceAddress, pp.minPlacedMemoryMapAlignment, res->why_placed, sizeof res->why_placed);
    // PEANUTS end
    if ((always_probe_fd || !res->placed_ok) && fd_ext && vka_fd_enabled()) {
        vka_fns f = {.vkGetPhysicalDeviceExternalBufferProperties = (PFN_vkGetPhysicalDeviceExternalBufferProperties)gipa(inst, "vkGetPhysicalDeviceExternalBufferProperties")};
#define FD_LOAD(fn) f.fn = (PFN_##fn)vkGetDeviceProcAddr(dev, #fn);
        FD_LOAD(vkCreateBuffer) FD_LOAD(vkDestroyBuffer) FD_LOAD(vkGetBufferMemoryRequirements) FD_LOAD(vkBindBufferMemory)
        FD_LOAD(vkAllocateMemory) FD_LOAD(vkFreeMemory) FD_LOAD(vkMapMemory) FD_LOAD(vkUnmapMemory) FD_LOAD(vkGetMemoryFdKHR)
#undef FD_LOAD
        res->fd_alias = vka_fd_probe(&f, pd, dev, &mp, bda.bufferDeviceAddress, res->why_fd, sizeof res->why_fd);
    }
    if (!res->placed_ok && !res->fd_alias) {
        res->shadow_pool = peanuts_shadow_probe(&probe, dev, &mp, type, bda.bufferDeviceAddress, res->why_shadow, sizeof res->why_shadow);
    }
    if (vkDestroyDevice) vkDestroyDevice(dev, NULL);
}

static int has_dev_ext(const VkExtensionProperties *de, uint32_t nde, const char *name) {
    if (!de) return 0;
    for (uint32_t i = 0; i < nde; i++) if (!strcmp(de[i].extensionName, name)) return 1;
    return 0;
}

// PEANUTS: a temporary device probes guest-buffer remaps, including advertised support (#47), and the exported-alias fallback.
// Unadvertised placed maps remain supported (vka_dev.c vka_placed_probe: Qualcomm 512.863).
static int placed_memory_probe(PFN_vkGetInstanceProcAddr gipa, VkInstance inst, VkPhysicalDevice pd, int v12, int bda_ext, int map2_ext, int fd_ext, int advertised, outbuf *o, int *fd_alias) {
    mem_probe_res res;
    probe_memory_impl(gipa, inst, pd, v12, bda_ext, map2_ext, fd_ext, advertised, 1, &res);
    if (res.dev_err) { put(o, "memory.placedUsable=0\nmemory.placedProbe=%s\n", res.why_placed); return 0; }
    put(o, "placed.probe.map2Available=%d\n", res.map2_avail);
    put(o, "memory.placedUsable=%d\nmemory.placedProbe=%s\n", res.placed_ok, res.why_placed);
    if (fd_ext && vka_fd_enabled()) {
        *fd_alias = res.fd_alias;
        if (!res.placed_ok) put(o, "memory.fdAlias=%d\nmemory.fdAliasProbe=%s\n", *fd_alias, res.why_fd);
    }
    if (!res.placed_ok && !*fd_alias) {
        put(o, "memory.shadowPool=%d\nmemory.shadowPoolProbe=%s\n", res.shadow_pool, res.why_shadow);
    }
    return res.placed_ok;
}

__attribute__((visibility("default"))) int nxhost_vk_readiness(char *buf, int n) {
    if (!buf || n < 64) return -1;
    outbuf o = {buf, n, 0, 0}; buf[0] = 0;
    void *lib = vka_driver_open();   // the custom driver when DM_VK_DRIVER names one (opened once per process: the replay gets the same library)
    if (!lib) lib = dlopen("libvulkan.so", RTLD_NOW | RTLD_LOCAL);
    PFN_vkGetInstanceProcAddr gipa = lib ? (PFN_vkGetInstanceProcAddr)dlsym(lib, "vkGetInstanceProcAddr") : NULL;
    if (!gipa) { put(&o, "error=no Vulkan library (libvulkan.so)\n"); return 1; }
    put_str(&o, "driver.custom", vka_driver_tag() ? vka_driver_tag() : "");
#define G(f) PFN_##f f = (PFN_##f)gipa(NULL, #f);
    G(vkCreateInstance) G(vkEnumerateInstanceVersion)
#undef G
    uint32_t api = VK_API_VERSION_1_0; if (vkEnumerateInstanceVersion) vkEnumerateInstanceVersion(&api);
    put_ver(&o, "vk.instance", api);
    if (!vkCreateInstance) { put(&o, "error=no vkCreateInstance\n"); return 1; }
    VkApplicationInfo ai = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "nxnative readiness", .pEngineName = "nxnative",
                            .apiVersion = api >= VK_API_VERSION_1_3 ? VK_API_VERSION_1_3 : api >= VK_API_VERSION_1_1 ? VK_API_VERSION_1_1 : VK_API_VERSION_1_0};
    VkInstanceCreateInfo ici = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &ai};
    VkInstance inst; VkResult r = vkCreateInstance(&ici, NULL, &inst);
    if (r) { put(&o, "error=vkCreateInstance returned %d\n", r); return 1; }
#define I(f) PFN_##f f = (PFN_##f)gipa(inst, #f);
    I(vkDestroyInstance) I(vkEnumeratePhysicalDevices) I(vkGetPhysicalDeviceProperties) I(vkGetPhysicalDeviceProperties2) I(vkGetPhysicalDeviceFeatures2)
    I(vkGetPhysicalDeviceMemoryProperties) I(vkGetPhysicalDeviceQueueFamilyProperties) I(vkEnumerateDeviceExtensionProperties)
    I(vkGetPhysicalDeviceImageFormatProperties) I(vkGetPhysicalDeviceSparseImageFormatProperties) I(vkGetPhysicalDeviceFormatProperties)
#undef I
    uint32_t npd = 1; VkPhysicalDevice pd = VK_NULL_HANDLE;
    if (!vkEnumeratePhysicalDevices || vkEnumeratePhysicalDevices(inst, &npd, &pd) < 0 || !npd || !pd) {
        put(&o, "error=no Vulkan physical device\n"); if (vkDestroyInstance) vkDestroyInstance(inst, NULL); return 1; }
    VkPhysicalDeviceProperties p; vkGetPhysicalDeviceProperties(pd, &p);
    put_str(&o, "gpu.name", p.deviceName);
    put(&o, "gpu.vendor=%#x\ngpu.device=%#x\ndriver.version=%#x\n", p.vendorID, p.deviceID, p.driverVersion);
    put_ver(&o, "vk.api", p.apiVersion);
    const int v12 = p.apiVersion >= VK_API_VERSION_1_2, v13 = p.apiVersion >= VK_API_VERSION_1_3;

    // Extensions
    uint32_t nde = 0; vkEnumerateDeviceExtensionProperties(pd, NULL, &nde, NULL);
    VkExtensionProperties *de = nde ? calloc(nde, sizeof *de) : NULL;
    if (nde && !de) {
        put(&o, "error=oom\n");
        if (vkDestroyInstance) vkDestroyInstance(inst, NULL);
        return o.truncated ? -1 : 1;
    }
    if (de && nde) vkEnumerateDeviceExtensionProperties(pd, NULL, &nde, de);
    int mesh = 0, placed = 0, map2_ext = 0, fd_ext = 0;
    int bda_ext = de ? has_dev_ext(de, nde, VK_KHR_BUFFER_DEVICE_ADDRESS_EXTENSION_NAME) : 0;
    for (size_t k = 0; k < sizeof k_exts / sizeof *k_exts; k++)
        for (uint32_t i = 0; de && i < nde; i++) if (!strcmp(de[i].extensionName, k_exts[k])) {
            put(&o, "ext.%s=1\n", k_exts[k]);
            if (!strcmp(k_exts[k], VK_EXT_MESH_SHADER_EXTENSION_NAME)) mesh = 1;
            if (!strcmp(k_exts[k], VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME)) placed = 1;
            if (!strcmp(k_exts[k], VK_KHR_MAP_MEMORY_2_EXTENSION_NAME)) map2_ext = 1;
            if (!strcmp(k_exts[k], VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME)) fd_ext = 1;
            break;
        }
    put(&o, "ext.count=%u\n", nde);
    free(de);
    // Placed maps the driver has but does not advertise count as present (the replay uses them the same way: vka_dev.c)
    int fd_alias = 0, placed_ok = placed_memory_probe(gipa, inst, pd, v12, bda_ext, map2_ext, fd_ext, placed, &o, &fd_alias);   // PEANUTS: probe advertised drivers too
    int placed_hidden = !placed && placed_ok;   // PEANUTS
    if (placed_hidden) put(&o, "ext.%s=1\next.%s=1\nplaced.unadvertised=1\n", VK_KHR_MAP_MEMORY_2_EXTENSION_NAME, VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME);

    // Driver identity (1.2 core) and the 1.1 / 1.3 properties the requirements may name
    if (v12 && vkGetPhysicalDeviceProperties2) {
        VkPhysicalDeviceVulkan13Properties p13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_PROPERTIES};
        VkPhysicalDeviceVulkan11Properties p11 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_PROPERTIES, .pNext = v13 ? &p13 : NULL};
        VkPhysicalDeviceMeshShaderPropertiesEXT pms = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MESH_SHADER_PROPERTIES_EXT, .pNext = &p11};
        VkPhysicalDeviceDriverProperties pdr = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES, .pNext = mesh ? (void *)&pms : (void *)&p11};
        VkPhysicalDeviceProperties2 p2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &pdr};
        vkGetPhysicalDeviceProperties2(pd, &p2);
        put(&o, "driver.id=%d\n", (int)pdr.driverID);
        put_str(&o, "driver.name", pdr.driverName); put_str(&o, "driver.info", pdr.driverInfo);
        put(&o, "driver.conformance=%u.%u.%u.%u\n", pdr.conformanceVersion.major, pdr.conformanceVersion.minor, pdr.conformanceVersion.subminor, pdr.conformanceVersion.patch);
        put(&o, "limit.subgroupSize=%u\nlimit.subgroupStages=%#x\n", p11.subgroupSize, p11.subgroupSupportedStages);
        if (v13) put(&o, "limit.minSubgroupSize=%u\nlimit.maxSubgroupSize=%u\n", p13.minSubgroupSize, p13.maxSubgroupSize);
        if (mesh) put(&o, "limit.maxMeshSharedMemorySize=%u\nlimit.maxTaskSharedMemorySize=%u\n", pms.maxMeshSharedMemorySize, pms.maxTaskSharedMemorySize);
    }
    const VkPhysicalDeviceLimits *L = &p.limits;
    put(&o, "limit.maxComputeSharedMemorySize=%u\nlimit.maxImageDimension2D=%u\nlimit.maxImageArrayLayers=%u\nlimit.maxStorageBufferRange=%u\n"
            "limit.maxPerStageDescriptorSampledImages=%u\nlimit.maxPerStageDescriptorStorageImages=%u\nlimit.maxBoundDescriptorSets=%u\nlimit.maxMemoryAllocationCount=%u\n"
            "limit.sparseAddressSpaceMiB=%llu\n",
        L->maxComputeSharedMemorySize, L->maxImageDimension2D, L->maxImageArrayLayers, L->maxStorageBufferRange, L->maxPerStageDescriptorSampledImages,
        L->maxPerStageDescriptorStorageImages, L->maxBoundDescriptorSets, L->maxMemoryAllocationCount, (unsigned long long)(L->sparseAddressSpaceSize >> 20));

    // Features: core 1.0 by name, then the 1.2 / 1.3 ones the replay requires or uses, and the extensions' own
    VkPhysicalDeviceMeshShaderFeaturesEXT fms = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MESH_SHADER_FEATURES_EXT};
    VkPhysicalDeviceMapMemoryPlacedFeaturesEXT fmp = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAP_MEMORY_PLACED_FEATURES_EXT};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES};
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES};
    VkPhysicalDeviceVulkan11Features f11 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES};
    VkPhysicalDeviceFeatures2 f2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2};
    void *chain = NULL;   // only the structures this device's version and extensions define
#define LINK(on, st) if (on) { (st).pNext = chain; chain = &(st); }
    LINK(mesh, fms) LINK(placed, fmp) LINK(v13, f13) LINK(v12, f12) LINK(v12, f11)
#undef LINK
    f2.pNext = chain;
    if (vkGetPhysicalDeviceFeatures2) vkGetPhysicalDeviceFeatures2(pd, &f2);
    const VkPhysicalDeviceFeatures *F = &f2.features;
#define B(name, v) put(&o, "feature." name "=%d\n", (v) ? 1 : 0);
    B("geometryShader", F->geometryShader) B("tessellationShader", F->tessellationShader) B("textureCompressionBC", F->textureCompressionBC)
    B("textureCompressionASTC_LDR", F->textureCompressionASTC_LDR) B("textureCompressionETC2", F->textureCompressionETC2) B("shaderInt64", F->shaderInt64)
    B("shaderInt16", F->shaderInt16) B("shaderFloat64", F->shaderFloat64) B("shaderStorageImageReadWithoutFormat", F->shaderStorageImageReadWithoutFormat)
    B("shaderStorageImageWriteWithoutFormat", F->shaderStorageImageWriteWithoutFormat) B("shaderStorageImageExtendedFormats", F->shaderStorageImageExtendedFormats)
    B("shaderImageGatherExtended", F->shaderImageGatherExtended) B("dualSrcBlend", F->dualSrcBlend) B("logicOp", F->logicOp) B("depthClamp", F->depthClamp)
    B("fillModeNonSolid", F->fillModeNonSolid) B("multiViewport", F->multiViewport) B("imageCubeArray", F->imageCubeArray) B("independentBlend", F->independentBlend)
    B("sparseBinding", F->sparseBinding) B("sparseResidencyBuffer", F->sparseResidencyBuffer) B("sparseResidencyImage2D", F->sparseResidencyImage2D)
    B("sparseResidencyImage3D", F->sparseResidencyImage3D) B("sparseResidencyAliased", F->sparseResidencyAliased)
    if (v12) {
        B("shaderDrawParameters", f11.shaderDrawParameters) B("storageBuffer16BitAccess", f11.storageBuffer16BitAccess)
        B("timelineSemaphore", f12.timelineSemaphore) B("bufferDeviceAddress", f12.bufferDeviceAddress) B("runtimeDescriptorArray", f12.runtimeDescriptorArray)
        B("descriptorBindingPartiallyBound", f12.descriptorBindingPartiallyBound) B("descriptorBindingSampledImageUpdateAfterBind", f12.descriptorBindingSampledImageUpdateAfterBind)
        B("shaderFloat16", f12.shaderFloat16) B("storageBuffer8BitAccess", f12.storageBuffer8BitAccess) B("scalarBlockLayout", f12.scalarBlockLayout)
        B("drawIndirectCount", f12.drawIndirectCount)
    }
    if (v13) { B("dynamicRendering", f13.dynamicRendering) B("synchronization2", f13.synchronization2) B("subgroupSizeControl", f13.subgroupSizeControl) }
    if (placed) B("memoryMapPlaced", fmp.memoryMapPlaced)
    if (placed_hidden) B("memoryMapPlaced", 1)
    if (mesh) { B("meshShader", fms.meshShader) B("taskShader", fms.taskShader) }
#undef B

    // Queues: the replay's one queue is the first family with graphics and compute (vka_dev.c); sparse binds go to the same queue
    uint32_t nq = 0; vkGetPhysicalDeviceQueueFamilyProperties(pd, &nq, NULL);
    VkQueueFamilyProperties *qp = nq ? calloc(nq, sizeof *qp) : NULL;
    if (nq && !qp) {
        put(&o, "error=oom\n");
        if (vkDestroyInstance) vkDestroyInstance(inst, NULL);
        return o.truncated ? -1 : 1;
    }
    if (qp && nq) vkGetPhysicalDeviceQueueFamilyProperties(pd, &nq, qp);
    uint32_t qf = UINT32_MAX;
    for (uint32_t i = 0; qp && i < nq && qf == UINT32_MAX; i++)
        if ((qp[i].queueFlags & (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT)) == (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT)) qf = i;
    int qsparse = qp && qf < nq && (qp[qf].queueFlags & VK_QUEUE_SPARSE_BINDING_BIT);
    put(&o, "queue.graphicsCompute=%d\nqueue.sparseBinding=%d\n", qf != UINT32_MAX, qsparse);
    free(qp);
    // Sparse residency images as the replay takes them (vka_dev.c V.sparse_res): binding, 2D residency, the standard block shape, strict non-resident reads, on the queue
    const VkPhysicalDeviceSparseProperties *sp = &p.sparseProperties;
    put(&o, "sparse.standard2DBlockShape=%d\nsparse.nonResidentStrict=%d\n", sp->residencyStandard2DBlockShape ? 1 : 0, sp->residencyNonResidentStrict ? 1 : 0);
    int sres = F->sparseBinding && F->sparseResidencyImage2D && sp->residencyStandard2DBlockShape && sp->residencyNonResidentStrict && qsparse;
    put(&o, "sparse.residencyImages=%d\n", sres ? 1 : 0);
    // Per format: can a sparse residency 2D array image be made (sampled, uploaded to), as vka_tex.c asks before it makes one
    for (size_t k = 0; k < sizeof k_sparse_fmt / sizeof *k_sparse_fmt; k++) {
        VkFormat f = k_sparse_fmt[k].f; VkFormatProperties fp = {0};
        if (vkGetPhysicalDeviceFormatProperties) vkGetPhysicalDeviceFormatProperties(pd, f, &fp);
        put(&o, "format.%s=%d\n", k_sparse_fmt[k].name, (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT) && (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_TRANSFER_DST_BIT) ? 1 : 0);
        uint32_t ns = 0;
        if (sres && vkGetPhysicalDeviceImageFormatProperties && vkGetPhysicalDeviceSparseImageFormatProperties) {
            VkImageUsageFlags u = VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT; VkImageFormatProperties ip;
            if (!vkGetPhysicalDeviceImageFormatProperties(pd, f, VK_IMAGE_TYPE_2D, VK_IMAGE_TILING_OPTIMAL, u, VK_IMAGE_CREATE_SPARSE_BINDING_BIT | VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT, &ip))
                vkGetPhysicalDeviceSparseImageFormatProperties(pd, f, VK_IMAGE_TYPE_2D, VK_SAMPLE_COUNT_1_BIT, u, VK_IMAGE_TILING_OPTIMAL, &ns, NULL);
        }
        put(&o, "sparse.format.%s=%d\n", k_sparse_fmt[k].name, ns ? 1 : 0);
    }
    // Memory: the device-local heaps (on a phone, the system's RAM the GPU shares)
    VkPhysicalDeviceMemoryProperties mp; vkGetPhysicalDeviceMemoryProperties(pd, &mp);
    uint64_t local = 0; for (uint32_t i = 0; i < mp.memoryHeapCount; i++) if (mp.memoryHeaps[i].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT) local += mp.memoryHeaps[i].size;
    put(&o, "memory.deviceLocalMiB=%llu\n", (unsigned long long)(local >> 20));
    vkDestroyInstance(inst, NULL);
    return o.truncated ? -1 : 0;
}

// ---------- Standalone HAL capability probe (nxhost_vk_hal_probe -> driver-profile.json) ----------
// Emits privacy-safe JSON ("format": "peanuts-hal-probe/1") WITHOUT calling vka_init(), so Vulkan 1.1/1.2 and non-placed Mali devices still emit a full profile.
static void jput_esc(outbuf *o, const char *s) {
    put(o, "\"");
    if (s) {
        for (const unsigned char *p = (const unsigned char *)s; *p; p++) {
            unsigned char c = *p;
            if (c == '"' || c == '\\') put(o, "\\%c", c);
            else if (c == '\n') put(o, "\\n");
            else if (c == '\r') put(o, "\\r");
            else if (c == '\t') put(o, "\\t");
            else if (c < 0x20) put(o, "\\u%04x", c);
            else put(o, "%c", c);
        }
    }
    put(o, "\"");
}

static const char *hal_select_backend(int driver_id, uint32_t vendor_id, uint32_t api_version) {
    if (api_version < VK_API_VERSION_1_3) return "GenericFallback";
    if (driver_id == VK_DRIVER_ID_MESA_TURNIP) return "TurnipAdreno";
    if (driver_id == VK_DRIVER_ID_QUALCOMM_PROPRIETARY) return "QualcommStock";
    if (driver_id == VK_DRIVER_ID_ARM_PROPRIETARY) return "MaliStock";
    if (driver_id == VK_DRIVER_ID_MESA_PANVK) return "MaliPanVk";
    if (driver_id == VK_DRIVER_ID_SAMSUNG_PROPRIETARY ||
        (driver_id == VK_DRIVER_ID_MESA_RADV && (vendor_id == 0x144d || vendor_id == 0x1002))) return "XclipseRadv";
    if (driver_id == 7 /* VK_DRIVER_ID_IMAGINATION_PROPRIETARY */) return "PowerVr";
    if (vendor_id == 0x13b5) return "MaliStock";
    if (vendor_id == 0x1010) return "PowerVr";
    if (vendor_id == 0x5143) return "QualcommStock";
    return "GenericFallback";
}

typedef struct { const char *name; VkFormat fmt; } hal_fmt_ent;

static const hal_fmt_ent k_hal_bcn_fmts[] = {
    {"BC1_RGB_UNORM", VK_FORMAT_BC1_RGB_UNORM_BLOCK}, {"BC1_RGBA_UNORM", VK_FORMAT_BC1_RGBA_UNORM_BLOCK},
    {"BC2_UNORM", VK_FORMAT_BC2_UNORM_BLOCK}, {"BC3_UNORM", VK_FORMAT_BC3_UNORM_BLOCK},
    {"BC4_UNORM", VK_FORMAT_BC4_UNORM_BLOCK}, {"BC4_SNORM", VK_FORMAT_BC4_SNORM_BLOCK},
    {"BC5_UNORM", VK_FORMAT_BC5_UNORM_BLOCK}, {"BC5_SNORM", VK_FORMAT_BC5_SNORM_BLOCK},
    {"BC6H_UFLOAT", VK_FORMAT_BC6H_UFLOAT_BLOCK}, {"BC6H_SFLOAT", VK_FORMAT_BC6H_SFLOAT_BLOCK},
    {"BC7_UNORM", VK_FORMAT_BC7_UNORM_BLOCK}, {"BC7_SRGB", VK_FORMAT_BC7_SRGB_BLOCK},
};
static const hal_fmt_ent k_hal_astc_fmts[] = {
    {"ASTC_4x4_UNORM", VK_FORMAT_ASTC_4x4_UNORM_BLOCK}, {"ASTC_5x4_UNORM", VK_FORMAT_ASTC_5x4_UNORM_BLOCK},
    {"ASTC_5x5_UNORM", VK_FORMAT_ASTC_5x5_UNORM_BLOCK}, {"ASTC_6x5_UNORM", VK_FORMAT_ASTC_6x5_UNORM_BLOCK},
    {"ASTC_6x6_UNORM", VK_FORMAT_ASTC_6x6_UNORM_BLOCK}, {"ASTC_8x5_UNORM", VK_FORMAT_ASTC_8x5_UNORM_BLOCK},
    {"ASTC_8x6_UNORM", VK_FORMAT_ASTC_8x6_UNORM_BLOCK}, {"ASTC_8x8_UNORM", VK_FORMAT_ASTC_8x8_UNORM_BLOCK},
    {"ASTC_10x5_UNORM", VK_FORMAT_ASTC_10x5_UNORM_BLOCK}, {"ASTC_10x6_UNORM", VK_FORMAT_ASTC_10x6_UNORM_BLOCK},
    {"ASTC_10x8_UNORM", VK_FORMAT_ASTC_10x8_UNORM_BLOCK}, {"ASTC_10x10_UNORM", VK_FORMAT_ASTC_10x10_UNORM_BLOCK},
    {"ASTC_12x10_UNORM", VK_FORMAT_ASTC_12x10_UNORM_BLOCK}, {"ASTC_12x12_UNORM", VK_FORMAT_ASTC_12x12_UNORM_BLOCK},
};
static const hal_fmt_ent k_hal_color_storage_fmts[] = {
    {"R8G8B8A8_UNORM", VK_FORMAT_R8G8B8A8_UNORM}, {"R8G8B8A8_SRGB", VK_FORMAT_R8G8B8A8_SRGB},
    {"R16G16B16A16_SFLOAT", VK_FORMAT_R16G16B16A16_SFLOAT}, {"R32G32B32A32_SFLOAT", VK_FORMAT_R32G32B32A32_SFLOAT},
    {"R16G16_SFLOAT", VK_FORMAT_R16G16_SFLOAT}, {"R32_SFLOAT", VK_FORMAT_R32_SFLOAT},
    {"R8_UNORM", VK_FORMAT_R8_UNORM}, {"R16_UINT", VK_FORMAT_R16_UINT}, {"R32_UINT", VK_FORMAT_R32_UINT},
    {"B10G11R11_UFLOAT", VK_FORMAT_B10G11R11_UFLOAT_PACK32}, {"A2B10G10R10_UNORM", VK_FORMAT_A2B10G10R10_UNORM_PACK32},
};
static const hal_fmt_ent k_hal_depth_fmts[] = {
    {"D16_UNORM", VK_FORMAT_D16_UNORM}, {"D32_SFLOAT", VK_FORMAT_D32_SFLOAT},
    {"D24_UNORM_S8_UINT", VK_FORMAT_D24_UNORM_S8_UINT}, {"D32_SFLOAT_S8_UINT", VK_FORMAT_D32_SFLOAT_S8_UINT},
    {"S8_UINT", VK_FORMAT_S8_UINT},
};
static const hal_fmt_ent k_hal_vscaled_fmts[] = {
    {"R8G8_USCALED", VK_FORMAT_R8G8_USCALED}, {"R8G8B8A8_USCALED", VK_FORMAT_R8G8B8A8_USCALED},
    {"R16G16_SSCALED", VK_FORMAT_R16G16_SSCALED}, {"R16G16_USCALED", VK_FORMAT_R16G16_USCALED},
    {"R16G16B16A16_SSCALED", VK_FORMAT_R16G16B16A16_SSCALED}, {"R16G16B16A16_USCALED", VK_FORMAT_R16G16B16A16_USCALED},
};

static void jput_fmt_group(outbuf *o, PFN_vkGetPhysicalDeviceFormatProperties fn, VkPhysicalDevice pd,
                           const char *group, const hal_fmt_ent *list, size_t count, int is_vertex, int *scaled_missing_out) {
    put(o, "    \"%s\": {\n", group);
    for (size_t i = 0; i < count; i++) {
        VkFormatProperties fp = {0};
        if (fn) fn(pd, list[i].fmt, &fp);
        VkFormatFeatureFlags opt = fp.optimalTilingFeatures, buf = fp.bufferFeatures;
        int vb = (buf & VK_FORMAT_FEATURE_VERTEX_BUFFER_BIT) != 0;
        if (is_vertex && !vb && scaled_missing_out) (*scaled_missing_out)++;
        put(o, "      \"%s\": {\"sampled\": %s, \"storage\": %s, \"color_attachment\": %s, \"depth_stencil\": %s, \"transfer_dst\": %s, \"linear_filter\": %s, \"vertex_buffer\": %s, \"optimal_features\": \"%#x\", \"buffer_features\": \"%#x\"}%s\n",
            list[i].name,
            (opt & VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT) ? "true" : "false",
            (opt & VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT) ? "true" : "false",
            (opt & VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT) ? "true" : "false",
            (opt & VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT) ? "true" : "false",
            (opt & VK_FORMAT_FEATURE_TRANSFER_DST_BIT) ? "true" : "false",
            (opt & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT) ? "true" : "false",
            vb ? "true" : "false",
            (unsigned)opt, (unsigned)buf,
            i + 1 < count ? "," : "");
    }
    put(o, "    }");
}

__attribute__((visibility("default"))) int nxhost_vk_hal_probe(char *json_buf, int cap) {
    if (!json_buf || cap < 64) return -1;
    outbuf o = {json_buf, cap, 0, 0}; json_buf[0] = 0;
    void *lib = vka_driver_open();
    if (!lib) lib = dlopen("libvulkan.so", RTLD_NOW | RTLD_LOCAL);
    PFN_vkGetInstanceProcAddr gipa = lib ? (PFN_vkGetInstanceProcAddr)dlsym(lib, "vkGetInstanceProcAddr") : NULL;
    if (!gipa) {
        put(&o, "{\"format\": \"peanuts-hal-probe/1\", \"error\": \"no Vulkan library (libvulkan.so)\"}\n");
        if (o.truncated) { snprintf(json_buf, (size_t)cap, "{\"format\":\"peanuts-hal-probe/1\",\"error\":\"truncated\"}\n"); return -1; }
        return 1;
    }
#define G(f) PFN_##f f = (PFN_##f)gipa(NULL, #f);
    G(vkCreateInstance) G(vkEnumerateInstanceVersion)
#undef G
    uint32_t api = VK_API_VERSION_1_0;
    if (vkEnumerateInstanceVersion) vkEnumerateInstanceVersion(&api);
    if (!vkCreateInstance) {
        put(&o, "{\"format\": \"peanuts-hal-probe/1\", \"vk_instance\": \"%u.%u.%u\", \"error\": \"no vkCreateInstance\"}\n",
            VK_API_VERSION_MAJOR(api), VK_API_VERSION_MINOR(api), VK_API_VERSION_PATCH(api));
        if (o.truncated) { snprintf(json_buf, (size_t)cap, "{\"format\":\"peanuts-hal-probe/1\",\"error\":\"truncated\"}\n"); return -1; }
        return 1;
    }
    VkApplicationInfo ai = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "peanuts hal probe", .pEngineName = "nxnative",
                            .apiVersion = api >= VK_API_VERSION_1_3 ? VK_API_VERSION_1_3 : api >= VK_API_VERSION_1_1 ? VK_API_VERSION_1_1 : VK_API_VERSION_1_0};
    VkInstanceCreateInfo ici = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &ai};
    VkInstance inst = VK_NULL_HANDLE;
    VkResult r = vkCreateInstance(&ici, NULL, &inst);
    if (r) {
        put(&o, "{\"format\": \"peanuts-hal-probe/1\", \"vk_instance\": \"%u.%u.%u\", \"error\": \"vkCreateInstance returned %d\"}\n",
            VK_API_VERSION_MAJOR(api), VK_API_VERSION_MINOR(api), VK_API_VERSION_PATCH(api), r);
        if (o.truncated) { snprintf(json_buf, (size_t)cap, "{\"format\":\"peanuts-hal-probe/1\",\"error\":\"truncated\"}\n"); return -1; }
        return 1;
    }
#define I(f) PFN_##f f = (PFN_##f)gipa(inst, #f);
    I(vkDestroyInstance) I(vkEnumeratePhysicalDevices) I(vkGetPhysicalDeviceProperties) I(vkGetPhysicalDeviceProperties2) I(vkGetPhysicalDeviceFeatures2)
    I(vkGetPhysicalDeviceFeatures) I(vkGetPhysicalDeviceMemoryProperties) I(vkGetPhysicalDeviceQueueFamilyProperties) I(vkEnumerateDeviceExtensionProperties)
    I(vkGetPhysicalDeviceFormatProperties)
#undef I
    uint32_t npd = 1; VkPhysicalDevice pd = VK_NULL_HANDLE;
    if (!vkEnumeratePhysicalDevices || vkEnumeratePhysicalDevices(inst, &npd, &pd) < 0 || !npd || !pd) {
        put(&o, "{\"format\": \"peanuts-hal-probe/1\", \"vk_instance\": \"%u.%u.%u\", \"error\": \"no Vulkan physical device\"}\n",
            VK_API_VERSION_MAJOR(api), VK_API_VERSION_MINOR(api), VK_API_VERSION_PATCH(api));
        if (vkDestroyInstance) vkDestroyInstance(inst, NULL);
        if (o.truncated) { snprintf(json_buf, (size_t)cap, "{\"format\":\"peanuts-hal-probe/1\",\"error\":\"truncated\"}\n"); return -1; }
        return 1;
    }

    VkPhysicalDeviceProperties p; vkGetPhysicalDeviceProperties(pd, &p);
    const int v11 = p.apiVersion >= VK_API_VERSION_1_1;
    const int v12 = p.apiVersion >= VK_API_VERSION_1_2;
    const int v13 = p.apiVersion >= VK_API_VERSION_1_3;

    uint32_t nde = 0;
    vkEnumerateDeviceExtensionProperties(pd, NULL, &nde, NULL);
    VkExtensionProperties *de = nde ? calloc(nde, sizeof *de) : NULL;
    if (nde && !de) {
        put(&o, "{\"format\": \"peanuts-hal-probe/1\", \"error\": \"oom\"}\n");
        if (vkDestroyInstance) vkDestroyInstance(inst, NULL);
        return o.truncated ? -1 : 1;
    }
    if (de && nde) vkEnumerateDeviceExtensionProperties(pd, NULL, &nde, de);
    int mesh_ext = de ? has_dev_ext(de, nde, VK_EXT_MESH_SHADER_EXTENSION_NAME) : 0;
    int placed_ext = de ? has_dev_ext(de, nde, VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME) : 0;
    int map2_ext = de ? has_dev_ext(de, nde, VK_KHR_MAP_MEMORY_2_EXTENSION_NAME) : 0;
    int fd_ext = de ? has_dev_ext(de, nde, VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME) : 0;
    int bda_ext = de ? has_dev_ext(de, nde, VK_KHR_BUFFER_DEVICE_ADDRESS_EXTENSION_NAME) : 0;
    int drv_ext = de ? has_dev_ext(de, nde, VK_KHR_DRIVER_PROPERTIES_EXTENSION_NAME) : 0;
    int vin_ext = de ? has_dev_ext(de, nde, VK_EXT_VERTEX_INPUT_DYNAMIC_STATE_EXTENSION_NAME) : 0;
    int rob_ext = de ? (has_dev_ext(de, nde, VK_KHR_ROBUSTNESS_2_EXTENSION_NAME) || has_dev_ext(de, nde, VK_EXT_ROBUSTNESS_2_EXTENSION_NAME)) : 0;
    int i8_ext = de ? (has_dev_ext(de, nde, VK_KHR_INDEX_TYPE_UINT8_EXTENSION_NAME) || has_dev_ext(de, nde, VK_EXT_INDEX_TYPE_UINT8_EXTENSION_NAME)) : 0;
    int div_ext = de ? (has_dev_ext(de, nde, VK_KHR_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME) || has_dev_ext(de, nde, VK_EXT_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME)) : 0;
    int gpl_ext = de ? has_dev_ext(de, nde, VK_EXT_GRAPHICS_PIPELINE_LIBRARY_EXTENSION_NAME) : 0;
    int push_ext = de ? has_dev_ext(de, nde, VK_KHR_PUSH_DESCRIPTOR_EXTENSION_NAME) : 0;
    int sub_ctrl_ext = de ? has_dev_ext(de, nde, VK_EXT_SUBGROUP_SIZE_CONTROL_EXTENSION_NAME) : 0;

    // Memory strategy probe (placed map + exported fd alias), without calling vka_init()
    mem_probe_res mres;
    probe_memory_impl(gipa, inst, pd, v12, bda_ext, map2_ext, fd_ext, placed_ext, 1, &mres);
    int placed_hidden = !placed_ext && mres.placed_ok;

    // Driver, subgroup, and maintenance3 properties (works on Vulkan 1.1+ via SubgroupProperties + KHR_driver_properties)
    VkPhysicalDeviceDriverProperties pdr = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES};
    VkPhysicalDeviceSubgroupProperties psub = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SUBGROUP_PROPERTIES};
    VkPhysicalDeviceMaintenance3Properties pm3 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_3_PROPERTIES};
    VkPhysicalDeviceVulkan13Properties p13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_PROPERTIES};
    VkPhysicalDeviceMeshShaderPropertiesEXT pms = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MESH_SHADER_PROPERTIES_EXT};
    VkPhysicalDeviceMapMemoryPlacedPropertiesEXT pmp = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAP_MEMORY_PLACED_PROPERTIES_EXT};
    VkPhysicalDevicePushDescriptorPropertiesKHR ppd = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PUSH_DESCRIPTOR_PROPERTIES_KHR};
    void *pchain = NULL;
#define PLINK(on, st) if (on) { (st).pNext = pchain; pchain = &(st); }
    PLINK(v12 || drv_ext, pdr)
    PLINK(v11, psub)
    PLINK(v11, pm3)
    PLINK(v13, p13)
    PLINK(mesh_ext, pms)
    PLINK(placed_ext, pmp)
    PLINK(push_ext, ppd)
#undef PLINK
    VkPhysicalDeviceProperties2 p2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = pchain};
    if (vkGetPhysicalDeviceProperties2 && pchain) vkGetPhysicalDeviceProperties2(pd, &p2);

    // Features
    VkPhysicalDeviceMeshShaderFeaturesEXT fms = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MESH_SHADER_FEATURES_EXT};
    VkPhysicalDeviceMapMemoryPlacedFeaturesEXT fmp = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAP_MEMORY_PLACED_FEATURES_EXT};
    VkPhysicalDeviceVertexInputDynamicStateFeaturesEXT fvin = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VERTEX_INPUT_DYNAMIC_STATE_FEATURES_EXT};
    VkPhysicalDeviceRobustness2FeaturesKHR frob = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ROBUSTNESS_2_FEATURES_KHR};
    VkPhysicalDeviceIndexTypeUint8Features fi8 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_INDEX_TYPE_UINT8_FEATURES};
    VkPhysicalDeviceVertexAttributeDivisorFeatures fdiv = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VERTEX_ATTRIBUTE_DIVISOR_FEATURES};
    VkPhysicalDeviceGraphicsPipelineLibraryFeaturesEXT fgpl = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_GRAPHICS_PIPELINE_LIBRARY_FEATURES_EXT};
    VkPhysicalDeviceVulkan13Features f13 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES};
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES};
    VkPhysicalDeviceVulkan11Features f11 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES};
    void *fchain = NULL;
#define FLINK(on, st) if (on) { (st).pNext = fchain; fchain = &(st); }
    FLINK(mesh_ext, fms) FLINK(placed_ext, fmp) FLINK(vin_ext, fvin) FLINK(rob_ext, frob)
    FLINK(i8_ext, fi8) FLINK(div_ext, fdiv) FLINK(gpl_ext, fgpl)
    FLINK(v13, f13) FLINK(v12, f12) FLINK(v12, f11)
#undef FLINK
    VkPhysicalDeviceFeatures2 f2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = fchain};
    if (vkGetPhysicalDeviceFeatures2) vkGetPhysicalDeviceFeatures2(pd, &f2);
    else if (vkGetPhysicalDeviceFeatures) vkGetPhysicalDeviceFeatures(pd, &f2.features);
    const VkPhysicalDeviceFeatures *F = &f2.features;

    // Queues & Memory properties
    uint32_t nq = 0; vkGetPhysicalDeviceQueueFamilyProperties(pd, &nq, NULL);
    VkQueueFamilyProperties *qp = nq ? calloc(nq, sizeof *qp) : NULL;
    if (nq && !qp) {
        free(de);
        put(&o, "{\"format\": \"peanuts-hal-probe/1\", \"error\": \"oom\"}\n");
        if (vkDestroyInstance) vkDestroyInstance(inst, NULL);
        return o.truncated ? -1 : 1;
    }
    if (qp && nq) vkGetPhysicalDeviceQueueFamilyProperties(pd, &nq, qp);
    uint32_t qf = UINT32_MAX;
    for (uint32_t i = 0; qp && i < nq && qf == UINT32_MAX; i++)
        if ((qp[i].queueFlags & (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT)) == (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT)) qf = i;
    int qsparse = qp && qf < nq && (qp[qf].queueFlags & VK_QUEUE_SPARSE_BINDING_BIT);
    free(qp);
    const VkPhysicalDeviceSparseProperties *sp = &p.sparseProperties;
    int sres = F->sparseBinding && F->sparseResidencyImage2D && sp->residencyStandard2DBlockShape && sp->residencyNonResidentStrict && qsparse;

    VkPhysicalDeviceMemoryProperties mp; vkGetPhysicalDeviceMemoryProperties(pd, &mp);
    uint64_t local_bytes = 0;
    for (uint32_t i = 0; i < mp.memoryHeapCount; i++) if (mp.memoryHeaps[i].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT) local_bytes += mp.memoryHeaps[i].size;

    const char *backend = hal_select_backend((v12 || drv_ext) ? (int)pdr.driverID : 0, p.vendorID, p.apiVersion);
    const char *mem_strategy = (!strcmp(backend, "QualcommStock") && mres.fd_alias) ? "ExportedAlias"
                             : mres.placed_ok ? "PlacedMap"
                             : mres.fd_alias ? "ExportedAlias"
                             : "ShadowBufferPool";
    const char *tier = v13 ? "1.3+" : v11 ? "1.1/1.2" : "1.0";
    const char *custom_tag = vka_driver_tag();

    put(&o, "{\n");
    put(&o, "  \"format\": \"peanuts-hal-probe/1\",\n");
    put(&o, "  \"vk_instance\": \"%u.%u.%u\",\n", VK_API_VERSION_MAJOR(api), VK_API_VERSION_MINOR(api), VK_API_VERSION_PATCH(api));
    put(&o, "  \"vk_api\": \"%u.%u.%u\",\n", VK_API_VERSION_MAJOR(p.apiVersion), VK_API_VERSION_MINOR(p.apiVersion), VK_API_VERSION_PATCH(p.apiVersion));
    put(&o, "  \"vulkan_tier\": \"%s\",\n", tier);
    put(&o, "  \"gpu_name\": "); jput_esc(&o, p.deviceName); put(&o, ",\n");
    put(&o, "  \"vendor_id\": \"%#x\",\n", p.vendorID);
    put(&o, "  \"device_id\": \"%#x\",\n", p.deviceID);
    put(&o, "  \"driver_id\": %d,\n", (v12 || drv_ext) ? (int)pdr.driverID : 0);
    put(&o, "  \"driver_version\": \"%#x\",\n", p.driverVersion);
    put(&o, "  \"driver_name\": "); jput_esc(&o, (v12 || drv_ext) ? pdr.driverName : ""); put(&o, ",\n");
    put(&o, "  \"driver_info\": "); jput_esc(&o, (v12 || drv_ext) ? pdr.driverInfo : ""); put(&o, ",\n");
    put(&o, "  \"conformance_version\": \"%u.%u.%u.%u\",\n",
        (v12 || drv_ext) ? pdr.conformanceVersion.major : 0, (v12 || drv_ext) ? pdr.conformanceVersion.minor : 0,
        (v12 || drv_ext) ? pdr.conformanceVersion.subminor : 0, (v12 || drv_ext) ? pdr.conformanceVersion.patch : 0);
    put(&o, "  \"custom_driver_tag\": ");
    if (custom_tag) jput_esc(&o, custom_tag); else put(&o, "null");
    put(&o, ",\n");
    put(&o, "  \"selected_backend\": \"%s\",\n", backend);
    put(&o, "  \"memory_strategy\": \"%s\",\n", mem_strategy);

    // Memory probe and heaps/types
    put(&o, "  \"memory\": {\n");
    put(&o, "    \"placed_advertised\": %s,\n", placed_ext ? "true" : "false");
    put(&o, "    \"placed_usable\": %s,\n", mres.placed_ok ? "true" : "false");
    put(&o, "    \"placed_unadvertised\": %s,\n", placed_hidden ? "true" : "false");
    put(&o, "    \"placed_probe\": "); jput_esc(&o, mres.why_placed); put(&o, ",\n");
    put(&o, "    \"fd_alias_usable\": %s,\n", mres.fd_alias ? "true" : "false");
    put(&o, "    \"fd_alias_probe\": "); jput_esc(&o, mres.why_fd); put(&o, ",\n");
    put(&o, "    \"map2_available\": %s,\n", mres.map2_avail ? "true" : "false");
    put(&o, "    \"min_placed_alignment\": %llu,\n", (unsigned long long)(placed_ext ? pmp.minPlacedMemoryMapAlignment : 0));
    put(&o, "    \"device_local_mib\": %llu,\n", (unsigned long long)(local_bytes >> 20));
    put(&o, "    \"max_memory_allocation_count\": %u,\n", p.limits.maxMemoryAllocationCount);
    put(&o, "    \"max_memory_allocation_size\": %llu,\n", (unsigned long long)(v11 ? pm3.maxMemoryAllocationSize : 0));
    put(&o, "    \"heaps\": [");
    for (uint32_t i = 0; i < mp.memoryHeapCount; i++) {
        put(&o, "{\"size_mib\": %llu, \"flags\": \"%#x\"}%s",
            (unsigned long long)(mp.memoryHeaps[i].size >> 20), (unsigned)mp.memoryHeaps[i].flags,
            i + 1 < mp.memoryHeapCount ? ", " : "");
    }
    put(&o, "],\n");
    put(&o, "    \"types\": [");
    for (uint32_t i = 0; i < mp.memoryTypeCount; i++) {
        put(&o, "{\"heap\": %u, \"flags\": \"%#x\"}%s",
            mp.memoryTypes[i].heapIndex, (unsigned)mp.memoryTypes[i].propertyFlags,
            i + 1 < mp.memoryTypeCount ? ", " : "");
    }
    put(&o, "]\n");
    put(&o, "  },\n");

    // Full extension inventory
    put(&o, "  \"extension_count\": %u,\n", nde);
    put(&o, "  \"extensions\": [");
    for (uint32_t i = 0; de && i < nde; i++) {
        jput_esc(&o, de[i].extensionName);
        if (i + 1 < nde) put(&o, ", ");
    }
    put(&o, "],\n");
    free(de);

    // Format matrix: BC1-BC7, ASTC, color/storage, depth, 6 USCALED/SSCALED vertex formats
    int scaled_missing = 0;
    put(&o, "  \"formats\": {\n");
    jput_fmt_group(&o, vkGetPhysicalDeviceFormatProperties, pd, "bcn", k_hal_bcn_fmts, sizeof k_hal_bcn_fmts / sizeof *k_hal_bcn_fmts, 0, NULL); put(&o, ",\n");
    jput_fmt_group(&o, vkGetPhysicalDeviceFormatProperties, pd, "astc", k_hal_astc_fmts, sizeof k_hal_astc_fmts / sizeof *k_hal_astc_fmts, 0, NULL); put(&o, ",\n");
    jput_fmt_group(&o, vkGetPhysicalDeviceFormatProperties, pd, "color_storage", k_hal_color_storage_fmts, sizeof k_hal_color_storage_fmts / sizeof *k_hal_color_storage_fmts, 0, NULL); put(&o, ",\n");
    jput_fmt_group(&o, vkGetPhysicalDeviceFormatProperties, pd, "depth", k_hal_depth_fmts, sizeof k_hal_depth_fmts / sizeof *k_hal_depth_fmts, 0, NULL); put(&o, ",\n");
    jput_fmt_group(&o, vkGetPhysicalDeviceFormatProperties, pd, "vertex_scaled", k_hal_vscaled_fmts, sizeof k_hal_vscaled_fmts / sizeof *k_hal_vscaled_fmts, 1, &scaled_missing); put(&o, ",\n");
    put(&o, "    \"scaled_vertex_missing_count\": %d,\n", scaled_missing);
    put(&o, "    \"requires_scaled_vertex_convert\": %s\n", scaled_missing > 0 ? "true" : "false");
    put(&o, "  },\n");

    // Subgroups
    uint32_t sg_min = v13 && p13.minSubgroupSize ? p13.minSubgroupSize : psub.subgroupSize;
    uint32_t sg_max = v13 && p13.maxSubgroupSize ? p13.maxSubgroupSize : psub.subgroupSize;
    uint32_t sg_ops = v11 ? psub.supportedOperations : 0;
    put(&o, "  \"subgroups\": {\n");
    put(&o, "    \"size\": %u,\n", v11 ? psub.subgroupSize : 0);
    put(&o, "    \"min_size\": %u,\n", v11 ? sg_min : 0);
    put(&o, "    \"max_size\": %u,\n", v11 ? sg_max : 0);
    put(&o, "    \"supported_stages\": \"%#x\",\n", v11 ? psub.supportedStages : 0);
    put(&o, "    \"supported_operations\": \"%#x\",\n", sg_ops);
    put(&o, "    \"quad_in_all_stages\": %s,\n", (v11 && psub.quadOperationsInAllStages) ? "true" : "false");
    put(&o, "    \"required_size_stages\": \"%#x\",\n", (v13 && f13.subgroupSizeControl) ? p13.requiredSubgroupSizeStages : 0);
    put(&o, "    \"subgroup_size_control_ext\": %s,\n", sub_ctrl_ext ? "true" : "false");
    put(&o, "    \"ops\": {\"basic\": %s, \"vote\": %s, \"arithmetic\": %s, \"ballot\": %s, \"shuffle\": %s, \"shuffle_relative\": %s, \"clustered\": %s, \"quad\": %s}\n",
        (sg_ops & VK_SUBGROUP_FEATURE_BASIC_BIT) ? "true" : "false",
        (sg_ops & VK_SUBGROUP_FEATURE_VOTE_BIT) ? "true" : "false",
        (sg_ops & VK_SUBGROUP_FEATURE_ARITHMETIC_BIT) ? "true" : "false",
        (sg_ops & VK_SUBGROUP_FEATURE_BALLOT_BIT) ? "true" : "false",
        (sg_ops & VK_SUBGROUP_FEATURE_SHUFFLE_BIT) ? "true" : "false",
        (sg_ops & VK_SUBGROUP_FEATURE_SHUFFLE_RELATIVE_BIT) ? "true" : "false",
        (sg_ops & VK_SUBGROUP_FEATURE_CLUSTERED_BIT) ? "true" : "false",
        (sg_ops & VK_SUBGROUP_FEATURE_QUAD_BIT) ? "true" : "false");
    put(&o, "  },\n");

    // Limits & queues
    const VkPhysicalDeviceLimits *L = &p.limits;
    put(&o, "  \"limits\": {\n");
    put(&o, "    \"maxImageDimension2D\": %u,\n", L->maxImageDimension2D);
    put(&o, "    \"maxImageDimension3D\": %u,\n", L->maxImageDimension3D);
    put(&o, "    \"maxImageDimensionCube\": %u,\n", L->maxImageDimensionCube);
    put(&o, "    \"maxImageArrayLayers\": %u,\n", L->maxImageArrayLayers);
    put(&o, "    \"maxComputeSharedMemorySize\": %u,\n", L->maxComputeSharedMemorySize);
    put(&o, "    \"maxComputeWorkGroupCount\": [%u, %u, %u],\n", L->maxComputeWorkGroupCount[0], L->maxComputeWorkGroupCount[1], L->maxComputeWorkGroupCount[2]);
    put(&o, "    \"maxComputeWorkGroupInvocations\": %u,\n", L->maxComputeWorkGroupInvocations);
    put(&o, "    \"maxUniformBufferRange\": %u,\n", L->maxUniformBufferRange);
    put(&o, "    \"maxStorageBufferRange\": %u,\n", L->maxStorageBufferRange);
    put(&o, "    \"minUniformBufferOffsetAlignment\": %llu,\n", (unsigned long long)L->minUniformBufferOffsetAlignment);
    put(&o, "    \"minStorageBufferOffsetAlignment\": %llu,\n", (unsigned long long)L->minStorageBufferOffsetAlignment);
    put(&o, "    \"maxPerStageDescriptorSampledImages\": %u,\n", L->maxPerStageDescriptorSampledImages);
    put(&o, "    \"maxPerStageDescriptorStorageImages\": %u,\n", L->maxPerStageDescriptorStorageImages);
    put(&o, "    \"maxBoundDescriptorSets\": %u,\n", L->maxBoundDescriptorSets);
    put(&o, "    \"maxPushConstantsSize\": %u,\n", L->maxPushConstantsSize);
    put(&o, "    \"maxPushDescriptors\": %u,\n", push_ext ? ppd.maxPushDescriptors : 0);
    put(&o, "    \"maxVertexInputBindings\": %u,\n", L->maxVertexInputBindings);
    put(&o, "    \"maxVertexInputAttributes\": %u,\n", L->maxVertexInputAttributes);
    put(&o, "    \"maxMemoryAllocationCount\": %u,\n", L->maxMemoryAllocationCount);
    put(&o, "    \"maxSamplerAllocationCount\": %u,\n", L->maxSamplerAllocationCount);
    put(&o, "    \"sparseAddressSpaceMiB\": %llu,\n", (unsigned long long)(L->sparseAddressSpaceSize >> 20));
    put(&o, "    \"timestampPeriod\": %.6f,\n", L->timestampPeriod);
    put(&o, "    \"timestampComputeAndGraphics\": %s,\n", L->timestampComputeAndGraphics ? "true" : "false");
    put(&o, "    \"maxMeshSharedMemorySize\": %u,\n", mesh_ext ? pms.maxMeshSharedMemorySize : 0);
    put(&o, "    \"maxTaskSharedMemorySize\": %u,\n", mesh_ext ? pms.maxTaskSharedMemorySize : 0);
    put(&o, "    \"queue_graphicsCompute\": %s,\n", qf != UINT32_MAX ? "true" : "false");
    put(&o, "    \"queue_sparseBinding\": %s,\n", qsparse ? "true" : "false");
    put(&o, "    \"sparse_standard2DBlockShape\": %s,\n", sp->residencyStandard2DBlockShape ? "true" : "false");
    put(&o, "    \"sparse_nonResidentStrict\": %s,\n", sp->residencyNonResidentStrict ? "true" : "false");
    put(&o, "    \"sparse_residencyImages\": %s\n", sres ? "true" : "false");
    put(&o, "  },\n");

    // Key features
    put(&o, "  \"features\": {\n");
#define JB(name, cond, comma) put(&o, "    \"%s\": %s%s\n", name, (cond) ? "true" : "false", comma ? "," : "")
    JB("textureCompressionBC", F->textureCompressionBC, 1);
    JB("textureCompressionASTC_LDR", F->textureCompressionASTC_LDR, 1);
    JB("textureCompressionETC2", F->textureCompressionETC2, 1);
    JB("geometryShader", F->geometryShader, 1);
    JB("tessellationShader", F->tessellationShader, 1);
    JB("shaderInt64", F->shaderInt64, 1);
    JB("shaderInt16", F->shaderInt16, 1);
    JB("shaderFloat64", F->shaderFloat64, 1);
    JB("shaderStorageImageReadWithoutFormat", F->shaderStorageImageReadWithoutFormat, 1);
    JB("shaderStorageImageWriteWithoutFormat", F->shaderStorageImageWriteWithoutFormat, 1);
    JB("shaderStorageImageExtendedFormats", F->shaderStorageImageExtendedFormats, 1);
    JB("dualSrcBlend", F->dualSrcBlend, 1);
    JB("logicOp", F->logicOp, 1);
    JB("depthClamp", F->depthClamp, 1);
    JB("fillModeNonSolid", F->fillModeNonSolid, 1);
    JB("multiViewport", F->multiViewport, 1);
    JB("imageCubeArray", F->imageCubeArray, 1);
    JB("independentBlend", F->independentBlend, 1);
    JB("sparseBinding", F->sparseBinding, 1);
    JB("sparseResidencyBuffer", F->sparseResidencyBuffer, 1);
    JB("sparseResidencyImage2D", F->sparseResidencyImage2D, 1);
    JB("timelineSemaphore", v12 && f12.timelineSemaphore, 1);
    JB("bufferDeviceAddress", v12 && f12.bufferDeviceAddress, 1);
    JB("runtimeDescriptorArray", v12 && f12.runtimeDescriptorArray, 1);
    JB("descriptorBindingPartiallyBound", v12 && f12.descriptorBindingPartiallyBound, 1);
    JB("descriptorBindingSampledImageUpdateAfterBind", v12 && f12.descriptorBindingSampledImageUpdateAfterBind, 1);
    JB("imagelessFramebuffer", v12 && f12.imagelessFramebuffer, 1);
    JB("samplerFilterMinmax", v12 && f12.samplerFilterMinmax, 1);
    JB("drawIndirectCount", v12 && f12.drawIndirectCount, 1);
    JB("dynamicRendering", v13 && f13.dynamicRendering, 1);
    JB("synchronization2", v13 && f13.synchronization2, 1);
    JB("subgroupSizeControl", v13 && f13.subgroupSizeControl, 1);
    JB("pipelineCreationCacheControl", v13 && f13.pipelineCreationCacheControl, 1);
    JB("memoryMapPlaced", (placed_ext && fmp.memoryMapPlaced) || placed_hidden, 1);
    JB("pushDescriptor", push_ext, 1);
    JB("vertexInputDynamicState", vin_ext && fvin.vertexInputDynamicState, 1);
    JB("nullDescriptor", rob_ext && frob.nullDescriptor, 1);
    JB("indexTypeUint8", i8_ext && fi8.indexTypeUint8, 1);
    JB("vertexAttributeInstanceRateDivisor", div_ext && fdiv.vertexAttributeInstanceRateDivisor, 1);
    JB("graphicsPipelineLibrary", gpl_ext && fgpl.graphicsPipelineLibrary, 1);
    JB("meshShader", mesh_ext && fms.meshShader, 1);
    JB("taskShader", mesh_ext && fms.taskShader, 0);
#undef JB
    put(&o, "  }\n");
    put(&o, "}\n");

    vkDestroyInstance(inst, NULL);
    if (o.truncated) {
        snprintf(json_buf, (size_t)cap, "{\"format\":\"peanuts-hal-probe/1\",\"error\":\"truncated\"}\n");
        return -1;
    }
    return 0;
}
#endif
