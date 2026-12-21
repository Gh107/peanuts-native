// The Vulkan shader library reader (vka_shlib.h). Every offset in the file is checked once at open, so lookups afterwards index the tables without further checks
#include "vka_shlib.h"
#include "../../include/pn_pso.h"
#include "vka_abi_compat.h"
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
#include "../../include/pn_gpu_hal.h"
#endif

// zstd's decompressor (third_party/zstd/zstddeclib.c, linked beside this file)
size_t ZSTD_decompress(void *dst, size_t dst_cap, const void *src, size_t src_size);
static int fail(char *err, size_t n, const char *fmt, ...) {
    if (err && n) { va_list ap; va_start(ap, fmt); vsnprintf(err, n, fmt, ap); va_end(ap); }
    return 0;
}
void vka_shlib_str(const char field[16], char out[17]) { memcpy(out, field, 16); out[16] = 0; }
int vka_shlib_check(vka_shlib *L, const void *base, size_t size, const char *chain, const char *vk_chain, const char *game, const char *abi, char *err, size_t errn) {
    memset(L, 0, sizeof *L);
    if (!pn_shlib_check(base, size, err, errn)) return 0;
    const dmsh_vk_header *h = base;
    int compat = abi && !strcmp(abi, DMSH_VK_ABI) ? vka_abi_compat_of(h->abi) : -1;
    int by_abi = pn_shlib_match(base, chain, vk_chain, game, abi, compat, err, errn);
    if (by_abi < 0) return 0;
    const uint8_t *b = base;
    L->base = b; L->size = size; L->h = h; L->by_abi = by_abi; L->differs = by_abi == 2 ? (unsigned)compat : 0;
    L->ent = (const dmsh_vk_entry *)(b + h->entry_off); L->bind = (const dmsh_vk_bind *)(b + h->bind_off); L->mod = (const dmsh_vk_module *)(b + h->mod_off); L->blob = b + h->blob_off;
    return 1;
}

int vka_shlib_open(vka_shlib *L, const char *path, const char *chain, const char *vk_chain, const char *game, const char *abi, char *err, size_t errn) {
    memset(L, 0, sizeof *L);
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return fail(err, errn, "cannot open %s", path);
    struct stat st;
    if (fstat(fd, &st) || st.st_size < (off_t)sizeof(dmsh_vk_header)) { close(fd); return fail(err, errn, "%s: no header", path); }
    void *p = mmap(NULL, (size_t)st.st_size, PROT_READ, MAP_SHARED, fd, 0);
    close(fd);
    if (p == MAP_FAILED) return fail(err, errn, "%s: mmap failed", path);
    if (!vka_shlib_check(L, p, (size_t)st.st_size, chain, vk_chain, game, abi, err, errn)) { munmap(p, (size_t)st.st_size); return 0; }
    L->mapped = 1;
    return 1;
}
// Scan each candidate once. A pre-ABI library is a last resort only for this game.
int vka_shlib_candidate(const char *path, const char *chain, const char *vk_chain, const char *game, char *err, size_t errn) {
    vka_shlib t;
    if (!vka_shlib_open(&t, path, NULL, NULL, game, NULL, err, errn)) return -1;
    int mode = pn_shlib_match(t.base, chain, vk_chain, NULL, DMSH_VK_ABI, vka_abi_compat_of(t.h->abi), err, errn);
    static const char zero[12];
    if (mode < 0 && !memcmp(t.h->abi, zero, sizeof zero)) mode = 3;
    vka_shlib_close(&t);
    return mode;
}
void vka_shlib_advise_drop(const vka_shlib *L) {
#if defined(__linux__) || defined(__ANDROID__)
    if (L && L->mapped && L->base && L->size && (((uintptr_t)L->base & 4095u) == 0))
        madvise((void *)L->base, L->size, MADV_DONTNEED);
#else
    (void)L;
#endif
}
void vka_shlib_close(vka_shlib *L) {
    if (L->mapped && L->base) munmap((void *)L->base, L->size);
    memset(L, 0, sizeof *L);
}

uint64_t vka_shlib_key(const uint8_t md[8]) { return pn_shlib_key(md); }

const dmsh_vk_entry *vka_shlib_find(const vka_shlib *L, uint64_t key) {
    return L->h ? (const dmsh_vk_entry *)pn_shlib_find((const uint8_t *)L->ent, L->h->entry_count, key) : NULL;
}
uint64_t vka_shlib_entry_hash(const vka_shlib *L, const dmsh_vk_entry *e) {
    return pn_shlib_hash((const uint8_t *)e, (const uint8_t *)L->bind, (const uint8_t *)L->mod, L->blob);
}
const dmsh_vk_module *vka_shlib_module(const vka_shlib *L, const dmsh_vk_entry *e, int variant) {
    return (const dmsh_vk_module *)pn_shlib_module((const uint8_t *)(L->mod + e->mod), e->mod_count, variant);
}

uint32_t *vka_shlib_spirv(const vka_shlib *L, const dmsh_vk_module *m, size_t *nbytes, char *err, size_t errn) {
    uint32_t *w = malloc(m->size);
    if (!w) { fail(err, errn, "%u bytes for a module", m->size); return NULL; }
    if (!pn_shlib_decode((const uint8_t *)m, L->blob, w, ZSTD_decompress, err, errn)) { free(w); return NULL; }
    size_t nb = m->size;
#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
    w = pn_compat_spirv(w, &nb);   // DM_VK_SPV_OVERRIDE's pairs and the fix table's spv_replace rows (rt-gpu-hal compat.rs)
#endif
    if (nbytes) *nbytes = nb;
    return w;
}
