// Optional implementation-dependent CPU alias of exported Vulkan memory. OPAQUE_FD does not promise mmap support: never use this path until the actual device's
// export and bidirectional alias probe passes. The driver's original map stays alive; replacing the guest alias never moves the driver's own mapping.
#pragma once
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#if defined(__ANDROID__)
#include <android/hardware_buffer.h>
#include <fcntl.h>
#include <dlfcn.h>
#include <sys/socket.h>
#endif

static VkBufferUsageFlags vka_guest_usage(int bda) {
    return VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT |
           VK_BUFFER_USAGE_INDEX_BUFFER_BIT | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT |
           VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT | VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT | (bda ? VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT : 0);
}

// own_n: mapped is the host's own map of the fd, own_n bytes (an AHardwareBuffer's memory, below, has no driver map): munmap, not vkUnmapMemory
typedef struct { VkBuffer buf; VkDeviceMemory mem; void *mapped; int fd; size_t own_n; } vka_fd_memory;

static void vka_fd_destroy(vka_fns *f, VkDevice dev, vka_fd_memory *m) {
    if (m->fd >= 0) close(m->fd);
    if (m->mapped) { if (m->own_n) munmap(m->mapped, m->own_n); else f->vkUnmapMemory(dev, m->mem); }
    if (m->buf) f->vkDestroyBuffer(dev, m->buf, NULL);
    if (m->mem) f->vkFreeMemory(dev, m->mem, NULL);
    *m = (vka_fd_memory){.fd = -1};
}

#if defined(__ANDROID__)
// DM_VK_AHB_ALIAS: the memory from an AHardwareBuffer (a BLOB GPU data buffer) imported as the buffer's memory, for a driver that cannot export its own memory as an
// fd (Mali's system driver: placed maps missing, OPAQUE_FD export refused). The buffer's dmabuf is the fd: the host maps it once here (mapped) and at the guest range
// (place, join_alias), as for the exported alias. Needs VK_ANDROID_external_memory_android_hardware_buffer and VK_EXT_queue_family_foreign enabled (vka_dev.c)
static int vka_ahb_fd(AHardwareBuffer *b) {
    typedef struct { int version, num_fds, num_ints, data[]; } nhandle;   // (native_handle_t)
    static const nhandle *(*gnh)(const AHardwareBuffer *); static int looked;
    if (!looked) { looked = 1; void *lib = dlopen("libnativewindow.so", RTLD_NOW | RTLD_NOLOAD); if (lib) gnh = (const nhandle *(*)(const AHardwareBuffer *))dlsym(lib, "AHardwareBuffer_getNativeHandle"); }
    if (gnh) { const nhandle *h = gnh(b); if (h && h->num_fds > 0) return fcntl(h->data[0], F_DUPFD_CLOEXEC, 0); }
    int sv[2]; if (socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, sv)) return -1;   // the public route: the handle's fds arrive as SCM_RIGHTS
    int fd = -1;
    if (!AHardwareBuffer_sendHandleToUnixSocket(b, sv[0])) {
        char data[1024], ctl[CMSG_SPACE(sizeof(int) * 16)]; struct iovec io = {data, sizeof data};
        struct msghdr m = {0}; m.msg_iov = &io; m.msg_iovlen = 1; m.msg_control = ctl; m.msg_controllen = sizeof ctl;
        if (recvmsg(sv[1], &m, MSG_CMSG_CLOEXEC) > 0)
            for (struct cmsghdr *c = CMSG_FIRSTHDR(&m); c; c = CMSG_NXTHDR(&m, c)) if (c->cmsg_level == SOL_SOCKET && c->cmsg_type == SCM_RIGHTS) {
                int k = (int)((c->cmsg_len - CMSG_LEN(0)) / sizeof(int)), *fds = (int *)CMSG_DATA(c);
                for (int i = 0; i < k; i++) { if (fd < 0) fd = fds[i]; else close(fds[i]); }
            }
    }
    close(sv[0]); close(sv[1]);
    return fd;
}
static VkResult vka_ahb_create(vka_fns *f, VkDevice dev, VkDeviceSize n, int bda, vka_fd_memory *out) {
    *out = (vka_fd_memory){.fd = -1};
    PFN_vkGetAndroidHardwareBufferPropertiesANDROID props = (PFN_vkGetAndroidHardwareBufferPropertiesANDROID)f->vkGetDeviceProcAddr(dev, "vkGetAndroidHardwareBufferPropertiesANDROID");
    if (!props || !n || n > UINT32_MAX) return VK_ERROR_FEATURE_NOT_PRESENT;
    AHardwareBuffer_Desc d = {.width = (uint32_t)n, .height = 1, .layers = 1, .format = AHARDWAREBUFFER_FORMAT_BLOB,
                              .usage = AHARDWAREBUFFER_USAGE_GPU_DATA_BUFFER | AHARDWAREBUFFER_USAGE_CPU_READ_RARELY | AHARDWAREBUFFER_USAGE_CPU_WRITE_RARELY};
    AHardwareBuffer *ahb = NULL;
    if (AHardwareBuffer_allocate(&d, &ahb) || !ahb) return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    VkAndroidHardwareBufferPropertiesANDROID ap = {VK_STRUCTURE_TYPE_ANDROID_HARDWARE_BUFFER_PROPERTIES_ANDROID};
    VkResult r = props(dev, ahb, &ap);
    VkExternalMemoryBufferCreateInfo ei = {VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_BUFFER_CREATE_INFO, .handleTypes = VK_EXTERNAL_MEMORY_HANDLE_TYPE_ANDROID_HARDWARE_BUFFER_BIT_ANDROID};
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .pNext = &ei, .size = n, .usage = vka_guest_usage(bda), .sharingMode = VK_SHARING_MODE_EXCLUSIVE};
    if (!r) r = f->vkCreateBuffer(dev, &bi, NULL, &out->buf);
    VkMemoryRequirements mr = {0}; if (!r) f->vkGetBufferMemoryRequirements(dev, out->buf, &mr);
    uint32_t bits = ap.memoryTypeBits & mr.memoryTypeBits, type = 0; while (type < 32 && !(bits >> type & 1)) type++;
    if (!r && (type == 32 || mr.size > ap.allocationSize)) r = VK_ERROR_FEATURE_NOT_PRESENT;
    VkMemoryAllocateFlagsInfo af = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO, .flags = VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT};
    VkMemoryDedicatedAllocateInfo ded = {VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, .pNext = bda ? &af : NULL, .buffer = out->buf};
    VkImportAndroidHardwareBufferInfoANDROID im = {VK_STRUCTURE_TYPE_IMPORT_ANDROID_HARDWARE_BUFFER_INFO_ANDROID, .pNext = &ded, .buffer = ahb};
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .pNext = &im, .allocationSize = ap.allocationSize, .memoryTypeIndex = type};
    if (!r) r = f->vkAllocateMemory(dev, &ai, NULL, &out->mem);
    if (!r) r = f->vkBindBufferMemory(dev, out->buf, out->mem, 0);
    if (!r && (out->fd = vka_ahb_fd(ahb)) < 0) r = VK_ERROR_INVALID_EXTERNAL_HANDLE;
    if (!r) { void *m = mmap(NULL, (size_t)n, PROT_READ | PROT_WRITE, MAP_SHARED, out->fd, 0); if (m == MAP_FAILED) r = VK_ERROR_MEMORY_MAP_FAILED; else { out->mapped = m; out->own_n = (size_t)n; } }
    AHardwareBuffer_release(ahb);   // (the imported memory holds its own reference)
    if (r) vka_fd_destroy(f, dev, out);
    return r;
}
#endif

// ahb: the memory from an AHardwareBuffer (vka_ahb_create) instead of the driver's own exported memory
static VkResult vka_fd_create(vka_fns *f, VkPhysicalDevice pd, VkDevice dev, const VkPhysicalDeviceMemoryProperties *mp,
                              VkDeviceSize n, int bda, int ahb, vka_fd_memory *out) {
    *out = (vka_fd_memory){.fd = -1};
#if defined(__ANDROID__)
    if (ahb) return vka_ahb_create(f, dev, n, bda, out);
#else
    if (ahb) return VK_ERROR_FEATURE_NOT_PRESENT;
#endif
    if (!f->vkGetMemoryFdKHR || !f->vkGetPhysicalDeviceExternalBufferProperties) return VK_ERROR_EXTENSION_NOT_PRESENT;
    VkPhysicalDeviceExternalBufferInfo qi = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_BUFFER_INFO, .usage = vka_guest_usage(bda),
                                            .handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT};
    VkExternalBufferProperties ep = {VK_STRUCTURE_TYPE_EXTERNAL_BUFFER_PROPERTIES}; f->vkGetPhysicalDeviceExternalBufferProperties(pd, &qi, &ep);
    if (!(ep.externalMemoryProperties.externalMemoryFeatures & VK_EXTERNAL_MEMORY_FEATURE_EXPORTABLE_BIT)) return VK_ERROR_FEATURE_NOT_PRESENT;
    VkExternalMemoryBufferCreateInfo ei = {VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_BUFFER_CREATE_INFO, .handleTypes = qi.handleType};
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .pNext = &ei, .size = n, .usage = qi.usage, .sharingMode = VK_SHARING_MODE_EXCLUSIVE};
    VkResult r = f->vkCreateBuffer(dev, &bi, NULL, &out->buf); if (r) return r;
    VkMemoryRequirements mr; f->vkGetBufferMemoryRequirements(dev, out->buf, &mr);
    uint32_t type = UINT32_MAX; const VkMemoryPropertyFlags hv = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    for (uint32_t i = 0; i < mp->memoryTypeCount; i++) if ((mr.memoryTypeBits & (1u << i)) && (mp->memoryTypes[i].propertyFlags & hv) == hv) {
        if (type == UINT32_MAX || (mp->memoryTypes[i].propertyFlags & VK_MEMORY_PROPERTY_HOST_CACHED_BIT)) type = i;
    }
    if (type == UINT32_MAX) { r = VK_ERROR_FEATURE_NOT_PRESENT; goto fail; }
    VkMemoryAllocateFlagsInfo af = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO, .flags = VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT};
    VkMemoryDedicatedAllocateInfo ded = {VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, .pNext = bda ? &af : NULL, .buffer = out->buf};
    VkExportMemoryAllocateInfo ex = {VK_STRUCTURE_TYPE_EXPORT_MEMORY_ALLOCATE_INFO, .pNext = &ded, .handleTypes = qi.handleType};
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .pNext = &ex, .allocationSize = mr.size, .memoryTypeIndex = type};
    if ((r = f->vkAllocateMemory(dev, &ai, NULL, &out->mem)) || (r = f->vkBindBufferMemory(dev, out->buf, out->mem, 0)) ||
        (r = f->vkMapMemory(dev, out->mem, 0, VK_WHOLE_SIZE, 0, &out->mapped))) goto fail;
    VkMemoryGetFdInfoKHR gi = {VK_STRUCTURE_TYPE_MEMORY_GET_FD_INFO_KHR, .memory = out->mem, .handleType = qi.handleType};
    if ((r = f->vkGetMemoryFdKHR(dev, &gi, &out->fd))) goto fail;
    return VK_SUCCESS;
fail:
    vka_fd_destroy(f, dev, out); return r;
}

static int vka_fd_enabled(void) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG && defined(__ANDROID__)
    return vka_rt_fd_alias_enabled();
#else
    return 1;
#endif
}

static int vka_fd_probe(vka_fns *f, VkPhysicalDevice pd, VkDevice dev, const VkPhysicalDeviceMemoryProperties *mp, int bda, int ahb, char *why, size_t whyn) {
    const size_t n = 65536; vka_fd_memory m; VkResult r = vka_fd_create(f, pd, dev, mp, n, bda, ahb, &m);
    if (r) { snprintf(why, whyn, "%s failed (%d)", ahb ? "AHardwareBuffer import" : "export allocation", r); return 0; }
    void *at = mmap(NULL, n, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0); int ok = 0;
    if (at != MAP_FAILED) {
        void *a = mmap(at, n, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_FIXED, m.fd, 0);
        if (a != MAP_FAILED) {
            volatile uint32_t *original = m.mapped, *alias = a; ok = 1;
            for (size_t i = 0; i < n / 4; i++) original[i] = (uint32_t)i ^ 0x5eed1234;
            for (size_t i = 0; i < n / 4; i++) if (alias[i] != ((uint32_t)i ^ 0x5eed1234)) { ok = 0; break; }
            for (size_t i = 0; ok && i < n / 4; i++) alias[i] = (uint32_t)i ^ 0xc0ffee00;
            if (mprotect((char *)a + 4096, 4096, PROT_READ) || mprotect((char *)a + 4096, 4096, PROT_READ | PROT_WRITE)) ok = 0;
            for (size_t i = 0; i < n / 4; i++) if (original[i] != ((uint32_t)i ^ 0xc0ffee00) || alias[i] != original[i]) { ok = 0; break; }
            snprintf(why, whyn, "%s bidirectional fixed alias and mprotect", ok ? "passed" : "failed");
        } else snprintf(why, whyn, "%s fd mmap failed (errno %d)", ahb ? "AHardwareBuffer" : "exported", errno);
        munmap(at, n);
    } else snprintf(why, whyn, "alias reservation failed (errno %d)", errno);
    vka_fd_destroy(f, dev, &m); return ok;
}
