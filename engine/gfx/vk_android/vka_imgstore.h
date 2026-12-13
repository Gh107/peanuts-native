// PEANUTS(upstream-candidate): keep render-pass colour storeOp consistent when draws write via raster vs shader imageStore (vka_draw.c rp_begin)
#ifndef VKA_IMGSTORE_H
#define VKA_IMGSTORE_H
#include <stdint.h>

// c_load: colour attachments loaded (loadOp LOAD, or CLEAR/late clear that will store)
// c_dc: colour attachments whose storeOp is DONT_CARE (not yet raster-written or cleared in this pass)
// rmask: colour attachments raster-written by the next draw
// img_mask: colour attachments aliased by a writable storage image in the next draw
// Returns 1 if the open render pass can keep its current storeOps, 0 if the pass must end at this draw.
static inline int vka_rp_keeps_color_store(uint8_t c_load, uint8_t c_dc, uint8_t rmask, uint8_t img_mask) {
    return !(c_dc & rmask) && !(c_load & ~c_dc & img_mask & ~rmask);
}
#endif
