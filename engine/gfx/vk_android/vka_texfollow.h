// Texture follow (DM_VK_TEX_FOLLOW): the rule behind the profile keys tex_flush_upload and tex_dirty_upload, for every game, as pure logic free of Android and Vulkan
// so a unit test on Linux can check it (engine/host/tests/t_android_texfollow.c). vka_tex.c storage_mode, mtl_tex_flushed and the prepare's scan use it.
// On a Switch a texture is its storage. The replay keeps an image of its own and must know who wrote the storage last: the CPU (then the storage is the content and the
// image is uploaded from it) or the GPU (then the image is the content, and an upload from the storage would replace what the GPU drew with stale bytes). The two keys
// answered "the CPU" for every texture a game registered: tex_flush_upload at an nvnMemoryPoolFlushMappedRange over it, tex_dirty_upload at its first use as a sample or
// a copy source, even with its storage still empty (tracked from zeros: the CPU fills it later). They stayed per game because nothing checked the other side: a flushed
// or written page can hold a render target the GPU drew through another texture object over the same storage.
// The follow rule takes both paths for every game and adds that check. GPU-written ranges: every image the GPU writes (a draw, a copy or clear, a shader store: its
// gpu_owned) enters a set of guest ranges with the GPU-write epoch of its newest write (a counter of GPU writes, as the gw_t list's seq counts writes into guest memory).
//   - a texture is taken into following (a flush mark, a first use tracked from its storage) only when no GPU-written image of a live pool lies over its storage;
//   - a followed image is uploaded again after a CPU write only when no GPU-written image over its storage was written after its last upload (vka_tf_reupload_ok); else
//     its following ends with no upload, as nvn_ft_poll (hle_nvn.c, Metal) drops a texture the GPU wrote.
// Modes (vka_tf_mode): 0 off (the profile keys as before), 1 (the default) follow for every game with a key in a profile forcing that key's old path (vka_tf_key), 2 follow
// for every game and the profile keys ignored (the A/B arm that shows a key's users without it). Mode 1 became the default after A/B runs on the AYN Thor, and the release
// profiles' rows of the two keys went with it; a profile that still sets a key keeps that key's path.
#ifndef VKA_TEXFOLLOW_H
#define VKA_TEXFOLLOW_H
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include "../nvn/include/nvn.h"

static inline int vka_tf_mode(int env) { return env <= 0 ? 0 : env >= 2 ? 2 : 1; }
// A profile key's old path is in force: the profile sets it and the mode does not ignore keys
static inline int vka_tf_key(int mode, int profile_key) { return profile_key && mode < 2; }
// The follow path runs for a key: follow on and the key not in force (a key in force keeps its old path, as before)
static inline int vka_tf_follow(int mode, int profile_key) { return mode > 0 && !vka_tf_key(mode, profile_key); }

// The shape tex_dirty_upload tracks from its first use (vka_tex.c storage_mode dirty_first): a first use that reads the storage (a sample or a copy source), a pool the CPU
// writes (not CPU_NO_ACCESS, not virtual), no packaged layout, and not IMAGE, COMPRESSIBLE or SPARSE (shader-written, compressed by the GPU, or streamed: their own rules)
static inline int vka_tf_first_shape(unsigned texflags, unsigned poolflags, int has_pool, int has_layout, int sampled, int copy_src) {
    if (!(sampled || copy_src) || !has_pool || has_layout) return 0;
    if (texflags & (NVN_TEXTURE_FLAGS_IMAGE | NVN_TEXTURE_FLAGS_COMPRESSIBLE | NVN_TEXTURE_FLAGS_SPARSE)) return 0;
    return !(poolflags & (NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS | NVN_MEMORY_POOL_FLAGS_VIRTUAL));
}

// A followed image is uploaded again after a CPU write: no GPU write over its storage came after its last upload (gpu_over: the newest GPU-write epoch of the images over
// its storage, 0 none; up: the epoch counter at its last upload)
static inline int vka_tf_reupload_ok(uint64_t gpu_over, uint64_t up) { return gpu_over <= up; }

// What the rule changes is whether a texture follows its storage, never what is written back into it: the block-linear write-back of rendered mips (vka_tex.c tiled_wb_kind)
// takes tracked images, so an image the rule alone tracks would gain a write-back mode 0 never makes (and can fail: Breath of the Wild, a render target flushed before its
// first use), and an image mode 0 tracks that the rule stops following would lose one. So:
//   - vka_tf_takes: a first use is the rule's (vka_img.tf) only when the rule's first-use track or flush mark tracked an image the mode-0 decisions would not track
//     (tracked: the final decision; base_tracked: the same without the rule's two paths);
//   - vka_tf_flush_takes: a flush over a live image makes it a follower of the rule only when it does not follow its storage already;
//   - vka_tf_wb_tracked: the write-back counts an image as tracked the way mode 0 does: tracked and not the rule's alone, or the rule's in place of a profile key set in the
//     profile (key: mode 2), which stays so after its following ends (a key never ends it)
static inline int vka_tf_takes(int tracked, int base_tracked, int rule_first, int rule_mark) { return tracked && !base_tracked && (rule_first || rule_mark); }
static inline int vka_tf_flush_takes(int tracked) { return !tracked; }
static inline int vka_tf_wb_tracked(int track, int tf, int tf_key) { return (track && !tf) || tf_key; }

// GPU-written ranges: [lo, hi) per owner (an image), sorted by lo. The epoch of an owner is asked through a callback at each query, so a write updates only the image's own
// counter (a draw's cost), and the callback says 0 for an owner that does not count (the image asking about itself, a finalized pool's image). maxlen bounds the scan back
// from the query's end (the longest range ever added; it does not shrink on a drop, which keeps it a bound)
typedef struct { uint64_t lo, hi; const void *owner; } vka_gwr_ent;
typedef struct { vka_gwr_ent *e; int n, cap; uint64_t maxlen; } vka_gwr;
typedef uint64_t (*vka_gwr_epoch_fn)(const void *owner, void *ctx);

static inline int vka_gwr_find(const vka_gwr *s, uint64_t lo) {   // the first entry whose lo is at or after lo
    int a = 0, b = s->n;
    while (a < b) { int m = (a + b) / 2; if (s->e[m].lo < lo) a = m + 1; else b = m; }
    return a;
}
static inline int vka_gwr_drop(vka_gwr *s, const void *owner) {   // 1 = it was there
    for (int i = 0; i < s->n; i++) if (s->e[i].owner == owner) { memmove(&s->e[i], &s->e[i + 1], (size_t)(s->n - 1 - i) * sizeof *s->e); s->n--; return 1; }
    return 0;
}
static inline int vka_gwr_add(vka_gwr *s, uint64_t lo, uint64_t hi, const void *owner) {   // 1 = added (an owner already there moves to the new range); 0 = empty range or no memory
    if (hi <= lo || !owner) return 0;
    vka_gwr_drop(s, owner);
    if (s->n == s->cap) {
        int nc = s->cap ? 2 * s->cap : 256; vka_gwr_ent *ne = (vka_gwr_ent *)realloc(s->e, (size_t)nc * sizeof *ne);
        if (!ne) return 0;
        s->e = ne; s->cap = nc;
    }
    int i = vka_gwr_find(s, lo);
    memmove(&s->e[i + 1], &s->e[i], (size_t)(s->n - i) * sizeof *s->e);
    s->e[i] = (vka_gwr_ent){lo, hi, owner}; s->n++;
    if (hi - lo > s->maxlen) s->maxlen = hi - lo;
    return 1;
}
// The newest epoch of the owners whose range overlaps [lo, hi) (0: none, or none that counts)
static inline uint64_t vka_gwr_max(const vka_gwr *s, uint64_t lo, uint64_t hi, vka_gwr_epoch_fn ep, void *ctx) {
    if (hi <= lo || !s->n) return 0;
    uint64_t best = 0;
    for (int i = vka_gwr_find(s, hi) - 1; i >= 0 && s->e[i].lo + s->maxlen > lo; i--) {
        if (s->e[i].hi <= lo) continue;
        uint64_t v = ep ? ep(s->e[i].owner, ctx) : 1;
        if (v > best) best = v;
    }
    return best;
}
static inline void vka_gwr_free(vka_gwr *s) { free(s->e); s->e = NULL; s->n = s->cap = 0; s->maxlen = 0; }

// The decisions the rule made, cumulative (the per-frame line divides the deltas): vka_tex.c counts them under its texture lock
enum {
    VKA_TF_FIRST_KEY,       // first uses tracked from the storage by tex_dirty_upload's old path (a key in force)
    VKA_TF_FIRST,           // first uses tracked by the follow rule (with data in the storage or not)
    VKA_TF_FIRST_EMPTY,     // of those, storage all zero at the first use (tracked from zeros)
    VKA_TF_FIRST_GPU,       // first uses of the shape the rule declined: a GPU-written image lies over the storage
    VKA_TF_FLUSH_NEW,       // flushes over a registered texture with no image yet: taken from its storage at its first use
    VKA_TF_FLUSH_REDO,      // flushes over a texture with an image: uploaded again at the next prepare, then followed
    VKA_TF_FLUSH_GPU,       // flushes declined: the image is GPU content, or a GPU-written image lies over the storage
    VKA_TF_REUP,            // re-uploads of followed images after a CPU write
    VKA_TF_SKIP_GPU,        // re-uploads declined: a GPU write over the storage came after the last upload (following ended)
    VKA_TF_N
};
#endif
