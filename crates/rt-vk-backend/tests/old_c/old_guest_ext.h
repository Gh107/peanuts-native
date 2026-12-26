// the guest sees Nintendo VI in place of the Android loader's actual surface extension.
#pragma once
#include <string.h>
#include <vulkan/vulkan_core.h>
#include <vulkan/vulkan_vi.h>

// The host-only test uses the vendored core and VI headers, without the NDK's Android header.
#define GUEST_ANDROID_SURFACE "VK_KHR_android_surface"

static inline int guest_title_selected(const char *selected, const char *title) {
    return selected && *selected && !strcmp(selected, title);
}

static inline const char *android_extension_name(const char *name) {
    return !strcmp(name, VK_NN_VI_SURFACE_EXTENSION_NAME) ? GUEST_ANDROID_SURFACE : name;
}

static inline void guest_extension_names(VkExtensionProperties *props, uint32_t count) {
    for (uint32_t i = 0; i < count; ++i) {
        if (strcmp(props[i].extensionName, GUEST_ANDROID_SURFACE)) continue;
        strcpy(props[i].extensionName, VK_NN_VI_SURFACE_EXTENSION_NAME);
        props[i].specVersion = VK_NN_VI_SURFACE_SPEC_VERSION;
    }
}

// Android 17's libvulkan.so calls driver::GetPhysicalDeviceImageFormatProperties2 from
// vkGetPhysicalDeviceSurfaceFormatsKHR without checking the KHR fallback for NULL (Android issue #558150893).
// Spec-compliant Mesa/Turnip drivers return NULL for core 1.1 procs on a Vulkan 1.0 instance, so floor
// apiVersion to 1.1 whenever the Android loader supports 1.1+.
static inline const VkApplicationInfo *guest_instance_app_info(
    const VkApplicationInfo *in, uint32_t loader_api, VkApplicationInfo *out) {
    if (loader_api < VK_API_VERSION_1_1) return in;
    if (in && in->apiVersion >= VK_API_VERSION_1_1) return in;
    if (in) *out = *in;
    else { memset(out, 0, sizeof *out); out->sType = VK_STRUCTURE_TYPE_APPLICATION_INFO; }
    out->apiVersion = VK_API_VERSION_1_1;
    return out;
}
