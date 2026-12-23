// Virtual and sparse memory pools: MapVirtual, the page table, the sparse API the replay reads, nvn_host_readable
#include "nvn_internal.h"
// Virtual pool (flags 0x200): a GPU address range with no storage; MapVirtual maps pages of physical pools into it. A request is 0x28 bytes: {physical pool, physical offset, virtual offset, size, storage class}.
// Host approach: if every request can be described by one "base" (same physical pool, same physical offset - virtual offset), the virtual pool's storage points straight at that memory of the physical pool -- the same semantics as one set of physical pages on the real device,
//   and buffer addresses / Metal buffer lookups land on the block the physical pool already registered. SMBW has a single 128 MB virtual pool, mapped whole by one request onto one physical pool at offset 0.
//   Inconsistent mappings (true sparse) are not implemented: reported red, returns failure. It used to always fail: the game treated the pool as unusable, a buffer later carved from it got a null pool, and MemoryPoolGetFlags read NULL+4 and crashed
typedef struct { NVNmemoryPool *phys; int64_t poff, voff; uint64_t size; int32_t storage_class, _pad; } map_req;
_Static_assert(sizeof(map_req) == 0x28, "NVNmappingRequest");
// True sparse virtual pools (Monster Hunter Rise: RE Engine's GPU heap is one 64 GB virtual pool, built from separately allocated 4 MB physical pools mapped at offsets of their own; boot maps 45 of them
// over the first 180 MB). A virtual pool larger than the whole application pool cannot be one alias of a physical pool, so at Initialize it gets an address range of its own (reserved, inaccessible),
// and its mappings are kept in a page table (below). No page is aliased into that range (vpool_map): it stays inaccessible, and the host and the replay read a mapped
// page through the table (nvn_sparse_copy, nvn_sparse_run). The reservation is the pool's size, at most 64 GB.
// NVN maps at 4 KB, the host aliases at its 16 KB page: a request that is not 16 KB aligned (Monster Hunter Rise's ASTC 6x6 textures, whose mip tail starts 0x81000 into the texture),
// or one beyond the reservation, cannot be aliased. So every request is also kept in a page table at 4 KB (the physical memory behind each virtual page, and the mapping generation
// that set it), and the host reads textures of a sparse pool through it (nvn_sparse_copy): such a texture is uploaded from what the table points at, with unmapped pages read as 0,
// and uploaded again only when a mapping in its range changes or the CPU writes a physical page behind it (nvn_sparse_since; the physical pools are dirty-tracked). The game fills
// its sparse textures (flag 0x20, 32 GB into the pool) that way: it writes the tiles on the CPU into 4 MB physical pools, then maps them; no GPU copy writes them
// Every virtual pool gets that range at Initialize, since the game may create its textures and buffers before mapping anything; its first mapping request then decides (MapVirtual):
// one that maps the whole pool from offset 0 keeps the alias above (Mario's pool: the range is given back, and no object of the pool came before it), anything else makes the pool
// sparse. OCTOPATH TRAVELER (Unreal Engine 4) gives each streamed texture a virtual pool of its own (0x20000 to 0x560000 bytes, flags 0x2a1), creates the texture in it, maps its mip
// tail from a 4 MB physical pool and later the higher mips from other pages of it, after writing their texels there on the CPU: aliased, the texture had no storage (created before any
// mapping) and the later mappings were refused (`[RED] MapVirtual: non-contiguous mapping`). A pool larger than the application pool is sparse from the start
enum { VPT_LEAF = 512 };   // a page-table leaf covers 2 MB
typedef struct { const uint8_t *phys; uint64_t gen; } vpte;
struct vpool { const pool_t *pool; uint8_t *base; uint64_t len, size, top; vpte **pt; };   // len: reserved; size: the pool's; top: highest mapped end so far (logged per 128 MB)
static struct vpool **g_vp; static int g_nvp, g_cvp;   // the pools with a range of their own, under g_vp_mu
static pthread_mutex_t g_vp_mu = PTHREAD_MUTEX_INITIALIZER;
static _Atomic int g_vp_count;   // lock-free sparse pool count for fast-path lookups
static _Atomic uint64_t g_vp_gen;   // bumped per mapping request
static struct vpool *vpool_of(const pool_t *o) { return o->vp; }
uint8_t *vpool_reserve(pool_t *o) {   // → the reserved range, or NULL
    if (!(o->flags & 0x200)) return NULL;
    uint64_t len = o->size < (64ull << 30) ? o->size : 64ull << 30;
    len = (len + (uint64_t)getpagesize() - 1) & ~((uint64_t)getpagesize() - 1);
    void *a = mmap(NULL, len, PROT_NONE, MAP_ANON | MAP_PRIVATE, -1, 0);
    if (a == MAP_FAILED) { LOG("[RED] virtual pool %p: cannot reserve %#llx bytes of address space (errno %d)", (const void *)o, (unsigned long long)len, errno); return NULL; }
    struct vpool *v = calloc(1, sizeof *v);
    if (!v || !(v->pt = calloc((o->size + (2u << 20) - 1) >> 21, sizeof *v->pt))) die("sparse pool allocation failed");
    v->pool = o; v->base = a; v->len = len; v->size = o->size;
    pthread_mutex_lock(&g_vp_mu);
    if (g_nvp == g_cvp && !(g_vp = realloc(g_vp, (g_cvp = g_cvp ? 2 * g_cvp : 64) * sizeof *g_vp))) die("sparse pool table allocation failed");
    int at = g_nvp; while (at > 0 && g_vp[at - 1]->base > v->base) at--;   // (kept sorted by base: vpool_at's binary search)
    memmove(&g_vp[at + 1], &g_vp[at], (size_t)(g_nvp - at) * sizeof *g_vp); g_vp[at] = v; g_nvp++; atomic_store_explicit(&g_vp_count, g_nvp, memory_order_release); o->vp = v;   // g_vp_count
    o->vmode = o->size > DM_GAME_APP_POOL ? 2 : 0;
    pthread_mutex_unlock(&g_vp_mu);
    if (o->vmode == 2) LOG("[nvn] virtual pool %p (%#llx bytes, flags %#x): sparse, own address range %p+%#llx, physical pages are remapped into it", (const void *)o, (unsigned long long)o->size, o->flags, a, (unsigned long long)len);
    return a;
}
static void vpool_drop(pool_t *o) {   // caller holds g_vp_mu
    struct vpool *v = o->vp; if (!v) return;
    munmap(v->base, v->len);
    for (uint64_t l = 0; l < (v->size + (2u << 20) - 1) >> 21; l++) free(v->pt[l]);
    for (int i = 0; i < g_nvp; i++) if (g_vp[i] == v) { memmove(&g_vp[i], &g_vp[i + 1], (size_t)(g_nvp - 1 - i) * sizeof *g_vp); g_nvp--; break; }
    // invalidate gmem_map/caches on virtual-pool drop and update lock-free sparse pool count
    atomic_store_explicit(&g_vp_count, g_nvp, memory_order_release);
    // Only a sparse pool's drop moves the generation: a pool still in mode 0 (dropped at its first mapping when it becomes an alias, or finalized unmapped) never got
    // page-table leaves (vpool_map runs only in mode 2), so no table or cache built from them changes; and the Mac renderer reads nvn_sparse_gen() != 0 as "a sparse
    // mapping exists" (nvn_mtl.m vbuf_unaligned), which an aliased pool such as Super Mario Bros. Wonder's must not turn on
    if (o->vmode == 2) atomic_fetch_add(&g_vp_gen, 1);

    free(v->pt); free(v); o->vp = NULL;
}
void vpool_release(pool_t *o) { pthread_mutex_lock(&g_vp_mu); vpool_drop(o); pthread_mutex_unlock(&g_vp_mu); }
// Page table of a sparse pool (see above). Caller holds g_vp_mu
static const vpte *vpt_get(const struct vpool *v, uint64_t o) { const vpte *l = v->pt[o >> 21]; return l ? &l[(o >> 12) & (VPT_LEAF - 1)] : NULL; }
static void vpt_set(struct vpool *v, uint64_t voff, uint64_t size, const uint8_t *phys) {
    uint64_t gen = atomic_fetch_add(&g_vp_gen, 1) + 1;
    for (uint64_t o = 0; o < size; o += 0x1000) {
        vpte **l = &v->pt[(voff + o) >> 21];
        if (!*l && !phys) continue;   // never mapped: stays unmapped
        if (!*l && !(*l = calloc(VPT_LEAF, sizeof **l))) die("sparse pool page table allocation failed");
        (*l)[((voff + o) >> 12) & (VPT_LEAF - 1)] = (vpte){phys ? phys + o : NULL, gen};
    }
}
static int vpool_map(struct vpool *v, const map_req *r) {   // caller holds g_vp_mu; → 0 on failure
    uint64_t pg = (uint64_t)getpagesize();
    if (r->voff < 0 || (uint64_t)r->voff + r->size > v->size) { LOG("[RED] virtual pool %p: request at %#llx+%#llx is beyond the pool's %#llx", (const void *)v->pool, (unsigned long long)r->voff, (unsigned long long)r->size, (unsigned long long)v->size); return 0; }
    if (((uint64_t)r->voff | r->size | (uint64_t)r->poff) & 0xFFF) { LOG("[RED] virtual pool %p: request %#llx+%#llx (physical offset %#llx) is not 4 KB aligned", (const void *)v->pool, (unsigned long long)r->voff, (unsigned long long)r->size, (unsigned long long)r->poff); return 0; }
    const pool_t *ph = (const pool_t *)r->phys;
    if (ph && (!ph->mem || r->poff < 0 || (uint64_t)r->poff + r->size > ph->size)) { LOG("[RED] virtual pool %p: physical pool %p (%#llx bytes, storage %p) cannot supply %#llx+%#llx", (const void *)v->pool, (const void *)ph, (unsigned long long)ph->size, (void *)ph->mem, (unsigned long long)r->poff, (unsigned long long)r->size); return 0; }
    vpt_set(v, (uint64_t)r->voff, r->size, ph ? ph->mem + r->poff : NULL);
    uintptr_t to = (uintptr_t)(v->base + r->voff);
    // Not aliased (see above): only textures read through the page table see it; the GPU cannot address it directly
    if ((uint64_t)r->voff + r->size > v->len || ((uintptr_t)to | r->size | (uint64_t)r->voff) & (pg - 1) || (ph && (((uintptr_t)ph->mem + (uintptr_t)r->poff) & (pg - 1)))) {
        static _Atomic uint64_t n; if (!atomic_fetch_add(&n, 1)) LOG("[nvn] virtual pool %p: a request %s (%s %#llx+%#llx) is kept in the page table only: textures read it, the GPU cannot address it (later cases are not logged)",
                                                                   (const void *)v->pool, (uint64_t)r->voff + r->size > v->len ? "beyond the reservation" : "not aligned to the host page", r->phys ? "map" : "unmap", (unsigned long long)r->voff, (unsigned long long)r->size);
        return 1;
    }
    if (!r->phys) return 1;   // unmap: the page table alone (no page of the range was aliased, it is still inaccessible)
    uintptr_t from = (uintptr_t)ph->mem + (uintptr_t)r->poff;
    (void)from; { static _Atomic int once; if (!atomic_exchange(&once, 1)) LOG("[RED] virtual pool %p: aliasing physical pool pages is not yet on Android (memfd / placed Vulkan memory, peanuts-docs/development/android/PORTING.md)", (const void *)v->pool); }
    return 1;
}
NVN(nvnMemoryPoolMapVirtual, NVNboolean, NVNmemoryPool *p, int n, const NVNmappingRequest *rq) {
    pool_t *o = (pool_t *)p; const map_req *r = (const map_req *)rq;
    pthread_mutex_lock(&g_vp_mu);
    if (o->vp && o->vmode == 0 && n > 0) {   // the first mapping decides (see the sparse pools above)
        if (r[0].phys && r[0].voff == 0 && r[0].size == o->size) { vpool_drop(o); o->mem = NULL; o->vmode = 1; }
        else o->vmode = 2;
    }
    struct vpool *v = o->vmode == 2 ? vpool_of(o) : NULL; int ok = 1;
    for (int i = 0; v && i < n && ok; i++) ok = vpool_map(v, &r[i]);
    pthread_mutex_unlock(&g_vp_mu);
    for (int i = 0; i < n; i++) if (r[i].phys) pn_nvn_pool_used((const pool_t *)r[i].phys, PnNvnPoolUse_Mapping, r[i].poff, r[i].size);   // (requested: counted whether or not they succeed)
    for (int i = 0; i < n; i++) if (r[i].phys && ((const pool_t *)r[i].phys)->mem) shp_bind(SHK_MAP, (uint64_t)(uintptr_t)((const pool_t *)r[i].phys)->mem + r[i].poff, r[i].size);   // (Shader-code pools: a data use)
    if (v) return (NVNboolean)ok;
    for (int i = 0; i < n; i++) {
        const pool_t *ph = (const pool_t *)r[i].phys;
        if (!ph) continue;   // Unmapping (null physical pool): the host keeps the storage as is
        if (!ph->mem) { LOG("[RED] MapVirtual: physical pool %p has no storage", (const void *)ph); return 0; }
        uint8_t *base = ph->mem + r[i].poff - r[i].voff;
        if (r[i].voff < 0 || (uint64_t)r[i].voff + r[i].size > o->size || (uint64_t)r[i].poff + r[i].size > ph->size) { LOG("[RED] MapVirtual: request out of range (virtual %#llx+%#llx / pool %#llx, physical %#llx / pool %#llx)", (unsigned long long)r[i].voff, (unsigned long long)r[i].size, (unsigned long long)o->size, (unsigned long long)r[i].poff, (unsigned long long)ph->size); return 0; }
        if (o->mem && o->mem != base) { LOG("[RED] MapVirtual: non-contiguous mapping (true sparse) not implemented: virtual pool %p already maps to %p, this request wants %p", (void *)o, (void *)o->mem, (void *)base); return 0; }
        if (!o->mem) LOG("[nvn] MapVirtual: the storage of virtual pool %p (%#llx bytes) points at physical pool %p + %#llx", (void *)o, (unsigned long long)o->size, (const void *)ph, (unsigned long long)(r[i].poff - r[i].voff));
        o->mem = base;
    }
    return 1;
}
// Whether the host can read n bytes in place at a guest address (frame capture hashes and copies them there, vka_capture.c cap_enc_addr): not where the range
// touches a virtual pool's reserved range, which stays inaccessible whatever the page table maps (see the sparse pools above)
int nvn_host_readable(uint64_t a, uint64_t n) {
    int ok = 1; pthread_mutex_lock(&g_vp_mu);
    for (int k = 0; k < g_nvp && ok; k++) { uint64_t lo = (uint64_t)(uintptr_t)g_vp[k]->base; ok = a + n <= lo || a >= lo + g_vp[k]->len; }
    pthread_mutex_unlock(&g_vp_mu); return ok;
}
// Textures of a sparse pool, read through its page table (see the sparse pools above): whether a pool is one, a copy of a texture's bytes (unmapped pages read as 0; → bytes not mapped),
// whether its content may have changed since an upload (a mapping in its range newer than gen, or a physical page behind it written after the dirty-page stamp), and the write
// protection of the physical pages behind it (taken before an upload, as for any packaged texture)
// The pool is found by address among the live sparse pools (g_vp, sorted by base), never through the pool object: a texture keeps its pool's pointer, and the game may finalize the
// pool and reuse its memory while the texture is still registered (Mario Kart World on the phone, m18: vka_tex_prepare wrote a stale texture ID of a finalized pool, and its vp was
// the game's new bytes, 0xdb6db6db6db0ff06: SIGSEGV in vpool_at). A finalized pool's range reads as unmapped (zeros), or as the pages of a newer pool reserved at the same address.
// Only the reserved ranges [base, base+len) are disjoint; an address past its pool's reservation (len < size: iOS reserves at most 1 GB) is matched by pool pointer, compared, never read
static struct vpool *vpool_at(const void *pool, uint64_t a) {   // caller holds g_vp_mu
    int lo = 0, hi = g_nvp;
    while (lo < hi) { int m = (lo + hi) / 2; if ((uint64_t)(uintptr_t)g_vp[m]->base <= a) lo = m + 1; else hi = m; }   // the last pool based at or below a
    struct vpool *v = lo ? g_vp[lo - 1] : NULL, *hit = v && a < (uint64_t)(uintptr_t)v->base + v->len && a < (uint64_t)(uintptr_t)v->base + v->size ? v : NULL;
    if (hit && (const void *)hit->pool == pool) return hit;
    for (int k = 0; k < g_nvp; k++) { v = g_vp[k]; if ((const void *)v->pool == pool && a >= (uint64_t)(uintptr_t)v->base && a < (uint64_t)(uintptr_t)v->base + v->size) return v; }
    return hit;   // (a stale pool pointer: the live pool reserved at a, if any)
}
int nvn_sparse_pool(const void *pool) { return pool && ((const pool_t *)pool)->vp; }   // no lock: set at Initialize, cleared at the first mapping (an aliased pool) or Finalize; called per texture lookup
uint64_t nvn_sparse_gen(void) { return atomic_load(&g_vp_gen); }
// lock-free sparse pool check, contiguous physical range lookup, and clipped run enumeration for Vulkan gmem_map
int nvn_sparse_has(void) { return atomic_load_explicit(&g_vp_count, memory_order_acquire) > 0; }
uint64_t nvn_sparse_run(uint64_t a, uint64_t n, uint64_t *physical) {
    if (!nvn_sparse_has() || !n) return 0;
    pthread_mutex_lock(&g_vp_mu);
    struct vpool *v = vpool_at(NULL, a);
    uint64_t run = 0;
    if (v) {
        uint64_t offset = a - (uint64_t)(uintptr_t)v->base;
        uint64_t cap = v->len < v->size ? v->len : v->size;
        uint64_t limit = offset < cap ? cap - offset : 0;
        if (n > limit) n = limit;
        while (run < n) {
            uint64_t page_off = (offset + run) & 0xfff;
            const vpte *entry = vpt_get(v, offset + run);
            if (!entry || !entry->phys) break;
            uint64_t ptr = (uint64_t)(uintptr_t)entry->phys + page_off;
            if (!run) *physical = ptr;
            else if (ptr != *physical + run) break;
            uint64_t bytes = 0x1000 - page_off;
            run += bytes < n - run ? bytes : n - run;
        }
    }
    pthread_mutex_unlock(&g_vp_mu);
    return run;
}
int nvn_sparse_runs(uint64_t *vlo, uint64_t *vhi, uint64_t *plo, int max) {
    if (!nvn_sparse_has() || max <= 0) return 0;
    pthread_mutex_lock(&g_vp_mu);
    int out = 0;
    for (int i = 0; i < g_nvp && out < max; i++) {
        const struct vpool *v = g_vp[i];
        if (!v || !v->pt || !v->base) continue;
        uint64_t base = (uint64_t)(uintptr_t)v->base;
        uint64_t cap = (v->len < v->size ? v->len : v->size) & ~(uint64_t)0xfff;
        uint64_t nleaf = (cap + (2u << 20) - 1) >> 21;
        uint64_t r_vlo = 0, r_vhi = 0, r_plo = 0;
        for (uint64_t l = 0; l < nleaf && out < max; l++) {
            const vpte *leaf = v->pt[l];
            if (!leaf) {
                if (r_vhi > r_vlo) { vlo[out] = r_vlo; vhi[out] = r_vhi; plo[out] = r_plo; out++; r_vlo = r_vhi = r_plo = 0; }
                continue;
            }
            uint64_t rem_pages = (cap - (l << 21)) >> 12;
            uint64_t pend = rem_pages < VPT_LEAF ? rem_pages : VPT_LEAF;
            for (uint64_t p = 0; p < pend && out < max; p++) {
                const uint8_t *ph = leaf[p].phys;
                uint64_t va = base + (l << 21) + (p << 12);
                if (ph) {
                    uint64_t pa = (uint64_t)(uintptr_t)ph;
                    if (r_vhi > r_vlo && va == r_vhi && pa == r_plo + (r_vhi - r_vlo)) {
                        r_vhi += 0x1000;
                    } else {
                        if (r_vhi > r_vlo) { vlo[out] = r_vlo; vhi[out] = r_vhi; plo[out] = r_plo; out++; }
                        if (out < max) { r_vlo = va; r_vhi = va + 0x1000; r_plo = pa; }
                    }
                } else if (r_vhi > r_vlo) {
                    vlo[out] = r_vlo; vhi[out] = r_vhi; plo[out] = r_plo; out++; r_vlo = r_vhi = r_plo = 0;
                }
            }
        }
        if (r_vhi > r_vlo && out < max) { vlo[out] = r_vlo; vhi[out] = r_vhi; plo[out] = r_plo; out++; }
    }
    pthread_mutex_unlock(&g_vp_mu);
    return out;
}

uint64_t nvn_sparse_copy(const void *pool, void *dst, uint64_t a, uint64_t n) {
    pthread_mutex_lock(&g_vp_mu); struct vpool *v = vpool_at(pool, a); uint64_t miss = 0;
    if (!v) { pthread_mutex_unlock(&g_vp_mu); memset(dst, 0, n); return n; }
    for (uint64_t p = 0, o = a - (uint64_t)(uintptr_t)v->base; p < n;) {
        uint64_t at = o + p, k = 0x1000 - (at & 0xFFF); if (k > n - p) k = n - p;
        const vpte *e = at < v->size ? vpt_get(v, at) : NULL;
        if (e && e->phys) memcpy((uint8_t *)dst + p, e->phys + (at & 0xFFF), k); else { memset((uint8_t *)dst + p, 0, k); miss += k; }
        p += k;
    }
    pthread_mutex_unlock(&g_vp_mu); return miss;
}
// Runs of consecutive physical pages behind [a, a+n): fn on each (nonzero stops the walk and is returned), or 1 at the first page mapped after gen (gen ~0 = do not look)
static int vpt_walk(const void *pool, uint64_t a, uint64_t n, uint64_t gen, int (*fn)(const uint8_t *, uint64_t, uint64_t), uint64_t arg) {
    pthread_mutex_lock(&g_vp_mu); struct vpool *v = vpool_at(pool, a); int r = 0;
    if (!v) { pthread_mutex_unlock(&g_vp_mu); return 1; }
    const uint8_t *rs = NULL, *re = NULL; uint64_t o = a - (uint64_t)(uintptr_t)v->base;
    for (uint64_t at = o & ~0xFFFull; at < o + n && at < v->size && !r; at += 0x1000) {
        const vpte *e = vpt_get(v, at);
        if (!e) { at |= (2u << 20) - 1; at -= 0xFFF; continue; }   // a leaf never mapped: skip its 2 MB
        if (gen != ~0ull && e->gen > gen) { r = 1; break; }
        if (!e->phys) continue;
        if (rs && e->phys == re) { re += 0x1000; continue; }
        if (rs) r = fn(rs, (uint64_t)(re - rs), arg);
        rs = e->phys; re = rs + 0x1000;
    }
    if (!r && rs) r = fn(rs, (uint64_t)(re - rs), arg);
    pthread_mutex_unlock(&g_vp_mu); return r;
}
static int run_written(const uint8_t *p, uint64_t n, uint64_t stamp) { return nvn_dirty_since(p, n, stamp); }
static int run_protect(const uint8_t *p, uint64_t n, uint64_t unused) { (void)unused; nvn_dirty_protect(p, n); return 0; }
int nvn_sparse_since(const void *pool, uint64_t a, uint64_t n, uint64_t gen, uint64_t stamp) { return vpt_walk(pool, a, n, gen, run_written, stamp); }
int nvn_sparse_mapped(const void *pool, uint64_t a, uint64_t n) {   // every page of [a, a+n) has memory behind it
    pthread_mutex_lock(&g_vp_mu); struct vpool *v = vpool_at(pool, a); int ok = v != NULL;
    for (uint64_t o = v ? (a - (uint64_t)(uintptr_t)v->base) & ~0xFFFull : 0, end = v ? a - (uint64_t)(uintptr_t)v->base + n : 0; ok && o < end; o += 0x1000) { const vpte *e = o < v->size ? vpt_get(v, o) : NULL; ok = e && e->phys; }
    pthread_mutex_unlock(&g_vp_mu); return ok;
}
void nvn_sparse_protect(const void *pool, uint64_t a, uint64_t n) { vpt_walk(pool, a, n, ~0ull, run_protect, 0); }
static int run_any(const uint8_t *p, uint64_t n, uint64_t unused) { (void)p; (void)n; (void)unused; return 1; }
int nvn_sparse_any(const void *pool, uint64_t a, uint64_t n) {   // some page of [a, a+n) has memory behind it (leaves never mapped are skipped 2 MB at a time)
    pthread_mutex_lock(&g_vp_mu); int in = vpool_at(pool, a) != NULL; pthread_mutex_unlock(&g_vp_mu);
    return in && vpt_walk(pool, a, n, ~0ull, run_any, 0);
}
