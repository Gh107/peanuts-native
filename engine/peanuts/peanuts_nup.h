// Companion RomFS. rt-companion owns the layers and handles. The host provides
// its validated NUP and NSP images, section reader and shared decompression cache.
#pragma once
#include <stddef.h>
#include <stdint.h>
#include "rt/peanuts_rt.h"
#ifdef __cplusplus
extern "C" {
#endif

typedef struct pn_nup pn_nup;
extern const struct pn_nup_ops pn_nup_images;
int pn_nup_matches(const struct pn_nup_ops *, const char *);
pn_nup *pn_nup_create(const struct pn_nup_ops *, const char *, uint64_t, const char *, char *, size_t);
static inline int pn_nup_is_spec(const char *spec) {
    return pn_nup_matches(&pn_nup_images, spec);
}
// A dump must match the running title and main build when supplied. A missing base under an update is allowed.
static inline pn_nup *pn_nup_open_for(const char *spec, uint64_t title, const char *build, char *why, size_t n) {
    return pn_nup_create(&pn_nup_images, spec, title, build, why, n);
}
static inline pn_nup *pn_nup_open(const char *spec, char *why, size_t n) {
    return pn_nup_open_for(spec, 0, NULL, why, n);
}
void pn_nup_close(pn_nup *n);
const char *pn_nup_describe(const pn_nup *n);

int pn_nup_romfs_open(void *user, const char *path, uint64_t *size);
int64_t pn_nup_romfs_read(void *user, int handle, uint64_t off, void *buf, uint64_t n);
void pn_nup_romfs_close(void *user, int handle);
int pn_nup_romfs_list(void *user, const char *dir, void (*cb)(void *cb_user, const char *name, int is_dir), void *cb_user);
static inline void pn_nup_provider(pn_nup *n, PnRtRomfs *out) {
    out->user = n;
    out->open = pn_nup_romfs_open;
    out->read = pn_nup_romfs_read;
    out->close = pn_nup_romfs_close;
    out->list = pn_nup_romfs_list;
}
#ifdef __cplusplus
}
#endif
