// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-vk-backend/src/present/guest_ext.rs against the C it was ported from (old_guest_ext.h): random lists of extensions, names, title IDs and application infos, with
// Vulkan's own types. Built and run by tests/test_guest_ext_old_c.py. It also fails when a case was hardly ever reached.
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include "old_guest_ext.h"

// as in pn_vk_backend.h, which needs the Vulkan replay's types
bool pn_vkb_guest_title(const char *selected, const char *title);
const char *pn_vkb_guest_extension(const char *name);
void pn_vkb_guest_extensions(VkExtensionProperties *extensions, uint32_t count);
const VkApplicationInfo *pn_vkb_guest_app_info(const VkApplicationInfo *info, uint32_t loader, VkApplicationInfo *raised);

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

static const char *const NAMES[] = {"VK_KHR_surface", "VK_KHR_android_surface", "VK_NN_vi_surface", "VK_KHR_android_surface2", "VK_KHR_android_surfac", "VK_NN_vi_surfaces", "", "VK_EXT_debug_utils"};
static void name_any(char *s) { strcpy(s, NAMES[R(8)]); if (!R(6) && *s) s[R(strlen(s))] ^= (char)(1 + R(7)); }

int main(void) {
    long shown = 0, asked = 0, raised = 0, as_is = 0, on = 0;
    for (int round = 0; round < 1000000; round++) {
        VkExtensionProperties a[12], b[12]; uint32_t n = R(13); memset(a, 0x55, sizeof a);
        for (uint32_t i = 0; i < n; i++) name_any(a[i].extensionName), a[i].specVersion = R(30);
        memcpy(b, a, sizeof a); guest_extension_names(a, n); pn_vkb_guest_extensions(b, n);
        SAME(!memcmp(a, b, sizeof a), "round %d: the extensions", round);
        for (uint32_t i = 0; i < n; i++) shown += !strcmp(a[i].extensionName, "VK_NN_vi_surface");
        char name[64]; name_any(name); const char *x = android_extension_name(name), *y = pn_vkb_guest_extension(name);
        SAME((x == name) == (y == name) && !strcmp(x, y), "round %d: %s asked: %s, %s", round, name, x, y); asked += x != name;
        static const char *const ids[] = {"A-TITLE-ID", "A-TITLE-IE", "A-TITLE-I", "1", "", NULL}; const char *s = ids[R(6)], *t = ids[R(5)];
        int g = guest_title_selected(s, t); SAME(g == pn_vkb_guest_title(s, t), "round %d: title", round); on += g;
        static const uint32_t api[] = {0, VK_API_VERSION_1_0, VK_MAKE_API_VERSION(0, 1, 0, 299), VK_API_VERSION_1_1, VK_MAKE_API_VERSION(0, 1, 1, 128), VK_API_VERSION_1_2, VK_API_VERSION_1_4, ~0u};
        VkApplicationInfo in, p, q; memset(&in, 0, sizeof in); memset(&p, 0, sizeof p); memset(&q, 0, sizeof q);
        in.sType = (VkStructureType)R(3); in.pNext = R(2) ? &p : NULL; in.pApplicationName = R(2) ? "game" : NULL; in.applicationVersion = (uint32_t)rnd(); in.pEngineName = R(2) ? "engine" : NULL; in.engineVersion = (uint32_t)rnd();
        in.apiVersion = R(5) ? api[R(8)] : (uint32_t)rnd();
        const VkApplicationInfo *from = R(6) ? &in : NULL; uint32_t loader = R(5) ? api[R(8)] : (uint32_t)rnd();
        const VkApplicationInfo *u = guest_instance_app_info(from, loader, &p), *v = pn_vkb_guest_app_info(from, loader, &q);
        SAME((u == &p) == (v == &q) && (u == from) == (v == from), "round %d: which info", round);
        SAME(p.sType == q.sType && p.pNext == q.pNext && p.pApplicationName == q.pApplicationName && p.applicationVersion == q.applicationVersion && p.pEngineName == q.pEngineName &&
             p.engineVersion == q.engineVersion && p.apiVersion == q.apiVersion, "round %d: the raised info", round);
        raised += u == &p; as_is += u == from;
    }
    SAME(shown > 100000 && asked > 100000 && raised > 100000 && as_is > 100000 && on > 100000, "too few cases: %ld %ld %ld %ld %ld", shown, asked, raised, as_is, on);
    if (failed) { printf("%d differences\n", failed); return 1; }
    printf("guest extensions: as the old C (%ld shown as VI's, %ld asked of Android; %ld instances raised, %ld as asked; %ld titles)\n", shown, asked, raised, as_is, on);
    return 0;
}
