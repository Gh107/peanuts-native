// PEANUTS: the image formats a translated module declares for its shader images (OpTypeImage's Image Format operand), free of Vulkan so a unit test can check it.
// A shader image declared in a format (not Unknown) is read and written in that format: Vulkan requires the view's format to be the one the declaration names
// ("Compatibility Between SPIR-V Image Formats and Vulkan Formats"), and the translator declares one for the Maxwell raw loads (SULD.B), which read the texel's bits as
// 32-bit words (r32ui, rg32ui, rgba32ui by the load's size) whatever the texture's format. The binding record carries only the sampled class (DMSH_VK_DIM_UINT), so the
// replay viewed such an image in the texture's channels of that class (RGBA8 as RGBA8_UINT: one word read as four bytes, three of them 0 in .x) or not at all (no uint
// twin of B10G11R11): Kirby Star Allies' ground decals blended into G-buffer texels read that way and stored black (games/01007E3006DDA000/README.md)
#ifndef VKA_IMGDECL_H
#define VKA_IMGDECL_H
#include <stdint.h>
#include <stdlib.h>

#define VKID_MAX 16
typedef struct { uint16_t b[VKID_MAX]; uint32_t f[VKID_MAX]; uint8_t n; } vkid_tab;   // set 0 binding → the VkFormat its declaration names

// SPIR-V ImageFormat (1..39) → VkFormat, the specification's table
static inline uint32_t vkid_vk_format(uint32_t spv) {
    static const uint16_t t[40] = {0, 109, 97, 100, 37, 38, 103, 83, 122, 76, 91, 64, 77, 16, 70, 9, 93, 78, 17, 71, 10, 108, 96, 42, 99, 102, 82, 21, 75, 14,
                                   107, 95, 41, 98, 68, 101, 81, 20, 74, 13};
    return spv < 40 ? t[spv] : 0;
}
static inline uint32_t vkid_find(const vkid_tab *t, uint32_t binding) {
    for (int i = 0; i < t->n; i++) if (t->b[i] == binding) return t->f[i];
    return 0;
}
// The storage images (Sampled 2) of descriptor set 0 that declare a format; 0 for words that are no module. Images past VKID_MAX are left out (viewed as before)
static inline int vkid_spv_scan(const uint32_t *w, size_t nw, vkid_tab *t) {
    t->n = 0;
    if (nw < 5 || w[0] != 0x07230203u) return 0;
    uint32_t bound = w[3]; if (!bound || bound > (1u << 22)) return 0;
    typedef struct { uint32_t fmt, bind; uint8_t hasb, set1; } ent;   // a type's declared VkFormat (images, pointers to them); a variable's binding and set + 1
    ent *id = (ent *)calloc(bound, sizeof *id); if (!id) return 0;
    for (size_t p = 5; p < nw;) {
        uint32_t op = w[p] & 0xffff, n = w[p] >> 16; const uint32_t *a = w + p + 1;
        if (!n || p + n > nw) break;
        if (op == 71 && n >= 4 && a[0] < bound) { if (a[1] == 33) { id[a[0]].bind = a[2]; id[a[0]].hasb = 1; } else if (a[1] == 34) id[a[0]].set1 = (uint8_t)(a[2] < 254 ? a[2] + 1 : 255); }   // OpDecorate Binding / DescriptorSet
        else if (op == 25 && n >= 9 && a[0] < bound && a[6] == 2) id[a[0]].fmt = vkid_vk_format(a[7]);                                                                                       // OpTypeImage, a storage image
        else if (op == 32 && n >= 4 && a[0] < bound && a[2] < bound) id[a[0]].fmt = id[a[2]].fmt;                                                                                             // OpTypePointer
        else if (op == 59 && n >= 4 && a[0] < bound && a[1] < bound && id[a[0]].fmt && id[a[1]].hasb && id[a[1]].set1 <= 1 && t->n < VKID_MAX) {                                                // OpVariable
            t->b[t->n] = (uint16_t)id[a[1]].bind; t->f[t->n++] = id[a[0]].fmt; }
        p += n;
    }
    free(id);
    return t->n;
}

// Integer storage images bound to float textures (vka_draw.c img_retype, vka_spvpatch.c vka_spv_img_floatize; igawa6/peanuts-native#489). Without a format
// in the shader facts the translator declares a surface access an integer image: a raw one (SULD.B / SUST.B) R32 / R32G32 / R32G32B32A32 by its size, a formatted one
// (SULD.D) R32G32B32A32. On the Switch a raw access moves the texel's bits and a formatted one hands the shader the texel converted to 32-bit floats. Which binding is read
// as a float image in the texture's own format, by the declared format decl (VkFormat, 0 = none known), the texture's format tex, its texel size tex_bytes (0 = not a plain
// colour texel) and whether the declared format's views are on (decl_views, DM_VK_IMG_DECL): VKID_F_NONE keeps the integer image (its declared-format view, or the class
// twin as before); VKID_F_CAST the floats bit-cast (exact for a formatted read, and for a raw read of 32-bit float channels); VKID_F_H4 / VKID_F_H2 a raw read of an RGBA16F /
// RG16F texel, its halves packed into the words. A raw read of any other texel (RGBA8, R11G11B10, RGB10A2, a 16-bit UNORM...) needs its bits, which only a view in the
// declared format gives (Kirby Star Allies, Ocarina of Time, FIFA 18's image_raw32): never floatized. A raw read the size of the texel with declared-format views on: that view
// already gives the bits, and no shader variant is made
enum { VKID_F_NONE = 0, VKID_F_CAST = 1, VKID_F_H4 = 2, VKID_F_H2 = 3 };
enum { VKID_R32_UINT = 98, VKID_R32_SINT = 99, VKID_R32_SFLOAT = 100, VKID_R32G32_UINT = 101, VKID_R32G32_SINT = 102, VKID_R32G32_SFLOAT = 103,
       VKID_R32G32B32A32_UINT = 107, VKID_R32G32B32A32_SINT = 108, VKID_R32G32B32A32_SFLOAT = 109, VKID_R16G16_SFLOAT = 83, VKID_R16G16B16A16_SFLOAT = 97 };
static inline int vkid_int_bytes(uint32_t decl) {   // bytes of a 32-bit integer format the translator declares, 0 for any other
    switch (decl) {
        case VKID_R32_UINT: case VKID_R32_SINT: return 4;
        case VKID_R32G32_UINT: case VKID_R32G32_SINT: return 8;
        case VKID_R32G32B32A32_UINT: case VKID_R32G32B32A32_SINT: return 16;
        default: return 0;
    }
}
static inline int vkid_float_rule(uint32_t decl, uint32_t tex, int tex_bytes, int decl_views) {
    int db = vkid_int_bytes(decl);
    if (!db || tex_bytes <= 0) return VKID_F_NONE;
    if (decl_views && db == tex_bytes) return VKID_F_NONE;                                        // (its declared-format view: the texel's bits, no variant)
    if (db == 16) return VKID_F_CAST;                                                              // a formatted read (or a raw one of an RGBA32F texel)
    if (db == 8) return tex == VKID_R16G16B16A16_SFLOAT ? VKID_F_H4 : tex == VKID_R32G32_SFLOAT ? VKID_F_CAST : VKID_F_NONE;
    return tex == VKID_R16G16_SFLOAT ? VKID_F_H2 : tex == VKID_R32_SFLOAT ? VKID_F_CAST : VKID_F_NONE;
}
#endif
