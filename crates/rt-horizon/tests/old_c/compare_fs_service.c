// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/fs against the C it was ported from (services.h; engine/host/hle_fs.c): the same calls of a game to both, on the same folders, with the Android
// host's own copies and swaps of a save (plat.inc: cut out of plat_android.c by tests/fs_host.py). After each call the answers and the log must be the same, and so must the
// order in which the storage is changed: every rename, unlink, mkdir, rmdir, ftruncate, pwrite, fsync and new file is a line of the trace. Then all folders are the same, with the
// names the entries carry. CHECK has what must hold whatever the other side does, written by hand. Built and run by tests/test_services_old_c.py.
#include "services.h"
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <ftw.h>
#include <stdarg.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/xattr.h>
#include "dm_mod.h"
#include "../../../../tests/native/nup_fixture.h"
// The times of the files are each run's own
static void log_line(char *line) { char *t = strstr(line, " mtime "); if (t) strcpy(t, "\n"); fputs(line, stderr); free(line); }
#pragma push_macro("LOG")
#undef LOG
#define LOG(fmt, ...) do { char *line_; if (asprintf(&line_, "[dm] " fmt "\n", ##__VA_ARGS__) < 0) abort(); log_line(line_); } while (0)
#include "plat.inc"
#pragma pop_macro("LOG")

// ---------- The storage: each change is a line, and may fail ----------
static int quiet = 1, fail_at, change;   // fail_at: that change fails (0 none)
static char root[64];
static const char *in_root(const char *p) { size_t n = strlen(root); return strncmp(p, root, n) ? p : p + n; }
static int changes(const char *what, const char *a, const char *b, int e) {   // whether it fails, with errno set
    if (quiet) return 0;
    TRACE("{%s %s%s%s", what, a ? in_root(a) : "", b ? " " : "", b ? in_root(b) : "");
    int fails = fail_at && ++change == fail_at;
    TRACE(fails ? " FAILS}\n" : "}\n");
    if (fails) errno = e;
    return fails;
}
#define SYS(name, ...) (int)syscall(SYS_##name, __VA_ARGS__)
int rename(const char *a, const char *b) { return changes("rename", a, b, EIO) ? -1 : SYS(renameat2, AT_FDCWD, a, AT_FDCWD, b, 0); }
int unlink(const char *a) { return changes("unlink", a, NULL, EIO) ? -1 : SYS(unlinkat, AT_FDCWD, a, 0); }
int rmdir(const char *a) { return changes("rmdir", a, NULL, EIO) ? -1 : SYS(unlinkat, AT_FDCWD, a, AT_REMOVEDIR); }
int mkdir(const char *a, mode_t m) { return changes("mkdir", a, NULL, ENOSPC) ? -1 : SYS(mkdirat, AT_FDCWD, a, m); }
int ftruncate(int f, off_t n) { char b[40]; snprintf(b, sizeof b, "%lld", (long long)n); return changes("size", b, NULL, ENOSPC) ? -1 : SYS(ftruncate, f, n); }
int fsync(int f) { (void)f; return changes("fsync", NULL, NULL, EIO) ? -1 : 0; }
int lsetxattr(const char *p, const char *n, const void *v, size_t k, int f) { return changes("name", p, NULL, ENOSPC) ? -1 : SYS(lsetxattr, p, n, v, k, f); }
int open(const char *p, int flags, ...) {
    va_list v; va_start(v, flags); int m = flags & O_CREAT ? va_arg(v, int) : 0; va_end(v);
    if (flags & O_CREAT && changes("new", p, NULL, ENOSPC)) return -1;
    int f = SYS(openat, AT_FDCWD, p, flags, m); if (f < 0 || f >= 100) return f;
    int g = fcntl(f, F_DUPFD, 100); close(f); return g;   // (the log has the number: the old C keeps a folder open whose list it has made)
}
static int write_mode, read_mode, reads, prepares;   // write 1: nothing is written, 2: three bytes at a time; read 1: EFAULT after each 4 KiB, 2: always, 3: interrupted
ssize_t pwrite(int f, const void *b, size_t n, off_t o) {
    char what[60]; snprintf(what, sizeof what, "%zu at %lld", n, (long long)o);
    if (changes("write", what, NULL, ENOSPC)) return -1;
    return write_mode == 1 ? 0 : syscall(SYS_pwrite64, f, b, write_mode == 2 && n > 3 ? 3 : n, o);
}
ssize_t pread(int f, void *b, size_t n, off_t o) {
    reads++;
    if (read_mode == 2 || (read_mode == 1 && reads % 2 == 0)) { errno = EFAULT; return -1; }
    if (read_mode == 3 && reads % 2) { errno = EINTR; return -1; }
    return syscall(SYS_pread64, f, b, read_mode == 1 && n > 4096 ? 4096 : n, o);
}
int mkstemp(char *t) { static int n; char b[8]; snprintf(b, sizeof b, "%06d", ++n); memcpy(strstr(t, "XXXXXX"), b, 6); return SYS(openat, AT_FDCWD, t, O_CREAT | O_RDWR | O_TRUNC, 0600); }
char *mkdtemp(char *t) { static int n; char *x = strstr(t, "XXXXXX"); char b[8]; snprintf(b, sizeof b, "%06d", ++n); memcpy(x, b, 6); return mkdir(t, 0700) ? NULL : t; }
static int folds;   // the storage finds an entry by its name in any case, as some phones' does
int lstat(const char *p, struct stat *st) {
    int r = SYS(newfstatat, AT_FDCWD, p, st, AT_SYMLINK_NOFOLLOW);
    if (!r || !folds || errno != ENOENT) return r;
    char d[1300]; snprintf(d, sizeof d, "%s", p); char *s = strrchr(d, '/'); if (!s) return r;
    *s = 0; DIR *x = opendir(d); struct dirent *e; int hit = 0;
    while (x && (e = readdir(x))) if (!strcasecmp(e->d_name, s + 1)) { char q[1600]; snprintf(q, sizeof q, "%s/%s", d, e->d_name); hit = !SYS(newfstatat, AT_FDCWD, q, st, AT_SYMLINK_NOFOLLOW); break; }
    if (x) closedir(x);
    if (hit) return 0;
    errno = ENOENT; return -1;
}

// ---------- The host ----------
struct dm_flags g_flag; uint64_t g_t0_ns = 5; dm_game_profile_t g_profile = {.program_id = 0x0100000000abcdefull};
static uint64_t clock_ns = 1234567890;
uint64_t now_ns(void) { return clock_ns; }
uint64_t plat_clock_ns(clockid_t c) { (void)c; return clock_ns; }
static uint8_t buffer[1 << 17];
void dm_guest_write_prepare(void *a, size_t n) { size_t at = (size_t)((uint8_t *)a - buffer); prepares++; if (at < sizeof buffer) TRACE("<prepare +%zu %zu>", at, n); else TRACE("<prepare the host's own %zu>", n); }
int plat_mem_region(uint64_t at, uint64_t *start, uint64_t *size, int *prot) { (void)at; *start = 0x1000; *size = 0x2000; *prot = 1; return 0; }
void dm_thread_service_request(void) { TRACE("<service>"); }
void dm_thread_save_request(void) { TRACE("<save>"); }
void crash_dump_now(const char *why) { TRACE("<dump %s>", why); }
void *guest_sym(const char *name) { (void)name; abort(); }
static int imports;
int dm_game_imports(const char *prefix) { TRACE("<imports %s>", prefix); return imports; }
int gate_obs_max(void) { return 0; }
static void told(void *ctx, int err) { (void)ctx; TRACE("<told %d>", err); }
void nxhost_save_failed_callback(void (*)(void *ctx, int err), void *ctx);

// A mod library
static int hooked;
static const char *redirect(const char *rest) { static char b[300]; if (!strstr(rest, "swap")) return NULL; snprintf(b, sizeof b, "%s.other", rest); return b; }
static void extra(const char *name, const char *dir) { TRACE("<extra %s %s>", name, in_root(dir)); char p[1200]; snprintf(p, sizeof p, "%s/mod.sav", dir); int f = SYS(openat, AT_FDCWD, p, O_CREAT | O_WRONLY, 0644); close(f); }
static int hidden(const char *file) { return !strcmp(file, "mod.sav"); }
const char *dm_mod_rom_redirect(const char *rest) { return hooked ? redirect(rest) : NULL; }
void dm_mod_save_commit_extra(const char *name, const char *dir) { if (hooked) extra(name, dir); }
int dm_mod_save_hidden(const char *file) { return hooked && hidden(file); }
const dm_mod_host_t *dm_mod_load(const char *libs, int (*env)(const char *, char *, size_t));

// ---------- The old C ----------
int dm_mii_standin(const char *dir);
#define dm_fs_time old_fs_time
#define dm_fs_save_busy old_fs_save_busy
#define dm_aoc_usable old_aoc_usable
#define front_save_failed old_save_failed
#define crash_dump_now old_crash_dump_now   // (its weak form)
void old_fs_time(uint64_t *, uint64_t *, uint64_t *); int old_fs_save_busy(void);
#include "../../../../archive/c-reference/engine/host/hle_fs.c"
#undef dm_fs_time
#undef dm_fs_save_busy
#undef dm_aoc_usable
#undef front_save_failed
#undef crash_dump_now
extern const hle_force_ent pn_hle_fs_force[77];
void dm_fs_time(uint64_t *, uint64_t *, uint64_t *); int dm_fs_save_busy(void), dm_aoc_usable(int index);
int dm_mii_standin(const char *dir) {   // the stand-in is Rust on both sides
    (void)dir; size_t n;
    for (int i = 0; i < old_count; i++) if (!strcmp(pn_hle_fs_force[i].name, "_ZN2nn2fs29QueryMountSystemDataCacheSizeEPmNS_3ncm12SystemDataIdE")) ((Result (*)(size_t *, uint64_t))pn_hle_fs_force[i].fn)(&n, SYSDATA_MIIMODEL);
    return 1;
}

// ---------- The game: h_<call> traces its answer ----------
#define CALL(ret, name, params) ((ret (*) params)hook(name))
static Result ANSWER(const char *what, Result r) { TRACE(" = %s %x\n", what, r); return r; }
static Result g_save(const char *n, const void *uid) { return ANSWER("MountSaveData", CALL(Result, "_ZN2nn2fs13MountSaveDataEPKcRKNS_7account3UidE", (const char *, const void *))(n, uid)); }
static Result g_device(const char *n) { return ANSWER("MountDeviceSaveData", CALL(Result, "_ZN2nn2fs19MountDeviceSaveDataEPKc", (const char *))(n)); }
static Result g_save_ro(const char *n, uint64_t app, const void *uid) { return ANSWER("MountSaveDataReadOnly", CALL(Result, "_ZN2nn2fs21MountSaveDataReadOnlyEPKcNS_13ApplicationIdERKNS_7account3UidE", (const char *, uint64_t, const void *))(n, app, uid)); }
static Result g_rom(const char *n) { return ANSWER("MountRom", CALL(Result, "_ZN2nn2fs8MountRomEPKcPvm", (const char *, void *, size_t))(n, NULL, 0)); }
static Result g_rom_of(const char *n, int i) { return ANSWER("MountRom of", CALL(Result, "_ZN2nn2fs8MountRomEPKciPvm", (const char *, int, void *, size_t))(n, i, NULL, 0)); }
static Result g_aoc(const char *n, int i) { return ANSWER("MountAddOnContent", CALL(Result, "_ZN2nn2fs17MountAddOnContentEPKciPvm", (const char *, int, void *, size_t))(n, i, NULL, 0)); }
static Result g_name(const char *what, const char *mangled, const char *n) { return ANSWER(what, CALL(Result, mangled, (const char *))(n)); }
static Result g_sd(const char *n) { return g_name("MountSdCard", "_ZN2nn2fs11MountSdCardEPKc", n); }
static Result g_temp(const char *n) { return g_name("MountTemporaryStorage", "_ZN2nn2fs21MountTemporaryStorageEPKc", n); }
static Result g_commit(const char *n) { return g_name("Commit", "_ZN2nn2fs6CommitEPKc", n); }
static Result g_unlink(const char *p) { return g_name("DeleteFile", "_ZN2nn2fs10DeleteFileEPKc", p); }
static Result g_mkdir(const char *p) { return g_name("CreateDirectory", "_ZN2nn2fs15CreateDirectoryEPKc", p); }
static Result g_rmtree(const char *p) { return g_name("DeleteDirectoryRecursively", "_ZN2nn2fs26DeleteDirectoryRecursivelyEPKc", p); }
static Result g_clean(const char *p) { return g_name("CleanDirectoryRecursively", "_ZN2nn2fs25CleanDirectoryRecursivelyEPKc", p); }
static Result g_rmdir(const char *p) { return g_name("DeleteDirectory", "_ZN2nn2fs15DeleteDirectoryEPKc", p); }
static void g_unmount(const char *n) { CALL(void, "_ZN2nn2fs7UnmountEPKc", (const char *))(n); TRACE(" = Unmount\n"); }
static Result g_ram(const char *n) { return ANSWER("MountRamDisk", CALL(Result, "_ZN2nn2fs12MountRamDiskEPKcPvm", (const char *, void *, size_t))(n, NULL, 0)); }
static Result g_cache(const char *n, int i) { return ANSWER("MountCacheStorage", CALL(Result, "_ZN2nn2fs17MountCacheStorageEPKci", (const char *, int))(n, i)); }
static Result g_rename(const char *a, const char *b, int dir) { return ANSWER("Rename", CALL(Result, dir ? "_ZN2nn2fs15RenameDirectoryEPKcS2_" : "_ZN2nn2fs10RenameFileEPKcS2_", (const char *, const char *))(a, b)); }
static Result g_create(const char *p, int64_t n) { return ANSWER("CreateFile", CALL(Result, "_ZN2nn2fs10CreateFileEPKcl", (const char *, int64_t))(p, n)); }
static uint8_t fd_open[65536];
static int is_closed_fd_handle(uint64_t h) {
    uint64_t d = h >> 4;
    return d != 0 && (d >> 58) != 1 && (d >= 65536 || !fd_open[d]);
}
static Result call_closed_io(const char *op, uint64_t h, Result (*fn)(void *), void *ctx) {
    fflush(stderr);
    int saved = dup(2);
    FILE *cap = tmpfile();
    if (saved < 0 || !cap) { perror("cap"); exit(2); }
    dup2(fileno(cap), 2);
    Result r = fn(ctx);
    fflush(stderr);
    dup2(saved, 2);
    close(saved);
    long n = ftell(cap);
    rewind(cap);
    char buf[512] = {0};
    if (n > 0) {
        size_t want = n < (long)sizeof buf - 1 ? (size_t)n : sizeof buf - 1;
        size_t got = fread(buf, 1, want, cap);
        buf[got] = 0;
    }
    fclose(cap);
    if (strstr(buf, "<service>")) TRACE("<service>");
    if (strstr(buf, "<save>")) TRACE("<save>");
    if (is_rust) {
        // Closed non-image handles short-circuit before pwrite/ftruncate (log_bad_fd caps output at 8 lines).
        if (r != 0x2a2 || strstr(buf, "pwrite") || strstr(buf, "ftruncate") || (strstr(buf, "[dm]") && !strstr(buf, "closed or invalid handle")))
            TRACE("BAD_CLOSED_RUST %s h=%#llx r=%x buf=[%s]\n", op, (unsigned long long)h, r, buf);
    } else if (r != 0x2a2) {
        TRACE("BAD_CLOSED_C %s h=%#llx r=%x buf=[%s]\n", op, (unsigned long long)h, r, buf);
    }
    return ANSWER(op, r);
}
struct resize_args { uint64_t h; int64_t n; };
struct write_args { uint64_t h; int64_t off; const void *b; size_t n; };
static Result do_resize(void *p) { struct resize_args *a = p; return CALL(Result, "_ZN2nn2fs11SetFileSizeENS0_10FileHandleEl", (uint64_t, int64_t))(a->h, a->n); }
static Result do_write(void *p) { struct write_args *a = p; return CALL(Result, "_ZN2nn2fs9WriteFileENS0_10FileHandleElPKvmRKNS0_11WriteOptionE", (uint64_t, int64_t, const void *, size_t, const void *))(a->h, a->off, a->b, a->n, NULL); }
static Result g_open(uint64_t *h, const char *p, int mode) {
    Result r = CALL(Result, "_ZN2nn2fs8OpenFileEPNS0_10FileHandleEPKci", (uint64_t *, const char *, int))(h, p, mode);
    if (!r && *h) { uint64_t d = *h >> 4; if ((d >> 58) != 1 && d < 65536) fd_open[d] = 1; }
    return ANSWER("OpenFile", r);
}
static void g_close(uint64_t h) {
    CALL(void, "_ZN2nn2fs9CloseFileENS0_10FileHandleE", (uint64_t))(h);
    uint64_t d = h >> 4; if ((d >> 58) != 1 && d < 65536) fd_open[d] = 0;
    TRACE(" = CloseFile\n");
}
static Result g_size(uint64_t h) { int64_t n = -1; Result r = CALL(Result, "_ZN2nn2fs11GetFileSizeEPlNS0_10FileHandleE", (int64_t *, uint64_t))(&n, h); TRACE("%lld", (long long)n); return ANSWER("GetFileSize", r); }
static Result g_resize(uint64_t h, int64_t n) {
    if (is_closed_fd_handle(h)) { struct resize_args a = {h, n}; return call_closed_io("SetFileSize", h, do_resize, &a); }
    return ANSWER("SetFileSize", CALL(Result, "_ZN2nn2fs11SetFileSizeENS0_10FileHandleEl", (uint64_t, int64_t))(h, n));
}
static Result g_write(uint64_t h, int64_t off, const void *b, size_t n) {
    if (is_closed_fd_handle(h)) { struct write_args a = {h, off, b, n}; return call_closed_io("WriteFile", h, do_write, &a); }
    return ANSWER("WriteFile", CALL(Result, "_ZN2nn2fs9WriteFileENS0_10FileHandleElPKvmRKNS0_11WriteOptionE", (uint64_t, int64_t, const void *, size_t, const void *))(h, off, b, n, NULL));
}
static uint64_t sum(const void *p, size_t n) { uint64_t h = 14695981039346656037ull; for (size_t i = 0; i < n; i++) h = (h ^ ((const uint8_t *)p)[i]) * 1099511628211ull; return h; }
static size_t last_got;
static Result g_read(uint64_t h, int64_t off, size_t n, int exact) {
    memset(buffer, 0x5a, sizeof buffer); last_got = 7;
    Result r = exact ? CALL(Result, "_ZN2nn2fs8ReadFileENS0_10FileHandleElPvm", (uint64_t, int64_t, void *, size_t))(h, off, buffer, n)
                     : CALL(Result, "_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvm", (size_t *, uint64_t, int64_t, void *, size_t))(&last_got, h, off, buffer, n);
    TRACE("%zu %016llx", last_got, (unsigned long long)sum(buffer, sizeof buffer)); return ANSWER("ReadFile", r);
}
static Result g_type(const char *p) { int32_t t = -1; Result r = CALL(Result, "_ZN2nn2fs12GetEntryTypeEPNS0_18DirectoryEntryTypeEPKc", (int32_t *, const char *))(&t, p); TRACE("%d", t); return ANSWER("GetEntryType", r); }
static Result g_opendir(uint64_t *h, const char *p, int mode) { return ANSWER("OpenDirectory", CALL(Result, "_ZN2nn2fs13OpenDirectoryEPNS0_15DirectoryHandleEPKci", (uint64_t *, const char *, int))(h, p, mode)); }
static void g_closedir(uint64_t h) { CALL(void, "_ZN2nn2fs14CloseDirectoryENS0_15DirectoryHandleE", (uint64_t))(h); TRACE(" = CloseDirectory\n"); }
static int64_t g_count(uint64_t h) { int64_t n = -1; Result r = CALL(Result, "_ZN2nn2fs22GetDirectoryEntryCountEPlNS0_15DirectoryHandleE", (int64_t *, uint64_t))(&n, h); TRACE("%lld", (long long)n); (void)ANSWER("GetDirectoryEntryCount", r); return n; }
static int64_t g_readdir(uint64_t h, int64_t most) {
    static DirectoryEntry e[64]; int64_t n = -1; memset(e, 0x33, sizeof e);
    Result r = CALL(Result, "_ZN2nn2fs13ReadDirectoryEPlPNS0_14DirectoryEntryENS0_15DirectoryHandleEl", (int64_t *, DirectoryEntry *, uint64_t, int64_t))(&n, e, h, most);
    for (int64_t i = 0; i < n; i++) TRACE("[%s %d %lld %016llx]", e[i].name, e[i].type, (long long)e[i].size, (unsigned long long)sum(&e[i], sizeof *e));
    (void)ANSWER("ReadDirectory", r); return n;
}
static int g_mounted(const char *n) { int r = CALL(int, "_ZN2nn2fs9IsMountedEPKc", (const char *))(n), p = CALL(int, "_ZN2nn2fs13IsPathMountedEPKc", (const char *))(n); TRACE(" = mounted %d %d\n", r, p); return r; }
static Result g_list(const char *const *names, int n) { return ANSWER("Commit list", CALL(Result, "_ZN2nn2fs6CommitEPKPKci", (const char *const *, int))(names, n)); }
static Result put(const char *p, const char *text) { uint64_t h; Result r = g_open(&h, p, MODE_WRITE); if (r) return r; if (!(r = g_resize(h, (int64_t)strlen(text)))) r = g_write(h, 0, text, strlen(text)); g_close(h); return r; }
static int has(const char *p, const char *text) {   // NULL: there is no such file
    uint64_t h; if (g_open(&h, p, MODE_READ)) return !text;
    g_read(h, 0, 200, 0); g_close(h); return text && last_got == strlen(text) && !memcmp(buffer, text, last_got);
}

// ---------- The folders ----------
static void host_put(const char *name, const void *data, size_t n) { char p[1200]; snprintf(p, sizeof p, "%s/%s", root, name); int q = quiet; quiet = 1; FILE *f = fopen(p, "wb"); if (!f) abort(); fwrite(data, 1, n, f); fclose(f); quiet = q; }
static void host_text(const char *name, const char *text) { host_put(name, text, strlen(text)); }
static void host_mkdir(const char *name) { char p[1200]; snprintf(p, sizeof p, "%s/%s", root, name); int q = quiet; quiet = 1; mkdir(p, 0755); quiet = q; }
static int host_has(const char *name, const char *text) { char p[1200], b[200]; snprintf(p, sizeof p, "%s/%s", root, name); int f = SYS(openat, AT_FDCWD, p, O_RDONLY); if (f < 0) return !text; ssize_t n = read(f, b, sizeof b); close(f); return text && n == (ssize_t)strlen(text) && !memcmp(b, text, (size_t)n); }
static void look_in(const char *d) {
    struct dirent **v; int n = scandir(d, &v, NULL, alphasort);
    for (int i = 0; i < n; i++) {
        char p[1600]; struct stat st; snprintf(p, sizeof p, "%s/%s", d, v[i]->d_name);
        if (strcmp(v[i]->d_name, ".") && strcmp(v[i]->d_name, "..") && !SYS(newfstatat, AT_FDCWD, p, &st, AT_SYMLINK_NOFOLLOW)) {
            char x[800]; ssize_t k = lgetxattr(p, "user." FS_GUEST_NAME, x, sizeof x); TRACE("%s%s%.*s", v[i]->d_name, k >= 0 ? "~" : "", k >= 0 ? (int)k : 0, x);
            if (S_ISDIR(st.st_mode)) { TRACE("("); look_in(p); TRACE(")"); }
            else { uint8_t b[4096]; int f = SYS(openat, AT_FDCWD, p, O_RDONLY); ssize_t r = f < 0 ? 0 : read(f, b, sizeof b); if (f >= 0) close(f); TRACE("=%lld:%016llx;", (long long)st.st_size, (unsigned long long)sum(b, r < 0 ? 0 : (size_t)r)); }
        }
        free(v[i]);
    }
    if (n >= 0) free(v);
}
static void look(void) { int busy = is_rust ? dm_fs_save_busy() : old_fs_save_busy(); TRACE("busy %d ", busy); look_in(root); TRACE("\n"); }
static void path_env(const char *name, const char *rel) { char p[400]; snprintf(p, sizeof p, "%s/%s", root, rel); env(name, p); }

static size_t image(uint8_t *o, const char *a, const char *b, int flags) {   // /a, /b.zs and /d/c
    uint32_t zstd = 0xFD2FB528; memset(o, 0, 512); memcpy(o + 32, a, 4); memcpy(o + 36, b, 5); memcpy(o + 41, &zstd, 4);
    img_ent e[5] = {{1, 3, 0, 0, 0, 0}, {32, 4, 0, 1, 1, (uint8_t)flags}, {36, 5, 1, 4, 1, 0}, {4, 1, 5, 1, 0, 0}, {41, 4, 6, 4, 1, 0}};
    uint64_t head[3] = {48, sizeof e + 10, 5}; memcpy(o, "DMROMFS1", 8); memcpy(o + 8, head, sizeof head); memcpy(o + 48, e, sizeof e); memcpy(o + 48 + sizeof e, "ab.zsdc.zs", 10);
    return 48 + sizeof e + 10;
}
static void begin(int rust) {
    is_rust = rust; quiet = 1; char cmd[300]; snprintf(cmd, sizeof cmd, "chmod -R u+rwx '%s' 2>/dev/null; rm -rf '%s' && mkdir -p '%s'", root, root, root); if (system(cmd)) abort();
    static const char *const dirs[] = {"save", "save/d", "rom", "rom/d", "rom/Font", "mod1", "mod1/d", "mod2", "mod2/e", "card", "cardmod", "cardmod/m", "cardmod/m/n", "aoc", "aoc/1", "aoc/1/d", "aocmod"};
    for (size_t i = 0; i < sizeof dirs / sizeof *dirs; i++) host_mkdir(dirs[i]);
    static const char *const files[][2] = {{"save/a", "old a"}, {"save/b", "old b"}, {"save/d/x", "old x"}, {"rom/a", "rom a"}, {"rom/d/x", "rom x"}, {"rom/d/y", "rom y"}, {"rom/swap", "rom swap"}, {"mod1/a", "mod1 a"}, {"mod1/d/z", "mod1 z"},
        {"mod2/a", "mod2 a"}, {"mod2/e/f", "mod2 f"}, {"mod2/swap.other", "mod2 swap"}, {"cardmod/a", "card a"}, {"cardmod/m/n/x", "card x"}, {"aoc/1/a", "aoc a"}, {"aoc/1/d/long name", "aoc long"}, {"aocmod/a", "aocmod a"}};
    for (size_t i = 0; i < sizeof files / sizeof *files; i++) host_text(files[i][0], files[i][1]);
    static uint8_t o[1 << 14]; host_put("one.img", o, image(o, "dlc1", "only1", 0)); host_put("aoc/2.img", o, image(o, "dlc2", "only2", 1)); host_put("aoc/3.img", o, 60);
    size_t n = nup_fixture(o); host_put("game.nup", o, n); host_put("aoc/1.nup", o, n); host_put("cut.nup", o, n - 16);
    unlink("x");
    static const char *const off[] = {"DM_ROMFS", "DM_ROMFS_OVERLAY", "DM_NSP_ROMFS", "DM_AOC_DIR", "DM_SDCARD_OVERLAY", "DM_TEST_FS_FAILAT", "DM_TEST_FS_FAIL", "DM_USERS", "DM_USER", "DM_FSLOG", "DM_FSLOG_HASH", "DM_ROMFS_SUBST", "DM_MII_MODEL", "DM_SAVE_SYNC", "DM_NX_KEYS", "TMPDIR", "DM_XBOX_LABELS"};
    for (size_t i = 0; i < sizeof off / sizeof *off; i++) env(off[i], NULL);
    path_env("DM_ROOT", ""); path_env("DM_SAVE", "save/"); path_env("DM_ROMFS", "rom"); path_env("DM_TEMP", "temp"); path_env("DM_SDCARD", "card");
    pn_hz_host_os_init("", DM_GAME_PROGRAM_ID, "0100000000ABCDEF", ""); nxhost_save_failed_callback(told, NULL);
    quiet = 0;
}

// A save: what a failed write, a failed step and a Commit do to it
static void saves(int rust, const void *a) {
    (void)a; begin(rust); g_flag.fs = 1; env("DM_TEST_FS_FAIL", "write:7:28");
    CHECK(!g_save("save", NULL) && has("save:/a", "old a"), "the save is mounted"); look();
    write_mode = 1; CHECK(put("save:/a", "xyz") == RES_FAIL, "nothing written is a failure"); write_mode = 2; CHECK(!put("save:/a", "abcdefg") && has("save:/a", "abcdefg"), "a write in pieces"); write_mode = 0;
    CHECK(g_commit("save") == RES_FAIL && host_has("save/a", "old a") && has("save:/a", "old a"), "the Commit after a failed write is refused"); look();
    CHECK(!put("save:/a", "new a") && host_has("save/a", "old a") && !g_commit("save") && host_has("save/a", "new a"), "the next one is taken"); look();
    CHECK(!g_commit("save"), "nothing new"); CHECK(put("save:/n", "4") == RES_PATH_NOT_FOUND && !g_create("save:/n", 0) && !put("save:/n", "4") && !put("save:/n", "5"), "a new file");
    CHECK(put("save:/n", "6") == RES_OK, "the sixth write"); CHECK(put("save:/n", "7") == RES_FAIL, "the seventh fails"); CHECK(!put("save:/n", "8") && g_commit("save") == RES_FAIL && host_has("save/n", NULL), "and its Commit"); look();
    env("DM_TEST_FS_FAIL", NULL); env("DM_TEST_FS_FAILAT", "reclone"); write_mode = 1; put("save:/a", "bad"); write_mode = 0;
    CHECK(g_commit("save") == RES_FAIL && !has("save:/a", "new a"), "the work folder stays when it cannot be copied again"); CHECK(g_commit("save") == RES_FAIL && has("save:/a", "new a"), "refused again, and copied then"); look();
    env("DM_TEST_FS_FAILAT", "guestname:1,renameback:1"); CHECK(!g_create("save:/c", 3) && g_rename("save:/c", "save:/e", 0) == RES_FAIL && g_commit("save") == RES_FAIL && host_has("save/e", NULL), "a rename that cannot be undone"); look();
    env("DM_TEST_FS_FAILAT", "guestname"); CHECK(!g_create("save:/c", 3) && g_rename("save:/c", "save:/e", 0) == RES_FAIL && !g_type("save:/c"), "one that can"); env("DM_TEST_FS_FAILAT", NULL); g_commit("save"); look();
    CHECK(g_save("save", NULL) == RES_MOUNT_NAME_EXISTS && g_device("save") == RES_MOUNT_NAME_EXISTS, "the name is held"); put("save:/a", "kept"); g_unmount("save"); CHECK(!g_save("save", NULL) && has("save:/a", "kept"), "one user: the entry stays");
    CHECK(!g_device("dev") && has("dev:/a", "kept") && !put("dev:/a", "by dev") && has("save:/a", "by dev"), "a second name shares the transaction");
    const char *both[] = {"save", "dev", "save"}, *none[] = {"save", "no"}, *null[] = {"save", NULL}, *longest[] = {"0123456789012345678901234567890123"}, *temp[] = {"save", "tmp"}, *rom[] = {"save", "rom"};
    CHECK(g_list(none, 2) == RES_FAIL && g_list(null, 2) == RES_FAIL && g_list(NULL, 1) == RES_FAIL && g_list(both, -1) == RES_FAIL && g_list(both, 513) == RES_FAIL && g_list(longest, 1) == RES_FAIL && !g_list(NULL, 0) && host_has("save/a", "new a"), "a list that is none");
    CHECK(!g_list(both, 3) && host_has("save/a", "by dev"), "a list of one save's names"); g_temp("tmp"); put("save:/a", "with tmp"); CHECK(!g_list(temp, 2) && host_has("save/a", "with tmp"), "beside a mount without a transaction");
    CHECK(!g_rom("rom") && g_list(rom, 2) == RES_FAIL, "not beside a read-only one"); path_env("DM_SAVE", "other"); CHECK(!g_save("other", NULL), "another save"); const char *two[] = {"save", "other"}; put("save:/a", "no"); CHECK(g_list(two, 2) == RES_FAIL && host_has("save/a", "with tmp"), "two saves are no list");
    write_mode = 1; g_create("other:/o", 0); put("other:/o", "bad"); write_mode = 0; CHECK(!g_commit("save") && g_commit("other") == RES_FAIL, "each save has its own failure"); look();
    CHECK(g_commit("rom") == RES_OK && g_commit("nobody") == RES_OK && g_commit("") == RES_INVALID_MOUNT_NAME && g_commit(NULL) == RES_INVALID_MOUNT_NAME && g_save("", NULL) == RES_INVALID_MOUNT_NAME && g_save(NULL, NULL) == RES_INVALID_MOUNT_NAME, "names that are none"); g_unmount(""), g_unmount(NULL), g_unmount("nobody"), g_mounted(NULL), g_mounted(""), g_mounted("save"), g_mounted("save:");
    host_text("other.pend2", "blocked"); chmod(root, 0755); put("other:/o", "x"); g_commit("other"), g_commit("other"); char p[200]; snprintf(p, sizeof p, "%s/other.pend2", root); quiet = 1; unlink(p); quiet = 0; g_commit("other"); look();
}
// The save folder at the start of a run, after one that was killed or could not write
static void starts(int rust, const void *a) {
    int how = *(const int *)a; begin(rust); quiet = 1; char p[200];
    if (how & 1) host_mkdir("save.work"), host_text("save.work/a", "stale a"), host_text("save.work/q", "stale");
    if (how & 2) host_mkdir("save.new"), host_text("save.new/a", "half");
    if (how & 4) host_mkdir("save.work.re"), host_text("save.work.pend1", "x");
    if (how & 8) env("DM_TEST_FS_FAILAT", "mountclone");
    if (how & 16) host_text("save.pend1", "not a journal");
    if (how & 32) snprintf(p, sizeof p, "%s/none/save", root), env("DM_SAVE", p);
    hooked = how % 3 == 0;
    if (hooked && rust) { static const dm_mod_hooks_t h = {redirect, extra, hidden}; dm_mod_load("", NULL)->hooks(&h); }
    quiet = 0; g_save("save", NULL); look(); put("save:/a", "new a"); g_create("save:/q", 3); g_commit("save"); look();
    const char *l[] = {"save"}; g_list(l, 1); uint64_t d; if (!g_opendir(&d, "save:/", 3)) { g_count(d); g_readdir(d, 64); g_closedir(d); } g_unmount("save"); g_save("save", NULL); g_commit("save"); look();
}
// Every step of a save fails once, and every one kills it
static void script(void) { g_save("save", NULL); put("save:/a", "new a"); g_create("save:/n", 4); g_mkdir("save:/e"); g_rename("save:/b", "save:/e/b", 0); g_rmtree("save:/d"); g_commit("save"); put("save:/a", "newer a"); g_commit("save"); g_clean("save:/e"); g_unlink("save:/n"); g_commit("save"); }
static void one_fails(int rust, const void *a) { begin(rust); fail_at = *(const int *)a; script(); fail_at = 0; look(); put("save:/a", "last"); g_commit("save"); look(); }

// Names that differ in case on a storage that finds them all the same
static void cases(int rust, const void *a) {
    (void)a; begin(rust); folds = 1; g_save("save", NULL); CHECK(!g_create("save:/A", 0) && !put("save:/A", "upper") && has("save:/a", "old a") && has("save:/A", "upper"), "both are there"); look();
    CHECK(!g_mkdir("save:/D") && !g_create("save:/D/X", 1) && has("save:/d/X", NULL) && g_create("save:/A", 0) == RES_PATH_EXISTS && g_unlink("save:/B") == RES_PATH_NOT_FOUND, "each by its own name");
    CHECK(!g_rename("save:/b", "save:/B", 0) && has("save:/b", NULL) && has("save:/B", "old b") && g_rename("save:/A", "save:/a", 0) == RES_PATH_EXISTS, "a rename of the case alone"); g_commit("save"); look();
    uint64_t d; g_opendir(&d, "save:/", 3); g_count(d); g_readdir(d, 2); g_readdir(d, 64); g_closedir(d); g_create("save:/.dm-case-1", 0), put("save:/.dm-case-1", "real"), has("save:/.dm-case-1", "real"), has("save:/A", "upper");
    fail_at = change + 2; g_create("save:/aB", 0); g_create("save:/AB", 0); fail_at = 0; look(); g_create("save:/AB", -1); g_rmtree("save:/D"), has("save:/d/x", "old x"); g_commit("save"); path_env("DM_ROMFS", "save"); g_rom("rom"); has("rom:/A", "upper"), has("rom:/a", "old a"), has("rom:/AA", NULL); look();
    g_create("save:/\303\204", 0), g_create("save:/\303\244", 0), g_create("save:/A/.", 0), g_mkdir("save:/g/."), g_mkdir("save:/h/x/.."), g_create("save:/e:f", 0), g_type("save:/e:f"); look();
}
// Images, packages, dumps, add-on content and system data
static void each_file(const char *mount) {
    static const char *const names[] = {"a", "b.zs", "d", "d/c.zs", "d/x", "data", "data/a", "data/e", "data/z", "v2.txt", "top.txt", "d.txt", "", ".", "..", "a/x", "swap", "e/f", "\\d\\c.zs"};
    for (size_t i = 0; i < sizeof names / sizeof *names; i++) {
        char p[100]; snprintf(p, sizeof p, "%s:/%s", mount, names[i]); uint64_t h; g_type(p);
        if (!g_open(&h, p, MODE_READ)) { g_size(h); static const int64_t at[] = {0, 1, 100, 101999, 102000, 1 << 20, -1}; for (int k = 0; k < 7; k++) g_read(h, at[k], k % 2 ? 9 : 70000, k == 3); g_write(h, 0, "x", 1), g_resize(h, 1); TRACE("%d ", CALL(int, "_ZN2nn2fs15GetFileOpenModeENS0_10FileHandleE", (uint64_t))(h)); CALL(Result, "_ZN2nn2fs9FlushFileENS0_10FileHandleE", (uint64_t))(h); g_close(h); g_read(h, 0, 5, 0); }
        g_open(&h, p, MODE_WRITE); g_create(p, 1); g_mkdir(p); g_unlink(p); if (!g_opendir(&h, p, 1 + (int)i % 3)) { g_count(h); g_readdir(h, 1); g_readdir(h, 60); g_count(h); g_closedir(h); }
    }
}
typedef struct { const char *what, *romfs, *over, *more; } from;
static void roms(int rust, const void *a) {
    const from *f = a; begin(rust); g_flag.fs = 1; char p[600];
    if (strchr(f->romfs, '@')) snprintf(p, sizeof p, "%.*s%s/%s", (int)(strcspn(f->romfs, "@")), f->romfs, root, strchr(f->romfs, '@') + 1); else snprintf(p, sizeof p, "%s/%s", root, f->romfs);
    env("DM_ROMFS", p); if (f->over) { snprintf(p, sizeof p, "%s/mod1::%s/mod2:%s/none", root, root, root); env("DM_ROMFS_OVERLAY", p); hooked = 1; if (rust) { static const dm_mod_hooks_t h = {redirect, extra, hidden}; dm_mod_load("", NULL)->hooks(&h); } }
    if (f->more) { char *kv = strdup(f->more), *v = strchr(kv, '='); *v = 0; env(kv, v + 1); }
    size_t n; CALL(Result, "_ZN2nn2fs22QueryMountRomCacheSizeEPm", (size_t *))(&n); int limit = -1; int64_t most = -1; CALL(Result, "_ZN2nn2fs18GetCacheStorageMaxEPiPl", (int *, int64_t *))(&limit, &most); TRACE("%zu %d %lld\n", n, limit, (long long)most);
    if (g_rom("content")) return;
    each_file("content"); CHECK(g_commit("content") == RES_OK && !g_rom("content"), "mounted twice"); g_unmount("content"); CHECK(g_mounted("content"), "still there"); uint64_t h; int open = !g_open(&h, "content:/a", MODE_READ) || !g_open(&h, "content:/data/a", MODE_READ);
    g_unmount("content"); CHECK(!g_mounted("content"), "gone"); if (open) g_read(h, 0, 9, 0), g_size(h), g_close(h), g_read(h, 0, 9, 0), g_close(h), g_size(h);
    for (int i = 0; i < 600; i++) if (g_rom("r") || !g_mounted("r")) abort(); else g_unmount("r"); g_rom_of("p0", 0), g_rom_of("p1", 1); path_env("DM_ROMFS_PROGRAM_1", "rom"); g_rom_of("p1", 1), g_rom_of("p1", 0);
}
static void add_ons(int rust, const void *a) {
    begin(rust); int links = *(const int *)a; path_env("DM_AOC_DIR", "aoc"); char p[300], t[300]; quiet = 1; int fd = SYS(openat, AT_FDCWD, (snprintf(p, sizeof p, "%s/game.nup", root), p), O_RDONLY);
    if (links) { snprintf(t, sizeof t, "fd:%d/game.nup", fd); snprintf(p, sizeof p, "%s/aoc/4.nup", root); if (symlink(t, p)) abort(); snprintf(p, sizeof p, "%s/aoc/5.nsp", root); if (symlink("fd:77/gone.nsp", p)) abort(); snprintf(p, sizeof p, "%s/aoc/6.nsp", root); if (symlink("nsp:/no/dump.nsp|aoc/6|pick/1", p)) abort();
        snprintf(p, sizeof p, "%s/aoc/7.nsp", root); snprintf(t, sizeof t, "fd:%d/dump.xci", fd); if (symlink(t, p)) abort(); host_text("aoc/8.nsp", "no package"); snprintf(p, sizeof p, "%s/aoc/9.nup", root); if (symlink("/no/such/file", p)) abort(); }
    else { snprintf(p, sizeof p, "%s/aoc/1.nup", root); unlink(p); path_env("DM_AOC_OVERLAY_1", "aocmod"); path_env("DM_AOC_OVERLAY_2", "aocmod"); }
    quiet = 0;
    for (int i = 0; i < 11; i++) {
        size_t n = 9; Result r = CALL(Result, "_ZN2nn2fs31QueryMountAddOnContentCacheSizeEPmi", (size_t *, int))(&n, i); TRACE("%d: %zu usable %d", i, n, (rust ? dm_aoc_usable : old_aoc_usable)(i)); (void)ANSWER("cache", r);
        char m[8]; snprintf(m, sizeof m, "aoc%d", i); if (!g_aoc(m, i)) each_file(m); g_aoc(m, i), g_aoc(m, i + 1), g_unmount(m);
    }
    size_t n; CALL(Result, "_ZN2nn2fs29QueryMountSystemDataCacheSizeEPmNS_3ncm12SystemDataIdE", (size_t *, uint64_t))(&n, SYSDATA_MIIMODEL); TRACE("%zu\n", n); CALL(Result, "_ZN2nn2fs29QueryMountSystemDataCacheSizeEPmNS_3ncm12SystemDataIdE", (size_t *, uint64_t))(&n, 5); TRACE("%zu\n", n);
    for (int own = 0; own < 2; own++) { if (own) { path_env("DM_MII_MODEL", links ? "rom" : "temp_sysdata/0100000000000802"); } for (int k = 0; k < 2; k++) { Result r = CALL(Result, "_ZN2nn2fs15MountSystemDataEPKcNS_3ncm12SystemDataIdEPvm", (const char *, uint64_t, void *, size_t))(k ? "mii" : "no", k ? SYSDATA_MIIMODEL : 5, NULL, 0); (void)ANSWER("system data", r); } g_type("mii:/ShapeMid.dat"); g_unmount("mii"); }
    env("DM_AOC_DIR", NULL); g_aoc("x", 1); TRACE("%d\n", (rust ? dm_aoc_usable : old_aoc_usable)(1));
}
// Reads whose buffer the graphics write-protect again, and the log of reads
static void reads_again(int rust, const void *a) {
    begin(rust); g_flag.fs = *(const int *)a; static uint8_t big[60000]; for (size_t i = 0; i < sizeof big; i++) big[i] = (uint8_t)(i * 31 + 7); host_put("rom/big", big, sizeof big); path_env("DM_FSLOG", "reads.tsv"); if (g_flag.fs) env("DM_FSLOG_HASH", "1");
    path_env("DM_ROMFS_PROGRAM_2", "one.img"); g_rom("rom"); g_rom_of("img", 2); uint64_t h = 0, i; CHECK(!g_open(&h, "rom:/big", MODE_READ) && !g_open(&i, "img:/a", MODE_READ), "open");
    for (read_mode = 0; read_mode < 4; read_mode++) { reads = prepares = 0; Result r = g_read(h, 0, 52 * 1024, 0); TRACE("%d reads, %d prepared\n", reads, prepares); CHECK(read_mode == 2 ? r == RES_FAIL && reads == 9 && prepares == 9 : !r && last_got == 52 * 1024 && !memcmp(buffer, big, last_got), "read mode %d", read_mode); g_read(h, 59990, 100, 0), g_read(h, 59990, 100, 1), g_read(i, 1, 9, 0); }
    read_mode = 0; for (int k = 0; k < 1100; k++) g_read(h, k, 60000, 0); clock_ns += 3000000000ull; g_read(h, 0, 1, 0); g_close(h), g_close(i); g_read(h, 0, 9, 0), g_read(0, 0, 9, 0), g_size(0), g_close(0), g_write(0, 0, "x", 1), g_resize(0, 1);
    uint64_t t[3], q[3]; (rust ? dm_fs_time : old_fs_time)(&t[0], &t[1], &t[2]); (rust ? dm_fs_time : old_fs_time)(NULL, NULL, &q[2]); TRACE("%llu %llu %llu %llu\n", (unsigned long long)t[0], (unsigned long long)t[1], (unsigned long long)t[2], (unsigned long long)q[2]);
    char p[200], line[4000]; snprintf(p, sizeof p, "%s/reads.tsv", root); if (!rust && g_fslog) fflush(g_fslog); quiet = 1; FILE *f = fopen(p, "r"); int lines = 0; while (f && fgets(line, sizeof line, f)) lines++, TRACE("%s", line); CHECK(lines > 1100, "every read is listed: %d", lines);
}
static void other_calls(int rust, const void *a) {   // the calls with one answer, the users' saves, cache storage
    (void)a; begin(rust); env("DM_USERS", "Ann:11111111111111112222222222222222,Bob:33333333333333334444444444444444"); static const uint64_t uid[4][2] = {{0, 0}, {0x1111111111111111, 0x2222222222222222}, {0x3333333333333333, 0x4444444444444444}, {5, 6}};
    for (int i = 0; i < 5; i++) for (int k = 0; k < 2; k++) { const void *u = i < 4 ? uid[i] : NULL; TRACE("%d ", CALL(int, "_ZN2nn2fs18IsSaveDataExistingENS_13ApplicationIdERKNS_7account3UidE", (uint64_t, const void *))(i == 3 ? 9 : k ? 0 : DM_GAME_PROGRAM_ID, u)); TRACE("%u\n", CALL(unsigned, "_ZN2nn2fs18IsSaveDataExistingERKNS_7account3UidE", (const void *))(u)); g_save_ro("ro", i == 3 ? 9 : 0, u); has("ro:/a", "old a"); g_unmount("ro"); if (!k) CALL(Result, "_ZN2nn2fs14EnsureSaveDataERKNS_7account3UidE", (const void *))(u); }
    for (int i = 0; i < 4; i++) { g_save("save", uid[i]), g_create("save:/mine", i), g_commit("save"), put("save:/a", "dropped"), g_unmount("save"), g_save("save", uid[(i + 1) % 4]), has("save:/a", NULL), look(); } g_unmount("save"); imports = 1; g_device("dev"), g_create("dev:/x", 1), g_commit("dev"); g_save("save", uid[1]); uint64_t h; g_open(&h, "save:/a", MODE_WRITE); g_unmount("save"); g_temp("tmp"); g_close(h); g_unmount("tmp"); g_temp("tmp2"); look();
    int64_t s = 0, j = 0; static const char *const sizes[] = {"_ZN2nn2fs15GetSaveDataSizeEPlS1_RKNS_7account3UidE", "_ZN2nn2fs18GetSaveDataSizeMaxEPlS1_", "_ZN2nn2fs19GetCacheStorageSizeEPlS1_i", "_ZN2nn2fs21GetDeviceSaveDataSizeEPlS1_", "_ZN2nn2fs16GetFreeSpaceSizeEPlPKc"};
    for (int i = 0; i < 5; i++) { s = j = 0; Result r = CALL(Result, sizes[i], (int64_t *, int64_t *, const void *))(&s, i < 4 ? &j : NULL, NULL); TRACE("%x %lld %lld\n", r, (long long)s, (long long)j); } CALL(Result, "_ZN2nn2fs14ExtendSaveDataERKNS_7account3UidEll", (const void *, int64_t, int64_t))(uid[0], 5, 6); CALL(Result, "_ZN2nn2fs20ExtendDeviceSaveDataEll", (int64_t, int64_t))(7, 8);
    uint64_t n = 0; uint8_t b = 3; static const char *const longest[] = {"_ZN2nn2fs16GetPathLengthMaxEPmPKc", "_ZN2nn2fs21GetEntryNameLengthMaxEPmPKc"}, *const utf[] = {"_ZN2nn2fs21GetUtf16PathLengthMaxEPbPmPKc", "_ZN2nn2fs26GetUtf16EntryNameLengthMaxEPbPmPKc"};
    for (int i = 0; i < 2; i++) { n = 0; CALL(Result, longest[i], (uint64_t *, const char *))(&n, "x"); TRACE("%llu ", (unsigned long long)n); n = 0, b = 3; CALL(Result, utf[i], (uint8_t *, uint64_t *, const char *))(&b, &n, "x"); TRACE("%d %llu ", b, (unsigned long long)n); } b = 3; CALL(Result, "_ZN2nn2fs22GetSaveDataRestoreFlagEPbPKc", (uint8_t *, const char *))(&b, "x"); int k = 5; CALL(Result, "_ZN2nn2fs20ReadCacheStorageListEPiPNS0_16CacheStorageInfoENS0_22CacheStorageListHandleEi", (int *, void *, uint64_t, int))(&k, NULL, 0, 4); TRACE("%d %d\n", b, k);
    CALL(Result, "_ZN2nn2fs18CreateCacheStorageEill", (int, int64_t, int64_t))(3, 100, 50); g_cache("c", 3), g_create("c:/f", 4), g_cache("d", 4); g_name("MountCacheStorage 0", "_ZN2nn2fs17MountCacheStorageEPKc", "e"); for (int i = 2; i < 5; i++) CALL(Result, "_ZN2nn2fs18DeleteCacheStorageEi", (int))(i); g_unmount("d"); CALL(Result, "_ZN2nn2fs18DeleteCacheStorageEi", (int))(4); look();
    g_ram("ram"), g_ram("ram"), g_ram(""), g_ram(NULL), g_ram("0123456789012345678901234567890123"), g_create("ram:/x", 5), look(), g_unmount("ram"), g_ram("ram"), g_ram("ram2"); look();
}
// A font archive as the game has it: a button font (four glyphs, one longer than the other, with their widths), and one without the buttons
static size_t button_font(uint8_t *o, uint32_t first) {
    static const uint8_t cff[] = {1, 0, 4, 1, 0, 0, 0, 1, 1, 1, 3, 139 + 13, 17, 0, 5, 1, 1, 2, 4, 7, 11, 16, 'o', 'a', 'a', 'b', 'b', 'b', 'x', 'x', 'x', 'x', 'y', 'y', 'y', 'y', 'y'};
    static const char *const tags[] = {"CFF ", "cmap", "head", "hhea", "hmtx"}; static const size_t sizes[] = {sizeof cff, 40, 54, 36, 20}; size_t at = 92; memset(o, 0, 400); memcpy(o, "OTTO\0\5", 6);
#define BE32(p, v) do { uint32_t v_ = __builtin_bswap32(v); memcpy(p, &v_, 4); } while (0)
    for (int i = 0; i < 5; i++) {
        uint8_t *t = o + at, *r = o + 12 + 16 * i; memcpy(r, tags[i], 4); BE32(r + 8, (uint32_t)at); BE32(r + 12, (uint32_t)sizes[i]); at += (sizes[i] + 3) & ~(size_t)3;
        if (i == 0) memcpy(t, cff, sizeof cff);
        if (i == 1) { t[3] = 1; t[5] = 3; t[7] = 10; t[11] = 12; t[13] = 12; t[19] = 28; t[27] = 1; BE32(t + 28, first); BE32(t + 32, first + 3); t[39] = 1; }
        if (i == 3) t[35] = 5;
        if (i == 4) for (int k = 0; k < 20; k++) t[k] = (uint8_t)(k * 7);
    }
    return at;
}
static size_t font_archive(uint8_t *o, int fonts) {   // as a zstd frame of one raw block, as the game's are (but packed)
    static const uint8_t key[] = {0xa6, 0x01, 0x85, 0x02}, head[] = {0x28, 0xb5, 0x2f, 0xfd, 0xe0}; uint8_t *a = o + 16, f[408]; size_t n = 21; memset(a, 0x77, 2000);
    for (int k = 0; k < fonts; k++) { size_t l = button_font(f + 8, k ? 0x41 : 0xE0E0); memcpy(f, "BFTT", 4); BE32(f + 4, (uint32_t)l); for (size_t i = 0; i < l + 8; i++) a[n + i] = f[i] ^ key[i & 3]; n += l + 8 + 5; }
    memcpy(o, head, 5); uint64_t size = n; memcpy(o + 5, &size, 8); uint32_t block = (uint32_t)(n << 3 | 1); memcpy(o + 13, &block, 3); return n + 16;
}
static void labels(int rust, const void *a) {
    static uint8_t o[4096], was[4096]; begin(rust); size_t n = font_archive(o, 0); host_put("rom/Font/none.bfarc.zs", o, n); n = font_archive(o, 2); host_put("rom/Font/cut.bfarc.zs", o, n - 9); host_put("rom/Font/a.bfarc.zs", o, n); host_put("rom/a.bfarc.zs", o, n); memcpy(was, o, n);
    host_text("rom/Font/bad.bfarc.zs", "not a zstd stream"); host_text("rom/Font/b.zs", "x"); env("DM_XBOX_LABELS", "1"); env("DM_PAD_LABELLED", a); g_rom("content"); uint64_t h; int pairs = !a ? 3 : *(const char *)a == '1' ? 0 : 2;
    static const char *const names[] = {"none.bfarc.zs", "cut.bfarc.zs", "a.bfarc.zs", "../a.bfarc.zs", "bad.bfarc.zs", "b.zs", "gone.bfarc.zs"};
    for (int i = 0; i < 7; i++) for (int mode = 1; mode < 4; mode += 2) { char p[80]; snprintf(p, sizeof p, "content:/Font/%s", names[i]); if (g_open(&h, p, mode)) continue; g_size(h); g_read(h, 0, 4096, 0);
        if (mode == 1 && i > 1 && i < 4) {   // the widths of A and B, X and Y are the other's in the first font (the second path has /Font/ in it too)
            uint8_t *w = buffer + 16 + 21 + 8 + 92 + 40 + 40 + 56 + 36, *v = was + (w - buffer); CHECK(last_got == n, "the archive keeps its size: %zu", last_got);
            for (int g = 0; g < 4; g++) { int to = pairs >> (g / 2) & 1 ? g ^ 1 : g; uint8_t x[4], y[4]; static const uint8_t key[] = {0xa6, 0x01, 0x85, 0x02}; for (int b = 0; b < 4; b++) { x[b] = w[4 + 4 * g + b] ^ key[b]; y[b] = v[4 + 4 * to + b] ^ key[b]; } CHECK(!memcmp(x, y, 4), "width of button %d", g); }
        }
        g_close(h); }
}
static void game_ends(int rust, const void *a) {   // what stops the host
    int how = *(const int *)a; begin(rust); if (how == 0) path_env("DM_ROMFS", "none"), g_rom("rom"); if (how == 1) path_env("DM_ROMFS", "aoc/3.img"), g_rom("rom"); if (how == 2) path_env("DM_ROMFS", "cut.nup"), g_rom("rom"); if (how == 3) env("DM_SAVE", NULL), g_save("save", NULL);
    if (how == 6 || how == 7) { char p[200]; snprintf(p, sizeof p, "nsp:%s/game.nsp", root); env("DM_ROMFS", p); if (how == 7) env("DM_NX_KEYS", "/no/keys"); g_rom("rom"); } if (how == 8) { static char p[1200]; memset(p, 'x', 1100); env("DM_NSP_ROMFS", p); g_rom("rom"); env("DM_NSP_ROMFS", "/no/dump"); g_rom("rom"); }
    if (how == 4) for (int i = 0; ; i++) { char n[16]; snprintf(n, sizeof n, "m%d", i); quiet = 1; g_temp(n); } if (how == 5) path_env("DM_FSLOG", "none/x"), g_temp("t"), g_create("t:/a", 0), put("t:/a", "x");
}

// Random calls
static const char *some_path(void) {
    static char ring[4][1500]; static int at; char *p = ring[at++ % 4]; p[0] = 0; size_t n = 0;
    static const char *const heads[] = {"save:/", "save:/", "save:/", "save:/", "alias:/", "rom:/", "rom:/", "img:/", "nup:/", "sd:/", "sd:/", "sd:/", "tmp:/", "ram:/", "c:/", "none:/", "save:", "save:\\", ":/", "", "SAVE:/", "ro:/"};
    static const char *const parts[] = {"a", "a", "A", "b", "B", "d", "D", "d", "x", "X", "m", "n", "e", "swap", "data", "z", "f", ".", "..", "", "b.zs", "c.zs", "\303\244", ".dm-case-1", "new", "a b", "Font", "mod.sav"};
    n = (size_t)snprintf(p, 1500, "%s", PICK(heads));
    for (int k = R(4); k >= 0; k--) { n += (size_t)snprintf(p + n, 1500 - n, "%s%s", PICK(parts), k ? R(9) ? "/" : "\\" : R(9) ? "" : "/"); }
    if (!R(150)) { size_t l = R(2) ? 0x2fe + (size_t)R(5) : 1000 + (size_t)R(40) - n; if (n + l < 1499) memset(p + n, 'n', l), p[n + l] = 0; }
    return R(400) ? p : NULL;
}
static void at_random(int rust, const void *a) {
    int seed = *(const int *)a; rng += (uint64_t)seed * 104729; begin(rust); g_flag.fs = seed & 1; folds = seed >> 1 & 1; hooked = seed >> 2 & 1; if (seed & 8) env("DM_USERS", "Ann:1,Bob:2"); imports = seed >> 4 & 1;
    if (hooked && rust) { static const dm_mod_hooks_t h = {redirect, extra, hidden}; dm_mod_load("", NULL)->hooks(&h); }
    char p[600]; snprintf(p, sizeof p, "%s/mod1:%s/mod2", root, root); if (seed % 3) env("DM_ROMFS_OVERLAY", p); snprintf(p, sizeof p, "%s/cardmod:%s/mod1", root, root); env("DM_SDCARD_OVERLAY", p); path_env("DM_ROMFS_PROGRAM_2", "one.img"); path_env("DM_ROMFS_PROGRAM_3", "game.nup:base"); env("DM_ROMFS_SUBST", "/x=y b.zs=a data/none.zs=data/a");
    g_save("save", NULL), g_rom("rom"), g_rom_of("img", 2), g_rom_of("nup", 3), g_sd("sd"), g_temp("tmp"), g_ram("ram"), g_cache("c", 1); uint64_t files[6] = {0}, dirs[3] = {0};
    static const char *const names[] = {"save", "save", "alias", "ro", "rom", "img", "nup", "sd", "tmp", "ram", "c", "none", ""}; static const char *const fails[] = {NULL, NULL, NULL, "reclone", "guestname", "guestname,renameback", "mountclone:2"};
    for (int step = 0; step < 3000; step++) {
        const char *x = some_path(), *n = PICK(names); uint64_t *f = &files[R(6)], *d = &dirs[R(3)]; TRACE("#%d %s\n", step, x ? x : "NULL");
        fail_at = R(60) ? 0 : change + 1 + R(6); write_mode = R(30) ? 0 : 1 + R(2); read_mode = R(30) ? 0 : 1 + R(3);
        switch (R(34)) {
            case 0: case 1: case 2: g_create(x, R(9) ? R(20) : -1); break;
            case 3: case 4: case 5: put(x, R(2) ? "some text" : "t"); break;
            case 6: case 7: g_close(*f); *f = 0; g_open(f, x, 1 + R(7)); break;
            case 8: g_open(f, x, MODE_READ); break;
            case 9: case 10: g_read(*f, R(20) - 1, (size_t)R(300), !R(5)); break;
            case 11: g_write(*f, R(30), "0123456789", (size_t)R(10)); break;
            case 12: g_resize(*f, R(40) - 1); break;
            case 13: g_size(*f); break;
            case 14: g_close(*f); if (R(9)) *f = 0; break;
            case 15: g_unlink(x); break;
            case 16: case 17: g_mkdir(x); break;
            case 18: g_rmdir(x); break;
            case 19: if (!R(3)) g_rmtree(x); break;
            case 20: if (!R(4)) g_clean(x); break;
            case 21: case 22: { const char *y = some_path(); TRACE("to %s\n", y ? y : "NULL"); g_rename(x, y, R(2)); break; }
            case 23: case 24: g_type(x); break;
            case 25: if (*d) g_closedir(*d); *d = 0; if (g_opendir(d, x, R(4))) *d = 0; break;
            case 26: if (*d) g_readdir(*d, R(5)); break;
            case 27: if (*d) g_count(*d); break;
            case 28: case 29: { const char *c = R(5) ? "save" : n; g_commit(c); break; }
            case 30: { const char *l[3] = {PICK(names), PICK(names), "save"}; g_list(l, R(4)); break; }
            case 31: if (!R(3)) { g_unmount(n); } break;
            case 32: switch (R(9)) { case 0: g_save(R(4) ? "save" : "alias", NULL); break; case 1: g_device("alias"); break; case 2: g_save_ro("ro", 0, NULL); break; case 3: g_rom("rom"); break; case 4: g_rom_of("img", 2); break; case 5: g_rom_of("nup", 3); break; case 6: g_sd("sd"); break; case 7: g_temp("tmp"); break; default: g_ram("ram"); break; } break;
            default: env("DM_TEST_FS_FAILAT", PICK(fails)); g_mounted(n); clock_ns += (uint64_t)R(1000) * 1000000; break;
        }
        fail_at = 0; if (step % 16 == 0) look();
    }
}

int main(int argc, char **argv) {   // compare_fs_service [random runs]
    int runs = argc > 1 ? atoi(argv[1]) : 12;
    snprintf(root, sizeof root, "/tmp/compare_fs.%d", (int)getpid()); setvbuf(stdout, NULL, _IOLBF, 0);
    same_table(pn_hle_fs_force, sizeof pn_hle_fs_force);
    same_trace("saves", saves, NULL, "[RED] save commit refused: a save write failed", 0);
    for (int i = 0; i < 64; i++) same_trace("starts", starts, &i, "fs mount save: ", 0);
    for (int i = 1; i <= 125; i++) same_trace("a step fails", one_fails, &i, "", 0);
    same_trace("cases", cases, NULL, ".dm-case-", 0);
    static const from roms_from[] = {{"folder", "rom"}, {"folder and mods", "rom", "mods"}, {"image", "one.img"}, {"image and mods", "one.img", "mods"}, {"another file for a damaged one", "one.img", NULL, "DM_ROMFS_SUBST=/q=r b.zs=a"}, {"none for it", "one.img", NULL, "DM_ROMFS_SUBST=b.zs=none"}, {"damaged files as they are", "one.img", NULL, "DM_ROMFS_ZSTD_CHECK=0"},
        {"package", "game.nup"}, {"its base", "game.nup:base"}, {"base and mods", "game.nup:base", "mods"}, {"an update", "game.nup:update/65536"}, {"with no cache", "game.nup:base", NULL, "DM_NUP_CACHE_MB=0"}, {"with files on the disk", "game.nup:base", NULL, "DM_NUP_DISK_MB=0.01"}};
    for (size_t i = 0; i < sizeof roms_from / sizeof *roms_from; i++) same_trace(roms_from[i].what, roms, &roms_from[i], "fs mount content: ", 0);
    for (int i = 0; i < 2; i++) same_trace("add-on content", add_ons, &i, "cannot be read (the line above says why)", 0), same_trace("reads", reads_again, &i, "[fs] ReadFile into", 0);
    same_trace("other calls", other_calls, NULL, "(save sync, DM_SAVE_SYNC, covers the first user's save only)", 0);
    same_trace("button labels", labels, NULL, "served with A/B and X/Y swapped in 1 font(s)", 0), same_trace("X and Y", labels, "2", "served with X/Y swapped in 1 font(s)", 0), same_trace("no labels", labels, "1", "MountRom 0", 0);
    for (int i = 0; i < 9; i++) same_trace("the host stops", game_ends, &i, "FATAL", 1);
    for (int i = 0; i < runs; i++) same_trace("at random", at_random, &i, "save commit #", 0);
    char cmd[200]; snprintf(cmd, sizeof cmd, "rm -rf '%s'", root); if (system(cmd)) return 2;
    return done("fs");
}
