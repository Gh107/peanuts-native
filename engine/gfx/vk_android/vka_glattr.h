// PEANUTS: what vka_gl.c changes in a game's EGL calls before the system's EGL gets them (NVIDIA's driver takes the desktop GL API with ES shaders; the system's takes ES).
// Free of EGL's headers so the Mac's unit test (engine/host/tests/t_android_glattr.c) can check it
#ifndef VKA_GLATTR_H
#define VKA_GLATTR_H
#include <stdint.h>
#include <string.h>   // PEANUTS: strcmp (the wide-name tables below)

#define VKG_NONE 0x3038
#define VKG_RENDERABLE_TYPE 0x3040
#define VKG_CONFORMANT 0x3042
#define VKG_OPENGL_BIT 0x0008
#define VKG_OPENGL_ES3_BIT 0x0040
#define VKG_OPENGL_API 0x30A2
#define VKG_OPENGL_ES_API 0x30A0
#define VKG_CONTEXT_FLAGS 0x30FC
#define VKG_CONTEXT_PROFILE_MASK 0x30FD
#define VKG_FORWARD_COMPATIBLE_BIT 0x0002

static inline uint32_t vkg_api(uint32_t api) { return api == VKG_OPENGL_API ? VKG_OPENGL_ES_API : api; }

// The game's config attributes (NULL: none) into out (cap ints, at least 1), with the renderable type's and conformance's desktop GL bit replaced by the ES 3 bit; the pairs that do
// not fit are left out. Returns the number of pairs written; out ends with VKG_NONE
static inline int vkg_config_attrs(const int32_t *in, int32_t *out, int cap) {
    int k = 0;
    for (int i = 0; in && in[i] != VKG_NONE && k + 2 < cap; i += 2) {
        out[k] = in[i]; out[k + 1] = in[i + 1];
        if ((in[i] == VKG_RENDERABLE_TYPE || in[i] == VKG_CONFORMANT) && (in[i + 1] & VKG_OPENGL_BIT)) out[k + 1] = (in[i + 1] & ~VKG_OPENGL_BIT) | VKG_OPENGL_ES3_BIT;
        k += 2;
    }
    out[k] = VKG_NONE;
    return k / 2;
}
// The game's context attributes without the desktop ones: the profile mask goes, the flags lose forward compatibility; the rest (the version it asks for) as they are
static inline int vkg_context_attrs(const int32_t *in, int32_t *out, int cap) {
    int k = 0;
    for (int i = 0; in && in[i] != VKG_NONE && k + 2 < cap; i += 2) {
        if (in[i] == VKG_CONTEXT_PROFILE_MASK) continue;
        out[k] = in[i]; out[k + 1] = in[i] == VKG_CONTEXT_FLAGS ? in[i + 1] & ~VKG_FORWARD_COMPATIBLE_BIT : in[i + 1];
        k += 2;
    }
    out[k] = VKG_NONE;
    return k / 2;
}

// PEANUTS begin: the OpenGL ES 3.2 functions and extensions (the NDK's gl32.h and gl2ext.h) with more than two stack-passed arguments (AAPCS64: integers and pointers in x0-x7,
// floats in s0-s7 apart; glDrawVkImageNV's ninth float is one stack slot and fits). The plain forward stub carries x0-x7 and two stack slots, so these never go through it.
// Wrapped (vka_gl.c WIDE): a wrapper of its own reads the arguments past x7 from the game's stack. The NDK declares each of them with the same parameters as its core function
static const char *const vkg_wide_wrapped[] = {
    "glTexSubImage3D", "glTexSubImage3DOES",                             // 11
    "glCompressedTexSubImage3D", "glCompressedTexSubImage3DOES",         // 11
    "glCopyImageSubData", "glCopyImageSubDataEXT", "glCopyImageSubDataOES",   // 15
};
// Refused: eglGetProcAddress gives a null pointer and a red line (their 11th and later integer arguments would be garbage). glCopyImageSubDataNV and GL_NV_texture_array's
// glTexSubImage3DNV / glCompressedTexSubImage3DNV are not in the NDK's headers (the Khronos registry's prototypes)
static const char *const vkg_wide_refused[] = {
    "glCopyImageSubDataNV",                                              // 15
    "glTexSubImage3DNV", "glCompressedTexSubImage3DNV",                  // 11
    "glExtGetTexSubImageQCOM",                                           // 11
    "glClearTexSubImageEXT",                                             // 11
    "glGetPerfCounterInfoINTEL",                                         // 11
};
static inline int vkg_name_in(const char *const *list, size_t n, const char *name) { for (size_t i = 0; i < n; i++) if (!strcmp(list[i], name)) return 1; return 0; }
static inline int vkg_wide_is_wrapped(const char *name) { return vkg_name_in(vkg_wide_wrapped, sizeof vkg_wide_wrapped / sizeof *vkg_wide_wrapped, name); }
static inline int vkg_wide_is_refused(const char *name) { return vkg_name_in(vkg_wide_refused, sizeof vkg_wide_refused / sizeof *vkg_wide_refused, name); }
// PEANUTS end
#endif
