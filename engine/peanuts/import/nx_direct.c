// libnximport: NSP Direct Stage 2 -- ExeFS-only extraction (nximport_extract_exefs) and direct
// read-only encrypted RomFS handle (nximport_romfs_*) for Python tools (ctypes) and Java RomfsCheck.
#define _FILE_OFFSET_BITS 64
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include "nximport.h"
#include "nx_internal.h"
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/stat.h>
#include <unistd.h>

#define DIRECT_MAX_FILES 4

static pthread_mutex_t g_direct_mu = PTHREAD_MUTEX_INITIALIZER;
static char g_direct_keys[1024];

static const char *leaf_of(const char *p) {
    const char *a = strrchr(p, '/'), *b = strrchr(p, '\\');
    const char *s = (!a || (b && b > a)) ? b : a;
    return s ? s + 1 : p;
}

uint64_t nx_dump_app(const char *s);
const char *nx_direct_paths(const char *spec, char *paths);

static int has_ncz(const NxContainer *c, char *out_name, size_t n) {
    for (int i = 0; i < c->n; i++) {
        size_t l = strlen(c->e[i].name);
        if (l > 4 && !strcasecmp(c->e[i].name + l - 4, ".ncz")) {
            if (out_name && n) snprintf(out_name, n, "%s", c->e[i].name);
            return 1;
        }
    }
    return 0;
}

static int crypt_supported(const NxNca *n, int sec, int patch_ok, const char *role) {
    int t = n->sec[sec].crypt_type;
    if (t == 1 || t == 3 || (t == 4 && patch_ok)) return 1;
    nx_err("the %s's RomFS section uses encryption type %d (%s), which cannot be read directly", role, t,
           t == 2 ? "AES-XTS" : t == 4 ? "a patch of another title's RomFS" : (t == 5 || t == 6) ? "AES-CTR without layer hashes" : "unknown");
    return 0;
}

static int open_direct_nca(NxNca *n, const NxTitle *t, const char *id, const char *role) {
    char nm[48];
    snprintf(nm, sizeof nm, "%s.nca", id);
    const NxEntry *e = id[0] ? nx_container_find(t->c, nm) : NULL;
    if (!e) {
        nx_err("%s: the %s NCA %s is not in the file", leaf_of(t->c->path), role, id[0] ? nm : "(none in CNMT)");
        return -1;
    }
    if (nx_nca_open(n, t->c, e)) return -1;
    if (!n->key_ok) {
        if (n->has_rights && t->c->personal)
            nx_err("%s: the %s NCA's ticket is personalized (its title key is wrapped for one console), which cannot be read", leaf_of(t->c->path), role);
        else
            nx_err("%s: the %s NCA cannot be decrypted: %s", leaf_of(t->c->path), role, n->key_why);
        nx_nca_close(n);
        return -1;
    }
    return 0;
}

static int ensure_keys_locked(void) {
    const char *kp = getenv("DM_NX_KEYS");
    if (kp && *kp) {
        if (nx_keys.loaded && !strcmp(g_direct_keys, kp)) return 0;
        g_direct_keys[0] = 0;
        if (nximport_keys(kp)) return -1;
        snprintf(g_direct_keys, sizeof g_direct_keys, "%s", kp);
        return 0;
    }
    if (nx_keys.loaded) return 0;
    nx_err("DM_NX_KEYS is not set and keys are not loaded");
    return -1;
}

// ---- directory and file helpers for nximport_extract_exefs

static int mkdirs_p(const char *path) {
    char buf[1200];
    size_t len = strlen(path);
    if (!len || len >= sizeof buf) { nx_err("path too long: %s", path); return -1; }
    memcpy(buf, path, len + 1);
    for (size_t i = 1; i <= len; i++) {
        if (buf[i] != '/' && buf[i] != '\\' && buf[i] != 0) continue;
        if (i == 2 && buf[1] == ':') continue;   // Windows drive prefix C:/
        char saved = buf[i];
        buf[i] = 0;
        if (buf[0]) {
            struct stat st;
            if (stat(buf, &st) != 0) {
                if (nx_mkdir(buf, 0755) && errno != EEXIST) {
                    nx_err("cannot create directory %s: %s", buf, strerror(errno));
                    return -1;
                }
            } else if (!S_ISDIR(st.st_mode)) {
                nx_err("%s exists and is not a directory", buf);
                return -1;
            }
        }
        buf[i] = saved;
    }
    return 0;
}

static void rm_tree_best_effort(const char *path) {
    struct stat st;
#ifdef _WIN32
    if (stat(path, &st) != 0) return;
#else
    if (lstat(path, &st) != 0) return;
    if (S_ISLNK(st.st_mode)) { unlink(path); return; }
#endif
    if (!S_ISDIR(st.st_mode)) { unlink(path); return; }
    DIR *d = opendir(path);
    if (!d) return;
    struct dirent *e;
    char child[1400];
    while ((e = readdir(d))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        if (snprintf(child, sizeof child, "%s/%s", path, e->d_name) < (int)sizeof child)
            rm_tree_best_effort(child);
    }
    closedir(d);
    rmdir(path);
}

// the staged folder goes into place file by file when it cannot be renamed there (GitHub issue #2524). On a Galaxy Tab S9+ (Android 16) the rename of
// <out>/.staging/updates/<version> to <out>/updates/<version> answers "Operation not permitted", on the SD card and on internal storage, every time, while the files
// in it were written and renamed in their own folder without trouble. So a folder that will not move is made at the destination and its entries moved one by one,
// and a file that will not move either is copied (synced) and its source removed.
// how: NX_MOVE_ANY the whole thing by one rename when the system allows it, as before; NX_MOVE_FILES no rename of a folder; NX_MOVE_COPY no rename at all. The last
// two are what the fallback does, for the unit test to run it where every rename works
static int copy_file_synced(const char *src, const char *dst) {
    char tmp[1400];
    if (snprintf(tmp, sizeof tmp, "%s.partial", dst) >= (int)sizeof tmp) { nx_err("output path too long"); return -1; }
    int in = open(src, O_RDONLY | O_CLOEXEC);
    if (in < 0) { nx_err("cannot read %s: %s", src, strerror(errno)); return -1; }
    int out = open(tmp, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0644);
    if (out < 0) { nx_err("cannot create %s: %s", tmp, strerror(errno)); close(in); return -1; }
    uint8_t *buf = malloc(NX_CHUNK);
    int rc = buf ? 0 : -1;
    if (!buf) nx_err("out of memory");
    while (!rc) {
        ssize_t got = read(in, buf, NX_CHUNK);
        if (got < 0) { if (errno == EINTR) continue; nx_err("read %s failed: %s", src, strerror(errno)); rc = -1; break; }
        if (!got) break;
        size_t put = 0;
        while (put < (size_t)got) {
            ssize_t w = write(out, buf + put, (size_t)got - put);
            if (w < 0) { if (errno == EINTR) continue; nx_err("write %s failed: %s", tmp, strerror(errno)); rc = -1; break; }
            put += (size_t)w;
        }
    }
    free(buf);
    if (!rc && fsync(out)) { nx_err("fsync %s failed: %s", tmp, strerror(errno)); rc = -1; }
    close(out);
    close(in);
    if (rc) { unlink(tmp); return -1; }
    unlink(dst);
    if (rename(tmp, dst)) { nx_err("rename %s -> %s failed: %s", tmp, dst, strerror(errno)); unlink(tmp); return -1; }
    return 0;
}

int nx_move_tree(const char *src, const char *dst, int how) {
    struct stat st;
    if (stat(src, &st) != 0) { nx_err("cannot move %s: %s", src, strerror(errno)); return -1; }
    int is_dir = S_ISDIR(st.st_mode);
    if (how == NX_MOVE_ANY || (how == NX_MOVE_FILES && !is_dir)) {
        if (!is_dir) unlink(dst);   // a file replaces the one there (Windows does not rename over a file)
        if (!rename(src, dst)) return 0;
        // a folder in the way (one the earlier version left) is not a refused move: never mix files into it
        if (is_dir && (errno == ENOTEMPTY || errno == EEXIST)) { nx_err("rename %s -> %s failed: %s", src, dst, strerror(errno)); return -1; }
    }
    int why = errno;   // what the rename said, for the message when the fallback fails too
    if (!is_dir) {
        if (copy_file_synced(src, dst)) return -1;
        unlink(src);
        return 0;
    }
    if (nx_mkdir(dst, 0755) && errno != EEXIST) {
        if (how == NX_MOVE_ANY) nx_err("rename %s -> %s failed: %s, and the folder cannot be made there: %s", src, dst, strerror(why), strerror(errno));
        else nx_err("cannot create directory %s: %s", dst, strerror(errno));
        return -1;
    }
    DIR *d = opendir(src);
    if (!d) { nx_err("cannot list %s: %s", src, strerror(errno)); return -1; }
    struct dirent *e;
    char a[1400], b[1400];
    int rc = 0;
    while (!rc && (e = readdir(d))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        if (snprintf(a, sizeof a, "%s/%s", src, e->d_name) >= (int)sizeof a || snprintf(b, sizeof b, "%s/%s", dst, e->d_name) >= (int)sizeof b) { nx_err("output path too long"); rc = -1; break; }
        rc = nx_move_tree(a, b, how);
    }
    closedir(d);
    // Not empty: the listing broke off or left an entry out, and the caller deletes the source next
    if (rc)
        return rc;
    if (!rmdir(src))
        return 0;
    if (errno != ENOTEMPTY && errno != EEXIST) return 0;
    nx_err("cannot move all of %s", src);
    return -1;
}

// The steps of the swap in their order also after a power loss, on a card that would write them in another one: waits for the folder, not for all the phone writes (sync)
static void on_disk(const char *dir) {
    int fd = open(dir, O_RDONLY | O_CLOEXEC);
    if (fd >= 0) { fsync(fd); close(fd); }
}

// The earlier version's folders wait in the staging folder until the new version is in place. BACK: they return, beside what never left. DROP: what is in place goes
enum { ASIDE, BACK, DROP };
static int set_aside(const char *out_dir, const char *stage, int how) {
    static const char *const names[] = { "base", "updates" };
    int rc = 0;
    on_disk(stage);
    for (int i = 0; i < 2; i++) {
        char in[1400], aside[1400];
        struct stat st;
        if (snprintf(in, sizeof in, "%s/%s", out_dir, names[i]) >= (int)sizeof in ||
            snprintf(aside, sizeof aside, "%s/old-%s", stage, names[i]) >= (int)sizeof aside) { nx_err("output path too long"); return -1; }
        const char *from = how == BACK ? aside : in;
        if (how == DROP) rm_tree_best_effort(in);
        if (stat(from, &st)) {
            if (errno == ENOENT) continue;
            nx_err("cannot look at %s: %s", from, strerror(errno));
            rc = -1;
        } else if (how == DROP || (how == BACK ? nx_move_tree(aside, in, NX_MOVE_FILES) : nx_move_tree(in, aside, NX_MOVE_ANY))) rc = -1;
    }
    on_disk(stage);
    on_disk(out_dir);
    return rc;
}

// `swapped` in the staging folder: all of the earlier version is aside, what is in place is the new one's. A failure empties `stage`, which keeps the only copy there
static int bring_back(const char *out_dir, char *stage, const char *swapped) {
    int rc = (!access(swapped, F_OK) && (set_aside(out_dir, stage, DROP) || rmdir(swapped))) || set_aside(out_dir, stage, BACK);
    if (rc) stage[0] = 0;
    return rc;
}

static int write_node_file(const NxNode *f, const char *dst, long long *done, long long total,
                           void (*progress)(void *, const char *, long long, long long), void *user) {
    char tmp[1400];
    if (snprintf(tmp, sizeof tmp, "%s.partial", dst) >= (int)sizeof tmp) { nx_err("output path too long"); return -1; }
    int fd = open(tmp, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0644);
    if (fd < 0) { nx_err("cannot create %s: %s", tmp, strerror(errno)); return -1; }
    uint8_t *buf = malloc(NX_CHUNK);
    if (!buf) { close(fd); unlink(tmp); nx_err("out of memory"); return -1; }
    uint64_t off = 0;
    int rc = 0;
    while (off < f->size) {
        if (atomic_load(&nx_stop)) { nx_err("the import was stopped"); rc = -1; break; }
        size_t chunk = (f->size - off) < NX_CHUNK ? (size_t)(f->size - off) : NX_CHUNK;
        if (nx_node_read(f, off, buf, chunk)) { rc = -1; break; }
        size_t put = 0;
        while (put < chunk) {
            ssize_t w = write(fd, buf + put, chunk - put);
            if (w < 0) { if (errno == EINTR) continue; nx_err("write %s failed: %s", tmp, strerror(errno)); rc = -1; break; }
            put += (size_t)w;
        }
        if (rc) break;
        off += chunk;
        *done += (long long)chunk;
        if (progress) progress(user, "exefs", *done, total);
    }
    free(buf);
    if (!rc && fsync(fd)) { nx_err("fsync %s failed: %s", tmp, strerror(errno)); rc = -1; }
    close(fd);
    if (rc) { unlink(tmp); return -1; }
    unlink(dst);
    if (rename(tmp, dst)) { nx_err("rename %s -> %s failed: %s", tmp, dst, strerror(errno)); unlink(tmp); return -1; }
    return 0;
}

static int extract_pfs0_dir(NxNca *nca, int sec, const char *dir, long long *done, long long total,
                            void (*progress)(void *, const char *, long long, long long), void *user) {
    if (mkdirs_p(dir)) return -1;
    NxNode *root = nx_pfs0_tree(nca, sec);
    if (!root) return -1;
    int rc = 0;
    for (int i = 0; i < root->nkids && !rc; i++) {
        NxNode *k = root->kids[i];
        if (k->is_dir || !k->name[0] || strchr(k->name, '/') || strchr(k->name, '\\') || !strcmp(k->name, ".") || !strcmp(k->name, "..")) continue;
        char dst[1400];
        if (snprintf(dst, sizeof dst, "%s/%s", dir, k->name) >= (int)sizeof dst) { nx_err("path too long"); rc = -1; break; }
        rc = write_node_file(k, dst, done, total, progress, user);
    }
    nx_node_free(root);
    return rc;
}

static void extract_control_nacp(const NxTitle *t, const char *ver_dir) {
    if (!t || !t->control[0]) return;
    NxNca ctrl;
    memset(&ctrl, 0, sizeof ctrl);
    if (nx_title_control(t, &ctrl)) return;
    int rsec = nx_nca_find_section(&ctrl, NX_FS_ROMFS);
    if (rsec >= 0) {
        NxNode *root = nx_romfs_tree(&ctrl, rsec);
        if (root) {
            NxNode *nacp = nx_node_find(root, "control.nacp");
            if (nacp && !nacp->is_dir && nacp->size > 0 && nacp->size <= (1u << 20)) {
                char cdir[1400], dst[1400];
                if (snprintf(cdir, sizeof cdir, "%s/control", ver_dir) < (int)sizeof cdir &&
                    snprintf(dst, sizeof dst, "%s/control/control.nacp", ver_dir) < (int)sizeof dst &&
                    !mkdirs_p(cdir)) {
                    long long dummy = 0;
                    (void)write_node_file(nacp, dst, &dummy, (long long)nacp->size, NULL, NULL);
                }
            }
            nx_node_free(root);
        }
    }
    nx_nca_close(&ctrl);
}

static int valid_manifest_path(const char *p) {
    return p && *p && !strpbrk(p, "|\n\r\t");
}

// Rust parses the RomFS header before the I/O shim allocates the two tables.
// The completed index owns just one allocation at entries (nx_flat.rs).
typedef struct { uint64_t dm, dms, fm, fms, data, end; } DumpLayout;
typedef struct { NxRomfsEnt *entries; uint64_t *offsets; char *names; uint64_t count, bytes; } DumpIndex;
const char *nx_table_layout(const uint8_t *header, uint64_t start, uint64_t end, DumpLayout *layout);
const char *nx_table_index(const DumpLayout *layout, const uint8_t *dm, const uint8_t *fm, _Bool host, DumpIndex *out);

static int dump_index(NxNca *n, int sec, DumpIndex *out) {
    if (nx_sec_prepare(n, sec)) return -1;
    const NxSection *s = &n->sec[sec];
    uint64_t end = s->bktr ? s->bktr->total : s->size;
    if (s->comp) {
        if (s->comp->total > UINT64_MAX - s->data_off) { nx_err("RomFS section too large"); return -1; }
        end = s->data_off + s->comp->total;
    }
    uint8_t header[0x50];
    if (nx_sec_read(n, sec, s->data_off, header, sizeof header)) return -1;
    DumpLayout l;
    const char *error = nx_table_layout(header, s->data_off, end, &l);
    if (error) { nx_err("%s: %s", n->id, error); return -1; }
    uint8_t *dm = malloc((size_t)(l.dms + l.fms) + 1);
    if (!dm) { nx_err("out of memory for RomFS tables"); return -1; }
    uint8_t *fm = dm + l.dms;
    int rc = -1;
    if (!nx_sec_read(n, sec, l.dm, dm, (size_t)l.dms) && !nx_sec_read(n, sec, l.fm, fm, (size_t)l.fms)) {
        error = nx_table_index(&l, dm, fm, 0, out);
        if (error) nx_err("%s: %s", n->id, error);
        else rc = 0;
    }
    free(dm);
    return rc;
}

typedef struct DirectSrc {
    NxContainer c;
    NxTitle *ts;
    int n;
    const char *path;
} DirectSrc;

typedef struct DirectAoc {
    int index;
    const NxTitle *title;
    const char *path;
} DirectAoc;

static int cmp_aoc(const void *a, const void *b) {
    const DirectAoc *x = a, *y = b;
    return x->index < y->index ? -1 : x->index > y->index ? 1 : 0;
}

typedef struct { const NxTitle *base, *update, *addon; } Selection;
_Bool nx_direct_choose(NxTitle *const *titles, const int *counts, int n, int index, const char *pick, Selection *out);

int nximport_extract_exefs(const char *out_dir, const char **inputs, int n_inputs, const char *base_title_id,
                           void (*progress)(void *user, const char *step, long long done, long long total), void *user) {
    DirectSrc *src = NULL;
    DirectAoc *aocs = NULL;
    int naoc = 0, aoc_cap = 0, rc = -1;
    uint64_t base_tid = nx_dump_app(base_title_id);
    NxNca base_prog, upd_prog;
    int has_base_prog = 0, has_upd_prog = 0;
    char stage[1300] = "";   // the new version's ExeFS goes here first: a failed or stopped extract leaves the earlier one as it was
    memset(&base_prog, 0, sizeof base_prog);
    memset(&upd_prog, 0, sizeof upd_prog);

    if (!nx_keys.loaded) { nx_err("keys not loaded (nximport_keys)"); return -1; }
    if (!out_dir || !*out_dir) { nx_err("no output directory"); return -1; }
    if (!base_tid) { nx_err("bad base title id %s", base_title_id ? base_title_id : "(null)"); return -1; }
    if (n_inputs < 1 || !inputs) { nx_err("no inputs"); return -1; }

    for (int i = 0; i < n_inputs; i++) {
        if (!valid_manifest_path(inputs[i])) {
            nx_err("path contains a character not supported by direct NSP loading ('|', tab or newline): %s", inputs[i] ? inputs[i] : "(null)");
            return -1;
        }
    }

    if (!(src = calloc((size_t)n_inputs, sizeof *src))) { nx_err("out of memory"); return -1; }
    for (int i = 0; i < n_inputs; i++) src[i].c.fd = -1;

    if (progress) progress(user, "probe", 0, 0);
    for (int i = 0; i < n_inputs; i++) {
        if (atomic_load(&nx_stop)) NX_FAIL("the import was stopped");
        src[i].path = inputs[i];
        if (nx_container_open_rt(&src[i].c, inputs[i], -1)) goto fail;
        char ncz[256] = "";
        if (has_ncz(&src[i].c, ncz, sizeof ncz))
            NX_FAIL("%s is a compressed dump (NSZ / XCZ: it holds %s), which cannot be read directly: import it to a .nup", leaf_of(inputs[i]), ncz);
        if (nx_dump_titles(&src[i].c, &src[i].ts, &src[i].n)) goto fail;
    }

    const NxTitle *base = NULL, *upd = NULL;
    const char *base_path = NULL, *upd_path = NULL;
    for (int i = 0; i < n_inputs; i++) {
        for (int k = 0; k < src[i].n; k++) {
            const NxTitle *t = &src[i].ts[k];
            if (t->kind == 0 && t->title_id == base_tid && !base) { base = t; base_path = src[i].path; }
            else if (t->kind == 1 && t->app_id == base_tid && (!upd || t->version > upd->version)) { upd = t; upd_path = src[i].path; }
            else if (t->kind == 1 && t->app_id != base_tid) {
                fprintf(stderr, "nximport: skipping update %s (v%u for %016llX, expected %s)\n",
                        leaf_of(src[i].path), t->version, (unsigned long long)t->app_id, base_title_id);
            }
        }
    }
    if (!base && !upd) NX_FAIL("no base or update of title %s found in the inputs", base_title_id);

    int brom = -1, urom = -1;
    if (base) {
        if (open_direct_nca(&base_prog, base, base->program, "base program")) goto fail;
        has_base_prog = 1;
        brom = nx_nca_find_section(&base_prog, NX_FS_ROMFS);
    }
    if (upd) {
        if (open_direct_nca(&upd_prog, upd, upd->program, "update program")) goto fail;
        has_upd_prog = 1;
        urom = nx_nca_find_section(&upd_prog, NX_FS_ROMFS);
    }

    // Validate the RomFS can be opened directly (same checks as engine/peanuts/peanuts_nsp.c)
    NxNca *rom_nca = NULL;
    int rom_sec = -1;
    const char *role = "base";
    if (urom >= 0) {
        rom_nca = &upd_prog; rom_sec = urom; role = "update";
        if (upd_prog.sec[urom].crypt_type == 4) {
            if (!has_base_prog) NX_FAIL("the update v%u patches the base game's RomFS: the base dump must be among the files", upd->version);
            if (brom >= 0 && !crypt_supported(&base_prog, brom, 0, "base")) goto fail;
            if (nx_nca_set_update_base(&upd_prog, urom, &base_prog, brom, upd->version)) goto fail;   // (a base with no RomFS section: the update must carry every byte itself)
        }
    } else if (brom >= 0) {
        rom_nca = &base_prog; rom_sec = brom;
        if (base_prog.sec[brom].sparse) NX_FAIL("the base dump's RomFS is sparse: the update dump must be among the files");
    } else {
        NX_FAIL("the game %s has no RomFS section", base_title_id);
    }
    if (!base) NX_FAIL("the base dump must be among the files for title %s", base_title_id);
    if (!crypt_supported(rom_nca, rom_sec, 1, role)) goto fail;
    DumpIndex check;
    if (dump_index(rom_nca, rom_sec, &check)) goto fail;
    free(check.entries);
    if (check.count == 1) NX_FAIL("the game %s has an empty RomFS", base_title_id);

    // Validate any add-on content (DLC) in the inputs
    for (int i = 0; i < n_inputs; i++) {
        for (int k = 0; k < src[i].n; k++) {
            const NxTitle *t = &src[i].ts[k];
            if (t->kind != 2 || t->app_id != base_tid) continue;
            int idx = (int)(t->title_id & 0xfff);
            if (idx <= 0 || idx > 2000) continue;
            int dup = 0;
            for (int q = 0; q < naoc; q++) if (aocs[q].index == idx) dup = 1;
            if (dup) continue;
            NxNca dn; memset(&dn, 0, sizeof dn);
            if (open_direct_nca(&dn, t, t->data, "add-on data")) goto fail;
            int ds = nx_nca_find_section(&dn, NX_FS_ROMFS);
            if (ds < 0) { nx_nca_close(&dn); continue; }   // metadata-only DLC with no RomFS (unlock key)
            int bad = !crypt_supported(&dn, ds, 0, "add-on") || dump_index(&dn, ds, &check);
            nx_nca_close(&dn);
            if (bad) goto fail;
            free(check.entries);
            if (naoc == aoc_cap) {
                int nc = aoc_cap ? aoc_cap * 2 : 8;
                DirectAoc *na = realloc(aocs, sizeof *na * (size_t)nc);
                if (!na) NX_FAIL("out of memory");
                aocs = na; aoc_cap = nc;
            }
            aocs[naoc++] = (DirectAoc){ idx, t, src[i].path };
        }
    }
    if (naoc > 1) qsort(aocs, (size_t)naoc, sizeof *aocs, cmp_aoc);

    // Choose active ExeFS (update's if it has one, else base's)
    NxNca *exe_nca = NULL;
    int exe_sec = -1;
    uint32_t ver = upd ? upd->version : 0;
    if (has_upd_prog) {
        int s = nx_nca_find_section(&upd_prog, NX_FS_PFS0);
        if (s >= 0) { exe_nca = &upd_prog; exe_sec = s; }
    }
    if (!exe_nca && has_base_prog) {
        int s = nx_nca_find_section(&base_prog, NX_FS_PFS0);
        if (s >= 0) { exe_nca = &base_prog; exe_sec = s; }
    }
    if (!exe_nca || exe_sec < 0) NX_FAIL("the game %s has no ExeFS section", base_title_id);

    // Verify ExeFS hashes as we read it (small: tens of MB); damaged hash layers are refused, as the .nup writer refuses them
    const char *exe_path = exe_nca == &upd_prog ? upd_path : base_path;
    int unsound = nx_sec_verify(exe_nca, exe_sec, leaf_of(exe_path));
    if (unsound) goto fail;

    // Measure total ExeFS bytes for progress
    long long total = 0, done = 0;
    {
        NxNode *et = nx_pfs0_tree(exe_nca, exe_sec);
        if (!et) goto fail;
        if (!nx_node_find(et, "main") || !nx_node_find(et, "main.npdm")) {
            nx_node_free(et);
            NX_FAIL("the program's ExeFS has no main or main.npdm");
        }
        for (int i = 0; i < et->nkids; i++) if (!et->kids[i]->is_dir) total += (long long)et->kids[i]->size;
        nx_node_free(et);
    }

    if (mkdirs_p(out_dir)) goto fail;
    char part[32], mtmp[1400], mdst[1400], swapped[1400], updates[1400], ver_dir[1300], final_dir[1300], exefs_dir[1400];
    snprintf(part, sizeof part, ver > 0 ? "updates/%u" : "base", ver);
    if (snprintf(stage, sizeof stage, "%s/.staging", out_dir) >= (int)sizeof stage || snprintf(swapped, sizeof swapped, "%s/swapped", stage) >= (int)sizeof swapped ||
        snprintf(mdst, sizeof mdst, "%s/nsp-direct.tsv", out_dir) >= (int)sizeof mdst || snprintf(mtmp, sizeof mtmp, "%s.partial", mdst) >= (int)sizeof mtmp ||
        snprintf(updates, sizeof updates, "%s/updates", out_dir) >= (int)sizeof updates || snprintf(ver_dir, sizeof ver_dir, "%s/%s", stage, part) >= (int)sizeof ver_dir ||
        snprintf(final_dir, sizeof final_dir, "%s/%s", out_dir, part) >= (int)sizeof final_dir || snprintf(exefs_dir, sizeof exefs_dir, "%s/exefs", ver_dir) >= (int)sizeof exefs_dir) {
        stage[0] = 0;
        NX_FAIL("output path too long");
    }
    // One a killed run left. While its manifest is not in place, the earlier version may be in there
    if (!access(mtmp, F_OK) && bring_back(out_dir, stage, swapped)) NX_FAIL("cannot bring back the earlier version in %s", out_dir);
    rm_tree_best_effort(stage);
    if (!access(stage, F_OK)) NX_FAIL("cannot clear %s", stage);   // what it still holds would come back over the version that is there
    unlink(mtmp);
    if (progress) progress(user, "exefs", 0, total);
    if (extract_pfs0_dir(exe_nca, exe_sec, exefs_dir, &done, total, progress, user)) goto fail;

    // Control NACP (optional: display version and supported languages)
    extract_control_nacp(upd && upd->control[0] ? upd : base, ver_dir);

    {   // nsp-direct.tsv, written atomically
        FILE *mf = fopen(mtmp, "wb");
        if (!mf) NX_FAIL("cannot create %s: %s", mtmp, strerror(errno));
        fprintf(mf, "format\t2\ntitle_id\t%016llX\nversion\t%u\n", (unsigned long long)base_tid, ver);
        fprintf(mf, "base\t%s\n", base_path);
        if (upd_path) fprintf(mf, "update\t%s\n", upd_path);
        fprintf(mf, "pick\t%016llX/%u/%s/%s\n", (unsigned long long)base_tid, ver, base->program, upd ? upd->program : "-");
        for (int i = 0; i < naoc; i++) {
            const NxTitle *t = aocs[i].title;
            fprintf(mf, "aoc\t%d\t%016llX\t%s\t%016llX/%u/%016llX/%s\n", aocs[i].index, (unsigned long long)t->title_id,
                    aocs[i].path, (unsigned long long)base_tid, t->version, (unsigned long long)t->title_id, t->data);
        }
        for (int i = 0; i < n_inputs; i++) {
            struct stat st;
            if (fstat(src[i].c.fd, &st)) {
                fclose(mf); unlink(mtmp);
                NX_FAIL("cannot get source size for %s", inputs[i]);
            }
            fprintf(mf, "source\t%lld\t%lld\t%s\n", (long long)st.st_size, (long long)st.st_mtime, inputs[i]);
        }
        int ferr = ferror(mf) || fflush(mf) || fsync(fileno(mf));
        if (fclose(mf) || ferr) { unlink(mtmp); NX_FAIL("failed writing %s", mtmp); }
        // Only now, so that DumpLayout sees one version. The new manifest is the last step: whatever fails before it brings the earlier version back
        int placed = !set_aside(out_dir, stage, ASIDE) && !mkdirs_p(swapped);
        for (int i = 0; placed && i < n_inputs; i++) {   // a dump inside the folders just set aside went with them: it comes back, and is never deleted
            placed = !access(inputs[i], F_OK);
            if (!placed) nx_err("%s is in a folder that the app empties. Move the file to another folder, then try again", inputs[i]);
        }
        on_disk(stage);
        placed = placed && !(ver > 0 && mkdirs_p(updates)) && !nx_move_tree(ver_dir, final_dir, NX_MOVE_ANY);   // file by file where the folder will not move (#2524)
        on_disk(out_dir);
#ifdef _WIN32
        if (placed) unlink(mdst);   // Windows does not rename over a file
#endif
        if (placed && rename(mtmp, mdst)) { nx_err("rename %s -> %s failed: %s", mtmp, mdst, strerror(errno)); placed = 0; }
        if (!placed) {
            if (!bring_back(out_dir, stage, swapped)) unlink(mtmp);
            goto fail;
        }
        on_disk(out_dir);
    }

    rc = 0;
fail:
    if (stage[0]) rm_tree_best_effort(stage);
    if (has_upd_prog) nx_nca_close(&upd_prog);
    if (has_base_prog) nx_nca_close(&base_prog);
    if (src) {
        for (int i = 0; i < n_inputs; i++) {
            free(src[i].ts);
            nx_container_close(&src[i].c);
        }
        free(src);
    }
    free(aocs);
    return rc;
}

// ---- Direct encrypted RomFS reader handle (NxRomfs)

struct NxRomfs {
    NxContainer c[DIRECT_MAX_FILES];
    int nc;
    NxTitle *ts[DIRECT_MAX_FILES];
    int nts[DIRECT_MAX_FILES];
    NxNca base, upd;
    int has_base, has_upd;
    NxNca *top;
    int sec;
    DumpIndex index;
};

_Static_assert(sizeof(NxRomfsEnt) == 24 && offsetof(NxRomfsEnt, is_dir) == 22, "nx_flat.rs RomfsEnt");
int64_t nx_dump_range(uint64_t start, uint64_t size, uint64_t off, size_t len, uint64_t *at);
int64_t nx_flat_find(const NxRomfsEnt *e, uint64_t entries, const char *names, uint64_t names_len, const char *path);

void nximport_romfs_close(NxRomfs *r) {
    if (!r) return;
    if (r->has_upd) nx_nca_close(&r->upd);
    if (r->has_base) nx_nca_close(&r->base);
    for (int i = 0; i < r->nc; i++) {
        free(r->ts[i]);
        nx_container_close(&r->c[i]);
    }
    free(r->index.entries);
    free(r);
}

NxRomfs *nximport_romfs_open(const char *spec) {
    NxRomfs *r = NULL;
    char parts[2048];
    int aoc = -1;

    pthread_mutex_lock(&g_direct_mu);
    if (!spec || strncmp(spec, "nsp:", 4) || strlen(spec + 4) >= sizeof parts) {
        nx_err("not a dump spec (expected nsp:<file>[|<file>...])");
        goto fail;
    }
    if (ensure_keys_locked()) goto fail;
    if (!(r = calloc(1, sizeof *r))) { nx_err("out of memory"); goto fail; }
    for (int i = 0; i < DIRECT_MAX_FILES; i++) r->c[i].fd = -1;

    const char *pick = nx_direct_paths(spec + 4, parts);
    for (char *p = parts, *next; p; p = next) {
        if ((next = strchr(p, '|'))) *next++ = 0;
        if (!strncmp(p, "aoc/", 4) && p[4] && strspn(p + 4, "0123456789") == strlen(p + 4) && !next) {
            if (strlen(p + 4) > 4) NX_FAIL("no add-on content %s in the dump", p + 4);
            aoc = atoi(p + 4);
            break;
        }
        if (!*p) NX_FAIL("empty file path in dump spec");
        if (r->nc == DIRECT_MAX_FILES) NX_FAIL("more than %d files in dump spec", DIRECT_MAX_FILES);
        NxContainer *c = &r->c[r->nc];
        if (nx_container_open_rt(c, p, -1)) { c->fd = -1; goto fail; }
        r->nc++;
        char ncz[256] = "";
        if (has_ncz(c, ncz, sizeof ncz))
            NX_FAIL("%s is a compressed dump (NSZ / XCZ: %s), which cannot be read directly", leaf_of(p), ncz);
        if (nx_dump_titles(c, &r->ts[r->nc - 1], &r->nts[r->nc - 1])) goto fail;
    }
    if (!r->nc) NX_FAIL("no file in dump spec");

    Selection selected;
    if (!nx_direct_choose(r->ts, r->nts, r->nc, aoc, pick, &selected)) {
        if (pick) NX_FAIL("the selected dump content changed or is missing");
        if (aoc >= 0) NX_FAIL("no add-on content %d in the dump", aoc);
        NX_FAIL("no base or update of a game in the dump");
    }
    if (aoc >= 0) {
        const NxTitle *t = selected.addon;
        if (open_direct_nca(&r->base, t, t->data, "add-on data")) goto fail;
        r->has_base = 1; r->top = &r->base; r->sec = nx_nca_find_section(r->top, NX_FS_ROMFS);
        if (r->sec < 0) NX_FAIL("add-on %016llx has no RomFS", (unsigned long long)t->title_id);
        if (!crypt_supported(r->top, r->sec, 0, "add-on")) goto fail;
    } else {
        const NxTitle *base = selected.base, *upd = selected.update;
        int brom = -1, urom = -1;
        const char *role = "base";
        if (base) { if (open_direct_nca(&r->base, base, base->program, "base program")) goto fail; r->has_base = 1; brom = nx_nca_find_section(&r->base, NX_FS_ROMFS); }
        if (upd) { if (open_direct_nca(&r->upd, upd, upd->program, "update program")) goto fail; r->has_upd = 1; urom = nx_nca_find_section(&r->upd, NX_FS_ROMFS); }
        if (urom >= 0) {
            r->top = &r->upd; r->sec = urom; role = "update";
            if (r->upd.sec[urom].crypt_type == 4) {
                if (!r->has_base) NX_FAIL("the update v%u patches the base game's RomFS: the base dump must be among the files", upd->version);
                if (brom >= 0 && !crypt_supported(&r->base, brom, 0, "base")) goto fail;
                if (nx_nca_set_update_base(&r->upd, urom, &r->base, brom, upd->version)) goto fail;
            }
        } else if (brom >= 0) {
            r->top = &r->base; r->sec = brom;
            if (r->base.sec[brom].sparse) NX_FAIL("the base dump's RomFS is sparse: the update dump must be among the files");
        } else NX_FAIL("the game has no RomFS");
        if (!crypt_supported(r->top, r->sec, 1, role)) goto fail;
    }

    if (nx_sec_share(r->top, r->sec)) goto fail;
    if (dump_index(r->top, r->sec, &r->index)) goto fail;
    pthread_mutex_unlock(&g_direct_mu);
    return r;

fail:
    nximport_romfs_close(r);
    pthread_mutex_unlock(&g_direct_mu);
    return NULL;
}

uint64_t nximport_romfs_count(const NxRomfs *r) { return r ? r->index.count : 0; }
const NxRomfsEnt *nximport_romfs_entries(const NxRomfs *r) { return r ? r->index.entries : NULL; }
const char *nximport_romfs_names(const NxRomfs *r, uint64_t *pool_size) {
    if (pool_size) *pool_size = r ? r->index.bytes : 0;
    return r ? r->index.names : NULL;
}

int64_t nximport_romfs_find(const NxRomfs *r, const char *rel_path) {
    if (!r || !r->index.count) return -1;
    if (!rel_path) return 0;
    return nx_flat_find(r->index.entries, r->index.count, r->index.names, r->index.bytes, rel_path);
}

int64_t nximport_romfs_read(const NxRomfs *r, uint64_t idx, uint64_t off, void *buf, size_t len) {
    if (!r || idx >= r->index.count || r->index.entries[idx].is_dir) { nx_err("invalid RomFS file entry"); return -1; }
    uint64_t at;
    int64_t count = nx_dump_range(r->index.offsets[idx], r->index.entries[idx].size, off, len, &at);
    if (count < 0) { nx_err("invalid RomFS file range"); return -1; }
    if (count && nx_sec_read_tc(r->top, r->sec, at, buf, (size_t)count, NULL)) return -1;
    return count;
}

int64_t nximport_romfs_read_file(const char *spec, const char *rel_path, void *buf, size_t max_len) {
    NxRomfs *r = nximport_romfs_open(spec);
    if (!r) return -1;
    int64_t idx = nximport_romfs_find(r, rel_path);
    if (idx < 0 || r->index.entries[idx].is_dir) {
        nx_err("%s: %s not found", spec, rel_path ? rel_path : "");
        nximport_romfs_close(r);
        return -1;
    }
    int64_t got = nximport_romfs_read(r, (uint64_t)idx, 0, buf, max_len);
    nximport_romfs_close(r);
    return got;
}
