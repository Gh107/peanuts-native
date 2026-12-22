// NVN texture and sampler pools: one ID range per pool in the host tables (crates/rt-nvn/src/desc_pools.rs), DM_NVN_TEXPOOL_RANGE
#include "nvn_internal.h"

// ---------- Descriptor pools ----------
// One ID space per pool. In NVN a texture or sampler ID indexes the pool the command buffer has bound (SetTexturePool / SetSamplerPool), and two pools may use the same IDs. The replay keeps
// one table for each kind, so every pool gets a base in it, in creation order: registrations go to base + ID, and binds recorded on a command buffer get the base of the pool that command
// buffer last bound (bind_handles). A game with one pool of each kind is unchanged (base 0).
// Fire Emblem: Three Houses: a 12,544-entry texture pool and a 3,856-entry sampler pool for the scene, and 4,096-entry ones its 2D UI command buffer binds. Both fill IDs from 256 up; the scene's
// default 8×8 white texture overwrote the UI's textures, and the title menu's labels, the name entry and other menus drew as plain bars or not at all. The scene also registers each draw's
// textures into fresh IDs of a ring in its large pool (8,729 and up a few seconds in); with the table's capacity taken from the last pool alone, those all read as empty slots and the screen was black
// The ranges, small pools, table limits and least-recently-used slots:
// crates/rt-nvn/src/desc_pools.rs. The tables' limits, which hold for small pools only: the texture IDs
// the host's texture registry holds (PN_NVN_DP_TEX_IDS = vka_treg.h TREG_PAGES * TREG_PAGE), 16,384 sampler IDs (the sampler table's size before it held 32,768,
// vka_tex_desc.c gpb_reg_samp: kept on purpose, so small sampler pools recycle as before; large pools always get a range at the table's end and use up to 32,768)
PnNvnDescPools g_tpt = {.limit = PN_NVN_DP_TEX_IDS}, g_spt = {.limit = 4096 * 4};
static pthread_mutex_t g_dpool_mu = PTHREAD_MUTEX_INITIALIZER;
static int pow10_hit(int k) { int p = 1; while (p < k && p < 1000000000 / 10) p *= 10; return k == p; }   // said at 1, 10, 100, ... times: a line per call buries the log
static const void *dpool_store(const NVNmemoryPool *p, ptrdiff_t off) { const pool_t *o = (const pool_t *)p; return o && o->mem ? (const void *)(o->mem + off) : 0; }
static int dpool_add(PnNvnDescPools *t, const void *pool, int n, const void *store, const char *kind) {   // → the pool's base (assigned at its first Initialize)
    static int full_said, ev_said;
    pthread_mutex_lock(&g_dpool_mu);
    unsigned ev0 = t->evicted;
    int had = t->n, b = pn_nvn_dp_add(t, pool, n, store), live = pn_nvn_dp_live(t), next = t->next, slots = t->n;
    unsigned ev = t->evicted;
    pthread_mutex_unlock(&g_dpool_mu);
    if (b < 0) {
        int k = __atomic_add_fetch(&full_said, 1, __ATOMIC_RELAXED);
        if (pow10_hit(k)) LOG("[RED] %s pools: no slot left (%d live, table %d of %d, %d times so far): later ones share the first pool's numbering", kind, live, next, t->limit, k);
        return 0;
    }
    if (slots > had && had && slots <= 64) LOG("[nvn] pool #%d (%s, %d entries): numbered from %d in the host table, separate from the earlier pools", slots, kind, n, b);
    if (slots > had && (slots == 128 || slots == 256 || slots == 512 || slots == PN_NVN_DP_SLOTS)) LOG("[nvn] %s pools: %d slots, %d live, table %d of %d", kind, slots, live, next, t->limit);
    if (ev > ev0 && pow10_hit(__atomic_add_fetch(&ev_said, 1, __ATOMIC_RELAXED)))
        LOG("[nvn] %s pools: %u older ones given up for newer ones (%d live, %d slots, table %d of %d: the game makes new pools without finalizing the old)", kind, ev, live, slots, next, t->limit);
    return b;
}
// The host ID of a pool's ID; -1 to skip it: a reserved ID (below 256) of a small pool, or a pool given up for a newer one (pn_nvn_dp_id: its IDs would
// overwrite the first pool's). A pool never placed (no pool given up yet) reads the first pool's numbering. *small (may be NULL): whether the pool is small
static int dpool_lookup(PnNvnDescPools *t, const void *pool, int id, int *small) {
    static int lost_said, res_said;
    pthread_mutex_lock(&g_dpool_mu);
    PnNvnDescId got = pn_nvn_dp_id(t, pool, id); unsigned ev = t->evicted;
    pthread_mutex_unlock(&g_dpool_mu);
    if (small) *small = got.small;
    const char *kind = t == &g_tpt ? "texture" : "sampler";
    if (got.why == PnNvnDescIdWhy_GivenUp && pow10_hit(__atomic_add_fetch(&lost_said, 1, __ATOMIC_RELAXED)))
        LOG("[RED] a %s pool given up for a newer one is used again (%d times so far, %u given up): its registrations are skipped, binds read the first pool's numbering", kind, lost_said, ev);
    if (got.why == PnNvnDescIdWhy_Reserved && pow10_hit(__atomic_add_fetch(&res_said, 1, __ATOMIC_RELAXED))) LOG("[RED] the game uses reserved %s ID %d of a small pool (%d times so far): skipped", kind, id, res_said);
    return got.id;
}
static int dpool_id(PnNvnDescPools *t, const void *pool, int id) { return dpool_lookup(t, pool, id, 0); }
// What a bound pool's IDs are added to: 0 (the first pool's numbering) for a pool with no slot. *first (may be NULL): its lowest ID with host entries, 256 for a small
// pool (whose reserved IDs below it would land in the previous pool's range through base + ID), else 0. Both from one look under the lock
static int dpool_base_first(PnNvnDescPools *t, const void *pool, int *first) {
    int small = 0, h = dpool_lookup(t, pool, PN_NVN_DP_RESERVED, &small);
    if (first) *first = h >= 0 && small ? PN_NVN_DP_RESERVED : 0;
    return h < 0 ? 0 : h - PN_NVN_DP_RESERVED;
}
int dpool_base(PnNvnDescPools *t, const void *pool) { return dpool_base_first(t, pool, 0); }
static void dpool_release(PnNvnDescPools *t, const void *pool) { pthread_mutex_lock(&g_dpool_mu); pn_nvn_dp_release(t, pool); pthread_mutex_unlock(&g_dpool_mu); }
int nvn_dpool_base(const void *pool, int tex) { return dpool_base(tex ? &g_tpt : &g_spt, pool); }   // the replay's bound pools (nvn_mtl.m state_op)
// the bound pool's base and its first ID with host entries, read together (the Android replay, vka_draw.c: vka_bind.c ubo_tex_id / ubo_samp_id
// read a handle's ID below it as no descriptor)
int nvn_dpool_base_first(const void *pool, int tex, int *first) { return dpool_base_first(tex ? &g_tpt : &g_spt, pool, first); }
// The Android frame replayer (engine/gfx/vk_android/vka_replay.c), which runs in the host library without the game: a captured descriptor pool's bases, as its Initialize gave them
void nvn_dpool_base_set(const void *pool, int tex_base, int samp_base) {
    pthread_mutex_lock(&g_dpool_mu);
    pn_nvn_dp_put(&g_tpt, pool, tex_base); pn_nvn_dp_put(&g_spt, pool, samp_base);
    pthread_mutex_unlock(&g_dpool_mu);
}
// The pools each command buffer last bound are kept in its own host state (cmd_t tex_base / samp_base). They used to be a 64-entry list of command buffers that was never cleared:
// Dark Souls Remastered binds one of 12 sampler pools in more than 64 command buffers, and every later one read its samplers through the first pool's numbering
// DM_NVN_TEXPOOL_RANGE, the IDs each texture pool takes of the host table. Ys X: Nordics makes three texture pools of 1,048,576 entries each and uses them in turn, one a
// frame: they are numbered from 0, 1048576 and 2097152, past the 2^20 IDs Vulkan's set 1 addresses (vka_treg.h TREG_GPU) and the 20-bit texture ID of a handle bound on macOS
// (bind_handles), so pools #2 and #3 read pool #1's IDs: single frames with other textures (UI atlas, sky, garbage HUD) while the camera moved (Turnip, before the Android
// replay resolved handles against the executing pool and kept IDs from 2^20 on for direct binds). DM_NVN_TEXPOOL_RANGE=<entries> (restart; 0 or unset: off) gives each texture pool at most that many IDs (a multiple of 256), so several large pools fit below 2^20; its IDs from there (or from its own size,
// rounded up to 256) are dropped with a red line. A reused finalized range may be larger than the pool: the limit is the pool's own (texpool_lim), not its range's cap.
// Without the switch nothing here runs: registrations take the descriptor pools' host ID (dpool_id) as before, with no new lines; with it, the limit applies on top of that ID.
// Ys X: Nordics: 16384 (its IDs stay below 500).
#define TEXPOOL_TABLE (1 << 20)
static int texpool_range(void) {
    static int r = -1;
    if (r < 0) { const char *e = pn_env_get("DM_NVN_TEXPOOL_RANGE"); int v = e ? atoi(e) : 0; r = v > 0 ? ((v + 255) & ~255) : 0;
                 if (r) LOG("[nvn] texture pool range: %d IDs of the host table at most for each texture pool (DM_NVN_TEXPOOL_RANGE)", r); }
    return r;
}
// Per slot of g_tpt (under g_dpool_mu): the pool's limit, set at each Initialize, also when it takes a finalized range; 0: none (a slot nvn_dpool_base_set made for the
// frame replayer, which has no Initialize and registers host IDs straight into the table, vka_replay.c CAP_TREG), and the usage counters of the diagnostic below
static int g_texpool_lim[PN_NVN_DP_SLOTS]; static _Atomic uint64_t g_texpool_nreg[PN_NVN_DP_SLOTS]; static _Atomic int g_texpool_maxid[PN_NVN_DP_SLOTS];
static int texpool_slot(const void *pool) { return pn_nvn_dp_slot(&g_tpt, pool); }   // (caller holds g_dpool_mu)
static void texpool_init(const NVNtexturePool *tp, int n, int r) {   // DM_NVN_TEXPOOL_RANGE set: the pool's limit and a line for it
    pthread_mutex_lock(&g_dpool_mu);
    int i = texpool_slot(tp), lim = ((n + 255) & ~255) < r ? (n + 255) & ~255 : r, base = i >= 0 ? g_tpt.e[i].base : 0;
    if (i >= 0) { g_texpool_lim[i] = lim; atomic_store(&g_texpool_nreg[i], 0); atomic_store(&g_texpool_maxid[i], 0); }
    pthread_mutex_unlock(&g_dpool_mu);
    if (i >= 0) LOG("[nvn] texture pool #%d: %d entries, IDs 0-%d from host ID %d (DM_NVN_TEXPOOL_RANGE)%s", i + 1, n, lim - 1, base, base + lim > TEXPOOL_TABLE ? ": past the 2^20 IDs Vulkan's set 1 addresses" : "");
}
static int texpool_reg_id(const NVNtexturePool *tp, int id) {   // the host table ID of a registration, -1: dropped
    int h = dpool_id(&g_tpt, tp, id);   // the descriptor pools' own answer (dpool_lookup): -1 skips a reserved ID of a small pool or a pool given up
    if (!texpool_range() || h < 0) return h;   // without the switch that answer, with no line of its own
    pthread_mutex_lock(&g_dpool_mu); int i = texpool_slot(tp), base = i >= 0 ? g_tpt.e[i].base : 0, lim = i >= 0 && i < PN_NVN_DP_SLOTS ? g_texpool_lim[i] : 0; pthread_mutex_unlock(&g_dpool_mu);
    if (i >= 0) {   // usage (diagnostic, with the key only): a line at each power of two of a pool's registrations from 64, with its highest ID so far
        int m = atomic_load(&g_texpool_maxid[i]); while (id > m && !atomic_compare_exchange_weak(&g_texpool_maxid[i], &m, id)) {}
        uint64_t k = atomic_fetch_add(&g_texpool_nreg[i], 1) + 1;
        if (!(k & (k - 1)) && k >= 64) LOG("[nvn] texture pool #%d (host base %d, range %d): %llu registrations, highest ID %d", i + 1, base, lim, (unsigned long long)k, atomic_load(&g_texpool_maxid[i]));
    }
    if (lim && id >= lim) {
        static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) LOG("[RED] texture pool #%d: ID %d is past its host range of %d (DM_NVN_TEXPOOL_RANGE): the registration is dropped", i + 1, id, lim);
        return -1;
    }
    return h;   // the pool table's host ID, within the limit
}
NVN(nvnTexturePoolInitialize, NVNboolean, NVNtexturePool *tp, const NVNmemoryPool *p, ptrdiff_t off, int n) {
    *(dpool_t *)tp = (dpool_t){(const pool_t *)p, off, n}; OLOG("TexturePool n=%d", n);
    int r = texpool_range(); dpool_add(&g_tpt, tp, r && n > r ? r : n, dpool_store(p, off), "texture"); gpb_set_tex_pool_n(g_tpt.next);   // DM_NVN_TEXPOOL_RANGE (above); the pool's storage
    if (r) texpool_init(tp, n, r);
    return 1;
}
NVN(nvnTexturePoolFinalize, void, NVNtexturePool *tp) { dpool_release(&g_tpt, tp); }   // its range is free for a later pool
NVN(nvnTexturePoolRegisterTexture, void, const NVNtexturePool *tp, int id, const NVNtexture *t, const NVNtextureView *v) {
    int hid = texpool_reg_id(tp, id); if (hid >= 0) gpb_reg_tex(hid, (const tex_t *)t, (const view_t *)v);   // texpool_reg_id
}
// Image descriptors live in the same pool index space as texture descriptors, and image handles are pool indices (nvnDeviceGetImageHandle; BindImages below), so an image
// registers into the same table. Hyrule Warriors: Age of Calamity registers the images its compute shaders write in the first battle (earlier games registered only textures)
NVN(nvnTexturePoolRegisterImage, void, const NVNtexturePool *tp, int id, const NVNtexture *t, const NVNtextureView *v) {
    int hid = texpool_reg_id(tp, id); if (hid >= 0) gpb_reg_image(hid, (const tex_t *)t, (const view_t *)v);   // texpool_reg_id
}
NVN(nvnSamplerPoolInitialize, NVNboolean, NVNsamplerPool *sp, const NVNmemoryPool *p, ptrdiff_t off, int n) {
    *(dpool_t *)sp = (dpool_t){(const pool_t *)p, off, n}; OLOG("SamplerPool n=%d", n); dpool_add(&g_spt, sp, n, dpool_store(p, off), "sampler"); return 1;
}
NVN(nvnSamplerPoolFinalize, void, NVNsamplerPool *sp) { dpool_release(&g_spt, sp); }
NVN(nvnSamplerPoolRegisterSampler, void, const NVNsamplerPool *sp, int id, const NVNsampler *s) { int h = dpool_id(&g_spt, sp, id); if (h >= 0) gpb_reg_samp(h, &((const samp_t *)s)->p); }
// straight from a builder, without a sampler object (FINAL FANTASY TACTICS - The Ivalice Chronicles registers its samplers this way)
NVN(nvnSamplerPoolRegisterSamplerBuilder, void, const NVNsamplerPool *sp, int id, const NVNsamplerBuilder *b) { int h = dpool_id(&g_spt, sp, id); if (h >= 0) gpb_reg_samp(h, &((const samp_builder_t *)b)->p); }
// Unreal Engine reads a descriptor pool's size back at device setup (Octopath Traveler 0)
NVN(nvnTexturePoolGetMemoryPool, const NVNmemoryPool *, const NVNtexturePool *tp) { return (const NVNmemoryPool *)((const dpool_t *)tp)->pool; }
NVN(nvnTexturePoolGetMemoryOffset, ptrdiff_t, const NVNtexturePool *tp) { return (ptrdiff_t)((const dpool_t *)tp)->off; }
NVN(nvnTexturePoolGetSize, int, const NVNtexturePool *tp) { return ((const dpool_t *)tp)->n; }
NVN(nvnSamplerPoolGetMemoryPool, const NVNmemoryPool *, const NVNsamplerPool *sp) { return (const NVNmemoryPool *)((const dpool_t *)sp)->pool; }
NVN(nvnSamplerPoolGetMemoryOffset, ptrdiff_t, const NVNsamplerPool *sp) { return (ptrdiff_t)((const dpool_t *)sp)->off; }
NVN(nvnSamplerPoolGetSize, int, const NVNsamplerPool *sp) { return ((const dpool_t *)sp)->n; }
