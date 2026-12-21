// Peanuts Native — LSFG Runtime Header
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native lsfg.h by igawa6.
// SPDX-FileCopyrightText: Copyright 2026 Eden Emulator Project
// SPDX-License-Identifier: GPL-3.0-or-later

// SPDX-FileCopyrightText: Copyright 2025 lsfg-vk
// SPDX-License-Identifier: GPL-3.0-or-later

// Lossless Scaling frame generation (LSFG) for the Vulkan replay, ported to C for Banana Native from Eden (src/video_core/frame_gen, src/video_core/renderer_vulkan/present/
// frame_gen*, lsfg_*), which builds on lsfg-vk. This folder is GPL-3.0-or-later (LICENSE.md here); an APK built with it (NX_LSFG, the default) is GPL-3.0-or-later as a whole.
// The shaders come from the user's own Lossless.dll at run time: never bundled.
#pragma once
#include <stddef.h>
#include <stdint.h>

// ---------- The DLL (lsfg_dll.c) ----------
enum { LSFG_OK, LSFG_NOT_INSTALLED, LSFG_UNREADABLE, LSFG_NOT_PE, LSFG_MISSING_SHADERS, LSFG_TRANSLATION_FAILED };
enum { LSFG_SH_MIPMAPS = 255, LSFG_SH_GENERATE = 256, LSFG_NATIVE_FP16_OFFSET = 49, LSFG_NMODULES = 25 };
// The performance shader set (the only one Eden uses): alpha 290..293, beta 298..302, gamma 280, 282..285, delta 280, 286..289, 281, 294..297
typedef struct { uint32_t id, nwords; uint32_t *words; } lsfg_module;
typedef struct { int n; lsfg_module m[LSFG_NMODULES]; } lsfg_modules;
int lsfg_dll_load(const char *path, lsfg_modules *out);   // LSFG_OK: out holds the 25 modules, bindings renumbered (lsfg_modules_free)
void lsfg_modules_free(lsfg_modules *m);
const lsfg_module *lsfg_module_get(const lsfg_modules *m, uint32_t id);
const char *lsfg_status_name(int status);

// ---------- The chain (lsfg_chain.c), Vulkan; needs the replay's device (vka.h) ----------
#ifdef VK_VERSION_1_0
enum { LSFG_MAX_GENERATIONS = 3, LSFG_GENERATION_SLOTS = LSFG_MAX_GENERATIONS * (LSFG_MAX_GENERATIONS + 1) / 2 };
typedef struct lsfg_chain lsfg_chain;
// The chain for frames of extent ext (RGBA8 UNORM inputs); flow_scale 0.25..1 is the optical flow's resolution. outs[g] are the images generation g writes (storage, RGBA8)
lsfg_chain *lsfg_chain_new(const lsfg_modules *mods, VkExtent2D ext, float flow_scale, VkImage outs[LSFG_MAX_GENERATIONS], VkImageView out_views[LSFG_MAX_GENERATIONS]);
void lsfg_chain_free(lsfg_chain *c);   // the GPU must be done with it
VkImage lsfg_chain_input(lsfg_chain *c, uint64_t count);   // the image game frame count is copied into (TRANSFER_DST_OPTIMAL after lsfg_chain_prepare_input)
void lsfg_chain_prepare_input(lsfg_chain *c, VkCommandBuffer cb, uint64_t count);                  // transitions input image to TRANSFER_DST_OPTIMAL via scoped barrier
void lsfg_chain_shared(lsfg_chain *c, VkCommandBuffer cb, uint64_t count);                            // after the copy: mipmaps, alpha, beta of frame count
void lsfg_chain_generate(lsfg_chain *c, VkCommandBuffer cb, uint64_t count, size_t ngen, size_t gen);  // generation gen of ngen between frames count - 1 and count, into outs[gen]
// Diagnostics (DM_LSFG_DUMP, vka_framegen.c): the chain's images worth looking at, with their current layout. The count returned
typedef struct { VkImage img; VkExtent2D ext; VkFormat fmt; VkImageLayout layout; const char *name; } lsfg_dbg_img;
int lsfg_chain_debug_images(lsfg_chain *c, lsfg_dbg_img *out, int max);
// Dummy-descriptor fallback, slab memory pooling, and persistent pipeline cache telemetry/control
void lsfg_chain_set_force_dummy(int force);
int lsfg_chain_dummy_active(const lsfg_chain *c);
int lsfg_chain_slab_count(const lsfg_chain *c);
int lsfg_chain_pcache_hits(const lsfg_chain *c);
void lsfg_chain_destroy_cache(void);
#endif
