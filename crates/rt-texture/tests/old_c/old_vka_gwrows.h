// Which rows of a buffer texture a done GPU write, and the writes still pending over its storage, cover (vka_tex.c upload_gw_rows, DM_VK_GW_ROWS), free of Vulkan
// so tests/test_gw_rows.py can check it on the host.
#ifndef VKA_GWROWS_H
#define VKA_GWROWS_H
#include <stdint.h>

// Widens [*lo, *hi) (offsets into the storage [a, a + size); start with *lo = UINT64_MAX, *hi = 0) by the write [wlo, whi) where it overlaps the storage
static inline void gwr_add(uint64_t *lo, uint64_t *hi, uint64_t a, uint64_t size, uint64_t wlo, uint64_t whi) {
    if (whi <= a || wlo >= a + size || whi <= wlo) return;
    uint64_t l = wlo > a ? wlo - a : 0, h = whi - a < size ? whi - a : size;
    if (l < *lo) *lo = l;
    if (h > *hi) *hi = h;
}
// The rows [*r0, *r1) of pitch bytes each (at most rows of them) that hold [lo, hi), and the storage bytes they take, [*off, *off + *n) (the last row may end at the
// storage's end, size). 0 = nothing to upload
static inline int gwr_rows(uint64_t lo, uint64_t hi, uint64_t pitch, uint32_t rows, uint64_t size, uint32_t *r0, uint32_t *r1, uint64_t *off, uint64_t *n) {
    if (!pitch || lo >= hi || lo >= size) return 0;
    uint64_t a = lo / pitch, b = (hi + pitch - 1) / pitch;
    if (b > rows) b = rows;
    if (a >= b) return 0;
    *r0 = (uint32_t)a; *r1 = (uint32_t)b; *off = a * pitch;
    *n = (b * pitch < size ? b * pitch : size) - *off;
    return 1;
}
#endif
