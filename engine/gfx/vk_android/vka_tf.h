// NVN transform feedback on the Vulkan replay. rt-pso owns the capture layout and vertex rewrite.
#pragma once
#include "../../include/pn_pso.h"

typedef PnTfLayout vka_tf_layout;

#if defined(__ANDROID__)
#include "vka.h"
// The capture variant of the draw's vertex shader when this draw can be captured (feedback is on in d): a shader of its own key whose modules carry the capture, to draw
// with in place of sh[0], followed by vka_tf_begin / vka_tf_end around the draw call. NULL = not captured, the reason logged once (the caller draws as it did before)
vka_shader *vka_tf_capture(vka_shader *const sh[VKA_NSTAGE], const vka_dstate *d, const p_draw *dw, const p_draw_idx *di);
void vka_tf_begin(VkCommandBuffer cb);   // inside the pass, the capture pipeline bound
void vka_tf_end(VkCommandBuffer cb);     // after the draw call
void vka_tf_flush(VkCommandBuffer cb);   // vka_rp_end, outside the pass: what the pass's draws captured is copied into the game's buffers
void vka_tf_state(const p_tf_state *s, VkCommandBuffer cb);   // vka_exec.c at OP_TF_STATE (the replayed one, not a look-ahead)
uint32_t *vka_tf_words(uint64_t key, const uint32_t *w, size_t nw, size_t *on);   // crates/rt-pso module: a capture variant's words made to capture (malloc'd), NULL for every other key
// Smoother next start (rt-vk-backend prewarm.rs, learning on): whether v is a capture variant; the layout capture variant v was made with (0: none); the capture variant of
// library vertex shader s made ahead on a prewarm thread with layout L an earlier run noted (NULL: refused; a draw's first use of it checks this run's layout)
int vka_tf_is_variant(const vka_shader *v);
int vka_tf_layout_of(const vka_shader *v, vka_tf_layout *L);
vka_shader *vka_tf_learned(vka_shader *s, const vka_tf_layout *L);
int vka_tf_noted(const vka_shader *s);   // PEANUTS: whether library vertex shader s captures when feedback is on, made nothing (the render graph's comparison)
#endif
