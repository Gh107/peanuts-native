// PEANUTS(upstream-candidate): depth feedback loop keep-pass decision without VK_EXT_attachment_feedback_loop_layout (vka_draw.c).
#ifndef VKA_DLOOP_H
#define VKA_DLOOP_H

typedef enum {
    VKA_DREAD_NONE = 0,
    VKA_DREAD_MARK = 1,
    VKA_DREAD_KEEP = 2
} vka_dread_act;

// Decide whether a depth-sampling draw sets R.dread (VKA_DREAD_MARK) or keeps the pass open (VKA_DREAD_KEEP).
// Read-only depth samplers (ds && !dw_d) always mark R.dread; simultaneous depth read+write draws (ds && dw_d)
// keep the pass open when VK_EXT_attachment_feedback_loop_layout is active (fb_loop) or when DM_VK_DLOOP_KEEP=1.
static inline vka_dread_act vka_dloop_action(int ds, int dw_d, int fb_loop, int dloop_keep) {
    if (!ds) return VKA_DREAD_NONE;
    if (dw_d && (fb_loop || dloop_keep)) return VKA_DREAD_KEEP;
    return VKA_DREAD_MARK;
}

// A draw that samples the open pass's depth / stencil attachment (ds) after the pass wrote it (dwrote: a draw that wrote depth or stencil, a depth or stencil clear
// in the pass or as its load op) reads what Vulkan leaves undefined: on a tiler the earlier writes are still in tile memory or in the depth cache, and the texture
// read sees the image as it was before them, tile by tile. 1 = end the pass before the draw (vka_rp_end: its barrier makes the depth writes visible to the sampling
// draw, and the next pass loads them). A draw kept in a depth feedback loop (VKA_DREAD_KEEP: it samples and writes depth with the loop announced, or
// DM_VK_DLOOP_KEEP=1) stays in its pass as before. on: DM_VK_DEPTH_FEEDBACK_SPLIT (default 1)
static inline int vka_dfeed_split(int ds, int dwrote, vka_dread_act act, int on) {
    return on && ds && dwrote && act != VKA_DREAD_KEEP;
}

#endif
