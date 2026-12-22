"""Unit tests for NVN virtual-pool buffer helpers:
- nvn_sparse_runs coalescing, holes, physical gaps, 2 MiB leaf boundaries, min(len, size) clipping, max cap, lock-free empty check
(The joins across pools and the merge of the chunk tables: crates/rt-memory/src/pool_parts.rs and guest.rs.)
"""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HLE_NVN = ROOT / 'engine/gfx/nvn/nvn_vpool.c'

SPARSE_HARNESS_HEAD = r'''
#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { VPT_LEAF = 512 };
typedef struct { const uint8_t *phys; uint64_t gen; } vpte;
struct vpool { const void *pool; uint8_t *base; uint64_t len, size, top; vpte **pt; };
static struct vpool **g_vp;
static int g_nvp;
static pthread_mutex_t g_vp_mu = PTHREAD_MUTEX_INITIALIZER;
static _Atomic int g_vp_count;

static struct vpool *vpool_at(const void *pool, uint64_t a) {
    (void)pool;
    for (int i = 0; i < g_nvp; i++) {
        struct vpool *v = g_vp[i];
        uint64_t base = (uint64_t)(uintptr_t)v->base;
        uint64_t cap = v->len < v->size ? v->len : v->size;
        if (a >= base && a < base + cap) return v;
    }
    return NULL;
}
static const vpte *vpt_get(const struct vpool *v, uint64_t off) {
    uint64_t l = off >> 21, p = (off >> 12) & (VPT_LEAF - 1);
    return v->pt && v->pt[l] ? &v->pt[l][p] : NULL;
}
'''

SPARSE_HARNESS_MAIN = r'''
static struct vpool make_pool(uint64_t base, uint64_t len, uint64_t size) {
    uint64_t nleaf = (size + (2u << 20) - 1) >> 21;
    struct vpool v = {0};
    v.base = (uint8_t *)(uintptr_t)base;
    v.len = len;
    v.size = size;
    v.pt = calloc((size_t)nleaf, sizeof(vpte *));
    assert(v.pt);
    return v;
}
static void map_pages(struct vpool *v, uint64_t voff, uint64_t phys, uint64_t npages) {
    for (uint64_t i = 0; i < npages; i++) {
        uint64_t off = voff + (i << 12);
        uint64_t l = off >> 21, p = (off >> 12) & (VPT_LEAF - 1);
        if (!v->pt[l]) { v->pt[l] = calloc(VPT_LEAF, sizeof(vpte)); assert(v->pt[l]); }
        v->pt[l][p].phys = (const uint8_t *)(uintptr_t)(phys + (i << 12));
    }
}
static void free_pool(struct vpool *v) {
    uint64_t nleaf = (v->size + (2u << 20) - 1) >> 21;
    for (uint64_t l = 0; l < nleaf; l++) free(v->pt[l]);
    free(v->pt);
}

int main(void) {
    uint64_t vlo[16], vhi[16], plo[16], phys = 0;

    // 1. Lock-free empty check: g_vp_count == 0 -> returns 0 without touching g_vp
    g_vp = NULL; g_nvp = 0; atomic_store(&g_vp_count, 0);
    assert(nvn_sparse_has() == 0);
    assert(nvn_sparse_runs(vlo, vhi, plo, 16) == 0);
    assert(nvn_sparse_run(0x10000000ull, 0x4000, &phys) == 0);

    // 2. Coalescing across 2 MiB leaf boundary, splitting on holes and physical gaps,
    //    and clipping to min(v->len, v->size) when len < size
    uint64_t base = 0x6200000000ull;
    struct vpool vp = make_pool(base, (4ull << 20) + 0x2000, 6ull << 20);
    // Run 0: [2 MiB - 8 KiB, 2 MiB + 12 KiB) -> contiguous across 2 MiB leaf boundary (5 pages)
    map_pages(&vp, (2ull << 20) - 0x2000, 0x4800000000ull, 5);
    // Hole at 2 MiB + 12 KiB (1 page), then Run 1: [2 MiB + 16 KiB, 2 MiB + 24 KiB) -> 2 pages
    map_pages(&vp, (2ull << 20) + 0x4000, 0x4800006000ull, 2);
    // Adjacent VA [2 MiB + 24 KiB, 2 MiB + 32 KiB) with physical gap -> Run 2
    map_pages(&vp, (2ull << 20) + 0x6000, 0x4900000000ull, 2);
    // Run 3 straddles v->len = 4 MiB + 8 KiB: map 4 pages starting at 4 MiB -> clipped to 2 pages
    map_pages(&vp, (4ull << 20), 0x4a00000000ull, 4);
    // Pages completely past v->len (at 5 MiB): must not appear
    map_pages(&vp, (5ull << 20), 0x4b00000000ull, 2);

    struct vpool *arr[1] = {&vp};
    g_vp = arr; g_nvp = 1; atomic_store(&g_vp_count, 1);
    assert(nvn_sparse_has() == 1);

    int n = nvn_sparse_runs(vlo, vhi, plo, 16);
    assert(n == 4);
    assert(vlo[0] == base + (2ull << 20) - 0x2000 && vhi[0] == base + (2ull << 20) + 0x3000 && plo[0] == 0x4800000000ull);
    assert(vlo[1] == base + (2ull << 20) + 0x4000 && vhi[1] == base + (2ull << 20) + 0x6000 && plo[1] == 0x4800006000ull);
    assert(vlo[2] == base + (2ull << 20) + 0x6000 && vhi[2] == base + (2ull << 20) + 0x8000 && plo[2] == 0x4900000000ull);
    assert(vlo[3] == base + (4ull << 20) && vhi[3] == base + (4ull << 20) + 0x2000 && plo[3] == 0x4a00000000ull);

    // 3. nvn_sparse_run also clips to min(v->len, v->size)
    uint64_t r = nvn_sparse_run(base + (4ull << 20), 0x10000, &phys);
    assert(r == 0x2000 && phys == 0x4a00000000ull);

    // 4. max cap honored strictly
    int ncap = nvn_sparse_runs(vlo, vhi, plo, 2);
    assert(ncap == 2);
    assert(vlo[0] == base + (2ull << 20) - 0x2000 && vlo[1] == base + (2ull << 20) + 0x4000);

    // 5. size < len also clips to size
    vp.len = 6ull << 20; vp.size = (2ull << 20) + 0x1000;
    int nsz = nvn_sparse_runs(vlo, vhi, plo, 16);
    assert(nsz == 1);
    assert(vlo[0] == base + (2ull << 20) - 0x2000 && vhi[0] == base + (2ull << 20) + 0x1000);

    free_pool(&vp);
    return 0;
}
'''

# nvn_host_readable against what the kernel can read: a virtual pool's reserved range is PROT_NONE (vpool_reserve) and no page is aliased into it, so
# frame capture, which hashes and copies a record's memory in place, must not take any range that touches it, mapped in the page table or not
READABLE_HARNESS = r'''
#include <assert.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>
typedef struct pool pool_t;
%(enum)s
typedef struct { const uint8_t *phys; uint64_t gen; } vpte;
%(struct)s
static struct vpool **g_vp;
static int g_nvp;
static pthread_mutex_t g_vp_mu = PTHREAD_MUTEX_INITIALIZER;
%(fn)s
static int kernel_reads(const void *p, size_t n) {   // write() from p fails with EFAULT where the process cannot read
    int fd[2]; assert(!pipe(fd)); ssize_t r = write(fd[1], p, n); close(fd[0]); close(fd[1]); return r == (ssize_t)n;
}
int main(void) {
    size_t pg = (size_t)sysconf(_SC_PAGESIZE);
    uint8_t *m = mmap(NULL, 4 * pg, PROT_READ | PROT_WRITE, MAP_ANONYMOUS | MAP_PRIVATE, -1, 0); assert(m != MAP_FAILED);
    assert(mmap(m + pg, 2 * pg, PROT_NONE, MAP_ANONYMOUS | MAP_PRIVATE | MAP_FIXED, -1, 0) == m + pg);   // the reservation, as vpool_reserve leaves it
    static uint8_t phys[4096];
    static struct vpool v, *vp = &v; v.base = m + pg; v.len = v.size = 2 * pg;
    vpte *leaf = calloc(VPT_LEAF, sizeof *leaf); v.pt = calloc(1, sizeof *v.pt); assert(leaf && v.pt); v.pt[0] = leaf;
    leaf[0] = (vpte){phys, 1};   // the pool's first 4 KiB mapped to a physical page
    g_vp = &vp; g_nvp = 1;
    struct { const char *what; const uint8_t *a; size_t n; } c[] = {
        {"a mapped page of the sparse pool", m + pg, 16}, {"an unmapped page of the sparse pool", m + 2 * pg, 16},
        {"a range running into the pool", m + pg - 8, 16}, {"memory below the pool", m, 16}, {"memory above the pool", m + 3 * pg, 16}};
    int bad = 0;
    for (size_t i = 0; i < sizeof c / sizeof *c; i++) {
        int host = nvn_host_readable((uint64_t)(uintptr_t)c[i].a, c[i].n), kern = kernel_reads(c[i].a, c[i].n);
        if (host != kern) { fprintf(stderr, "%%s: nvn_host_readable %%d, the kernel %%s\n", c[i].what, host, kern ? "reads it" : "cannot read it"); bad = 1; }
    }
    return bad;
}
'''


@unittest.skipUnless(shutil.which('cc'), 'needs a C compiler')
class VirtualPoolBuffers(unittest.TestCase):
    def test_nvn_sparse_runs_coalesce_and_clip(self):
        src = HLE_NVN.read_text()
        m = re.search(
            r'// lock-free sparse pool check.*?\n\n',   # the block ends at its blank line
            src,
            re.S,
        )
        self.assertIsNotNone(m, 'sparse block not found in nvn_vpool.c')
        with tempfile.TemporaryDirectory() as d:
            c = Path(d, 't_sparse.c')
            c.write_text(SPARSE_HARNESS_HEAD + m[0] + '\n' + SPARSE_HARNESS_MAIN)
            exe = Path(d, 't_sparse')
            r = subprocess.run(['cc', '-std=gnu11', '-Wall', '-Werror', '-pthread', '-o', str(exe), str(c)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, f'compile failed:\n{r.stderr}')
            r2 = subprocess.run([str(exe)], capture_output=True, text=True)
            self.assertEqual(r2.returncode, 0, f'run failed:\n{r2.stderr}\n{r2.stdout}')

    def test_nvn_host_readable_matches_the_kernel(self):
        src = HLE_NVN.read_text()
        enum = re.search(r'^enum \{[^}]*VPT_LEAF[^}]*\};', src, re.M)
        struct = re.search(r'^struct vpool \{.*$', src, re.M)
        fn = re.search(r'^int nvn_host_readable\(.*?^\}$', src, re.M | re.S)
        self.assertTrue(enum and struct and fn, 'the page-table enum, struct vpool or nvn_host_readable not found in nvn_vpool.c')
        with tempfile.TemporaryDirectory() as d:
            c, exe = Path(d, 't_readable.c'), Path(d, 't_readable')
            c.write_text(READABLE_HARNESS % {'enum': enum[0], 'struct': struct[0], 'fn': fn[0]})
            r = subprocess.run(['cc', '-std=gnu11', '-Wall', '-Werror', '-pthread', '-o', str(exe), str(c)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, f'compile failed:\n{r.stderr}')
            r2 = subprocess.run([str(exe)], capture_output=True, text=True)
            self.assertEqual(r2.returncode, 0, f'nvn_host_readable disagrees with the kernel:\n{r2.stderr}')


if __name__ == '__main__':
    unittest.main()
