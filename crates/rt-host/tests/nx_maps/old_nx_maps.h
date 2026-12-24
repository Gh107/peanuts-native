// The section maps of nx_nca.c before crates/archives/src/nx/maps_raw.rs, without its messages: the loops of sparse_load, nx_nca_set_base and comp_load,
// the lookups and the length of a read's next piece. qsort left the order of equal offsets to the C library; a stable sort (glibc's then) stands for it.
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
typedef struct NxReloc { uint64_t virt, phys, end; uint32_t patch, seq; } NxReloc;
typedef struct NxSubsec { uint64_t off, end; uint32_t ctr_val; } NxSubsec;
typedef struct NxCompEntry { uint64_t virt, end, phys; uint32_t psize; uint8_t type; } NxCompEntry;
static uint32_t u32(const uint8_t *p) { uint32_t v; memcpy(&v, p, 4); return v; }
static uint64_t u64(const uint8_t *p) { uint64_t v; memcpy(&v, p, 8); return v; }

// every entry starts with its offset
static void stable_sort(void *v, size_t n, size_t es) {
    uint8_t *b = v, t[32];
    for (size_t i = 1; i < n; i++) {
        size_t j = i;
        memcpy(t, b + es * i, es);
        while (j && u64(b + es * (j - 1)) > u64(t)) { memcpy(b + es * j, b + es * (j - 1), es); j--; }
        memcpy(b + es * j, t, es);
    }
}

static int64_t old_relocs(const uint8_t *tb, uint64_t size, NxReloc *r, uint32_t *bad) {
    uint32_t nb = u32(tb + 4), nr = 0;
    uint64_t total = u64(tb + 8);
    if (nb == 0 || 0x4000 * ((uint64_t)nb + 1) > size) return -1;
    for (uint32_t i = 0; i < nb; i++) {
        const uint8_t *bk = tb + 0x4000 * (i + 1); uint32_t ne = u32(bk + 4); uint64_t vend = u64(bk + 8);
        if (ne > 0x3FF0 / 0x14) { *bad = i; return -2; }
        for (uint32_t j = 0; j < ne; j++) { const uint8_t *e = bk + 0x10 + 0x14 * j; NxReloc *x = &r[nr++]; x->virt = u64(e); x->phys = u64(e + 8); x->patch = u32(e + 16); x->end = j + 1 < ne ? u64(e + 0x14) : vend; }
    }
    stable_sort(r, nr, sizeof *r);
    for (uint32_t i = 0; i + 1 < nr; i++) if (r[i].end > r[i + 1].virt) r[i].end = r[i + 1].virt;
    if (nr) r[nr - 1].end = total;
    return nr;
}

static int64_t old_subsecs(const uint8_t *sb, uint64_t size, NxSubsec *s, uint32_t *bad, uint64_t data_end, uint32_t ctr, uint64_t sec_size) {
    uint32_t nb = u32(sb + 4), ns = 0;
    if (nb == 0 || 0x4000 * ((uint64_t)nb + 1) > size) return -1;
    for (uint32_t i = 0; i < nb; i++) {
        const uint8_t *bk = sb + 0x4000 * (i + 1); uint32_t ne = u32(bk + 4);
        if (ne > 0x3FF) { *bad = i; return -2; }
        for (uint32_t j = 0; j < ne; j++) { const uint8_t *e = bk + 0x10 + 0x10 * j; NxSubsec *x = &s[ns++]; x->off = u64(e); x->ctr_val = u32(e + 0xC); x->end = 0; }
    }
    { NxSubsec *x = &s[ns++]; x->off = data_end; x->ctr_val = ctr; x->end = sec_size; }
    stable_sort(s, ns, sizeof *s);
    for (uint32_t i = 0; i + 1 < ns; i++) s[i].end = s[i + 1].off;
    return ns;
}

static int64_t old_comps(const uint8_t *tb, NxCompEntry *en, uint32_t cnt, uint64_t toff, uint32_t *bad_i) {
    const uint32_t per = (0x4000 - 0x10) / 0x18, sets = cnt ? (cnt + per - 1) / per : 0;
    uint32_t n = 0; uint64_t total = u64(tb + 8);
    for (uint32_t i = 0; i < sets; i++) {
        const uint8_t *bk = tb + 0x4000 * (i + 1); uint32_t ne = u32(bk + 4); uint64_t vend = u64(bk + 8);
        if (ne != (i + 1 < sets ? per : cnt - per * i)) { *bad_i = i; return -1; }
        for (uint32_t j = 0; j < ne; j++) {
            const uint8_t *e = bk + 0x10 + 0x18 * j; NxCompEntry *x = &en[n++];
            x->virt = u64(e); x->phys = u64(e + 8); x->type = e[0x10]; x->psize = u32(e + 0x14); x->end = j + 1 < ne ? u64(e + 0x18) : vend;
        }
    }
    stable_sort(en, n, sizeof *en);
    for (uint32_t i = 0; i < n; i++) {
        NxCompEntry *x = &en[i];
        x->end = i + 1 < n ? en[i + 1].virt : total;
        uint64_t vs = x->end - x->virt;
        int bad = x->end <= x->virt || (i == 0 && x->virt);
        if (x->type == 0) bad |= x->phys > toff || vs > toff - x->phys;
        else if (x->type == 3) bad |= vs > (64u << 20) || x->phys > toff || x->psize > toff - x->phys || x->psize > vs + vs / 255 + 16;
        else if (x->type != 1) bad = 1;
        if (bad) { *bad_i = i; return -2; }
    }
    return n;
}

#define FIND(name, T, start) \
    static const T *name(const T *r, uint32_t n, uint64_t v) { \
        uint32_t lo = 0, hi = n; \
        while (lo < hi) { uint32_t m = (lo + hi) / 2; if (r[m].start <= v) lo = m + 1; else hi = m; } \
        return lo ? &r[lo - 1] : NULL; \
    } \
    static const T *name##_at(const T *r, uint32_t n, uint64_t off, size_t *len) { \
        const T *x = name(r, n, off); \
        if (!x || off >= x->end) return NULL; \
        if (off + *len > x->end) *len = (size_t)(x->end - off); \
        return x; \
    }
FIND(old_reloc, NxReloc, virt)
FIND(old_subsec, NxSubsec, off)
FIND(old_comp, NxCompEntry, virt)

static int old_to_base(const NxReloc *t, uint32_t n, uint64_t off, uint64_t size, uint64_t *base_off) {
    const NxReloc *r = old_reloc(t, n, off); if (!r || r->patch) return 0;
    uint64_t p0 = r->phys + (off - r->virt), end = off + size, cur = off;
    while (cur < end) {
        if (!r || r->patch || cur < r->virt || cur >= r->end) return 0;
        if (r->phys + (cur - r->virt) != p0 + (cur - off)) return 0;
        cur = r->end; if (cur < end) { r = old_reloc(t, n, cur); }
    }
    *base_off = p0; return 1;
}
