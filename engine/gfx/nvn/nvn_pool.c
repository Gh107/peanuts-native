// NVN memory pools and buffer objects: what the game calls. The live pools and the flushed ranges: crates/rt-memory (live_pools.rs, flushed.rs); the census: crates/rt-nvn/src/memory_pools.rs
#include "nvn_internal.h"
#include "../../include/pn_memory.h"   // pn_mem_pool_*, pn_mem_flushed_*
__attribute__((weak)) void dm_gfx_pool_fileback(const void *mem, uint64_t size, int kind) { (void)mem; (void)size; (void)kind; }   // vka_mem.c (DM_MEM_FILEBACK)
__attribute__((weak)) int vka_mem_bounds_insert(uint64_t handle, uint64_t addr, uint64_t len, uint64_t pool_base) { (void)handle; (void)addr; (void)len; (void)pool_base; return 0; }
__attribute__((weak)) int vka_mem_bounds_remove(uint64_t handle) { (void)handle; return 0; }
static int guest_unmapped(size_t at, uint64_t n) { return dm_guest_unmapped(at, n); }
void pc_log(uint64_t present) { pn_nvn_census_log(present, guest_unmapped); }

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
// The live pools, for the replay (live_pools.rs has the why). A reader of a texture's storage holds nvn_pool_use; Finalize takes it for writing before the pool leaves the table
static pthread_rwlock_t g_pl_use = PTHREAD_RWLOCK_INITIALIZER;
void nvn_pool_use(int on) { if (on) pthread_rwlock_rdlock(&g_pl_use); else pthread_rwlock_unlock(&g_pl_use); }   // (never taken twice by one thread: a waiting writer would block the second)
uint64_t nvn_pool_fin(void) { return pn_mem_pool_gone_count(); }
void nvn_pool_note(const void *p) { pn_mem_pool_note(p); }
uint64_t nvn_pool_live(const void *pool, unsigned *flags, int *sparse) { return pn_mem_pool_live(pool, flags, sparse); }
int nvn_pool_registration_live(const tex_t *t, uint64_t gen) { return pn_mem_pool_registration_live(t->pool, gen, (uintptr_t)t->mem, t->off, t->L.size); }
int nvn_flushed(const void *p, uint64_t n) { return pn_mem_flushed_any((uint64_t)(uintptr_t)p, n); }   // whether the CPU flushed any of [p, p + n)
static void census_setup(void) { pn_nvn_census_on(pn_env_get("DM_NVN_POOLS") != NULL); }
NVN_SHARED(nvnMemoryPoolInitialize, NVNboolean, NVNmemoryPool *p, const NVNmemoryPoolBuilder *b) {
    const pool_builder_t *s = (const pool_builder_t *)b; pool_t *o = (pool_t *)p;
    static pthread_once_t once = PTHREAD_ONCE_INIT; pthread_once(&once, census_setup);
    uint64_t gen = pn_mem_pool_init(o, s->flags, s->mem, s->size);
    if (o->mem && !(o->flags & NVN_MEMORY_POOL_FLAGS_VIRTUAL) && (o->flags & NVN_MEMORY_POOL_FLAGS_SHADER_CODE)) shp_add(o, gen);   // (Shader-code pools)
    if (!o->mem && (o->flags & 0x200)) pn_mem_vp_reserve(o, DM_GAME_APP_POOL);   // a virtual pool's own address range until its first mapping decides (see MapVirtual)
    else if (o->mem) {
        gpb_pool_add(o->mem, o->size);
        // File-backed pools (vka_mem.c, DM_MEM_FILEBACK; shader code by default on Android): kind 1 shader code, 2 a pool that may hold texture storage (not physical, virtual or compressible)
        int fbk = (o->flags & NVN_MEMORY_POOL_FLAGS_SHADER_CODE) ? 1 : !(o->flags & (NVN_MEMORY_POOL_FLAGS_PHYSICAL | NVN_MEMORY_POOL_FLAGS_VIRTUAL | NVN_MEMORY_POOL_FLAGS_COMPRESSIBLE)) ? 2 : 0;
        if (fbk) dm_gfx_pool_fileback(o->mem, o->size, fbk);
        nvn_dirty_add_range(o->mem, o->size); pn_nvn_pool_added(o);
    }
    if (!o->mem && !(o->flags & 0x200)) LOG("[RED] MemoryPoolInitialize: non-virtual pool has no storage flags=%#x size=%#llx", o->flags, o->size);
    if (pn_env_get("DM_NVN_VLOG")) { LOG("[nvn] MemoryPool %p mem=%p size=%#llx flags=%#x", (void *)p, (void *)o->mem, (unsigned long long)o->size, o->flags); void dm_backtrace(uint64_t fp); dm_backtrace((uint64_t)__builtin_frame_address(0)); }
    OLOG("MemoryPool %p mem=%p size=%#llx flags=%#x", (void *)p, (void *)o->mem, o->size, o->flags);
    return 1;
}
NVN_SHARED(nvnMemoryPoolFinalize, void, NVNmemoryPool *p) {
    pool_t *o = (pool_t *)p;
    pthread_rwlock_wrlock(&g_pl_use); bool live = pn_mem_pool_gone(o); pthread_rwlock_unlock(&g_pl_use);
    if (!live && o->magic != MAGIC('P', 'O', 'O', 'L')) return;   // finalized already. (One the game moved to another address is not in the table, and still goes)
    pn_nvn_pool_removed(o); pn_nvn_shp_remove(o);
    if (o->flags & 0x200) pn_mem_vp_release(o);   // A virtual pool's storage is borrowed from a physical pool; do not unregister it
    else if (o->mem) {
        nvn_dirty_remove_range(o->mem, o->size); gpb_pool_del(o->mem, o->size); pn_mem_flushed_drop(o);   // (a new pool may live over the memory already: what goes is this one's)
    }
    pn_nvn_ft_forget_pool(o);   // (a virtual pool with one mapping has textures in the table too)
    gpb_alias_drop_pool(p); o->magic = 0;
}
NVN(nvnMemoryPoolFlushMappedRange, void, const NVNmemoryPool *p, ptrdiff_t off, size_t n) {   // see crates/rt-nvn/src/flushed_textures.rs and crates/rt-memory/src/flushed.rs
    const pool_t *o = (const pool_t *)p;
    if (!o->mem) return;
    if (!(o->flags & 0x200)) pn_mem_flushed_add(o, (uint64_t)(uintptr_t)(o->mem + off), n);
    ft_flush(o->mem + off, n);
}
NVN(nvnMemoryPoolGetBufferAddress, NVNbufferAddress, const NVNmemoryPool *p) {
    const pool_t *o = (const pool_t *)p; pn_nvn_pool_used(o, PnNvnPoolUse_Address, 0, 0);
    if (o->mem && !shp_skip(SHK_ADDR, (uint64_t)(uintptr_t)o->mem, o->size)) gpb_pool_need(o->mem, o->size, "the pool's address");   // (a shader-code pool under DM_VK_PLACE_SHADER_POOLS=0: not)
    return (NVNbufferAddress)o->mem;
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
    pn_nvn_pool_used(bb->pool, PnNvnPoolUse_Buffer, bb->off, bb->size); if (!shp_skip(SHK_BUFOBJ, (uint64_t)(uintptr_t)(bb->pool->mem + bb->off), bb->size)) gpb_pool_need(bb->pool->mem + bb->off, bb->size, "a buffer");   // the GPU reaches a buffer by its address (Shader-code pools: by a command naming it)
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
