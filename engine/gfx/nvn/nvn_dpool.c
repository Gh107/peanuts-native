// NVN texture and sampler pools: what the game calls. Their ranges in the host tables: crates/rt-nvn/src/desc_pools.rs
#include "nvn_internal.h"

// ---------- Descriptor pools ----------
// One ID space per pool. In NVN a texture or sampler ID indexes the pool the command buffer has bound (SetTexturePool / SetSamplerPool), and two pools may use the same IDs. The replay keeps
// one table for each kind, so every pool gets a base in it, in creation order: registrations go to base + ID, and binds recorded on a command buffer get the base of the pool that command
// buffer last bound (bind_handles). A game with one pool of each kind is unchanged (base 0).
// Fire Emblem: Three Houses: a 12,544-entry texture pool and a 3,856-entry sampler pool for the scene, and 4,096-entry ones its 2D UI command buffer binds. Both fill IDs from 256 up; the scene's
// default 8×8 white texture overwrote the UI's textures, and the title menu's labels, the name entry and other menus drew as plain bars or not at all. The scene also registers each draw's
// textures into fresh IDs of a ring in its large pool (8,729 and up a few seconds in); with the table's capacity taken from the last pool alone, those all read as empty slots and the screen was black
static const void *dpool_store(const NVNmemoryPool *p, ptrdiff_t off) { const pool_t *o = (const pool_t *)p; return o && o->mem ? (const void *)(o->mem + off) : 0; }
int nvn_dpool_base(const void *pool, int tex) { return pn_nvn_dp_base(tex, pool, NULL); }   // the replay's bound pools (vka_draw.c state_pool)
int nvn_dpool_base_first(const void *pool, int tex, int *first) { return pn_nvn_dp_base(tex, pool, first); }
void nvn_dpool_base_set(const void *pool, int tex_base, int samp_base) { pn_nvn_dp_put(pool, tex_base, samp_base); }   // the frame replayer (vka_replay.c)
// The pools each command buffer last bound are kept in its own host state (cmd_t tex_base / samp_base). They used to be a 64-entry list of command buffers that was never cleared:
// Dark Souls Remastered binds one of 12 sampler pools in more than 64 command buffers, and every later one read its samplers through the first pool's numbering
// DM_NVN_TEXPOOL_RANGE=<entries> (restart; 0 or unset: off): the most IDs a texture pool takes of the host table, a multiple of 256 (pn_nvn_dp_init)
static int texpool_range(void) {
    static int r = -1;
    if (r < 0) { const char *e = pn_env_get("DM_NVN_TEXPOOL_RANGE"); int v = e ? atoi(e) : 0; r = v > 0 ? ((v + 255) & ~255) : 0;
                 if (r) LOG("[nvn] texture pool range: %d IDs of the host table at most for each texture pool (DM_NVN_TEXPOOL_RANGE)", r); }
    return r;
}
NVN(nvnTexturePoolInitialize, NVNboolean, NVNtexturePool *tp, const NVNmemoryPool *p, ptrdiff_t off, int n) {
    *(dpool_t *)tp = (dpool_t){(const pool_t *)p, off, n}; OLOG("TexturePool n=%d", n);
    gpb_set_tex_pool_n(pn_nvn_dp_init(true, tp, n, dpool_store(p, off), texpool_range()));
    return 1;
}
NVN(nvnTexturePoolFinalize, void, NVNtexturePool *tp) { pn_nvn_dp_release(true, tp); }   // its range is free for a later pool
NVN(nvnTexturePoolRegisterTexture, void, const NVNtexturePool *tp, int id, const NVNtexture *t, const NVNtextureView *v) {
    int hid = pn_nvn_dp_reg(true, tp, id, texpool_range()); if (hid >= 0) gpb_reg_tex(hid, (const tex_t *)t, (const view_t *)v);
}
// Image descriptors live in the same pool index space as texture descriptors, and image handles are pool indices (nvnDeviceGetImageHandle; BindImages below), so an image
// registers into the same table. Hyrule Warriors: Age of Calamity registers the images its compute shaders write in the first battle (earlier games registered only textures)
NVN(nvnTexturePoolRegisterImage, void, const NVNtexturePool *tp, int id, const NVNtexture *t, const NVNtextureView *v) {
    int hid = pn_nvn_dp_reg(true, tp, id, texpool_range()); if (hid >= 0) gpb_reg_image(hid, (const tex_t *)t, (const view_t *)v);
}
NVN(nvnSamplerPoolInitialize, NVNboolean, NVNsamplerPool *sp, const NVNmemoryPool *p, ptrdiff_t off, int n) {
    *(dpool_t *)sp = (dpool_t){(const pool_t *)p, off, n}; OLOG("SamplerPool n=%d", n); pn_nvn_dp_init(false, sp, n, dpool_store(p, off), 0); return 1;
}
NVN(nvnSamplerPoolFinalize, void, NVNsamplerPool *sp) { pn_nvn_dp_release(false, sp); }
NVN(nvnSamplerPoolRegisterSampler, void, const NVNsamplerPool *sp, int id, const NVNsampler *s) { int h = pn_nvn_dp_reg(false, sp, id, 0); if (h >= 0) gpb_reg_samp(h, &((const samp_t *)s)->p); }
// straight from a builder, without a sampler object (FINAL FANTASY TACTICS - The Ivalice Chronicles registers its samplers this way)
NVN(nvnSamplerPoolRegisterSamplerBuilder, void, const NVNsamplerPool *sp, int id, const NVNsamplerBuilder *b) { int h = pn_nvn_dp_reg(false, sp, id, 0); if (h >= 0) gpb_reg_samp(h, &((const samp_builder_t *)b)->p); }
// Unreal Engine reads a descriptor pool's size back at device setup (Octopath Traveler 0)
NVN(nvnTexturePoolGetMemoryPool, const NVNmemoryPool *, const NVNtexturePool *tp) { return (const NVNmemoryPool *)((const dpool_t *)tp)->pool; }
NVN(nvnTexturePoolGetMemoryOffset, ptrdiff_t, const NVNtexturePool *tp) { return (ptrdiff_t)((const dpool_t *)tp)->off; }
NVN(nvnTexturePoolGetSize, int, const NVNtexturePool *tp) { return ((const dpool_t *)tp)->n; }
NVN(nvnSamplerPoolGetMemoryPool, const NVNmemoryPool *, const NVNsamplerPool *sp) { return (const NVNmemoryPool *)((const dpool_t *)sp)->pool; }
NVN(nvnSamplerPoolGetMemoryOffset, ptrdiff_t, const NVNsamplerPool *sp) { return (ptrdiff_t)((const dpool_t *)sp)->off; }
NVN(nvnSamplerPoolGetSize, int, const NVNsamplerPool *sp) { return ((const dpool_t *)sp)->n; }
