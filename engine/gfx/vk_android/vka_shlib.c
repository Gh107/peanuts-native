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

// zstd's decompressor (third_party/zstd/zstddeclib.c, linked beside this file): the two calls used
size_t ZSTD_decompress(void *dst, size_t dst_cap, const void *src, size_t src_size);
unsigned ZSTD_isError(size_t code);
const char *ZSTD_getErrorName(size_t code);

static int fail(char *err, size_t n, const char *fmt, ...) {
    if (err && n) { va_list ap; va_start(ap, fmt); vsnprintf(err, n, fmt, ap); va_end(ap); }
    return 0;
}
void vka_shlib_str(const char field[16], char out[17]) { memcpy(out, field, 16); out[16] = 0; }
static int str_is(const char field[16], const char *want) { char s[17]; vka_shlib_str(field, s); return !strcmp(s, want); }

int vka_shlib_check(vka_shlib *L, const void *base, size_t size, const char *chain, const char *vk_chain, const char *game, const char *abi, char *err, size_t errn) {
    memset(L, 0, sizeof *L);
    if (!pn_shlib_check(base, size, err, errn)) return 0;
    const dmsh_vk_header *h = base; char s[17];
    // Another version is taken only by the ABI the header records (12 characters, no NUL; zero in a library made before the field): what this host reads of it is the same
    // or by an older ABI this host plays too (vka_abi_compat.h), when the ABI asked is this host's own: differs says what its modules do otherwise
    int by_abi = 0, compat = -1;
    if ((chain && !str_is(h->chain, chain)) || (vk_chain && !str_is(h->vk_chain, vk_chain))) {
        by_abi = abi && strlen(abi) == sizeof h->abi && !memcmp(h->abi, abi, sizeof h->abi);
        if (!by_abi && abi && !strcmp(abi, DMSH_VK_ABI) && (compat = vka_abi_compat_of(h->abi)) >= 0) by_abi = 2;
        char a[13]; memcpy(a, h->abi, 12); a[12] = 0; for (int i = 0; i < 12; i++) if (a[i] < 32 || a[i] > 126) { a[0] = 0; break; }
        if (!by_abi && chain && !str_is(h->chain, chain)) { vka_shlib_str(h->chain, s); return fail(err, errn, "translator chain %s, this host has %s (library ABI %s, this host's %s)", s, chain, *a ? a : "none", abi ? abi : "not asked"); }
        if (!by_abi) { vka_shlib_str(h->vk_chain, s); return fail(err, errn, "Vulkan chain %s, this host has %s (library ABI %s, this host's %s)", s, vk_chain, *a ? a : "none", abi ? abi : "not asked"); }
    }
    if (game && !str_is(h->game, game)) { vka_shlib_str(h->game, s); return fail(err, errn, "built for game %s, this is %s", s, game); }
    const uint8_t *b = base;
    L->base = b; L->size = size; L->h = h; L->by_abi = by_abi; L->differs = compat > 0 ? (unsigned)compat : 0;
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
    const uint8_t *src = L->blob + vka_shlib_mod_off(m);
    if (m->codec == DMSH_VK_CODEC_RAW) memcpy(w, src, m->size);
    else {
        size_t r = ZSTD_decompress(w, m->size, src, m->stored);
        if (ZSTD_isError(r) || r != m->size) { fail(err, errn, "zstd: %s (%zu of %u bytes)", ZSTD_isError(r) ? ZSTD_getErrorName(r) : "short frame", ZSTD_isError(r) ? 0 : r, m->size); free(w); return NULL; }
    }
    if (w[0] != 0x07230203u) { fail(err, errn, "not SPIR-V (first word %#x)", w[0]); free(w); return NULL; }
    size_t nb = m->size;
#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
    w = pn_compat_spirv(w, &nb);   // DM_VK_SPV_OVERRIDE's pairs and the fix table's spv_replace rows (rt-gpu-hal compat.rs)
#endif
    if (nbytes) *nbytes = nb;
    return w;
}
