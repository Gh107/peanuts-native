// the EGL attribute lists the Android GL layer hands the system's EGL (pn_gpu_hal.h; vka_gl.c eglBindAPI, eglChooseConfig, eglCreateContext)
#include "../../include/pn_gpu_hal.h"
#include <stdio.h>

static int checks, fails;
#define CHECK(c, msg) do { checks++; if (!(c)) { fails++; fprintf(stderr, "FAIL: %s\n", msg); } } while (0)

int main(void) {
    CHECK(pn_hal_glattr_api(PN_GLATTR_OPENGL_API) == PN_GLATTR_OPENGL_ES_API, "the desktop GL API becomes OpenGL ES");
    CHECK(pn_hal_glattr_api(PN_GLATTR_OPENGL_ES_API) == PN_GLATTR_OPENGL_ES_API && pn_hal_glattr_api(0) == 0, "other APIs pass");

    // a config list as a desktop GL game gives it: RGBA8, depth 24, window and pbuffer surfaces, the desktop GL renderable type, conformant to GL and ES 2
    const int32_t cfg[] = {0x3024, 8, 0x3023, 8, 0x3022, 8, 0x3021, 8, 0x3025, 24, 0x3033, 0x5, PN_GLATTR_RENDERABLE_TYPE, PN_GLATTR_OPENGL_BIT, PN_GLATTR_CONFORMANT, PN_GLATTR_OPENGL_BIT | 0x4, PN_GLATTR_NONE};
    int32_t out[64];
    int n = pn_hal_glattr_config_attrs(cfg, out, 64);
    CHECK(n == 8 && out[16] == PN_GLATTR_NONE, "every pair kept, the list ended");
    CHECK(out[12] == PN_GLATTR_RENDERABLE_TYPE && out[13] == PN_GLATTR_OPENGL_ES3_BIT, "the renderable type's desktop bit becomes the ES 3 bit");
    CHECK(out[14] == PN_GLATTR_CONFORMANT && out[15] == (PN_GLATTR_OPENGL_ES3_BIT | 0x4), "conformance too, its other bits kept");
    CHECK(out[0] == 0x3024 && out[1] == 8 && out[10] == 0x3033 && out[11] == 0x5, "the other attributes as the game gave them");
    CHECK(pn_hal_glattr_config_attrs(NULL, out, 64) == 0 && out[0] == PN_GLATTR_NONE, "no list: an empty one");
    CHECK(pn_hal_glattr_config_attrs(cfg, out, 5) == 2 && out[4] == PN_GLATTR_NONE, "a small output keeps whole pairs and its end");

    // the game's context list (client version 3), with the desktop attributes a GL 4 game could add
    const int32_t ctx[] = {0x3098, 3, PN_GLATTR_CONTEXT_PROFILE_MASK, 0x1, PN_GLATTR_CONTEXT_FLAGS, PN_GLATTR_FORWARD_COMPATIBLE_BIT | 0x1, PN_GLATTR_NONE};
    n = pn_hal_glattr_context_attrs(ctx, out, 64);
    CHECK(n == 2 && out[0] == 0x3098 && out[1] == 3, "the version kept");
    CHECK(out[2] == PN_GLATTR_CONTEXT_FLAGS && out[3] == 0x1 && out[4] == PN_GLATTR_NONE, "the profile mask gone, forward compatibility dropped from the flags");

    // the GL names with more than two stack-passed arguments: the ones with a wrapper (vka_gl.c WIDE) are no longer refused, the rest still are
    const char *wrapped[] = {"glTexSubImage3D", "glTexSubImage3DOES", "glCompressedTexSubImage3D", "glCompressedTexSubImage3DOES", "glCopyImageSubData", "glCopyImageSubDataEXT", "glCopyImageSubDataOES"};
    const char *refused[] = {"glCopyImageSubDataNV", "glTexSubImage3DNV", "glCompressedTexSubImage3DNV", "glExtGetTexSubImageQCOM", "glClearTexSubImageEXT", "glGetPerfCounterInfoINTEL"};
    int w = 1, r = 1;
    for (size_t i = 0; i < sizeof wrapped / sizeof *wrapped; i++) w &= pn_hal_glattr_wide_is_wrapped(wrapped[i]) && !pn_hal_glattr_wide_is_refused(wrapped[i]);
    for (size_t i = 0; i < sizeof refused / sizeof *refused; i++) r &= pn_hal_glattr_wide_is_refused(refused[i]) && !pn_hal_glattr_wide_is_wrapped(refused[i]);
    CHECK(w && PN_GLATTR_WIDE_WRAPPED_COUNT == sizeof wrapped / sizeof *wrapped, "the wrapped wide names are served, not refused");
    CHECK(r && PN_GLATTR_WIDE_REFUSED_COUNT == sizeof refused / sizeof *refused, "the other wide names are still refused");
    CHECK(!pn_hal_glattr_wide_is_wrapped("glTexSubImage2D") && !pn_hal_glattr_wide_is_refused("glTexSubImage2D") &&
          !pn_hal_glattr_wide_is_wrapped("glTexImage3D") && !pn_hal_glattr_wide_is_refused("glTexImage3D"), "names with ten arguments or fewer are neither");
    CHECK(pn_hal_glattr_wide_is_refused("glTexSubImage3DNV") && pn_hal_glattr_wide_is_refused("glCompressedTexSubImage3DNV"), "GL_NV_texture_array's eleven-argument functions are refused");

    printf("GL layer attributes: %d/%d checks %s\n", checks - fails, checks, fails ? "FAIL" : "ok");
    return fails != 0;
}
