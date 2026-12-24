// nx_zip: a zip's kept members (see nx_zip.h for scope). The directory is found and read in Rust (crates/rt-host/src/nx_zip.rs); this file has the file
// descriptor, the memory and the error texts.
#define _FILE_OFFSET_BITS 64
#include "nx_zip.h"
#include "nx_internal.h"
#include <errno.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

// nx_zip.rs's Dir and functions: 0 or 1 (an entry), or below 0 its Refused, the same numbers here
enum {
    ZIP_NO_TEXT = -1, ZIP_NO_END = -2, ZIP_NO_LOCATOR = -3, ZIP_BAD_LOCATOR = -4, ZIP_BAD_RECORD = -5, ZIP_DIR_OUTSIDE = -6, ZIP_BAD_ENTRY = -7,
    ZIP_ENTRY_CUT = -8, ZIP_NO_EXTRA = -9, ZIP_HEADER_OUTSIDE = -10, ZIP_NO_HEADER = -11, ZIP_DATA_OUTSIDE = -12, ZIP_COUNT = -13,
};
typedef struct ZipDir { uint64_t file_size, off, size, count, pos, seen; } ZipDir;
typedef int (*ZipRead)(int fd, void *buf, size_t n, uint64_t off);
int nx_zip_find_dir(ZipDir *d, const uint8_t *tail, size_t n, int fd, ZipRead read);
int nx_zip_next(ZipDir *d, const uint8_t *cd, int fd, ZipRead read, NxZipEntry *out);
#define ZIP_TAIL (0xFFFF + 22)   // the end-of-central-directory record is the last thing in the file but for its comment, up to 64 KiB

static int add_entry(NxZip *z, int *cap, const NxZipEntry *src) {
    if (z->n == *cap) {
        int nc = *cap ? *cap * 2 : 64;
        NxZipEntry *g = realloc(z->e, (size_t)nc * sizeof *g);
        if (!g) { nx_err("zip: out of memory"); return -1; }
        z->e = g; *cap = nc;
    }
    z->e[z->n++] = *src;
    return 0;
}

static void zip_refused(const char *path, const ZipDir *d, int why) {
    switch (why) {
    case ZIP_NO_TEXT: break;   // the read has set its text, if there is one
    case ZIP_NO_END: nx_err("zip: no end-of-central-directory record found (not a zip, or truncated)"); break;
    case ZIP_NO_LOCATOR: nx_err("%s: zip64 locator missing before the end-of-central-directory record", path); break;
    case ZIP_BAD_LOCATOR: nx_err("%s: zip64 sizes but no zip64 end-of-central-directory locator", path); break;
    case ZIP_BAD_RECORD: nx_err("%s: zip64 end-of-central-directory record not where its locator points", path); break;
    case ZIP_DIR_OUTSIDE: nx_err("%s: central directory is outside the file (truncated zip?)", path); break;
    case ZIP_BAD_ENTRY: nx_err("%s: bad central directory entry at +%llu", path, (unsigned long long)d->pos); break;
    case ZIP_ENTRY_CUT: nx_err("%s: central directory entry runs past its end", path); break;
    case ZIP_NO_EXTRA: nx_err("%s: entry needs a zip64 extra field that is not there", path); break;
    case ZIP_HEADER_OUTSIDE: nx_err("%s: local header offset out of range", path); break;
    case ZIP_NO_HEADER: nx_err("%s: local header missing at the offset its central directory entry names", path); break;
    case ZIP_DATA_OUTSIDE: nx_err("%s: entry data runs past the end of the file", path); break;
    case ZIP_COUNT: nx_err("%s: central directory has %llu entries, expected %llu", path, (unsigned long long)d->seen, (unsigned long long)d->count); break;
    }
}

int nx_zip_open(NxZip *z, const char *path) {
    uint8_t *buf = NULL;
    memset(z, 0, sizeof *z);
    z->fd = open(path, O_RDONLY | O_CLOEXEC);
    if (z->fd < 0) { nx_err("cannot open %s: %s", path, strerror(errno)); return -1; }
    struct stat st;
    if (fstat(z->fd, &st) || !S_ISREG(st.st_mode)) { nx_err("%s is not a file", path); goto fail; }
    ZipDir d = {.file_size = (uint64_t)st.st_size};

    size_t want = d.file_size < ZIP_TAIL ? (size_t)d.file_size : ZIP_TAIL;
    buf = malloc(ZIP_TAIL);
    if (!buf) { nx_err("zip: out of memory"); goto fail; }
    if (nx_pread_all(z->fd, buf, want, d.file_size - want)) goto fail;
    int rc = nx_zip_find_dir(&d, buf, want, z->fd, nx_pread_all);
    if (rc) { zip_refused(path, &d, rc); goto fail; }

    free(buf);
    buf = malloc(d.size ? (size_t)d.size : 1);
    if (!buf) { nx_err("zip: out of memory"); goto fail; }
    if (nx_pread_all(z->fd, buf, (size_t)d.size, d.off)) goto fail;
    int cap = 0;
    NxZipEntry ent;
    while ((rc = nx_zip_next(&d, buf, z->fd, nx_pread_all, &ent)) > 0)
        if (add_entry(z, &cap, &ent)) goto fail;
    if (rc) { zip_refused(path, &d, rc); goto fail; }
    free(buf);
    return 0;
fail:
    free(buf);
    nx_zip_close(z);
    return -1;
}

void nx_zip_close(NxZip *z) {
    if (z->fd >= 0) close(z->fd);
    free(z->e);
    z->fd = -1; z->e = NULL; z->n = 0;
}
