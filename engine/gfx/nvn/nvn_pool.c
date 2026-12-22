// NVN memory pools: Initialize / Finalize, the live-pool table, the pool census (DM_NVN_POOLS), flushed ranges, 64 KB alignment, buffer objects and pool queries
#include "nvn_internal.h"
__attribute__((weak)) void dm_gfx_pool_fileback(const void *mem, uint64_t size, int kind) { (void)mem; (void)size; (void)kind; }   // vka_mem.c (DM_MEM_FILEBACK)
__attribute__((weak)) int vka_mem_bounds_insert(uint64_t handle, uint64_t addr, uint64_t len, uint64_t pool_base) { (void)handle; (void)addr; (void)len; (void)pool_base; return 0; }
__attribute__((weak)) int vka_mem_bounds_remove(uint64_t handle) { (void)handle; return 0; }

// ---------- Pool census (DM_NVN_POOLS=1) ----------
// What the game's memory pools hold, to tell which of them the GPU needs as its own memory (on Android every pool with storage becomes placed Vulkan memory, committed whole:
// peanuts-docs/reference/memory.md "Placed pools commit what the game only reserved"). Per pool: its flags and size, the bytes its buffers and its textures cover (a union at 64 KiB),
// buffer-address queries, the bytes of it that physical mappings of virtual pools reach, and at the log the bytes that are not zero (4 KiB pages). Logged at presents 1, 60
// and 300, grouped by flags, then the largest pools. Coverage is what was ever covered (a finalized buffer or texture, an unmapped range keep their bits). Off: nothing is kept
enum { PC_SHIFT = 16 };
// hwm: the high-water mark, the largest end (offset + size) of a buffer or texture placed in the pool; logged when it has grown by 1 MiB or more since the last line or crosses
// 50, 75 or 90 % of the pool (hwm_log: the mark last logged), and a [RED] line for one placed outside the pool
typedef struct { const pool_t *p; const uint8_t *mem; uint64_t size; uint32_t flags, naddr, nbuf, ntex, nmap; uint8_t *bb, *tb, *mb; uint64_t hwm, hwm_log; } pcen;
static pcen *g_pc; static int g_npc, g_cpc, g_pc_on = -1;
static pthread_mutex_t g_pc_mu = PTHREAD_MUTEX_INITIALIZER;
static int pc_on(void) { if (g_pc_on < 0) g_pc_on = pn_env_get("DM_NVN_POOLS") != NULL; return g_pc_on; }
static pcen *pc_find(const pool_t *p) { for (int i = g_npc - 1; i >= 0; i--) if (g_pc[i].p == p && g_pc[i].mem == p->mem) return &g_pc[i]; return NULL; }   // caller holds g_pc_mu
static void pc_add(const pool_t *p) {
    if (!pc_on() || !p->mem || p->flags & NVN_MEMORY_POOL_FLAGS_VIRTUAL) return;
    uint64_t nb = ((p->size + (1u << PC_SHIFT) - 1) >> PC_SHIFT) / 8 + 1;
    pthread_mutex_lock(&g_pc_mu);
    if (g_npc == g_cpc && !(g_pc = realloc(g_pc, (size_t)(g_cpc = g_cpc ? 2 * g_cpc : 256) * sizeof *g_pc))) die("pool census allocation failed");
    for (int i = 0; i < g_npc; i++) if (g_pc[i].p == p) { free(g_pc[i].bb); free(g_pc[i].tb); free(g_pc[i].mb); g_pc[i--] = g_pc[--g_npc]; }   // initialized again without a Finalize
    pcen c = {p, p->mem, p->size, (uint32_t)p->flags, 0, 0, 0, 0, calloc(nb, 1), calloc(nb, 1), calloc(nb, 1), 0, 0};
    if (!c.bb || !c.tb || !c.mb) die("pool census allocation failed");
    g_pc[g_npc++] = c;
    pthread_mutex_unlock(&g_pc_mu);
}
static void pc_del(const pool_t *p) {
    if (!pc_on()) return;
    pthread_mutex_lock(&g_pc_mu);
    for (int i = 0; i < g_npc; i++) if (g_pc[i].p == p && g_pc[i].mem == p->mem) { free(g_pc[i].bb); free(g_pc[i].tb); free(g_pc[i].mb); g_pc[i] = g_pc[--g_npc]; break; }
    pthread_mutex_unlock(&g_pc_mu);
}
static void pc_mark(uint8_t *bm, uint64_t size, int64_t off, uint64_t n) {
    if (off < 0 || (uint64_t)off >= size || !n) return;
    uint64_t e = n > size - (uint64_t)off ? size : (uint64_t)off + n;
    for (uint64_t b = (uint64_t)off >> PC_SHIFT; b <= (e - 1) >> PC_SHIFT; b++) bm[b >> 3] |= (uint8_t)(1u << (b & 7));
}
// The share of the pool a mark reaches: 0 below 50 %, 1 from 50 %, 2 from 75 %, 3 from 90 %
static int pc_band(uint64_t m, uint64_t size) { return m * 10 >= size * 9 ? 3 : m * 4 >= size * 3 ? 2 : m * 2 >= size ? 1 : 0; }
void pc_use(const pool_t *p, int kind, int64_t off, uint64_t n) {   // kind: 'b' buffer, 't' texture, 'a' address query, 'm' mapped into a virtual pool
    if (!pc_on() || !p) return;
    pthread_mutex_lock(&g_pc_mu);
    pcen *c = pc_find(p);
    if (c && (kind == 'b' || kind == 't')) {
        static int nout;
        if ((off < 0 || (uint64_t)off > c->size || n > c->size - (uint64_t)off) && nout < 16) {
            nout++; LOG("[RED] [nvn] pool %p+%#llx: a %s at %s%#llx+%#llx lies outside the pool", (const void *)c->mem, (unsigned long long)c->size, kind == 't' ? "texture" : "buffer",
                        off < 0 ? "-" : "", (unsigned long long)(off < 0 ? -(uint64_t)off : (uint64_t)off), (unsigned long long)n);
        }
        if (off >= 0 && (uint64_t)off + n > c->hwm) {
            c->hwm = (uint64_t)off + n;
            int band = pc_band(c->hwm, c->size), crossed = band > pc_band(c->hwm_log, c->size);
            if (crossed || c->hwm - c->hwm_log >= 1048576) {
                c->hwm_log = c->hwm;
                LOG("[nvn] pool %p+%#llx high-water %#llx (%.1f MiB free%s) by a %s at %#llx+%#llx", (const void *)c->mem, (unsigned long long)c->size, (unsigned long long)c->hwm,
                    c->hwm < c->size ? (c->size - c->hwm) / 1048576.0 : 0.0, !crossed ? "" : band == 3 ? ", past 90 %" : band == 2 ? ", past 75 %" : ", past 50 %",
                    kind == 't' ? "texture" : "buffer", (unsigned long long)off, (unsigned long long)n);
            }
        }
    }
    if (c) switch (kind) {
        case 'b': c->nbuf++; pc_mark(c->bb, c->size, off, n); break;
        case 't': c->ntex++; pc_mark(c->tb, c->size, off, n); break;
        case 'm': c->nmap++; pc_mark(c->mb, c->size, off, n); break;
        default: c->naddr++;
    }
    pthread_mutex_unlock(&g_pc_mu);
}
static uint64_t pc_cover(const pcen *c, const uint8_t *bm, int none) {   // bytes of the 64 KiB blocks marked in bm, or (none) marked in no map
    uint64_t n = 0, nb = (c->size + (1u << PC_SHIFT) - 1) >> PC_SHIFT;
    for (uint64_t b = 0; b < nb; b++) {
        int m = none ? !((c->bb[b >> 3] | c->tb[b >> 3] | c->mb[b >> 3]) >> (b & 7) & 1) : bm[b >> 3] >> (b & 7) & 1;
        if (m) { uint64_t lo = b << PC_SHIFT, hi = lo + (1u << PC_SHIFT); n += (hi > c->size ? c->size : hi) - lo; }
    }
    return n;
}
static uint64_t pc_nonzero(const pcen *c) {   // bytes in 4 KiB pages that are not all zero (reads the whole pool)
    uint64_t n = 0;
    for (uint64_t o = 0; o < c->size; o += 4096) {
        uint64_t k = c->size - o < 4096 ? c->size - o : 4096, v = 0;
        if (dm_guest_unmapped((uintptr_t)(c->mem + o), k)) continue;   // (not mapped by the guest: inaccessible)
        const uint64_t *q = (const uint64_t *)(const void *)(c->mem + o);
        for (uint64_t i = 0; i < k / 8 && !v; i++) v = q[i];
        if (v) n += k;
    }
    return n;
}
static const pcen *g_pc_sort;
static int pc_cmp(const void *a, const void *b) { uint64_t x = g_pc_sort[*(const int *)a].size, y = g_pc_sort[*(const int *)b].size; return x < y ? 1 : x > y ? -1 : 0; }
void pc_log(uint64_t present) {
    if (!pc_on()) return;
    enum { NG = 32, NTOP = 24 };
    struct { uint32_t flags; int n; uint64_t size, buf, tex, map, none, nz, naddr; } g[NG]; int ng = 0;
    pthread_mutex_lock(&g_pc_mu);
    uint64_t all = 0, allnz = 0;
    uint64_t *nz = calloc((size_t)g_npc + 1, sizeof *nz); int *ix = calloc((size_t)g_npc + 1, sizeof *ix);
    if (!nz || !ix) die("pool census allocation failed");
    for (int i = 0; i < g_npc; i++) {
        const pcen *c = &g_pc[i]; int k = 0; ix[i] = i;
        while (k < ng && g[k].flags != c->flags) k++;
        if (k == ng) { if (ng == NG) k = NG - 1; else { memset(&g[ng], 0, sizeof g[ng]); g[ng].flags = c->flags; ng++; } }
        nz[i] = pc_nonzero(c);
        g[k].n++; g[k].size += c->size; g[k].buf += pc_cover(c, c->bb, 0); g[k].tex += pc_cover(c, c->tb, 0); g[k].map += pc_cover(c, c->mb, 0);
        g[k].none += pc_cover(c, NULL, 1); g[k].nz += nz[i]; g[k].naddr += c->naddr; all += c->size; allnz += nz[i];
    }
    g_pc_sort = g_pc; qsort(ix, (size_t)g_npc, sizeof *ix, pc_cmp);
    LOG("[nvn] pools at present %llu: %d pools, %.0f MiB, %.0f MiB not zero (by flags: count, MiB, covered by buffers, by textures, mapped into virtual pools, by none, not zero, address queries)",
        (unsigned long long)present, g_npc, all / 1048576.0, allnz / 1048576.0);
    for (int k = 0; k < ng; k++)
        LOG("[nvn]   flags %#05x: %d, %.0f MiB, buffers %.0f, textures %.0f, mapped %.0f, none %.0f, not zero %.0f, address queries %llu", g[k].flags, g[k].n, g[k].size / 1048576.0,
            g[k].buf / 1048576.0, g[k].tex / 1048576.0, g[k].map / 1048576.0, g[k].none / 1048576.0, g[k].nz / 1048576.0, (unsigned long long)g[k].naddr);
    for (int t = 0; t < g_npc && t < NTOP; t++) {
        const pcen *c = &g_pc[ix[t]];
        LOG("[nvn]   pool %p+%#llx flags %#05x: %u buffers %.1f MiB, %u textures %.1f MiB, %u mappings %.1f MiB, none %.1f MiB, not zero %.1f MiB, %u address queries, high-water %#llx",
            (const void *)c->mem, (unsigned long long)c->size, c->flags, c->nbuf, pc_cover(c, c->bb, 0) / 1048576.0, c->ntex, pc_cover(c, c->tb, 0) / 1048576.0, c->nmap,
            pc_cover(c, c->mb, 0) / 1048576.0, pc_cover(c, NULL, 1) / 1048576.0, nz[ix[t]] / 1048576.0, c->naddr, (unsigned long long)c->hwm);
    }
    free(nz); free(ix);
    pthread_mutex_unlock(&g_pc_mu);
}

// ---------- Memory pools ----------
NVN_SHARED(nvnMemoryPoolBuilderSetDefaults, void, NVNmemoryPoolBuilder *b) { memset(b, 0, sizeof(pool_builder_t)); }
NVN_SHARED(nvnMemoryPoolBuilderSetDevice, void, NVNmemoryPoolBuilder *b, NVNdevice *d) { ((pool_builder_t *)b)->dev = d; }
NVN_SHARED(nvnMemoryPoolBuilderSetStorage, void, NVNmemoryPoolBuilder *b, void *m, size_t n) { ((pool_builder_t *)b)->mem = m; ((pool_builder_t *)b)->size = n; }
NVN_SHARED(nvnMemoryPoolBuilderSetFlags, void, NVNmemoryPoolBuilder *b, int f) { ((pool_builder_t *)b)->flags = f; }
// the pool builder's getters (New Pokemon Snap reads the pool and its size back)
NVN_NOPROTO(nvnMemoryPoolBuilderGetDevice, NVNdevice *, const NVNmemoryPoolBuilder *b) { return ((const pool_builder_t *)b)->dev; }
NVN_NOPROTO(nvnMemoryPoolBuilderGetMemory, void *, const NVNmemoryPoolBuilder *b) { return ((const pool_builder_t *)b)->mem; }
NVN_NOPROTO(nvnMemoryPoolBuilderGetSize, size_t, const NVNmemoryPoolBuilder *b) { return ((const pool_builder_t *)b)->size; }
NVN_NOPROTO(nvnMemoryPoolBuilderGetFlags, int, const NVNmemoryPoolBuilder *b) { return (int)((const pool_builder_t *)b)->flags; }
// Live pools, for threads that read a texture's pool after the game's call returned (the Vulkan replay). A registered texture keeps its pool's pointer, a guest address: the game
// may finalize the pool and unmap the memory holding the pool object (and the texture's storage) while the texture ID is still registered and not yet written by the replay
// (Mario Kart World on the phone, m22 / m23: SIGSEGV reading pool_t.vp of an unmapped pool object in nvn_sparse_pool, and earlier in an upload of that texture's storage). So the
// replay never reads a pool object directly: nvn_pool_live answers from this table, and reads the object only under its lock, which nvnMemoryPoolFinalize takes before anything is
// released (the game unmaps the object's memory after Finalize returns; vp itself changes under g_vp_mu, read here only as set or not). gen is the pool's Initialize serial: a
// pool initialized again at the same address is another pool. A reader that goes on to read the texture's storage holds nvn_pool_use (a read lock) from its liveness check until
// it is done; nvnMemoryPoolFinalize takes it for writing before the pool leaves the table, so a pool cannot be finalized, and its memory unmapped, under such a reader
typedef struct { const pool_t *p; uint64_t gen; } plive;
static plive *g_pl; static uint32_t g_npl, g_cpl; static uint64_t g_plgen;   // open addressing, g_cpl a power of two; p == (void *)1: a deleted slot; g_npl: used slots, deleted ones included
static pthread_mutex_t g_pl_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_rwlock_t g_pl_use = PTHREAD_RWLOCK_INITIALIZER;
void nvn_pool_use(int on) { if (on) pthread_rwlock_rdlock(&g_pl_use); else pthread_rwlock_unlock(&g_pl_use); }   // (never taken twice by one thread: a waiting writer would block the second)
static uint32_t pl_hash(const pool_t *p) { uint64_t h = (uint64_t)(uintptr_t)p * 0x9E3779B97F4A7C15ull; return (uint32_t)(h >> 32); }
static _Atomic uint64_t g_plfin;   // pools finalized (or initialized again at a live pool's address) so far: nvn_pool_fin
uint64_t nvn_pool_fin(void) { return atomic_load_explicit(&g_plfin, memory_order_acquire); }
static plive *pl_find(const pool_t *p) {   // caller holds g_pl_mu
    if (!g_cpl) return NULL;
    for (uint32_t i = pl_hash(p) & (g_cpl - 1), k = 0; k < g_cpl; k++, i = (i + 1) & (g_cpl - 1)) { if (!g_pl[i].p) return NULL; if (g_pl[i].p == p) return &g_pl[i]; }
    return NULL;
}
static void pl_put(const pool_t *p, uint64_t gen) {   // caller holds g_pl_mu
    plive *e = pl_find(p); if (e) { e->gen = gen; atomic_fetch_add(&g_plfin, 1); return; }
    if ((g_npl + 1) * 2 > g_cpl) {   // rehash, dropping the deleted slots: twice the size only when the live pools need it
        uint32_t oc = g_cpl, live = 0; for (uint32_t i = 0; i < oc; i++) live += g_pl[i].p && g_pl[i].p != (const pool_t *)1;
        uint32_t nc = !oc ? 1024 : (live + 1) * 4 > oc ? oc * 2 : oc; plive *o = g_pl, *n = calloc(nc, sizeof *n); if (!n) die("live pool table allocation failed");
        g_pl = n; g_cpl = nc; g_npl = 0;
        for (uint32_t i = 0; i < oc; i++) if (o[i].p && o[i].p != (const pool_t *)1) pl_put(o[i].p, o[i].gen);
        free(o);
    }
    uint32_t i = pl_hash(p) & (g_cpl - 1); while (g_pl[i].p && g_pl[i].p != (const pool_t *)1) i = (i + 1) & (g_cpl - 1);
    if (!g_pl[i].p) g_npl++;   // (a deleted slot reused is counted already)
    g_pl[i] = (plive){p, gen};
}
void nvn_pool_note(const void *p) { pthread_mutex_lock(&g_pl_mu); pl_put((const pool_t *)p, ++g_plgen); pthread_mutex_unlock(&g_pl_mu); }   // a pool object the host made itself (the frame replayer)
static void pl_del(const pool_t *p) { pthread_mutex_lock(&g_pl_mu); plive *e = pl_find(p); if (e) { e->p = (const pool_t *)1; e->gen = 0; atomic_fetch_add(&g_plfin, 1); } pthread_mutex_unlock(&g_pl_mu); }   // (the slot stays counted until a grow)
// Whether pool is live: its Initialize serial (0: not live, or no pool), and under the table's lock its flags and whether it reads through a page table (nvn_sparse_pool)
uint64_t nvn_pool_live(const void *pool, unsigned *flags, int *sparse) {
    if (flags) *flags = 0;
    if (sparse) *sparse = 0;
    if (!pool) return 0;
    pthread_mutex_lock(&g_pl_mu); plive *e = pl_find((const pool_t *)pool); uint64_t g = e ? e->gen : 0;
    if (g) { const pool_t *o = (const pool_t *)pool; if (flags) *flags = (unsigned)o->flags; if (sparse) *sparse = o->vp != NULL; }
    pthread_mutex_unlock(&g_pl_mu); return g;
}
// Pools whose GPU address is not on a 64 KB boundary: on hardware NVN maps every pool at a GPU address aligned to the GPU's big page, here the GPU address is the storage's
// CPU address. StandardAllocator blocks of 64 KB and more are 64 KB aligned for that (crates/rt-memory/src/sa_align.rs); a pool counted here took its storage from elsewhere (another
// allocator, a static buffer, a part of a larger block), and an engine that cuts it at 64 KB relative to its GPU address loses the front (Vanillaware's ring heaps). Counted, the first 8 logged
static _Atomic uint32_t g_pool_unaligned;
static void pool_check_big_align(const pool_t *o) {
    if (o->size < 0x10000 || !((uintptr_t)o->mem & 0xffff)) return;
    uint32_t k = atomic_fetch_add_explicit(&g_pool_unaligned, 1, memory_order_relaxed) + 1;
    if (k <= 8 || !(k & (k - 1))) LOG("[nvn] memory pool %p size %#llx flags %#x: GPU address %#llx is %#llx past a 64 KB boundary (hardware: big-page aligned); %u such pools so far",
        (const void *)o, (unsigned long long)o->size, o->flags, (unsigned long long)(uintptr_t)o->mem, (unsigned long long)((uintptr_t)o->mem & 0xffff), k);
}
NVN_SHARED(nvnMemoryPoolInitialize, NVNboolean, NVNmemoryPool *p, const NVNmemoryPoolBuilder *b) {
    const pool_builder_t *s = (const pool_builder_t *)b; pool_t *o = (pool_t *)p;
    pthread_mutex_lock(&g_pl_mu);   // (a pool initialized again without a Finalize: readers see its new fields only with its new serial)
    o->magic = MAGIC('P', 'O', 'O', 'L'); o->flags = s->flags; o->mem = s->mem; o->size = s->size; o->vp = NULL; o->vmode = 0;
    pl_put(o, ++g_plgen); uint64_t gen = g_plgen; pthread_mutex_unlock(&g_pl_mu);
    if (o->mem && !(o->flags & NVN_MEMORY_POOL_FLAGS_VIRTUAL) && (o->flags & NVN_MEMORY_POOL_FLAGS_SHADER_CODE) && shp_on()) shp_add(o, gen);   // (Shader-code pools)
    if (!o->mem && (o->flags & 0x200)) { uint8_t *vr = vpool_reserve(o); if (vr) o->mem = vr; }   // a virtual pool's own address range until its first mapping decides (see MapVirtual)
    else if (o->mem) {
        gpb_pool_add(o->mem, o->size); pool_check_big_align(o);
        // File-backed pools (vka_mem.c, DM_MEM_FILEBACK; shader code by default on Android): kind 1 shader code, 2 a pool that may hold texture storage (not physical, virtual or compressible)
        int fbk = (o->flags & NVN_MEMORY_POOL_FLAGS_SHADER_CODE) ? 1 : !(o->flags & (NVN_MEMORY_POOL_FLAGS_PHYSICAL | NVN_MEMORY_POOL_FLAGS_VIRTUAL | NVN_MEMORY_POOL_FLAGS_COMPRESSIBLE)) ? 2 : 0;
        if (fbk) dm_gfx_pool_fileback(o->mem, o->size, fbk);
        nvn_dirty_add_range(o->mem, o->size); pc_add(o);
    }
    if (!o->mem && !(o->flags & 0x200)) LOG("[RED] MemoryPoolInitialize: non-virtual pool has no storage flags=%#x size=%#llx", o->flags, o->size);
    if (pn_env_get("DM_NVN_VLOG")) { LOG("[nvn] MemoryPool %p mem=%p size=%#llx flags=%#x", (void *)p, (void *)o->mem, (unsigned long long)o->size, o->flags); void dm_backtrace(uint64_t fp); dm_backtrace((uint64_t)__builtin_frame_address(0)); }
    OLOG("MemoryPool %p mem=%p size=%#llx flags=%#x", (void *)p, (void *)o->mem, o->size, o->flags);
    return 1;
}
static void fl_add(const uint8_t *a, uint64_t n); static void fl_drop(const uint8_t *a, uint64_t n);   // flushed ranges, see nvn_flushed
NVN_SHARED(nvnMemoryPoolFinalize, void, NVNmemoryPool *p) {
    pool_t *o = (pool_t *)p;
    const uint8_t *mem = o->mem;
    uint64_t size = o->size;
    uint32_t flags = o->flags;
    pthread_rwlock_wrlock(&g_pl_use); pl_del(o); pthread_rwlock_unlock(&g_pl_use);
    pc_del(o); shp_del(o);
    if ((flags & 0x200) && o->vp) vpool_release(o);
    if (mem && !(flags & 0x200)) {   // A virtual pool's storage is borrowed from a physical pool; do not unregister it
        nvn_dirty_remove_range(mem); gpb_pool_del(mem); fl_drop(mem, size); ft_del_range(mem, (size_t)size);
    }
    gpb_alias_drop_pool(p); o->magic = 0;
}
NVN(nvnMemoryPoolFlushMappedRange, void, const NVNmemoryPool *p, ptrdiff_t off, size_t n) {   // see ft_add and nvn_flushed
    const pool_t *o = (const pool_t *)p;
    if (!o->mem) return;
    if (!(o->flags & 0x200)) fl_add(o->mem + off, n);
    ft_flush(o->mem + off, n);
}
NVN(nvnMemoryPoolGetBufferAddress, NVNbufferAddress, const NVNmemoryPool *p) {
    const pool_t *o = (const pool_t *)p; pc_use(o, 'a', 0, 0);
    if (o->mem && !shp_skip(SHK_ADDR, (uint64_t)(uintptr_t)o->mem, o->size)) gpb_pool_need(o->mem, o->size, "the pool's address");   // (a shader-code pool under DM_VK_PLACE_SHADER_POOLS=0: not)
    return (NVNbufferAddress)o->mem;
}
// Flushed ranges (every game): what the CPU published with nvnMemoryPoolFlushMappedRange, as disjoint [lo, hi) spans sorted by start (touching spans merge), dropped with their pool.
// Until the GPU first uses a texture it has not written it, so storage the game flushed before that first use is the texture's content: tex_init_fill (nvn_mtl.m) fills the new GPU
// texture from it once, as it does for a pool the CPU cannot access. Breath of the Wild copies its precomputed sky scattering tables (System/KSys/sky.skybin: a 256x32x16 RGBA16F 3D
// texture and two 2D ones) into CPU_CACHED pools of their own with memcpy and flushes them (main+0x1257d50); as GPU textures of zeros the sky had no scattered light and came out
// brownish grey instead of blue (GitHub issue #52). Textures the CPU keeps writing after their first use still need the profile's tex_flush_upload / tex_dirty_upload
typedef struct { const uint8_t *lo, *hi; } fl_span;
static fl_span *g_fl; static size_t g_nfl, g_cfl; static pthread_mutex_t g_fl_mu = PTHREAD_MUTEX_INITIALIZER;
static size_t fl_find(const uint8_t *a, int touch) {   // the first span that ends after a (touch: or at a); g_fl_mu held
    size_t l = 0, h = g_nfl;
    while (l < h) { size_t m = (l + h) / 2; if (g_fl[m].hi < a || (!touch && g_fl[m].hi == a)) l = m + 1; else h = m; }
    return l;
}
static void fl_add(const uint8_t *a, uint64_t n) {
    if (!a || !n) return;
    const uint8_t *b = a + n;
    pthread_mutex_lock(&g_fl_mu);
    size_t i = fl_find(a, 1), j = i;
    if (i < g_nfl && g_fl[i].lo <= a && b <= g_fl[i].hi) { pthread_mutex_unlock(&g_fl_mu); return; }   // already covered (a buffer flushed every frame)
    while (j < g_nfl && g_fl[j].lo <= b) { if (g_fl[j].lo < a) a = g_fl[j].lo; if (g_fl[j].hi > b) b = g_fl[j].hi; j++; }   // spans i .. j-1 overlap or touch [a, b): merged into one
    if (i == j) {
        if (g_nfl == g_cfl && !(g_fl = realloc(g_fl, (g_cfl = g_cfl ? 2 * g_cfl : 256) * sizeof *g_fl))) die("flushed range allocation failed");
        memmove(g_fl + i + 1, g_fl + i, (g_nfl - i) * sizeof *g_fl); g_nfl++;
    } else if (j > i + 1) { memmove(g_fl + i + 1, g_fl + j, (g_nfl - j) * sizeof *g_fl); g_nfl -= j - i - 1; }
    g_fl[i] = (fl_span){a, b};
    pthread_mutex_unlock(&g_fl_mu);
}
static void fl_drop(const uint8_t *a, uint64_t n) {   // a pool goes: its part of every span (spans of neighbouring pools may have merged with it)
    const uint8_t *b = a + n;
    pthread_mutex_lock(&g_fl_mu);
    for (size_t i = fl_find(a, 0); i < g_nfl && g_fl[i].lo < b;) {
        fl_span s = g_fl[i];
        if (s.lo < a && s.hi > b) {   // the pool lies inside the span: split it
            if (g_nfl == g_cfl && !(g_fl = realloc(g_fl, (g_cfl = 2 * g_cfl) * sizeof *g_fl))) die("flushed range allocation failed");
            memmove(g_fl + i + 2, g_fl + i + 1, (g_nfl - i - 1) * sizeof *g_fl); g_nfl++;
            g_fl[i].hi = a; g_fl[i + 1] = (fl_span){b, s.hi}; break;
        }
        if (s.lo < a) { g_fl[i].hi = a; i++; }
        else if (s.hi > b) { g_fl[i].lo = b; break; }
        else { memmove(g_fl + i, g_fl + i + 1, (g_nfl - i - 1) * sizeof *g_fl); g_nfl--; }
    }
    pthread_mutex_unlock(&g_fl_mu);
}
int nvn_flushed(const void *p, uint64_t n) {   // whether the CPU flushed any of [p, p + n)
    const uint8_t *a = p;
    pthread_mutex_lock(&g_fl_mu);
    size_t i = fl_find(a, 0); int r = i < g_nfl && g_fl[i].lo < a + n;
    pthread_mutex_unlock(&g_fl_mu);
    return r;
}

// Buffer object = pool + offset + size; the GPU address and the CPU mapping are both the pool's host pointer + offset (same convention as MemoryPoolGetBufferAddress)
typedef struct { NVNdevice *dev; const pool_t *pool; int64_t off; uint64_t size; } buf_builder_t;   FITS(buf_builder_t, NVNbufferBuilder);
// Guest ring allocators write offset/size directly at +0x18/+0x20 (issue #723).
// The intervening driver bytes have no host meaning; keep them reserved.
typedef struct { uint32_t magic; const pool_t *pool; uint8_t reserved[8]; int64_t off; uint64_t size; } buf_t; FITS(buf_t, NVNbuffer);
_Static_assert(offsetof(buf_t, off) == 0x18, "NVNbuffer guest offset");
_Static_assert(offsetof(buf_t, size) == 0x20, "NVNbuffer guest size");
#define BB(b) ((buf_builder_t *)(b))
#define BF(b) ((const buf_t *)(b))
NVN(nvnBufferBuilderSetDefaults, void, NVNbufferBuilder *b) { NVNdevice *d = BB(b)->dev; memset(b, 0, sizeof(buf_builder_t)); BB(b)->dev = d; }
NVN(nvnBufferBuilderSetDevice, void, NVNbufferBuilder *b, NVNdevice *d) { BB(b)->dev = d; }
NVN(nvnBufferBuilderSetStorage, void, NVNbufferBuilder *b, NVNmemoryPool *p, ptrdiff_t off, size_t n) { BB(b)->pool = (const pool_t *)p; BB(b)->off = off; BB(b)->size = n; }
NVN(nvnBufferInitialize, NVNboolean, NVNbuffer *buf, const NVNbufferBuilder *b) {
    const buf_builder_t *bb = (const buf_builder_t *)b;
    if (!bb->pool || !bb->pool->mem) { LOG("[RED] BufferInitialize: pool has no storage (pool %p flags %#x offset %#llx size %#llx)", (const void *)bb->pool, bb->pool ? bb->pool->flags : 0, (unsigned long long)bb->off, (unsigned long long)bb->size); return 0; }
    // The NVN driver does not check a buffer's range against its pool, and the host's own GPU access never goes by the buffer: it takes an address and a length from the command (gpb_addr resolves it
    // in the pool's memory and reports a range that leaves the pool as its own red line). Breath of the Wild creates a 256 KB buffer over a 144 KB pool for a screen readback that feeds a
    // compressing encoder (when the pause menu opens, and near a save commit): the buffer's one use is a texture-to-buffer copy of the picture's own extent, which lies inside the pool. Not an error by itself: one line.
    if ((uint64_t)bb->off + bb->size > bb->pool->size) ONCE_LOG("BufferInitialize: a buffer reaches past the end of its pool (offset %#llx size %#llx pool %#llx); only an access that leaves the pool is an error, and it is reported where it happens", (unsigned long long)bb->off, (unsigned long long)bb->size, (unsigned long long)bb->pool->size);
    *(buf_t *)buf = (buf_t){.magic = MAGIC('B', 'U', 'F', 0), .pool = bb->pool, .off = bb->off, .size = bb->size};
    if (bb->size > 0 && bb->off >= 0 && (uint64_t)bb->off < bb->pool->size &&
        !(bb->pool->flags & NVN_MEMORY_POOL_FLAGS_VIRTUAL)) {
        uint64_t room = bb->pool->size - (uint64_t)bb->off;
        uint64_t blen = bb->size < room ? bb->size : room;
        vka_mem_bounds_insert((uint64_t)(uintptr_t)buf,
                              (uint64_t)(uintptr_t)(bb->pool->mem + bb->off),
                              blen,
                              (uint64_t)(uintptr_t)bb->pool->mem);
    }
    pc_use(bb->pool, 'b', bb->off, bb->size); if (!shp_skip(SHK_BUFOBJ, (uint64_t)(uintptr_t)(bb->pool->mem + bb->off), bb->size)) gpb_pool_need(bb->pool->mem + bb->off, bb->size, "a buffer");   // the GPU reaches a buffer by its address (Shader-code pools: by a command naming it)
    OLOG("BufferInitialize %p pool=%p off=%#llx size=%#llx", (void *)buf, (const void *)bb->pool, (unsigned long long)bb->off, (unsigned long long)bb->size);
    return 1;
}
NVN(nvnBufferFinalize, void, NVNbuffer *buf) {
    if (!buf) return;
    if (BF(buf)->magic == MAGIC('B', 'U', 'F', 0))
        vka_mem_bounds_remove((uint64_t)(uintptr_t)buf);
    ((buf_t *)buf)->magic = 0;
}
NVN(nvnBufferSetDebugLabel, void, NVNbuffer *buf, const char *s) { (void)buf; (void)s; }
NVN(nvnBufferGetAddress, NVNbufferAddress, const NVNbuffer *buf) { if (!shp_skip(SHK_BUFOBJ, (uint64_t)(uintptr_t)(BF(buf)->pool->mem + BF(buf)->off), BF(buf)->size)) gpb_pool_need(BF(buf)->pool->mem + BF(buf)->off, BF(buf)->size, "a buffer's address"); return (NVNbufferAddress)(BF(buf)->pool->mem + BF(buf)->off); }   // (again here: a virtual pool's storage may have moved since the buffer was made)
// A buffer or pool the CPU has no access to (NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS) maps to NULL, as in NVN, though the host's storage is CPU memory: EA SPORTS FC 27's Frostbite
// renderer takes a buffer's GPU address as GetAddress + (its data pointer − Map), with a null data pointer for such a buffer (OpcodeCopySubresource), so a real pointer made the
// copy's destination address 0 (FATAL buffer copy address is in no memory pool)
NVN(nvnBufferMap, void *, const NVNbuffer *buf) { return BF(buf)->pool->flags & NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS ? NULL : BF(buf)->pool->mem + BF(buf)->off; }
NVN(nvnBufferGetSize, size_t, const NVNbuffer *buf) { return (size_t)BF(buf)->size; }
NVN(nvnBufferGetMemoryPool, NVNmemoryPool *, const NVNbuffer *buf) { return (NVNmemoryPool *)BF(buf)->pool; }
NVN(nvnBufferGetMemoryOffset, ptrdiff_t, const NVNbuffer *buf) { return (ptrdiff_t)BF(buf)->off; }
NVN(nvnBufferFlushMappedRange, void, const NVNbuffer *buf, ptrdiff_t off, size_t n) { (void)buf; (void)off; (void)n; }        // unified memory: nothing to flush
NVN(nvnBufferInvalidateMappedRange, void, const NVNbuffer *buf, ptrdiff_t off, size_t n) { (void)buf; (void)off; (void)n; }

// Memory pool queries
NVN(nvnMemoryPoolGetFlags, NVNmemoryPoolFlags, const NVNmemoryPool *p) { return (NVNmemoryPoolFlags)((const pool_t *)p)->flags; }
NVN(nvnMemoryPoolMap, void *, const NVNmemoryPool *p) { return ((const pool_t *)p)->flags & NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS ? NULL : ((const pool_t *)p)->mem; }   // NULL without CPU access (nvnBufferMap)
NVN(nvnMemoryPoolGetSize, size_t, const NVNmemoryPool *p) { return (size_t)((const pool_t *)p)->size; }
NVN(nvnMemoryPoolInvalidateMappedRange, void, const NVNmemoryPool *p, ptrdiff_t off, size_t n) { (void)p; (void)off; (void)n; }
NVN(nvnMemoryPoolSetDebugLabel, void, NVNmemoryPool *p, const char *s) { (void)p; (void)s; }
// Builder and pool queries
NVN(nvnBufferBuilderGetSize, size_t, const NVNbufferBuilder *b) { return (size_t)((const buf_builder_t *)b)->size; }
NVN(nvnBufferBuilderGetMemoryOffset, ptrdiff_t, const NVNbufferBuilder *b) { return (ptrdiff_t)((const buf_builder_t *)b)->off; }
// The storage set with SetStorage (EA SPORTS FC 27's Frostbite renderer reads it back from its texture builders before it initializes the textures). The pool getters return the
// pool's address, as nvnTextureGetMemoryPool does; the header the prototypes come from declares the builders' by value, so they get no signature check
NVN_NOPROTO(nvnBufferBuilderGetMemoryPool, NVNmemoryPool *, const NVNbufferBuilder *b) { return (NVNmemoryPool *)((const buf_builder_t *)b)->pool; }
