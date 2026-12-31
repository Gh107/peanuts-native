// SPDX-FileCopyrightText: Copyright 2026 Hokkaido contributors (the compute mesh emulation: pavelgajdo/Hokkaido #569, #642)
// SPDX-FileCopyrightText: Copyright 2026 Banana Native (this port)
// SPDX-License-Identifier: GPL-3.0-or-later
// NVN2 task and mesh draws through compute (vka_memu.c, the draws in vka_draw.c's memu batch, the look-ahead in vka_exec.c memu_scan). See vka_memu_abi.h for the licence.
#pragma once
#include <stdint.h>
#include <vulkan/vulkan_core.h>
#include "vka_memu_spv.h"
struct vka_shader;
typedef const PnMemuLayout vka_memu_sh;   // what the draws read of a task or mesh shader's emulation; memu.rs has the rest
#define VKA_MEMU_KEY_CS PN_VKB_MEMU_KEY_CS   // a compute form's key: the shader's key XOR this (XOR VKA_MEMU_KEY_GL for GL depth): no library key
#define VKA_MEMU_KEY_GL PN_VKB_MEMU_KEY_GL
#define VKA_MEMU_KEY_VS PN_VKB_MEMU_KEY_VS
vka_memu_sh *vka_memu_of(struct vka_shader *s);                 // NULL: s cannot be drawn through compute (logged)
struct vka_shader *vka_memu_cs_of(struct vka_shader *s, int gl); // its compute form, NULL = not made (logged)
struct vka_shader *vka_memu_vs_of(struct vka_shader *s);         // its vertex shader (a mesh shader's), NULL = not made
struct vka_shader *vka_memu_by_key(uint64_t key);                // a compute form or vertex shader by its key (the prewarm list), NULL = none
// 0 when the generated vertex shader vs (vka_memu_vs_of) leaves an input of pixel shader fs unwritten, a pipeline Vulkan does not allow (VUID-RuntimeSpirv-OpEntryPoint-08743;
// Qualcomm's driver answers VK_ERROR_UNKNOWN): no mesh draw pairs them, so a prewarm record of the pair is stale (vka_pso.c). 1 otherwise, or when it cannot tell
int vka_memu_vs_feeds(struct vka_shader *vs, struct vka_shader *fs);
// The arena of the submission being recorded (acquired at its first emulated draw: its control words cleared in cb), the records of a batch, the helper passes
int vka_memu_arena(VkCommandBuffer cb, VkBuffer *buf, VkBuffer *ctl, uint32_t *cap_words);   // 0 = none (logged)
void vka_memu_retire(uint64_t fence);                            // the arena used since the last call belongs to the submission of fence
int vka_memu_helpers(VkPipeline *setup, VkPipeline *dist, VkPipelineLayout *layout, VkDescriptorSetLayout *dsl);   // the setup and distribution pipelines, their layout (push or allocated descriptors: records, control, arena)
void vka_memu_stats(char *b, size_t n);                          // the replay's statistics line part
extern uint64_t vka_memu_n_batches, vka_memu_n_draws, vka_memu_n_splits, vka_memu_n_skip;
