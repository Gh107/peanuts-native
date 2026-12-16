#pragma once
#include <stdint.h>
#include <desktop_stub_note.h>
typedef struct ANativeWindow ANativeWindow;
static inline int32_t ANativeWindow_getWidth(ANativeWindow *w) {
    (void)w;
    desktop_stub_note("ANativeWindow_getWidth");
    return 0;
}
static inline int32_t ANativeWindow_getHeight(ANativeWindow *w) {
    (void)w;
    desktop_stub_note("ANativeWindow_getHeight");
    return 0;
}
static inline void ANativeWindow_acquire(ANativeWindow *w) {
    (void)w;
    desktop_stub_note("ANativeWindow_acquire");
}
static inline void ANativeWindow_release(ANativeWindow *w) {
    (void)w;
    desktop_stub_note("ANativeWindow_release");
}
static inline int32_t ANativeWindow_setBuffersGeometry(ANativeWindow *w, int32_t width, int32_t height, int32_t format) {
    (void)w;
    (void)width;
    (void)height;
    (void)format;
    desktop_stub_note("ANativeWindow_setBuffersGeometry");
    return 0;
}
enum { ANATIVEWINDOW_FRAME_RATE_COMPATIBILITY_DEFAULT = 0, ANATIVEWINDOW_FRAME_RATE_COMPATIBILITY_FIXED_SOURCE = 1 };
