// Virtual and sparse memory pools: the game's MapVirtual, and the replay's reads through a pool's page table. What they are and the table: crates/rt-memory/src/virtual_pools.rs
#include "nvn_internal.h"
#include "../../include/pn_memory.h"   // pn_mem_vp_*
NVN(nvnMemoryPoolMapVirtual, NVNboolean, NVNmemoryPool *p, int n, const NVNmappingRequest *rq) {
    pool_t *o = (pool_t *)p; const PnNvnMappingRequest *r = (const PnNvnMappingRequest *)rq;
    PnMemVpMapped mapped = pn_mem_vp_map(o, r, n);
    for (int i = 0; i < n; i++) if (r[i].phys) pn_nvn_pool_used(r[i].phys, PnNvnPoolUse_Mapping, r[i].poff, r[i].size);   // (requested: counted whether or not they succeed)
    for (int i = 0; i < n; i++) if (r[i].phys && r[i].phys->mem) shp_bind(SHK_MAP, (uint64_t)(uintptr_t)r[i].phys->mem + r[i].poff, r[i].size);   // (Shader-code pools: a data use)
    return mapped == PnMemVpMapped_NotSparse ? pn_mem_vp_alias(o, r, n) : mapped == PnMemVpMapped_Mapped;
}
// Whether the host can read n bytes in place at a guest address (frame capture hashes and copies them there, vka_capture.c cap_enc_addr)
int nvn_host_readable(uint64_t a, uint64_t n) { return !pn_mem_vp_touches(a, n); }
// For the replay (vka_mem.c, vka_draw.c, vka_tex.c)
int nvn_sparse_has(void) { return pn_mem_vp_any_pool(); }
uint64_t nvn_sparse_gen(void) { return pn_mem_vp_generation(); }
uint64_t nvn_sparse_run(uint64_t a, uint64_t n, uint64_t *physical) { return pn_mem_vp_run(a, n, physical); }
int nvn_sparse_runs(uint64_t *vlo, uint64_t *vhi, uint64_t *plo, int max) { return pn_mem_vp_runs(vlo, vhi, plo, max); }
uint64_t nvn_sparse_copy(const void *pool, void *dst, uint64_t a, uint64_t n) { return pn_mem_vp_copy(pool, dst, a, n); }
int nvn_sparse_since(const void *pool, uint64_t a, uint64_t n, uint64_t gen, uint64_t stamp) { return pn_mem_vp_since(pool, a, n, gen, stamp, nvn_dirty_since); }
void nvn_sparse_protect(const void *pool, uint64_t a, uint64_t n) { pn_mem_vp_protect(pool, a, n, nvn_dirty_protect); }
int nvn_sparse_mapped(const void *pool, uint64_t a, uint64_t n) { return pn_mem_vp_mapped(pool, a, n); }
int nvn_sparse_any(const void *pool, uint64_t a, uint64_t n) { return pn_mem_vp_any(pool, a, n); }
