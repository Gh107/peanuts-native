// PEANUTS: Cross-format compute storage aliasing (engine/gfx/vk_android/vka_csalias.h; vka_draw.c cs_img_alias_prep, vka_tex.c vka_tex_alias_copy):
// verifies which read-only storage bindings alias a written storage binding on the same subresource through a different format or numeric class.
#include <stdio.h>
#include "../../gfx/vk_android/vka_csalias.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
enum { R32_UINT = 98, R32_SFLOAT = 100, B10G11R11 = 122, RGBA8_UNORM = 37 };

int main(void) {
    int out[8];

    // 1. Cross-class alias (DOOM computedeferredcomposite_cs: R32_UINT read + float B10G11R11 write on same serial/level/layer).
    {
        vka_csa_bind b[3] = {
            {2, B10G11R11, 1, 0, 0, 0, 1},   // binding 7: read-only R32_UINT (cls 1)
            {2, B10G11R11, 0, 1, 0, 0, 1},   // binding 8: written B10G11R11 (cls 0)
            {46, B10G11R11, 0, 1, 0, 0, 1},  // binding 9: written B10G11R11 (different serial)
        };
        int n = vka_csa_find(b, 3, out, 8);
        CHECK(n == 1 && out[0] == 0, "cross-class alias: n=%d out[0]=%d", n, n ? out[0] : -1);
    }

    // 2. Cross-format same-class alias (different VkFormat values, same class and subresource).
    {
        vka_csa_bind b[2] = {
            {7, R32_SFLOAT, 0, 0, 0, 0, 1},
            {7, RGBA8_UNORM, 0, 1, 0, 0, 1},
        };
        int n = vka_csa_find(b, 2, out, 8);
        CHECK(n == 1 && out[0] == 0, "cross-format same-class alias: n=%d", n);
    }

    // 3. Same-format same-class alias is NOT flagged.
    {
        vka_csa_bind b[2] = {
            {7, B10G11R11, 0, 0, 0, 0, 1},
            {7, B10G11R11, 0, 1, 0, 0, 1},
        };
        CHECK(vka_csa_find(b, 2, out, 8) == 0, "same-format same-class should not flag");
    }

    // 4. Different serials are NOT flagged.
    {
        vka_csa_bind b[2] = {
            {2, B10G11R11, 1, 0, 0, 0, 1},
            {46, B10G11R11, 0, 1, 0, 0, 1},
        };
        CHECK(vka_csa_find(b, 2, out, 8) == 0, "different serials should not flag");
    }

    // 5. Different mip levels or disjoint layer ranges on the same serial are NOT flagged.
    {
        vka_csa_bind diff_lv[2] = {
            {2, B10G11R11, 1, 0, 0, 0, 1},
            {2, B10G11R11, 0, 1, 1, 0, 1},
        };
        vka_csa_bind diff_ly[2] = {
            {2, B10G11R11, 1, 0, 0, 0, 1},
            {2, B10G11R11, 0, 1, 0, 1, 1},
        };
        CHECK(vka_csa_find(diff_lv, 2, out, 8) == 0, "different mip levels should not flag");
        CHECK(vka_csa_find(diff_ly, 2, out, 8) == 0, "disjoint layer ranges should not flag");
    }

    // 6. Overlapping layer ranges ([0,2) vs [1,2)) ARE flagged.
    {
        vka_csa_bind b[2] = {
            {9, R32_UINT, 1, 0, 0, 0, 2},
            {9, B10G11R11, 0, 1, 0, 1, 1},
        };
        int n = vka_csa_find(b, 2, out, 8);
        CHECK(n == 1 && out[0] == 0, "overlapping layers should flag: n=%d", n);
    }

    // 7. Two read-only bindings or two writers are NOT flagged.
    {
        vka_csa_bind two_ro[2] = {{5, B10G11R11, 1, 0, 0, 0, 1}, {5, B10G11R11, 0, 0, 0, 0, 1}};
        vka_csa_bind two_rw[2] = {{5, B10G11R11, 1, 1, 0, 0, 1}, {5, B10G11R11, 0, 1, 0, 0, 1}};
        CHECK(vka_csa_find(two_ro, 2, out, 8) == 0, "two read-only should not flag");
        CHECK(vka_csa_find(two_rw, 2, out, 8) == 0, "two writers should not flag");
    }

    // 8. serial == 0 ignored, and max_out is respected.
    {
        vka_csa_bind zero_s[2] = {{0, R32_UINT, 1, 0, 0, 0, 1}, {0, B10G11R11, 0, 1, 0, 0, 1}};
        CHECK(vka_csa_find(zero_s, 2, out, 8) == 0, "serial 0 must be ignored");
        vka_csa_bind many[4] = {
            {3, R32_UINT, 1, 0, 0, 0, 1},
            {3, R32_UINT, 1, 0, 0, 0, 1},
            {3, R32_UINT, 1, 0, 0, 0, 1},
            {3, B10G11R11, 0, 1, 0, 0, 1},
        };
        int capped[2] = {-1, -1};
        int n = vka_csa_find(many, 4, capped, 2);
        CHECK(n == 2 && capped[0] == 0 && capped[1] == 1, "max_out cap: n=%d (%d,%d)", n, capped[0], capped[1]);
    }

    // 9. Scratch slot cache: two identical-shape bindings in one dispatch get distinct slots; next dispatch reuses them.
    {
        vka_csa_key slots[VKA_CSA_CACHE] = {0};
        vka_csa_key want = {B10G11R11, R32_UINT, 1, 1280, 720, 1, 0, 1};
        uint32_t used = 0;

        int s0 = vka_csa_slot_find(slots, VKA_CSA_CACHE, &want, used);
        CHECK(s0 < 0, "cold cache miss: s0=%d", s0);
        s0 = vka_csa_slot_pick(slots, VKA_CSA_CACHE, used);
        CHECK(s0 == 0, "first pick: s0=%d", s0);
        slots[s0] = want; slots[s0].use = 1;
        used |= (1u << s0);

        int s1 = vka_csa_slot_find(slots, VKA_CSA_CACHE, &want, used);
        CHECK(s1 < 0, "same-dispatch second identical shape must not reuse slot 0: s1=%d", s1);
        s1 = vka_csa_slot_pick(slots, VKA_CSA_CACHE, used);
        CHECK(s1 == 1, "second pick must be distinct slot 1: s1=%d", s1);
        slots[s1] = want; slots[s1].use = 2;
        used |= (1u << s1);

        // Next dispatch (used = 0) hits slot 0 first, then slot 1.
        uint32_t used2 = 0;
        int r0 = vka_csa_slot_find(slots, VKA_CSA_CACHE, &want, used2);
        CHECK(r0 == 0, "next dispatch hits slot 0: r0=%d", r0);
        used2 |= (1u << r0);
        int r1 = vka_csa_slot_find(slots, VKA_CSA_CACHE, &want, used2);
        CHECK(r1 == 1, "next dispatch hits slot 1: r1=%d", r1);
    }

    // 10. Eviction when full skips slots in used_mask and picks the LRU unused slot; all-used returns -1.
    {
        vka_csa_key slots[VKA_CSA_CACHE] = {0};
        for (int i = 0; i < VKA_CSA_CACHE; i++) {
            slots[i] = (vka_csa_key){B10G11R11, R32_UINT, 1, (uint32_t)(64 + i), 64, 1, (uint64_t)(i + 1), 1};
        }
        // Slot 0 has lowest use=1, slot 1 has use=2. If slot 0 is in used_mask, slot 1 must be picked.
        uint32_t used = 1u << 0;
        int pick = vka_csa_slot_pick(slots, VKA_CSA_CACHE, used);
        CHECK(pick == 1, "LRU eviction skips used slot 0, picks 1: pick=%d", pick);

        uint32_t all_used = (1u << VKA_CSA_CACHE) - 1u;
        vka_csa_key probe = slots[2];
        CHECK(vka_csa_slot_find(slots, VKA_CSA_CACHE, &probe, all_used) == -1, "all used find -> -1");
        CHECK(vka_csa_slot_pick(slots, VKA_CSA_CACHE, all_used) == -1, "all used pick -> -1");
    }

    // 11. Cube / cube-array view types do not collide with 2D_ARRAY of the same layer count (6).
    {
        vka_csa_key slots[VKA_CSA_CACHE] = {0};
        vka_csa_key cube = {RGBA8_UNORM, RGBA8_UNORM, 3 /* CUBE */, 256, 256, 6, 10, 1};
        vka_csa_key arr  = {RGBA8_UNORM, RGBA8_UNORM, 4 /* 2D_ARRAY */, 256, 256, 6, 0, 1};
        slots[0] = cube;
        CHECK(vka_csa_slot_find(slots, VKA_CSA_CACHE, &arr, 0) == -1, "2D_ARRAY must not match CUBE slot");
        CHECK(vka_csa_slot_find(slots, VKA_CSA_CACHE, &cube, 0) == 0, "CUBE matches CUBE slot");
    }

    printf("t_android_csalias: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
