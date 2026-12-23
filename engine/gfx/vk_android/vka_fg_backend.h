// Frame generation backends (vka_framegen.c): what makes the generated frames between two game frames. The pure rules: crates/rt-framegen/src/backend.rs. Tested by engine/host/tests/t_android_fgbackend.c and crates/rt-framegen/tests/backend_tests.rs.
#pragma once
#include "../../include/pn_framegen.h"

enum { VKA_FG_LSFG, VKA_FG_ZEROFG, VKA_FG_LSFG4, VKA_FG_NBACKENDS };
enum { VKA_FG_ASK_AUTO, VKA_FG_ASK_LSFG, VKA_FG_ASK_ZEROFG, VKA_FG_ASK_UNKNOWN, VKA_FG_ASK_LSFG4 };
enum { VKA_FG_ZFG_SLOTS = 2, VKA_FG_ZFG_GENS = 3, VKA_FG_ZFG_CONTEXTS = VKA_FG_ZFG_SLOTS * VKA_FG_ZFG_GENS, VKA_FG_ZFG_MAX_CONTEXTS = 8 };

#if defined(VK_VERSION_1_0) && defined(NX_LSFG)   // (after vka.h)
#include "lsfg/lsfg.h"   // LSFG_MAX_GENERATIONS (the outputs), lsfg_dbg_img
// One backend. vka_framegen.c makes the outputs (RGBA8 storage images the present shows, LSFG_MAX_GENERATIONS of them) and calls it on the present thread
typedef struct {
    const char *name;   // "lsfg", "zerofg", "lsfg4": the log and the status line
    int slots;          // command-buffer slots it allows in flight (at most vka_framegen.c's NFG)
    int uses_flow;      // DM_LSFG_FLOW changes what it makes (a change rebuilds it)
    int (*load)(char *why, int n);   // once: the device check (and Lossless.dll for LSFG). 0 = it cannot run here, why says it
    int (*ready)(char *why, int n);   // each game frame before anything else: 1 = it can build, 0 = not yet, -1 = it cannot after all, why says it; NULL = ready once loaded
    int (*build)(VkExtent2D e, int flow, vka_img *const outs[LSFG_MAX_GENERATIONS], VkImageView views[LSFG_MAX_GENERATIONS]);   // made for frames of e
    void (*begin)(VkCommandBuffer cb);   // first in each frame's command buffer, before the copy into input (may be NULL)
    VkImage (*input)(uint64_t count);   // the image (GENERAL layout) game frame count is copied into
    // after that copy, in cb: up to ng generated frames between game frames count - 1 and count into outs[0..ng); returns how many it recorded. slot: the
    // command-buffer slot (0..slots), whose previous submission is complete
    size_t (*record)(VkCommandBuffer cb, unsigned slot, uint64_t count, int warm, size_t ng);
    void (*free)(void);   // the GPU is done with it (vka_queue_idle); also after a failed build
    int (*debug_images)(lsfg_dbg_img *out, int max);   // DM_LSFG_DUMP's extra images, or NULL
} vka_fg_backend;
#endif
