// libnximport: keys, containers, NCA sections (CTR and BKTR, compressed), PFS0/RomFS trees, CNMT titles (nx_internal.h).
// Formats as documented publicly (switchbrew NCA/NSP/XCI/CNMT pages); hactool (ISC, SciresM) was consulted for the CTR/BKTR counter conventions,
// Atmosphère's fssystem (as vendored by yuzu/Eden: fssystem_nca_header.h, fssystem_compressed_storage.h, fssystem_nca_file_system_driver.cpp) for the compression layer.
// Threads: once a section is set up (nx_nca_open, nx_nca_set_base, nx_sec_prepare) its reads only touch read-only state plus the caller's NxCompCache,
// so nx_sec_read_tc / nx_node_read_tc may run on several threads at once (each with its own cache); the trees and nx_sec_read (built-in cache) are single-threaded.
// A section given to the shared cache (nx_sec_share, the run-time reader) is read by any number of threads with no cache of their own: nothing of it is written then.
#define _FILE_OFFSET_BITS 64
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include "nximport.h"
#include "nx_internal.h"
#include <errno.h>
#include <stdatomic.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#ifdef __linux__
#include <sys/uio.h>
#endif
#include <zlib.h>

static _Thread_local char nx_errbuf[512];
void nx_err(const char *fmt, ...) {
    int saved = errno;   // a caller may tell errors apart by errno (the run-time reader: EFAULT from a read into a protected page), which the printing below must not change
    va_list ap; va_start(ap, fmt); vsnprintf(nx_errbuf, sizeof nx_errbuf, fmt, ap); va_end(ap);
    static _Atomic int dbg = -1; if (dbg < 0) { const char *e = getenv("NX_DEBUG"); dbg = e && *e && *e != '0'; }
    if (dbg) fprintf(stderr, "nximport: %s\n", nx_errbuf);   // NX_DEBUG=1: every error as it is set, even ones a caller goes on from
    errno = saved;
}
const char *nximport_last_error(void) { return nx_errbuf; }

static uint32_t u32(const uint8_t *p) { uint32_t v; memcpy(&v, p, 4); return v; }
static uint64_t u64(const uint8_t *p) { uint64_t v; memcpy(&v, p, 8); return v; }

// Pure helpers in crates/rt-host/src/nx_nca.rs (also exports nx_hex, nx_hex_prefix, nx_container_find, nx_node_find)
typedef struct NxKeyScratch { uint8_t mk[32][16], has_mk[32], src[6][16], has_src[6]; } NxKeyScratch;
typedef struct NxFs0Header { uint32_t count, str_size, entry_size; size_t table_size; uint64_t data_off; } NxFs0Header;
typedef struct NxFs0Entry { size_t name_off, name_len; uint64_t off, size; } NxFs0Entry;
typedef struct NxNcaMeta { uint64_t nca_size, title_id; int content_type, key_gen, kaek_idx, has_rights; uint8_t rights_id[16]; } NxNcaMeta;
typedef struct NxSectionHeader { uint64_t ms, me, off, size, data_off; int fs_type, hash_type, crypt_type, has_sparse, has_comp, comp_header_ok; uint8_t ctr[16]; } NxSectionHeader;
typedef struct NxSparseInfo { uint64_t table_off, table_size, phys_base; uint32_t entry_count; uint16_t generation; uint8_t ctr_tmpl[16]; } NxSparseInfo;
typedef struct NxBktrInfo { uint64_t reloc_off, reloc_size, sub_off, sub_size; int base_only; uint32_t ctr_val; } NxBktrInfo;
typedef struct NxCompInfo { uint64_t table_off, table_size, need; uint32_t entry_count, sets; } NxCompInfo;
typedef struct NxRomfsHeader { uint64_t dir_meta_off, dir_meta_size, file_meta_off, file_meta_size, data_base, max_dirs, max_files; } NxRomfsHeader;
typedef struct NxRomfsDirEntry { uint32_t sibling, child, file, name_off, name_len; } NxRomfsDirEntry;
typedef struct NxRomfsFileEntry { uint32_t sibling; uint64_t off, size; uint32_t name_off, name_len; } NxRomfsFileEntry;
_Static_assert(sizeof(NxTitleKey) == 32 && sizeof(NxKeys) == 2232 && offsetof(NxKeys, tk) == 2216, "nx_nca.rs Keys");
_Static_assert(sizeof(NxEntry) == 272 && sizeof(NxContainer) == 1064 && offsetof(NxContainer, e) == 1032, "nx_nca.rs Container");
_Static_assert(offsetof(NxNode, is_dir) == 8 && offsetof(NxNode, kids) == 16 && offsetof(NxNode, nkids) == 24 && offsetof(NxNode, cap) == 28, "nx_nca.rs Node");
_Static_assert(sizeof(NxTitle) == 784 && offsetof(NxTitle, program_size) == 224 && offsetof(NxTitle, name) == 272, "nx_nca.rs Title");
int nx_nca_parse_title_key_line(const char *line, NxTitleKey *out);
void nx_nca_parse_prod_key_line(const char *line, NxKeys *nk, NxKeyScratch *sc);
void nx_nca_derive_keys(NxKeys *nk, const NxKeyScratch *sc);
int nx_nca_keys_same(const NxKeys *a, const NxKeys *b);
int nx_nca_parse_fs0_header(const uint8_t h[16], uint64_t base_off, int hfs, uint32_t max_count, uint32_t max_str, NxFs0Header *out);
int nx_nca_parse_fs0_entry(const uint8_t *tab, size_t tab_len, uint32_t count, uint32_t str_size, int hfs, uint32_t idx, uint64_t data_off, NxFs0Entry *out);
int nx_nca_parse_ticket(const uint8_t *buf, size_t len, NxTitleKey *out);
int nx_nca_probe_header_magic(const uint8_t raw[0x400], const uint8_t header_key[32]);
int nx_nca_probe_container(const uint8_t h[0x400], int has_header_key, const uint8_t header_key[32], uint64_t *xci_root_off);
int nx_nca_xci_find_secure(const NxEntry *entries, int n);
void nx_nca_ctr_for(uint8_t ctr[16], const uint8_t tmpl[16], uint64_t abs_off);
const char *nx_nca_leaf_name(const char *path);
int nx_nca_decrypt_header(uint8_t hdr[0xC00], const uint8_t header_key[32]);
void nx_nca_parse_header(const uint8_t hdr[0xC00], NxNcaMeta *out);
int nx_nca_resolve_key(const uint8_t hdr[0xC00], const NxNcaMeta *meta, const NxKeys *keys, int has_tk, const uint8_t tk[16], int personal, uint8_t key_raw[16], NxAes *key_aes, char key_why[160]);
int nx_nca_parse_section(const uint8_t hdr[0xC00], int sec_idx, NxSectionHeader *out);
int nx_nca_parse_sparse_info(const uint8_t fh[0x200], const uint8_t sec_ctr[16], uint64_t nca_size, int key_ready, NxSparseInfo *out);
int nx_nca_parse_bktr_info(const uint8_t fh[0x200], uint64_t sec_size, NxBktrInfo *out);
int nx_nca_parse_comp_info(const uint8_t fh[0x200], NxCompInfo *out);
int nx_nca_node_insert_pos(const NxNode *dir, const char *name);
int nx_nca_parse_romfs_header(const uint8_t h[0x50], uint64_t data_off, NxRomfsHeader *out);
int nx_nca_romfs_dir_entry(const uint8_t *dm, uint64_t dms, uint32_t off, uint64_t *dirs_left, NxRomfsDirEntry *out);
int nx_nca_romfs_file_entry(const uint8_t *fm, uint64_t fms, uint32_t off, uint64_t data_base, uint64_t *files_left, NxRomfsFileEntry *out);
int nx_nca_nacp_first_title(const uint8_t *tb, size_t tb_len, char name[256], char publisher[256]);
int nx_nca_parse_cnmt(const uint8_t *buf, size_t len, int want_program, int *program_max, NxTitle *out);

int nx_pread_all(int fd, void *buf, size_t n, uint64_t off) {
    uint8_t *p = buf;
    while (n) {
        ssize_t r = pread(fd, p, n, (off_t)off);
        if (r < 0) { if (errno == EINTR) continue; nx_err("read failed at %llu: %s", (unsigned long long)off, strerror(errno)); return -1; }
        if (!r) { nx_err("read beyond the end of the file at %llu", (unsigned long long)off); return -1; }
        p += r; n -= (size_t)r; off += (uint64_t)r;
    }
    return 0;
}

// ---------------------------------------------------------------- keys
NxKeys nx_keys;

static int load_title_keys(NxKeys *ks, const char *path) {
    FILE *f = fopen(path, "r"); if (!f) return 0;
    char line[512];
    while (fgets(line, sizeof line, f)) {
        NxTitleKey t;
        if (!nx_nca_parse_title_key_line(line, &t)) continue;
        NxTitleKey *nt = realloc(ks->tk, sizeof *nt * (size_t)(ks->ntk + 1)); if (!nt) break;
        ks->tk = nt; ks->tk[ks->ntk++] = t;
    }
    fclose(f); return 1;
}

// nx_keys is one table for the process, and threads that open NCAs read it while another may load the keys again (the app does that for each read of a dump that
// finds no file). A load parses into a table of its own and changes nx_keys under g_keys_mu only when the keys differ; the title keys that were replaced stay
// allocated (find_titlekey, the only reader of the title keys, takes the same lock), so no reader is left with freed memory
static pthread_mutex_t g_keys_mu = PTHREAD_MUTEX_INITIALIZER;
static void keys_publish(NxKeys *nk) {
    pthread_mutex_lock(&g_keys_mu);
    if (nx_nca_keys_same(nk, &nx_keys)) free(nk->tk);
    else nx_keys = *nk;
    pthread_mutex_unlock(&g_keys_mu);
}

int nximport_keys(const char *prod_keys_path) {
    FILE *f = fopen(prod_keys_path, "r");
    if (!f) { nx_err("cannot open %s: %s", prod_keys_path, strerror(errno)); return -1; }
    NxKeys nk; memset(&nk, 0, sizeof nk);
    NxKeyScratch sc; memset(&sc, 0, sizeof sc);
    char line[1024];
    while (fgets(line, sizeof line, f)) nx_nca_parse_prod_key_line(line, &nk, &sc);
    fclose(f);
    nx_nca_derive_keys(&nk, &sc);
    if (!nk.has_header_key) { nx_err("%s has no header_key", prod_keys_path); keys_publish(&nk); return -1; }
    if (!nk.has_kaek[0][0]) { nx_err("%s has no key_area_key_application_00", prod_keys_path); keys_publish(&nk); return -1; }
    // title.keys beside it
    { char p[1200]; const char *sl = strrchr(prod_keys_path, '/'); size_t dl = sl ? (size_t)(sl - prod_keys_path + 1) : 0;
      if (dl < sizeof p - 16) { memcpy(p, prod_keys_path, dl); strcpy(p + dl, "title.keys"); load_title_keys(&nk, p); } }
    nk.loaded = 1;
    keys_publish(&nk);
    return 0;
}

// ---------------------------------------------------------------- containers
static int add_entry(NxContainer *c, const char *name, size_t nlen, uint64_t off, uint64_t size) {
    NxEntry *e = realloc(c->e, sizeof *e * (size_t)(c->n + 1)); if (!e) { nx_err("out of memory"); return -1; }
    c->e = e; e = &c->e[c->n++]; memset(e, 0, sizeof *e);
    if (nlen >= sizeof e->name) nlen = sizeof e->name - 1;
    memcpy(e->name, name, nlen); e->off = off; e->size = size; return 0;
}

// PFS0 (entry 0x18) or HFS0 (entry 0x40) header at off; data begins at off + header size. 0 ok
static int read_fs0(NxContainer *c, uint64_t off, int hfs, uint64_t *data_start) {
    uint8_t h[0x10]; NxFs0Header fh;
    if (nx_pread_all(c->fd, h, 0x10, off)) return -1;
    int rc = nx_nca_parse_fs0_header(h, off, hfs, 100000, 64u << 20, &fh);
    if (rc == -1) { nx_err("%s: no %s header at %llu", c->path, hfs ? "HFS0" : "PFS0", (unsigned long long)off); return -1; }
    if (rc < 0) { nx_err("%s: bad %s header", c->path, hfs ? "HFS0" : "PFS0"); return -1; }
    uint8_t *tab = malloc(fh.table_size + 1); if (!tab) { nx_err("out of memory"); return -1; }
    if (nx_pread_all(c->fd, tab, fh.table_size, off + 0x10)) { free(tab); return -1; }
    tab[fh.table_size] = 0;
    if (data_start) *data_start = fh.data_off;
    for (uint32_t i = 0; i < fh.count; i++) {
        NxFs0Entry fe;
        if (nx_nca_parse_fs0_entry(tab, fh.table_size, fh.count, fh.str_size, hfs, i, fh.data_off, &fe)) {
            nx_err("%s: entry name out of range", c->path);
            free(tab);
            return -1;
        }
        if (add_entry(c, (const char *)tab + fe.name_off, fe.name_len, fe.off, fe.size)) {
            free(tab);
            return -1;
        }
    }
    free(tab); return 0;
}

static int load_tickets(NxContainer *c) {
    for (int i = 0; i < c->n; i++) {
        const NxEntry *e = &c->e[i]; size_t l = strlen(e->name);
        if (l < 4 || strcmp(e->name + l - 4, ".tik") || e->size < 0x2C0 || e->size > 0x4000) continue;
        uint8_t *t = malloc((size_t)e->size); if (!t) continue;
        if (!nx_pread_all(c->fd, t, (size_t)e->size, e->off)) {
            NxTitleKey tk;
            int tr = nx_nca_parse_ticket(t, (size_t)e->size, &tk);
            if (tr == 1) {   // a common ticket: the title key block holds the key in the clear
                NxTitleKey *nt = realloc(c->tik, sizeof *nt * (size_t)(c->ntik + 1)); if (nt) { c->tik = nt; c->tik[c->ntik++] = tk; }
            } else if (tr == 2) c->personal++;   // a personalized ticket: counted, so a reader can say why a title key is missing
        }
        free(t);
    }
    return 0;
}

int nx_file_size(int fd, const char *path, uint64_t *size) { struct stat st; if (fstat(fd, &st) || !S_ISREG(st.st_mode)) { nx_err("%s is not a file", path); return -1; } *size = (uint64_t)st.st_size; return 0; }   // also nx_zip.rs's
// fd < 0: path is opened; else a duplicate of fd is read. stream: the importer's sequential read-ahead hint (a game's reads are random: none)
static int container_open(NxContainer *c, const char *path, int fd, int stream) {
    memset(c, 0, sizeof *c); c->fd = -1;
    snprintf(c->path, sizeof c->path, "%s", path);
    if (fd < 0) c->fd = open(path, O_RDONLY | O_CLOEXEC);
    else {
#ifdef F_DUPFD_CLOEXEC
        c->fd = fcntl(fd, F_DUPFD_CLOEXEC, 0);
#else
        c->fd = dup(fd);
#endif
    }
    if (c->fd < 0) { nx_err("cannot open %s: %s", path, strerror(errno)); return -1; }
    uint64_t size; if (nx_file_size(c->fd, path, &size)) goto fail;
    if (stream) {
#ifdef POSIX_FADV_SEQUENTIAL
        (void)posix_fadvise(c->fd, 0, 0, POSIX_FADV_SEQUENTIAL);   // the importer streams: a larger readahead window
#elif defined(F_RDAHEAD)
        (void)fcntl(c->fd, F_RDAHEAD, 1);   // macOS has no posix_fadvise: its readahead switch (on by default; asked for all the same)
#endif
    }
    uint8_t h[0x400]; uint64_t root = 0;
    if (size < 0x400) { nx_err("%s: too small", path); goto fail; }
    if (nx_pread_all(c->fd, h, sizeof h, 0)) goto fail;
    int kind = nx_nca_probe_container(h, nx_keys.has_header_key, nx_keys.header_key, &root);
    if (kind == 0) { c->kind = 0; if (read_fs0(c, 0, 0, NULL)) goto fail; }
    else if (kind == 1) {   // XCI: the root HFS0 at hfs0_offset, its partitions' entries relative to the end of the root header
        c->kind = 1;
        NxContainer r; memset(&r, 0, sizeof r); r.fd = c->fd; snprintf(r.path, sizeof r.path, "%s", path);
        uint64_t data; if (read_fs0(&r, root, 1, &data)) { free(r.e); goto fail; }
        // update, normal, secure, logo: the game is in the secure partition, on every card and in an XCI made from an NSP. The others hold the system update
        // and, on older cards in normal and on cards for firmware 4.0.0 and later in logo, a second meta NCA and the icon NCA under the secure partition's
        // names. Every partition but update was read before, so the meta NCA outside secure was opened too, and one that did not read as an NCA failed the
        // whole XCI, in the library's scan and in Build (GitHub issue #280: "not an NCA" for a card's XCI whose keys read other games). Without a secure
        // partition every partition but update is read, as before
        int secure = nx_nca_xci_find_secure(r.e, r.n);
        for (int i = 0; i < r.n; i++) {
            if (secure >= 0 ? i != secure : !strcmp(r.e[i].name, "update")) continue;   // the system update partition is not a title of the game
            if (read_fs0(c, r.e[i].off, 1, NULL)) { free(r.e); goto fail; }
        }
        free(r.e);
    } else if (kind == 2) {
        c->kind = 2;
        if (add_entry(c, "nca", 3, 0, size)) goto fail;
    } else if (kind == -1) {
        nx_err("%s: not an NSP or XCI (and no header key to try an NCA)", path);
        goto fail;
    } else {
        nx_err("%s: not an NSP, XCI or NCA", path);
        goto fail;
    }
    load_tickets(c);
    return 0;
fail:
    nx_container_close(c); return -1;
}
int nx_container_open(NxContainer *c, const char *path) { return container_open(c, path, -1, 1); }
int nx_container_open_rt(NxContainer *c, const char *path, int fd) { return container_open(c, path, fd, 0); }

void nx_container_close(NxContainer *c) { if (c->fd >= 0) close(c->fd); c->fd = -1; free(c->e); c->e = NULL; c->n = 0; free(c->tik); c->tik = NULL; c->ntik = 0; }

// ---------------------------------------------------------------- NCA

// Up to three pieces that lie one after the other in the file, in one system call where the system has preadv (Linux, Android); a short or failed
// read is done again piece by piece (nx_pread_all loops and names the error)
typedef struct NxIov { uint8_t *p; size_t n; } NxIov;
static int preadv_all(int fd, const NxIov *v, int nv, uint64_t off) {
#ifdef __linux__
    struct iovec io[3]; size_t total = 0; ssize_t r;
    for (int i = 0; i < nv; i++) { io[i].iov_base = v[i].p; io[i].iov_len = v[i].n; total += v[i].n; }
    do r = preadv(fd, io, nv, (off_t)off); while (r < 0 && errno == EINTR);
    if (r == (ssize_t)total) return 0;
#endif
    for (int i = 0; i < nv; i++) { if (nx_pread_all(fd, v[i].p, v[i].n, off)) return -1; off += v[i].n; }
    return 0;
}

// The NCA's own bytes at off (from its start): from the file, or from its store (an NCZ)
static int nca_read(NxNca *n, void *buf, size_t len, uint64_t off) {
    if (n->store) return n->store->raw(n->store, off, buf, len);
    return nx_pread_all(n->fd, buf, len, n->base_off + off);
}
static int nca_readv(NxNca *n, const NxIov *v, int nv, uint64_t off) {
    if (!n->store) return preadv_all(n->fd, v, nv, n->base_off + off);
    for (int i = 0; i < nv; i++) { if (n->store->raw(n->store, off, v[i].p, v[i].n)) return -1; off += v[i].n; }
    return 0;
}

// Plain CTR bytes of the NCA at absolute offset abs (whole file positions), counter template tmpl, into buf; ctr_read_at: the bytes at file position abs decrypted with the
// counter of position cabs (a sparse section's data lies elsewhere in the body than the virtual position its counter counts; the two differ by a multiple of 16)
static int ctr_read_at(NxNca *n, const uint8_t tmpl[16], uint64_t abs, uint64_t cabs, uint8_t *buf, size_t len) {
    if ((abs ^ cabs) & 15) { nx_err("%s: data at %#llx with the counter of %#llx: not 16-byte aligned to each other", n->id, (unsigned long long)abs, (unsigned long long)cabs); return -1; }
    if (!len) return 0;
    if (n->store && abs == cabs) {   // an NCZ holds its body decrypted: with this very key and counter the bytes are read as they are
        int r = n->store->plain(n->store, n->key_raw, tmpl, abs, buf, len);
        if (r) return r < 0 ? -1 : 0;
    }
    // The 16-byte blocks that cover [abs, abs + len) in one read: a first block the range begins inside (hb), the whole blocks straight into buf, a last block it
    // ends inside (tb). (A read that began or ended off a block boundary took one or two 16-byte reads of its own: a system call each on a game's small reads.)
    uint8_t hb[16], tb[16], ctr[16]; size_t in = (size_t)(abs & 15), h = in ? 16 - in : 0; if (h > len) h = len;
    size_t mid = (len - h) & ~(size_t)15, t = len - h - mid; uint64_t blk = abs - in;
    NxIov v[3]; int nv = 0;
    if (in) { v[nv].p = hb; v[nv++].n = 16; }
    if (mid) { v[nv].p = buf + h; v[nv++].n = mid; }
    if (t) { v[nv].p = tb; v[nv++].n = 16; }
    if (nca_readv(n, v, nv, blk)) return -1;
    if (in) { nx_nca_ctr_for(ctr, tmpl, cabs - in); nx_aes_ctr(&n->key, ctr, hb, hb, 16); memcpy(buf, hb + in, h); }
    if (mid) { nx_nca_ctr_for(ctr, tmpl, cabs + h); nx_aes_ctr(&n->key, ctr, buf + h, buf + h, mid); }
    if (t) { nx_nca_ctr_for(ctr, tmpl, cabs + h + mid); nx_aes_ctr(&n->key, ctr, tb, tb, 16); memcpy(buf + h + mid, tb, t); }
    return 0;
}
static int ctr_read(NxNca *n, const uint8_t tmpl[16], uint64_t abs, uint8_t *buf, size_t len) { return ctr_read_at(n, tmpl, abs, abs, buf, len); }

// The section maps (crates/rt-host/src/nx_maps.rs): a table's entries from its bytes, sorted, and the entry of the next piece of a read
_Static_assert(sizeof(NxReloc) == 32 && sizeof(NxSubsec) == 24 && sizeof(NxCompEntry) == 32, "the entries of maps_raw.rs");
int64_t nx_map_count(const uint8_t *tb, size_t size, uint32_t per_set, uint32_t *bad_set);   // -1 a bad root, -2 a bad entry set
void nx_map_relocs(const uint8_t *tb, size_t size, NxReloc *r, uint32_t n);
void nx_map_subsecs(const uint8_t *tb, size_t size, NxSubsec *s, uint32_t n, uint64_t data_end, uint32_t ctr_val, uint64_t sec_size);
int64_t nx_map_comps(const uint8_t *tb, size_t size, NxCompEntry *e, uint32_t n, uint64_t table_off, uint32_t *bad);   // -1 a bad entry set, -2 a bad entry
const NxReloc *nx_map_reloc_at(const NxReloc *r, uint32_t n, uint64_t off, size_t *len);   // NULL: no entry there; *len: cut at the entry's end
size_t nx_map_subsec_at(const NxSubsec *s, uint32_t n, uint64_t off, size_t len, uint8_t ctr[16]);   // 0: none there
const NxCompEntry *nx_map_comp_at(const NxCompEntry *e, uint32_t n, uint64_t off, size_t *len);
_Bool nx_map_to_base(const NxReloc *r, uint32_t n, uint64_t off, uint64_t size, uint64_t *base_off);

// a sparse section's bytes (NxSparse): each entry's range from the body (encrypted as the section, with its virtual position's counter) or zeros
static int sparse_read(NxNca *n, int s, uint64_t off, uint8_t *buf, size_t len) {
    NxSection *S = &n->sec[s]; const NxSparse *sp = S->sparse;
    while (len) {
        if (!sp->nr) { memset(buf, 0, len); return 0; }
        size_t k = len; const NxReloc *r = nx_map_reloc_at(sp->r, sp->nr, off, &k);
        if (!r) { nx_err("%s: offset %llu is outside section %d's sparse table", n->id, (unsigned long long)off, s); return -1; }
        if (r->patch) memset(buf, 0, k);   // storage 1: zeros (the update supplies these bytes)
        else {
            uint64_t abs = sp->phys_base + r->phys + (off - r->virt);
            if (S->crypt_type == 1) { if (nca_read(n, buf, k, abs)) return -1; }
            else if (S->crypt_type == 3) { if (!n->key_ok) { nx_err("%s: %s", n->id, n->key_why); return -1; } if (ctr_read_at(n, S->ctr, abs, S->off + off, buf, k)) return -1; }
            else { nx_err("%s: sparse section %d uses encryption type %d (not supported)", n->id, s, S->crypt_type); return -1; }
        }
        buf += k; off += k; len -= k;
    }
    return 0;
}

// the sparse table (SparseInfo @0x148: table offset (8) and size (8) from physical_offset, BucketTree header (0x10), physical_offset (8) @0x168, generation (2) @0x170).
// The table is AES-CTR with the section's counter whose generation half is the sparse generation << 16, at its own body position; its layout is the BKTR relocation
// table's (a 0x4000 header node: set count @4, end offset @8; then 0x4000 entry sets: count @4, end @8, entries @0x10 of 0x14: virtual (8), physical (8), storage index (4))
static int sparse_load(NxNca *n, int s, const uint8_t *fh) {
    NxSection *S = &n->sec[s]; uint8_t *tb = NULL; NxSparse *sp = NULL; NxSparseInfo si;
    int rc = nx_nca_parse_sparse_info(fh, S->ctr, n->size, n->key_ok || S->crypt_type == 1, &si);
    if (rc == -1) NX_FAIL("%s: section %d: bad sparse table header", n->id, s);
    if (rc == -3) NX_FAIL("%s: %s", n->id, n->key_why);
    if (rc == -2) NX_FAIL("%s: section %d: sparse table out of bounds", n->id, s);
    if (!(sp = calloc(1, sizeof *sp))) NX_FAIL("out of memory");
    sp->phys_base = si.phys_base;
    if (si.entry_count) {
        if (!(tb = malloc((size_t)si.table_size))) NX_FAIL("out of memory");
        if (S->crypt_type == 1 ? nca_read(n, tb, (size_t)si.table_size, si.phys_base + si.table_off) : ctr_read(n, si.ctr_tmpl, si.phys_base + si.table_off, tb, (size_t)si.table_size)) goto fail;
        uint32_t bad = 0; int64_t ne = nx_map_count(tb, (size_t)si.table_size, 0x3FF0 / 0x14, &bad);
        if (ne == -1) NX_FAIL("%s: section %d: bad sparse table (%u entry sets; wrong key or counter?)", n->id, s, u32(tb + 4));
        if (ne < 0) NX_FAIL("%s: section %d: bad sparse entry set %u", n->id, s, bad);
        sp->nr = (uint32_t)ne;
        if (sp->nr != si.entry_count) NX_FAIL("%s: section %d: the sparse table has %u entries, its header %u", n->id, s, sp->nr, si.entry_count);
        sp->r = calloc(sp->nr, sizeof *sp->r);
        if (!sp->r) NX_FAIL("out of memory");
        nx_map_relocs(tb, (size_t)si.table_size, sp->r, sp->nr);
        for (uint32_t i = 0; i < sp->nr; i++) if (sp->r[i].patch > 1) NX_FAIL("%s: section %d: sparse entry %u has storage index %u", n->id, s, i, sp->r[i].patch);
        if (getenv("NX_DEBUG")) fprintf(stderr, "nximport: %s section %d: sparse, %u entries, table @%#llx+%#llx, data from %#llx, generation %u, virtual end %#llx\n", n->id, s, sp->nr,
                                        (unsigned long long)(si.phys_base + si.table_off), (unsigned long long)si.table_size, (unsigned long long)si.phys_base, si.generation, (unsigned long long)sp->r[sp->nr - 1].end);
        free(tb);
    }
    S->sparse = sp;
    return 0;
fail:
    free(tb); if (sp) { free(sp->r); free(sp); } return -1;
}

static int sec_read_plain(NxNca *n, int s, uint64_t off, uint8_t *buf, size_t len) {   // non-BKTR section bytes
    NxSection *S = &n->sec[s];
    if (off > S->size || len > S->size - off) { nx_err("%s: read past section %d (%llu + %zu > %llu)", n->id, s, (unsigned long long)off, len, (unsigned long long)S->size); return -1; }
    if (S->sparse) return sparse_read(n, s, off, buf, len);
    if (S->crypt_type == 1) return nca_read(n, buf, len, S->off + off);
    if (S->crypt_type == 3 || S->crypt_type == 4) { if (!n->key_ok) { nx_err("%s: %s", n->id, n->key_why); return -1; } return ctr_read(n, S->ctr, S->off + off, buf, len); }
    nx_err("%s: section %d uses encryption type %d (not supported)", n->id, s, S->crypt_type); return -1;
}

int nx_nca_set_base(NxNca *p, int s, NxNca *base, int base_sec) {
    NxSection *S = &p->sec[s]; uint8_t *rb = NULL, *sb = NULL; NxBktr *b = NULL; NxBktrInfo bi;
    if (S->crypt_type != 4) { nx_err("%s: section %d is not a patch (BKTR) section", p->id, s); return -1; }
    int brc = nx_nca_parse_bktr_info(p->hdr + 0x400 + 0x200 * s, S->size, &bi);
    if (brc == -1) NX_FAIL("%s: section %d has no BKTR headers", p->id, s);
    if (brc < 0) NX_FAIL("%s: BKTR tables out of bounds", p->id);
    if (!(rb = malloc((size_t)bi.reloc_size)) || (bi.sub_size && !(sb = malloc((size_t)bi.sub_size))) || !(b = calloc(1, sizeof *b))) NX_FAIL("out of memory");
    if (sec_read_plain(p, s, bi.reloc_off, rb, (size_t)bi.reloc_size) || (bi.sub_size && sec_read_plain(p, s, bi.sub_off, sb, (size_t)bi.sub_size))) goto fail;
    if (sb && getenv("NX_DEBUG")) { fprintf(stderr, "nximport: %s BKTR reloc @%#llx+%#llx:", p->id, (unsigned long long)bi.reloc_off, (unsigned long long)bi.reloc_size); for (int i = 0; i < 0x20; i++) fprintf(stderr, " %02x", rb[i]); fprintf(stderr, "\n  subsec @%#llx+%#llx:", (unsigned long long)bi.sub_off, (unsigned long long)bi.sub_size); for (int i = 0; i < 0x20; i++) fprintf(stderr, " %02x", sb[i]); fprintf(stderr, "\n"); }
    // both blocks: maps_raw.rs. The region after the data (the tables) uses the section's own counter: one subsection more, with section_ctr_low
    uint32_t bad = 0; int64_t ne = nx_map_count(rb, (size_t)bi.reloc_size, 0x3FF0 / 0x14, &bad);
    if (ne == -1) NX_FAIL("%s: bad relocation block", p->id);
    if (ne < 0) NX_FAIL("%s: bad relocation bucket", p->id);
    b->total = u64(rb + 8); b->nr = (uint32_t)ne;
    if (!(b->r = calloc((size_t)b->nr + 1, sizeof *b->r))) NX_FAIL("out of memory");
    nx_map_relocs(rb, (size_t)bi.reloc_size, b->r, b->nr);
    if (bi.base_only) {
        if (!b->nr) NX_FAIL("%s: empty relocation block", p->id);
        for (uint32_t i = 0; i < b->nr; i++) if (b->r[i].patch) NX_FAIL("%s: patch data without a subsection table", p->id);
        goto ready;
    }
    ne = nx_map_count(sb, (size_t)bi.sub_size, 0x3FF, &bad);
    if (ne == -1) NX_FAIL("%s: bad subsection block", p->id);
    uint64_t data_end = u64(sb + 8);   // the patch data's end: the relocation table's offset (newer NCAs) or the subsection's (hactool's check)
    if (data_end != bi.reloc_off && data_end != bi.sub_off) NX_FAIL("%s: the subsection block's size does not match the tables", p->id);
    if (ne < 0) NX_FAIL("%s: bad subsection bucket", p->id);
    b->ns = (uint32_t)ne + 1;
    if (!(b->s = calloc(b->ns, sizeof *b->s))) NX_FAIL("out of memory");
    nx_map_subsecs(sb, (size_t)bi.sub_size, b->s, b->ns, data_end, bi.ctr_val, S->size);
ready:
    b->tables_off = bi.reloc_off;
    free(rb); free(sb);
    free(S->bktr); S->bktr = b; S->base = base; S->base_sec = base_sec;
    return 0;
fail:
    free(rb); free(sb); if (b) { free(b->r); free(b->s); free(b); } return -1;
}

// A base whose program NCA has no RomFS section (Batman: Arkham Knight's 7 MB base, only ExeFS and a logo) gives the patch no base: its relocations must then all point
// into the update's own data. One that points into the base is refused here, before a check of the hash levels would read it and call the update damaged
int nx_nca_set_update_base(NxNca *upd, int s, NxNca *base, int base_sec, uint32_t version) {
    if (nx_nca_set_base(upd, s, base_sec >= 0 ? base : NULL, base_sec)) return -1;
    if (base_sec >= 0) return 0;
    const NxBktr *b = upd->sec[s].bktr;
    for (uint32_t r = 0; r < b->nr; r++) if (!b->r[r].patch && b->r[r].end > b->r[r].virt) {
        nx_err("the update v%u reads parts of the base game's RomFS, and the base has no RomFS: the base is not the one this update was made for", version);
        return -1;
    }
    return 0;
}

static int bktr_read(NxNca *n, int s, uint64_t off, uint8_t *buf, size_t len) {
    NxSection *S = &n->sec[s]; const NxBktr *b = S->bktr;
    if (!b) { nx_err("%s: patch section %d has no base (the base game's NSP/XCI is needed)", n->id, s); return -1; }
    while (len) {
        size_t k = len;
        const NxReloc *r = nx_map_reloc_at(b->r, b->nr, off, &k);
        if (!r) { nx_err("%s: offset %llu is outside the patch's relocation table", n->id, (unsigned long long)off); return -1; }
        uint64_t phys = r->phys + (off - r->virt);
        if (!r->patch) { if (!S->base) { nx_err("%s: patch section %d has no base", n->id, s); return -1; } if (nx_sec_read_raw(S->base, S->base_sec, phys, buf, k)) return -1; }   // the base's raw bytes: its compression (if any) is below the patch's
        else {
            if (!n->key_ok) { nx_err("%s: %s", n->id, n->key_why); return -1; }
            size_t done = 0;
            while (done < k) {
                uint8_t tmpl[16]; memcpy(tmpl, S->ctr, 16);
                size_t m = nx_map_subsec_at(b->s, b->ns, phys + done, k - done, tmpl);
                if (!m) { nx_err("%s: offset outside the subsection table", n->id); return -1; }   // at or past the section's end (a damaged relocation table): no bytes there
                if (ctr_read(n, tmpl, S->off + phys + done, buf + done, m)) return -1;
                done += m;
            }
        }
        buf += k; off += k; len -= k;
    }
    return 0;
}

int nx_sec_read_unchecked(NxNca *n, int s, uint64_t off, void *buf, size_t len) {
    if (s < 0 || s > 3 || !n->sec[s].present) { nx_err("%s: no section %d", n->id, s); return -1; }
    if (n->sec[s].crypt_type == 4) return bktr_read(n, s, off, buf, len);
    return sec_read_plain(n, s, off, buf, len);
}
// The section's raw bytes, checked against its hash layers when the importer set that up (nx_sec_verify). A patch reads its base's bytes through the base's
// own nx_sec_read_raw (bktr_read), so a damaged base is named as the base, not as the update that reads it
int nx_sec_read_raw(NxNca *n, int s, uint64_t off, void *buf, size_t len) {
    if (nx_sec_read_unchecked(n, s, off, buf, len)) return -1;
    NxCheck *k = n->sec[s].check;
    return k ? k->read(k, n, s, off, buf, len) : 0;
}

// ---------------------------------------------------------------- compression
// NcaFsHeader.CompressionInfo @0x178: table offset (8), table size (8), BucketTree header (0x10: "BKTR", version 1, entry count). The layer sits above the
// hash layer (Atmosphère's CreateStorageByRawStorage: hash, then compression), so the table offset and the entries' physical offsets count from the data
// level (S->data_off: the IVFC data level or the PFS0), and the decompressed bytes are the RomFS/PFS0 itself. The table: maps_raw.rs.
static int comp_load(NxNca *n, int s) {
    NxSection *S = &n->sec[s]; uint8_t *tb = NULL; NxComp *c = NULL; NxCompInfo ci;
    int crc = nx_nca_parse_comp_info(n->hdr + 0x400 + 0x200 * s, &ci);
    if (crc == -1) NX_FAIL("%s: section %d: bad compression table header", n->id, s);
    if (crc == -2) NX_FAIL("%s: section %d: %u compression entries (not supported)", n->id, s, ci.entry_count);   // more than 1.39 M entries would need L2 nodes
    if (crc < 0) NX_FAIL("%s: section %d: compression table out of bounds", n->id, s);
    if (!(tb = malloc((size_t)ci.need)) || !(c = calloc(1, sizeof *c))) NX_FAIL("out of memory");
    if (nx_sec_read_raw(n, s, S->data_off + ci.table_off, tb, (size_t)ci.need)) goto fail;
    if (u32(tb + 4) != ci.sets) NX_FAIL("%s: section %d: compression table root has %u entry sets, expected %u", n->id, s, u32(tb + 4), ci.sets);
    c->total = u64(tb + 8); c->table_off = ci.table_off; c->cache.comp = c; c->cache.cached = UINT32_MAX;
    if (!(c->e = calloc(ci.entry_count, sizeof *c->e))) NX_FAIL("out of memory");
    uint32_t i = 0; int64_t got = nx_map_comps(tb, (size_t)ci.need, c->e, ci.entry_count, ci.table_off, &i); const NxCompEntry *x = &c->e[i];
    if (got == -1) NX_FAIL("%s: section %d: bad compression entry set %u", n->id, s, i);
    if (got < 0) NX_FAIL("%s: section %d: bad compression entry %u (virtual %#llx..%#llx, physical %#llx+%#x, type %d)", n->id, s, i, (unsigned long long)x->virt, (unsigned long long)x->end, (unsigned long long)x->phys, x->psize, x->type);
    c->n = (uint32_t)got;
    if (getenv("NX_DEBUG")) fprintf(stderr, "nximport: %s section %d: %u compression entries, table @%#llx+%#llx, %llu bytes decompressed\n", n->id, s, c->n, (unsigned long long)ci.table_off, (unsigned long long)ci.table_size, (unsigned long long)c->total);
    free(tb); S->comp = c; return 0;
fail:
    free(tb); if (c) { free(c->e); free(c); } return -1;
}

void nx_comp_cache_free(NxCompCache *c) { free(c->out); free(c->in); memset(c, 0, sizeof *c); }

// ---- the shared cache of decoded entries (nx_internal.h nx_sec_share). An entry is (its section's table, its index there); it lives in the shard its index
// picks, so entries read one after the other spread over the shards and two threads meet on a lock only when they read entries of one shard at the same moment.
// A shard holds at most SHC_SLOTS entries and its share of the budget; the least recently used go first. A hit copies out under the shard's lock (an entry is
// 64 KiB at most in the titles seen: microseconds); a miss decodes outside any lock, so two threads that miss the same entry at once both decode it and the
// second result is dropped.
enum { SHC_SHARDS = 8, SHC_SLOTS = 128 };   // 1024 entries: 16 MiB of entries of 16 KiB, the mean of those Echoes of Wisdom reads in part
typedef struct ShcSlot { const NxComp *comp; uint32_t idx; size_t size; uint8_t *buf; uint64_t used; } ShcSlot;
static struct ShcShard { pthread_mutex_t lock; ShcSlot slot[SHC_SLOTS]; size_t held; uint64_t clock; } shc[SHC_SHARDS] = {
    { .lock = PTHREAD_MUTEX_INITIALIZER }, { .lock = PTHREAD_MUTEX_INITIALIZER }, { .lock = PTHREAD_MUTEX_INITIALIZER }, { .lock = PTHREAD_MUTEX_INITIALIZER },
    { .lock = PTHREAD_MUTEX_INITIALIZER }, { .lock = PTHREAD_MUTEX_INITIALIZER }, { .lock = PTHREAD_MUTEX_INITIALIZER }, { .lock = PTHREAD_MUTEX_INITIALIZER } };
static _Atomic size_t shc_budget = NX_SHCACHE_BYTES;
#ifdef NX_TEST_HOOKS
static _Atomic uint64_t shc_hits, shc_misses;
#endif
static struct ShcShard *shc_shard(const NxComp *c, uint32_t idx) { return &shc[(idx + (uint32_t)((uintptr_t)c >> 6)) % SHC_SHARDS]; }
static void shc_drop(struct ShcShard *sh, ShcSlot *x) { sh->held -= x->size; free(x->buf); memset(x, 0, sizeof *x); }
// 1: bytes [off, off + k) of the entry copied into buf; 0: the entry is not held
static int shc_get(const NxComp *c, uint32_t idx, size_t off, uint8_t *buf, size_t k) {
    struct ShcShard *sh = shc_shard(c, idx); int hit = 0;
    pthread_mutex_lock(&sh->lock);
    for (int i = 0; i < SHC_SLOTS; i++) { ShcSlot *x = &sh->slot[i]; if (x->buf && x->comp == c && x->idx == idx) { memcpy(buf, x->buf + off, k); x->used = ++sh->clock; hit = 1; break; } }
    pthread_mutex_unlock(&sh->lock);
#ifdef NX_TEST_HOOKS
    if (hit) shc_hits++; else shc_misses++;
#endif
    return hit;
}
// Takes blk (malloc'd, the entry decoded): kept, or freed when the entry is larger than a shard's share or another thread put it in first
static void shc_put(const NxComp *c, uint32_t idx, uint8_t *blk, size_t size) {
    struct ShcShard *sh = shc_shard(c, idx); size_t share = shc_budget / SHC_SHARDS;
    if (size > share) { free(blk); return; }
    pthread_mutex_lock(&sh->lock);
    ShcSlot *at = NULL;
    for (int i = 0; i < SHC_SLOTS; i++) { ShcSlot *x = &sh->slot[i]; if (x->buf && x->comp == c && x->idx == idx) { pthread_mutex_unlock(&sh->lock); free(blk); return; } }
    for (;;) {   // room: a free slot and the bytes, the least recently used entries going first
        ShcSlot *old = NULL; at = NULL;
        for (int i = 0; i < SHC_SLOTS; i++) { ShcSlot *x = &sh->slot[i]; if (!x->buf) { if (!at) at = x; } else if (!old || x->used < old->used) old = x; }
        if ((at && sh->held + size <= share) || !old) break;
        shc_drop(sh, old);
    }
    at->comp = c; at->idx = idx; at->size = size; at->buf = blk; at->used = ++sh->clock; sh->held += size;
    pthread_mutex_unlock(&sh->lock);
}
static void shc_forget(const NxComp *c) {   // a section closing: its entries go
    for (int s = 0; s < SHC_SHARDS; s++) {
        pthread_mutex_lock(&shc[s].lock);
        for (int i = 0; i < SHC_SLOTS; i++) if (shc[s].slot[i].buf && shc[s].slot[i].comp == c) shc_drop(&shc[s], &shc[s].slot[i]);
        pthread_mutex_unlock(&shc[s].lock);
    }
}
#ifdef NX_TEST_HOOKS
void nx_shcache_budget(size_t bytes) { shc_budget = bytes; }
void nx_shcache_stats(uint64_t *hits, uint64_t *misses, uint64_t *held, uint64_t *entries) {
    uint64_t h = 0, n = 0;
    for (int s = 0; s < SHC_SHARDS; s++) { pthread_mutex_lock(&shc[s].lock); h += shc[s].held; for (int i = 0; i < SHC_SLOTS; i++) n += shc[s].slot[i].buf != NULL; pthread_mutex_unlock(&shc[s].lock); }
    if (hits) *hits = shc_hits;
    if (misses) *misses = shc_misses;
    if (held) *held = h;
    if (entries) *entries = n;
}
#endif

static void comp_free(NxComp *c) { if (!c) return; if (c->shared) shc_forget(c); free(c->e); nx_comp_cache_free(&c->cache); free(c); }

static int comp_read(NxNca *n, int s, uint64_t voff, uint8_t *buf, size_t len, NxCompCache *cc) {   // voff: from the data level's start
    NxSection *S = &n->sec[s]; NxComp *c = S->comp; NxCompCache own; int rc = -1;
    memset(&own, 0, sizeof own);
    if (!cc) cc = c->shared ? &own : &c->cache;   // shared: this call's own scratch for the compressed bytes, nothing of the section written
    if (!c->shared && cc->comp != c) { cc->comp = c; cc->cached = UINT32_MAX; }   // a thread's scratch moving to another section
    if (voff > c->total || len > c->total - voff) { nx_err("%s: read past the decompressed section %d (%llu + %zu > %llu)", n->id, s, (unsigned long long)voff, len, (unsigned long long)c->total); goto out; }
    while (len) {
        size_t k = len;
        const NxCompEntry *e = nx_map_comp_at(c->e, c->n, voff, &k); if (!e) { nx_err("%s: offset %llu is outside the compression table", n->id, (unsigned long long)voff); goto out; }
        size_t vs = (size_t)(e->end - e->virt);
        if (e->type == 1) memset(buf, 0, k);
        else if (e->type == 0) { if (nx_sec_read_raw(n, s, S->data_off + e->phys + (voff - e->virt), buf, k)) goto out; }   // stored: in place
        else {   // LZ4: the whole block; straight into buf when the read covers it all, else kept for the next read (the shared cache, or the caller's last entry)
            uint32_t idx = (uint32_t)(e - c->e); int whole = voff == e->virt && k == vs; size_t at = (size_t)(voff - e->virt);
            if (!whole && c->shared && shc_get(c, idx, at, buf, k)) {}
            else if (whole || c->shared || cc->cached != idx) {
                if (cc->incap < e->psize) { uint8_t *i = realloc(cc->in, e->psize); if (!i) { nx_err("out of memory"); goto out; } cc->in = i; cc->incap = e->psize; }
                if (nx_sec_read_raw(n, s, S->data_off + e->phys, cc->in, e->psize)) goto out;
                uint8_t *dst = buf, *blk = NULL;
                if (!whole && c->shared) { if (!(blk = malloc(vs))) { nx_err("out of memory"); goto out; } dst = blk; }
                else if (!whole) {
                    cc->cached = UINT32_MAX;
                    if (cc->outcap < vs) { uint8_t *o = realloc(cc->out, vs); if (!o) { nx_err("out of memory"); goto out; } cc->out = o; cc->outcap = vs; }
                    dst = cc->out;
                }
                long got = nx_lz4_decompress(cc->in, e->psize, dst, vs);
                if (got != (long)vs) { free(blk); nx_err("%s: section %d: LZ4 block at %llu does not decompress to %zu bytes", n->id, s, (unsigned long long)e->phys, vs); goto out; }
                if (blk) { memcpy(buf, blk + at, k); shc_put(c, idx, blk, vs); }
                else if (!whole) { cc->cached = idx; memcpy(buf, cc->out + at, k); }
            } else memcpy(buf, cc->out + at, k);
        }
        buf += k; voff += k; len -= k;
    }
    rc = 0;
out:
    if (cc == &own) nx_comp_cache_free(&own);
    return rc;
}

int nx_sec_prepare(NxNca *n, int s) {
    if (s < 0 || s > 3 || !n->sec[s].present) { nx_err("%s: no section %d", n->id, s); return -1; }
    NxSection *S = &n->sec[s];
    return S->compressed && !S->comp ? comp_load(n, s) : 0;
}
int nx_sec_share(NxNca *n, int s) {
    if (nx_sec_prepare(n, s)) return -1;
    if (n->sec[s].comp) n->sec[s].comp->shared = 1;
    return 0;
}

int nx_sec_read_tc(NxNca *n, int s, uint64_t off, void *buf, size_t len, NxCompCache *cc) {
    if (s < 0 || s > 3 || !n->sec[s].present) { nx_err("%s: no section %d", n->id, s); return -1; }
    NxSection *S = &n->sec[s];
    if (!S->compressed) return nx_sec_read_raw(n, s, off, buf, len);
    if (!S->comp && comp_load(n, s)) return -1;
    if (off < S->data_off) {   // the hash layers: raw
        size_t k = len; if (off + k > S->data_off) k = (size_t)(S->data_off - off);
        if (nx_sec_read_raw(n, s, off, buf, k)) return -1;
        buf = (uint8_t *)buf + k; off += k; len -= k;
    }
    return len ? comp_read(n, s, off - S->data_off, buf, len, cc) : 0;
}
int nx_sec_read(NxNca *n, int s, uint64_t off, void *buf, size_t len) { return nx_sec_read_tc(n, s, off, buf, len, NULL); }
uint64_t nx_sec_chunk_end(NxNca *n, int s, uint64_t off, uint64_t want_end, uint64_t limit) {
    if (s < 0 || s > 3 || !n->sec[s].present) return want_end;
    const NxSection *S = &n->sec[s]; const NxComp *c = S->comp;
    if (n->store && n->store->unit_end && !S->compressed && !S->sparse && S->crypt_type != 4 && want_end < limit) {   // an NCZ's blocks: one worker each
        uint64_t end = n->store->unit_end(n->store, S->off + want_end) - S->off;
        if (S->check && end > off + S->check->block) end -= (end - S->check->at) & (S->check->block - 1);   // whole hash blocks: one across two chunks is read twice
        return end < limit ? end : limit;
    }
    if (!S->compressed || !c || want_end >= limit || want_end <= S->data_off) return want_end;
    uint64_t v = want_end - S->data_off; if (v >= c->total) return want_end;
    size_t k = 0;
    const NxCompEntry *e = nx_map_comp_at(c->e, c->n, v, &k); if (!e || e->type != 3 || v == e->virt) return want_end;   // not inside an LZ4 entry: the boundary is free
    uint64_t end = S->data_off + e->end; (void)off;
    return end < limit ? end : limit;   // the entry ends past limit: the chunk takes the rest anyway
}
int nx_bktr_maps_to_base(const NxNca *n, int s, uint64_t off, uint64_t size, uint64_t *base_off) {
    const NxSection *S = &n->sec[s]; if (S->crypt_type != 4 || !S->bktr || !size) return 0;
    if (!S->base) return 0;   // a patch over a base with no RomFS reads only its own data (nximport.c)
    if (S->compressed || S->base->sec[S->base_sec].compressed) return 0;   // the relocations map compressed bytes, not the files' (which the reader decompresses)
    return nx_map_to_base(S->bktr->r, S->bktr->nr, off, size, base_off);
}

static int find_titlekey(const NxContainer *c, const uint8_t rights[16], uint8_t key[16]) {
    for (int i = 0; i < c->ntik; i++) if (!memcmp(c->tik[i].rights, rights, 16)) { memcpy(key, c->tik[i].key, 16); return 1; }
    int found = 0;
    pthread_mutex_lock(&g_keys_mu);
    for (int i = 0; i < nx_keys.ntk; i++) if (!memcmp(nx_keys.tk[i].rights, rights, 16)) { memcpy(key, nx_keys.tk[i].key, 16); found = 1; break; }
    pthread_mutex_unlock(&g_keys_mu);
    return found;
}

// the size bytes at off of fd hash to an SHA-256 that starts as name says (a console's NCA is named by the first half of its SHA-256) → 1
static int named_by_sha(int fd, uint64_t off, uint64_t size, const char *name) {
    uint8_t id[16], sha[32], *b; NxSha256 h;
    if (nx_hex_prefix(name, id) || !(b = malloc(NX_CHUNK))) return 0;
    nx_sha256_init(&h);
    for (uint64_t o = 0; o < size; ) { size_t k = size - o < NX_CHUNK ? (size_t)(size - o) : NX_CHUNK; if (nx_pread_all(fd, b, k, off + o)) { free(b); return 0; } nx_sha256_update(&h, b, k); o += k; }
    free(b); nx_sha256_final(&h, sha);
    return !memcmp(sha, id, 16);
}

int nx_nca_open(NxNca *n, const NxContainer *c, const NxEntry *e) { return nx_nca_open_store(n, c, e, NULL); }
int nx_nca_open_store(NxNca *n, const NxContainer *c, const NxEntry *e, NxStore *store) {
    memset(n, 0, sizeof *n); n->fd = c->fd; n->base_off = e->off; n->size = store ? store->size : e->size; n->store = store;
    snprintf(n->id, sizeof n->id, "%.64s", e->name);   // the whole name: a meta NCA's, <32 hex digits>.cnmt.nca, is 41 characters (cut to 40, players saw ".cnmt.nc")
    if (!nx_keys.loaded) { nx_err("keys not loaded (nximport_keys)"); return -1; }
    if (n->size < 0xC00) { nx_err("%s: too small for an NCA", n->id); return -1; }
    // A container shorter than the NCAs its table lists was cut off when it was copied (issues #488, #674): the message starts with the container's file name,
    // which the app's card names to the player (dev.peanuts.build.Compressed.failure). #1408: an entry can also run past the file's end while the
    // NCA in it is whole, its table's size larger than the NCA (NARUTO X BORUTO's US DLC Pack 5: its meta NCA's entry 19968 bytes, 10816 past the end; Eden
    // reads it). The NCA's own header gives its size: when that fits in the file and the bytes hash to the NCA's name, the NCA is taken at that size, else cut off
    uint64_t file_size = 0, avail = UINT64_MAX; int past = 0;
    if (!store) { struct stat st; if (!fstat(n->fd, &st)) { file_size = (uint64_t)st.st_size; avail = file_size < e->off ? 0 : file_size - e->off; past = e->size > avail; } }
#define NCA_CUT_OFF() do { nx_err("%s: %s lies outside its file (%llu + %llu > %llu bytes): the file is cut off", nx_nca_leaf_name(c->path), n->id, (unsigned long long)e->off, (unsigned long long)e->size, (unsigned long long)file_size); return -1; } while (0)
    if (past && avail < 0xC00) NCA_CUT_OFF();
    if (nca_read(n, n->hdr, 0xC00, 0)) return -1;
    if (nx_nca_decrypt_header(n->hdr, nx_keys.header_key) < 0) {
        if (past) NCA_CUT_OFF();
        nx_err("%s: not an NCA (wrong header key?)", n->id); return -1;
    }
    NxNcaMeta meta; nx_nca_parse_header(n->hdr, &meta);
    if (past) { if (meta.nca_size < 0xC00 || meta.nca_size > avail || !named_by_sha(n->fd, e->off, meta.nca_size, e->name)) NCA_CUT_OFF(); n->size = meta.nca_size; }
#undef NCA_CUT_OFF
    n->content_type = meta.content_type; n->title_id = meta.title_id; n->key_gen = meta.key_gen; n->has_rights = meta.has_rights;
    uint8_t tk[16]; int has_tk = meta.has_rights ? find_titlekey(c, meta.rights_id, tk) : 0;
    n->key_ok = nx_nca_resolve_key(n->hdr, &meta, &nx_keys, has_tk, tk, c && c->personal, n->key_raw, &n->key, n->key_why);
    for (int i = 0; i < 4; i++) {
        NxSectionHeader sh;
        if (!nx_nca_parse_section(n->hdr, i, &sh)) continue;
        NxSection *S = &n->sec[i];
        S->present = 1; S->off = sh.off; S->size = sh.size; S->fs_type = sh.fs_type; S->hash_type = sh.hash_type; S->crypt_type = sh.crypt_type;
        memcpy(S->ctr, sh.ctr, sizeof S->ctr);
        if (sh.has_sparse && sparse_load(n, i, n->hdr + 0x400 + 0x200 * i)) { nx_nca_close(n); return -1; }   // a sparse section (sparse_load; was "not supported")
        // A section lies inside its NCA (media units of 0x200: no sum here can wrap). A sparse section's range is virtual, larger than the NCA: its table and
        // data are checked where they are read (sparse_load, sparse_read)
        if (sh.me < sh.ms || (!S->sparse && sh.me * 0x200 > n->size)) { nx_err("%s: section %d (%#llx..%#llx) lies outside the NCA (%#llx bytes)", n->id, i, (unsigned long long)sh.off, (unsigned long long)(sh.me * 0x200), (unsigned long long)n->size); nx_nca_close(n); return -1; }
        if (sh.has_comp) {   // CompressionInfo: the table is read on the first read of the section (comp_load)
            if (!sh.comp_header_ok) { nx_err("%s: section %d: bad compression table header", n->id, i); nx_nca_close(n); return -1; }
            S->compressed = 1;
        }
        S->data_off = sh.data_off;
    }
    return 0;
}

void nx_nca_close(NxNca *n) { for (int i = 0; i < 4; i++) { if (n->sec[i].check) { n->sec[i].check->free(n->sec[i].check); n->sec[i].check = NULL; } if (n->sec[i].bktr) { free(n->sec[i].bktr->r); free(n->sec[i].bktr->s); free(n->sec[i].bktr); n->sec[i].bktr = NULL; } comp_free(n->sec[i].comp); n->sec[i].comp = NULL; if (n->sec[i].sparse) { free(n->sec[i].sparse->r); free(n->sec[i].sparse); n->sec[i].sparse = NULL; } } }

// a sparse section with no entries holds no data (Castlevania: Belmont's Curse's base: its ExeFS is in the update only) and counts as absent
int nx_nca_find_section(const NxNca *n, int fs_type) { for (int i = 0; i < 4; i++) if (n->sec[i].present && n->sec[i].fs_type == fs_type && !(n->sec[i].sparse && !n->sec[i].sparse->nr)) return i; return -1; }

// ---------------------------------------------------------------- trees
NxNode *nx_node_new(const char *name, size_t nlen, int is_dir) {
    NxNode *n = calloc(1, sizeof *n); if (!n) return NULL;
    n->name = malloc(nlen + 1); if (!n->name) { free(n); return NULL; }
    memcpy(n->name, name, nlen); n->name[nlen] = 0; n->is_dir = is_dir; return n;
}
void nx_node_free(NxNode *n) { if (!n) return; for (int i = 0; i < n->nkids; i++) nx_node_free(n->kids[i]); free(n->kids); free(n->name); free(n); }

NxNode *nx_node_add(NxNode *d, NxNode *k) {
    int lo = nx_nca_node_insert_pos(d, k->name);
    if (lo < 0) { nx_err("repeated name %s", k->name); return NULL; }
    if (d->nkids == d->cap) { int nc = d->cap ? d->cap * 2 : 8; NxNode **nk = realloc(d->kids, sizeof *nk * (size_t)nc); if (!nk) { nx_err("out of memory"); return NULL; } d->kids = nk; d->cap = nc; }
    memmove(d->kids + lo + 1, d->kids + lo, sizeof *d->kids * (size_t)(d->nkids - lo)); d->kids[lo] = k; d->nkids++; return k;
}
int nx_node_read_tc(const NxNode *f, uint64_t off, void *buf, size_t len, NxCompCache *cc) {
    if (f->is_dir) { nx_err("%s is a directory", f->name); return -1; }
    if (off > f->size || len > f->size - off) { nx_err("%s: read past the end", f->name); return -1; }
    return nx_sec_read_tc(f->nca, f->sec, f->off + off, buf, len, cc);
}
int nx_node_read(const NxNode *f, uint64_t off, void *buf, size_t len) { return nx_node_read_tc(f, off, buf, len, NULL); }
int nx_node_read_whole(const NxNode *f, uint8_t **out, size_t max) {
    if (f->size > max) { nx_err("%s is too large (%llu bytes)", f->name, (unsigned long long)f->size); return -1; }
    uint8_t *b = malloc((size_t)f->size + 1); if (!b) { nx_err("out of memory"); return -1; }
    if (f->size && nx_node_read(f, 0, b, (size_t)f->size)) { free(b); return -1; }
    b[f->size] = 0; *out = b; return 0;
}

NxNode *nx_pfs0_tree(NxNca *n, int s) {
    NxSection *S = &n->sec[s]; uint8_t h[0x10]; uint8_t *tab = NULL; NxNode *root = NULL; NxFs0Header fh;
    if (!S->present || S->fs_type != NX_FS_PFS0) NX_FAIL("%s: section %d is not a PFS0", n->id, s);
    if (nx_sec_read(n, s, S->data_off, h, 0x10)) goto fail;
    int rc = nx_nca_parse_fs0_header(h, S->data_off, 0, 10000, 16u << 20, &fh);
    if (rc == -1) NX_FAIL("%s: section %d has no PFS0 header (wrong key?)", n->id, s);
    if (rc < 0) NX_FAIL("%s: bad PFS0 header", n->id);
    if (!(tab = malloc(fh.table_size + 1))) NX_FAIL("out of memory");
    if (nx_sec_read(n, s, S->data_off + 0x10, tab, fh.table_size)) goto fail;
    tab[fh.table_size] = 0;
    if (!(root = nx_node_new("", 0, 1))) NX_FAIL("out of memory");
    for (uint32_t i = 0; i < fh.count; i++) {
        NxFs0Entry fe;
        if (nx_nca_parse_fs0_entry(tab, fh.table_size, fh.count, fh.str_size, 0, i, fh.data_off, &fe)) NX_FAIL("%s: PFS0 name out of range", n->id);
        NxNode *f = nx_node_new((const char *)tab + fe.name_off, fe.name_len, 0); if (!f) NX_FAIL("out of memory");
        f->nca = n; f->sec = s; f->off = fe.off; f->size = fe.size;
        if (!nx_node_add(root, f)) { nx_node_free(f); goto fail; }
    }
    free(tab); return root;
fail:
    free(tab); nx_node_free(root); return NULL;
}

// left: how many more directory / file entries the walk may visit. A sound RomFS visits each entry once, and an entry takes at least 0x18 (directory) or 0x20
// (file) bytes of its table; entries that share children would otherwise make the tree grow exponentially with the depth
typedef struct { NxNca *n; int s; uint8_t *dm, *fm; uint64_t dms, fms, data, dirs_left, files_left; } RomCtx;
static int romfs_walk(RomCtx *c, NxNode *dir, uint32_t d, int depth) {
    if (depth > 64) { nx_err("RomFS too deep"); return -1; }
    NxRomfsDirEntry cur;
    if (nx_nca_romfs_dir_entry(c->dm, c->dms, d, NULL, &cur)) { nx_err("RomFS directory entry out of range"); return -1; }
    for (uint32_t file = cur.file; file != 0xFFFFFFFFu; ) {
        NxRomfsFileEntry fe;
        int rc = nx_nca_romfs_file_entry(c->fm, c->fms, file, c->data, &c->files_left, &fe);
        if (rc == -1) { nx_err("RomFS file entry out of range"); return -1; }
        if (rc == -2) { nx_err("RomFS has more files than its table holds"); return -1; }
        if (rc < 0) { nx_err("RomFS file name out of range"); return -1; }
        NxNode *k = nx_node_new((const char *)c->fm + fe.name_off, fe.name_len, 0); if (!k) { nx_err("out of memory"); return -1; }
        k->nca = c->n; k->sec = c->s; k->off = fe.off; k->size = fe.size;
        if (!nx_node_add(dir, k)) { nx_node_free(k); return -1; }
        file = fe.sibling;
    }
    for (uint32_t child = cur.child; child != 0xFFFFFFFFu; ) {
        NxRomfsDirEntry de;
        int rc = nx_nca_romfs_dir_entry(c->dm, c->dms, child, &c->dirs_left, &de);
        if (rc == -1) { nx_err("RomFS directory entry out of range"); return -1; }
        if (rc == -2) { nx_err("RomFS has more directories than its table holds"); return -1; }
        if (rc < 0) { nx_err("RomFS directory name out of range"); return -1; }
        NxNode *k = nx_node_new((const char *)c->dm + de.name_off, de.name_len, 1); if (!k) { nx_err("out of memory"); return -1; }
        if (!nx_node_add(dir, k)) { nx_node_free(k); return -1; }
        if (romfs_walk(c, k, child, depth + 1)) return -1;
        child = de.sibling;
    }
    return 0;
}

NxNode *nx_romfs_tree(NxNca *n, int s) {
    NxSection *S = &n->sec[s]; uint8_t h[0x50]; RomCtx c = { n, s, NULL, NULL, 0, 0, 0, 0, 0 }; NxNode *root = NULL; NxRomfsHeader rh;
    if (!S->present || S->fs_type != NX_FS_ROMFS) NX_FAIL("%s: section %d is not a RomFS", n->id, s);
    if (nx_sec_read(n, s, S->data_off, h, 0x50)) goto fail;
    int rc = nx_nca_parse_romfs_header(h, S->data_off, &rh);
    if (rc == -1) NX_FAIL("%s: section %d has no RomFS header (wrong key or base?)", n->id, s);
    if (rc < 0) NX_FAIL("%s: RomFS tables too large", n->id);
    c.dms = rh.dir_meta_size; c.fms = rh.file_meta_size; c.data = rh.data_base; c.dirs_left = rh.max_dirs; c.files_left = rh.max_files;
    if (!(c.dm = malloc((size_t)c.dms + 1)) || !(c.fm = malloc((size_t)c.fms + 1))) NX_FAIL("out of memory");
    if (nx_sec_read(n, s, S->data_off + rh.dir_meta_off, c.dm, (size_t)c.dms) || nx_sec_read(n, s, S->data_off + rh.file_meta_off, c.fm, (size_t)c.fms)) goto fail;
    if (!(root = nx_node_new("", 0, 1))) NX_FAIL("out of memory");
    if (romfs_walk(&c, root, 0, 0)) goto fail;
    free(c.dm); free(c.fm); return root;
fail:
    free(c.dm); free(c.fm); nx_node_free(root); return NULL;
}

// ---------------------------------------------------------------- titles
static int nacp_strings(NxNca *ctl, char name[256], char publisher[256]) {
    int s = nx_nca_find_section(ctl, NX_FS_ROMFS); if (s < 0) return -1;
    NxNode *root = nx_romfs_tree(ctl, s); if (!root) return -1;
    NxNode *f = nx_node_find(root, "control.nacp"); uint8_t *b = NULL; int rc = -1;
    if (f && !f->is_dir && f->size >= 0x3000 && !nx_node_read_whole(f, &b, 0x4000)) {
        // A control.nacp of system 20.0.0 and later may hold its titles deflated: the byte at 0x3215 is 1, the first two bytes are the deflated length and
        // the raw deflate stream that follows inflates to 32 entries of 0x300 bytes (Breath of the Wild 1.9.0's update). Read as plain text they are noise
        uint8_t *tl = NULL; size_t tb_len = 16u * 0x300; const uint8_t *tb = b;
        if (f->size >= 0x3216 && b[0x3215] == 1) {
            unsigned cl = b[0] | (unsigned)b[1] << 8; z_stream zs; memset(&zs, 0, sizeof zs);
            if (cl && cl <= 0x3000 - 2 && (tl = calloc(1, 0x6000)) && inflateInit2(&zs, -15) == Z_OK) {
                zs.next_in = b + 2; zs.avail_in = cl; zs.next_out = tl; zs.avail_out = 0x6000;
                int zr = inflate(&zs, Z_FINISH); inflateEnd(&zs);
                if ((zr == Z_STREAM_END || zr == Z_OK || zr == Z_BUF_ERROR) && zs.total_out >= 0x300) { tb = tl; tb_len = zs.total_out; }
            }
            if (tb == b) { nx_err("control.nacp: its deflated titles could not be read"); free(tl); free(b); nx_node_free(root); return -1; }
        }
        nx_nca_nacp_first_title(tb, tb_len, name, publisher);
        rc = 0;   // read: a control.nacp with no title entry leaves name and publisher as they were
        free(tl);
    }
    free(b); nx_node_free(root); return rc;
}

int nx_title_control(const NxTitle *t, NxNca *ctl) {
    if (!t->control[0]) return -1;
    char nm[48]; snprintf(nm, sizeof nm, "%s.nca", t->control);
    const NxEntry *e = nx_container_find(t->c, nm); if (!e) { nx_err("control NCA %s not in %s", nm, t->c->path); return -1; }
    return nx_nca_open(ctl, t->c, e);
}

// #1697, #1745, #1750: 1 when the first 0x400 bytes of the NCA at e decrypt to an NCA's header with prod.keys' header_key, as nx_nca_open_store
// reads them; 0 when they do not; -1 when they cannot be read. Quiet: a read that fails leaves the error the caller had
static int header_reads(const NxContainer *c, const NxEntry *e) {
    uint8_t h[0x400];
    if (e->size < 0xC00 || pread(c->fd, h, sizeof h, (off_t)e->off) != (ssize_t)sizeof h) return -1;
    return nx_nca_probe_header_magic(h, nx_keys.header_key);
}

// #1697, #1745, #1750: a title's meta NCA whose header does not decrypt to an NCA's said only "<nca>: not an NCA (wrong header key?)", and the app's
// card "Tap Retry", which can never help. Three players saw it on a base game while the probe of their update file, with the same keys, read its meta NCA:
// their keys were right. The rest of the file tells the cases apart, and the message says which, starting with the file's name, which the card names
// (dev.peanuts.build.Compressed): a header in the clear (a tool decrypted the NCA); one damaged NCA in a file whose other NCAs read with the same keys; or a
// file none of whose NCAs read with them (the header_key is not a console's, or the file is not a dump). Any other failure keeps the message it had, a
// cut-off file's too (an entry past the file's end: nx_nca_open_store says so)
static void meta_not_nca(const NxContainer *c, const NxEntry *e) {
    struct stat st; if (fstat(c->fd, &st) || e->off > (uint64_t)st.st_size || e->size > (uint64_t)st.st_size - e->off) return;
    if (header_reads(c, e) != 0) return;
    uint8_t raw[0x204];
    if (pread(c->fd, raw, sizeof raw, (off_t)e->off) == (ssize_t)sizeof raw && (!memcmp(raw + 0x200, "NCA3", 4) || !memcmp(raw + 0x200, "NCA2", 4))) {
        nx_err("%s: %s does not read as an NCA: its header is not encrypted, as a tool that decrypts NCAs leaves it", nx_nca_leaf_name(c->path), e->name); return;
    }
    int others = 0;
    for (int i = 0; i < c->n; i++) {
        const NxEntry *f = &c->e[i]; size_t l = strlen(f->name);
        if (f == e || l < 4 || (strcmp(f->name + l - 4, ".nca") && strcmp(f->name + l - 4, ".ncz"))) continue;
        int r = header_reads(c, f); if (r < 0) continue;
        if (r) { nx_err("%s: %s does not read as an NCA, while the file's other NCAs read with the same keys: the file is damaged", nx_nca_leaf_name(c->path), e->name); return; }
        others++;
    }
    nx_err("%s: %s does not read as an NCA, nor %s (wrong header key, or not a dump?)", nx_nca_leaf_name(c->path), e->name,
           others == 0 ? "is there another NCA in the file to try" : others == 1 ? "does the file's other NCA" : "do any of the file's other NCAs");
}

int nx_program, nx_program_max;   // nximport_set_program; nx_program_max, the highest program index 1-15 the CNMTs read name (nx_internal.h)
static int read_titles(NxContainer *c, NxTitle **out, int *count, int program, int *max_program, int labels) {
    NxTitle *ts = NULL; int n = 0;
    for (int i = 0; i < c->n; i++) {
        const NxEntry *e = &c->e[i]; size_t l = strlen(e->name);
        int is_meta = (l > 9 && !strcmp(e->name + l - 9, ".cnmt.nca")) || c->kind == 2;
        if (!is_meta) continue;
        NxNca m; if (nx_nca_open(&m, c, e)) { if (c->kind == 2) continue; meta_not_nca(c, e); goto fail; }
        if (m.content_type != 1) { nx_nca_close(&m); continue; }
        int s = nx_nca_find_section(&m, NX_FS_PFS0); NxNode *root = s >= 0 ? nx_pfs0_tree(&m, s) : NULL; if (s < 0) nx_err("%s: the meta NCA %s has no PFS0 section", c->path, e->name);
        if (!root && s >= 0 && !m.key_ok) nx_err("%s: %s: %s", nx_nca_leaf_name(c->path), e->name, m.key_why);   // names the file, as a cut-off one is (#1427)
        if (!root) { nx_nca_close(&m); goto fail; }
        NxNode *cf = NULL; for (int k = 0; k < root->nkids; k++) { size_t kl = strlen(root->kids[k]->name); if (kl > 5 && !strcmp(root->kids[k]->name + kl - 5, ".cnmt")) { cf = root->kids[k]; break; } }
        uint8_t *b = NULL;
        if (!cf || cf->size < 0x20 || nx_node_read_whole(cf, &b, 1u << 20)) { nx_node_free(root); nx_nca_close(&m); if (!cf) nx_err("%s: no .cnmt in %s", c->path, e->name); goto fail; }
        NxTitle t;
        nx_nca_parse_cnmt(b, (size_t)cf->size, program, max_program, &t);
        t.c = c; t.meta = e;
        free(b); nx_node_free(root); nx_nca_close(&m);
        if (t.kind < 0) continue;   // system/delta metas are not titles of the library
        if (labels) {
            NxNca ctl;
            if (!nx_title_control(&t, &ctl)) {
                nacp_strings(&ctl, t.name, t.publisher);
                nx_nca_close(&ctl);
            }
        }
        NxTitle *nt = realloc(ts, sizeof *nt * (size_t)(n + 1)); if (!nt) { nx_err("out of memory"); goto fail; } ts = nt; ts[n++] = t;
    }
    if (!n) { nx_err("%s: no title metadata (.cnmt.nca) found", c->path); goto fail; }
    *out = ts; *count = n; return 0;
fail:
    free(ts); return -1;
}

int nx_container_titles(NxContainer *c, NxTitle **out, int *count) {
    return read_titles(c, out, count, nx_program, &nx_program_max, 1);
}

// Direct mounts need content IDs only. ExeFS extraction reads the chosen
// control.nacp separately. Neither operation participates in a package import.
int nx_dump_titles(NxContainer *c, NxTitle **out, int *count) {
    return read_titles(c, out, count, 0, NULL, 0);
}
