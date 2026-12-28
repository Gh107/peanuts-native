// SPDX-License-Identifier: GPL-3.0-only
// The saves in a cloud folder over a small platform layer: built with the C they were (-DOLD_C) and with librt_host.a, the program prints the same and leaves the same
// files for each argument, run in an empty folder (tests/test_save_sync_old_c.py, which lists the arguments). -DHOOKS: with a front end's fetch and store.
#include "plat/plat.h"
#include "pn_rt_env.h"
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <unistd.h>
#ifdef OLD_C
#include "old_save_sync.h"
#else
#include "save_sync.h"
#endif

static const char *g_case;
static int is(const char *name) { return !strcmp(g_case, name); }
#define SAY(...) do { printf(__VA_ARGS__); fflush(stdout); } while (0)

// ---- the platform ----
static void sh(const char *command) { if (system(command)) { fprintf(stderr, "failed: %s\n", command); exit(2); } }
void plat_sha256_init(plat_sha256_t *c) { for (int i = 0; i < 16; i++) c->ctx[i] = 14695981039346656037ull + (uint64_t)i; }
void plat_sha256_update(plat_sha256_t *c, const void *p, size_t n) {
    for (size_t k = 0; k < n; k++) for (int i = 0; i < 4; i++) c->ctx[i] = (c->ctx[i] ^ ((const uint8_t *)p)[k]) * (1099511628211ull + 2 * (uint64_t)i);
}
void plat_sha256_final(uint8_t out[32], plat_sha256_t *c) { memcpy(out, c->ctx, 32); }
void plat_device_model(char *out, size_t n) { snprintf(out, n, "%s", is("no-model") ? "" : "Model 1"); }
// A file whose name starts with "x" has a guest name
ssize_t plat_getxattr(const char *path, const char *name, void *buf, size_t n) {
    const char *file = strrchr(path, '/') + 1;
    if (*file != 'x') { errno = PLAT_ENOATTR; return -1; }
    return snprintf(buf, n, "%s of %s", file + 1, name);
}
int plat_setxattr(const char *path, const char *name, const void *buf, size_t n) { SAY("set %s of %s: %.*s\n", name, strrchr(path, '/'), (int)n, (const char *)buf); return 0; }
int plat_clone_tree(const char *from, const char *to) {
    char command[2200]; snprintf(command, sizeof command, "cp -Rp '%s' '%s'", from, to);
    if (is("backup-fails") && strstr(to, "-backups")) { errno = ENOSPC; return -1; }
    return system(command) ? -1 : 0;
}
int dm_fs_clone_committed(const char *from, const char *to) {
    // printed only here: a flush during the first send asks for another, which finds nothing new
    if (is("clone-fails")) { SAY("clone %s\n", from); errno = ENOSPC; return -1; }
    return plat_clone_tree(from, to);
}
void plat_swap_recover(const char *b) { SAY("recover %s\n", b); }
int plat_rename_swap(const char *a, const char *b) {   // as Android's: b becomes a, a is left empty
    char command[4400]; SAY("swap %s %s\n", a, b);
    if (is("swap-fails")) { errno = EIO; return -1; }
    if (is("swap-stops")) { errno = EIO; return -2; }
    snprintf(command, sizeof command, "rm -rf '%s' && mv '%s' '%s' && mkdir '%s'", b, a, b, a); sh(command); return 0;
}
#ifdef HOOKS
int front_save_sync_fetch(const char *cloud, const char *local) {
    char command[2200]; SAY("fetch %s\n", cloud);
    if (is("hook-fetch-fails")) { errno = EIO; return -1; }
    if (access(cloud, F_OK)) return 0;
    snprintf(command, sizeof command, "cp '%s' '%s'", cloud, local); sh(command); return 1;
}
int front_save_sync_store(const char *local, const char *cloud) {
    char command[2200]; SAY("store %s\n", cloud);
    if (is("hook-store-fails")) { errno = EIO; return 0; }
    snprintf(command, sizeof command, "cp '%s' '%s'", local, cloud); sh(command); return 1;
}
#endif

// ---- the files ----
static void put(const char *path, const char *text, time_t date) {
    char command[1200]; snprintf(command, sizeof command, "mkdir -p \"$(dirname '%s')\"", path); sh(command);
    FILE *f = fopen(path, "w"); if (!f || fputs(text, f) < 0 || fclose(f)) exit(2);
    struct timeval t[2] = {{date, 0}, {date, 0}}; utimes(path, t);
}
static void write_bytes(const char *path, const void *b, size_t n) { FILE *f = fopen(path, "wb"); if (!f || fwrite(b, 1, n, f) != n || fclose(f)) exit(2); }
static void say_meta(const char *what, int r, const ss_meta *m) {   // a failed call says no more than that there is no save
    if (r) SAY("%s: %d, %d files, hash '%s'\n", what, r, m->files, m->hash);
    else SAY("%s: 0, %d files, hash '%s', saved %lld, title '%s', device '%s'\n", what, m->files, m->hash, (long long)m->saved, m->title, m->device);
}
static void small_save(const char *save, const char *text, time_t date) {
    char p[300]; snprintf(p, sizeof p, "%s/game.dat", save); put(p, text, date);
    snprintf(p, sizeof p, "%s/sub/xname", save); put(p, "in a folder", 1000000000);
}

// ---- the packed file ----
static void packing(void) {
    ss_meta m;
    char *big = malloc(150001); for (int i = 0; i < 150000; i++) big[i] = (char)('a' + i % 23);
    big[150000] = 0;
    put("s/a/b", "1", 1000000001); put("s/a-b", "2", 1000000002); put("s/a.b/c/d/e", "3", 1000000003); put("s/xcase", "4", 1000000004); put("s/B", "", 1000000005);
    put("s/big", big, 1000000006); put("s/.DS_Store", "finder", 1700000000); put("s/a/.DS_Store", "finder", 1700000000); put("s/old", "5", -86400);
    put("s_device/sub/d", "6", 1000000007); sh("mkdir -p s/empty/inner none && ln -s a s/link && ln -s nowhere s/broken");
    int r = ss_scan("s", &m); say_meta("scan", r, &m);
    r = ss_pack("s", "0100abcdef012345-and-more", "s.pack", &m); say_meta("pack", r, &m);
    r = ss_read("s.pack", NULL, &m); say_meta("read", r, &m);
    r = ss_read("s.pack", "out/deep", &m); say_meta("unpack", r, &m);
    r = ss_read("s.pack", "out/deep", &m); say_meta("unpack over it", r, &m);
    r = ss_scan("out/deep/save", &m); say_meta("scan of it", r, &m);
    r = ss_scan("none", &m); say_meta("an empty folder", r, &m);
    r = ss_pack("missing", "t", "missing.pack", &m); say_meta("no folder", r, &m);
    r = ss_read("missing.pack", "nothing", &m); say_meta("read of no save", r, &m);
    r = ss_pack("s", "t", "no/such/folder", &m); say_meta("no place", r, &m);
    r = ss_read("no-file", NULL, &m); say_meta("no file", r, &m);
    free(big);
}
static void damage(void) {   // every byte changed, every length, and a byte too many
    ss_meta m; uint8_t b[2000];
    put("s/a", "hello", 1000000000); put("s/d/xb", "xy", 1000000100); put("s_device/d", "dev", 1000000050);
    if (ss_pack("s", "0100", "s.pack", &m)) exit(2);
    FILE *f = fopen("s.pack", "rb"); size_t n = fread(b, 1, sizeof b - 1, f); fclose(f); b[n] = 0;
    for (size_t i = 0; i < n; i++) for (int bit = 0; bit < 8; bit += 3) {
        b[i] ^= (uint8_t)(1 << bit); write_bytes("bad", b, n); b[i] ^= (uint8_t)(1 << bit);
        int r = ss_read("bad", NULL, &m); SAY("%zu.%d ", i, bit); say_meta("changed", r, &m);
        r = ss_read("bad", "bad-out", &m); SAY("  into a folder: %d\n", r); sh("rm -rf bad-out");
    }
    for (size_t i = 0; i <= n + 1; i++) { write_bytes("bad", b, i); int r = ss_read("bad", NULL, &m); SAY("%zu bytes: %d\n", i, r); }
    unlink("bad");
}
static void entry(const char *path, size_t pl, int type, uint64_t size) {   // one entry in a file that is right but for it (and the hash, checked last)
    uint8_t b[400] = "DMSYNC1\n"; uint32_t one = 1; uint16_t l = (uint16_t)pl; ss_meta m;
    memcpy(b + 8, &one, 4); memcpy(b + 12, &one, 4); b[144] = (uint8_t)type; memcpy(b + 146, &l, 2); memcpy(b + 152, &size, 8);
    memcpy(b + 168, path, pl); memcpy(b + 168 + pl, "DMSYNCE\n", 8); write_bytes("bad", b, 176 + pl);
    int r = ss_read("bad", "into/here", &m); SAY("%.*s, type %d: %d\n", (int)pl, path, type, r);
}
static void paths(void) {
    static const char *const P[] = {"save/ok", "save_device/ok", "save", "save/", "save//a", "/save/a", "save/.", "save/./a", "save/..", "save/../a", "save/a/../../../b", "save/...", "other/a", "savex/a", "save/a/"};
    for (size_t i = 0; i < sizeof P / sizeof *P; i++) for (int type = 0; type < 4; type++) entry(P[i], strlen(P[i]), type, 0);
    entry("save/a\0b", 8, 2, 0); entry("save/a", 6, 1, 4); entry("save/a", 0, 2, 0);
}
static void decide(void) {
    static const char *const H[] = {"", "aa", "bb", "cc"};
    for (int l = 0; l < 4; l++) for (int b = 0; b < 4; b++) for (int r = 0; r < 4; r++) for (int t = -1; t < 2; t++) {
        int both = 9; int way = ss_decide(H[l], H[b], H[r], 100, 100 + t, &both); SAY("%s|%s|%s %d: %d %d\n", H[l], H[b], H[r], t, way, both);
    }
}

// ---- a session: the save, what the cloud has, the mount, a Commit, a flush, and the send after the host's exit ----
static void remote(const char *title, const char *text, time_t date) {   // the cloud's save, from another device
    ss_meta m; sh("mkdir -p other cloud/GAME"); small_save("other/save", text, date);
    if (is("device-comes")) put("other/save_device/d", "theirs", 1000000000);
    if (ss_pack("other/save", title, "cloud/GAME/save.dmsync", &m)) exit(2);
    sh("rm -rf other");
}
static void in_step(const char *save, const char *text) {   // <save>.sync names the save with this text
    ss_meta m; char p[300]; small_save("was/save", text, 1000000000); if (ss_scan("was/save", &m)) exit(2);
    snprintf(p, sizeof p, "base\t%s\n", m.hash); snprintf(p + 200, 100, "%s.sync", save); write_bytes(p + 200, p, strlen(p)); sh("rm -rf was");
}
static void session(void) {
    const char *save = "d/save", *title = "game", *folder = "cloud"; const time_t OLD = 1000000000, NEW = 1100000000;
    int local = !is("nothing") && !is("pull"), far = !is("nothing") && !is("first") && !is("no-model") && !is("cloud-is-a-file") && !is("no-title") && !is("icloud");
    sh("mkdir -p d/save cloud");
    if (local) small_save(save, "mine", is("mine-newer") || is("backup-of-theirs-twice") ? NEW : OLD);
    if (far) remote(is("title") ? "other" : "gAmE", is("same") ? "mine" : "theirs", is("mine-newer") || is("same-date") ? OLD : NEW);
    if (is("mine-changed")) in_step(save, "theirs");
    if (is("theirs-changed")) in_step(save, "mine");
    if (is("device-goes")) put("d/save_device/d", "mine", OLD);
    if (is("device-comes")) put("d/save_device/d", "mine", OLD);
    if (is("damaged")) write_bytes("cloud/GAME/save.dmsync", "DMSYNC1\nand no more", 19);
    if (is("cloud-is-a-file")) sh("rmdir cloud && echo no > cloud");
    if (is("cloud-is-a-folder")) sh("rm cloud/GAME/save.dmsync && mkdir cloud/GAME/save.dmsync");
    if (is("left-over")) put("d/save.sync-tmp/out/s/old", "left", OLD);
    if (is("journal")) put("d/save.pend1", "", OLD);
    if (is("journal-2")) put("d/save.pend2", "", OLD);
    if (is("new-left")) put("d/save.new/old", "left", OLD);
    if (is("finder")) { sh("rm -r d/save/*"); put("d/save/.DS_Store", "finder", OLD); }
    if (is("prune")) {
        char p[100]; for (int i = 0; i < 12; i++) { snprintf(p, sizeof p, "d/save-backups/2001-01-01 00.00.%02d local/save/f", i); put(p, "old", OLD); }
        put("d/save-backups/2001-01-01 00.00.00 local 2/f", "", OLD); put("d/save-backups/2001-01-01 00.00.00 local 2x/f", "", OLD); put("d/save-backups/2001-01-01 00.00.00 cloud/f", "", OLD);
        put("d/save-backups/my copy/f", "", OLD); put("d/save-backups/2001-01-01 00.00.00 locals/f", "", OLD);
    }
    // what the metadata file meets: it cannot be opened, renamed, or (where the system has the device) written
    if (is("sync-open")) sh("mkdir d/save.sync.tmp");
    if (is("sync-rename")) sh("mkdir d/save.sync");
    if (is("sync-write")) { if (access("/dev/full", F_OK)) { SAY("no /dev/full\n"); return; } in_step(save, "old"); if (symlink("/dev/full", "d/save.sync.tmp")) exit(2); }
    if (is("sync-text")) {   // of the lines, the last whole one counts
        ss_meta m; char t[1200], z[400]; if (ss_scan(save, &m)) exit(2);
        memset(z, 'z', sizeof z); z[sizeof z - 1] = 0;
        snprintf(t, sizeof t, "base\t%s\nbase\tabc\nbase\t%s0\n%sbase\t%s\n# base\t0\nbase\t%sG\nBASE\t0\nbase\t%.31s", "0123456789abcdef0123456789abcdef", m.hash, z, "00000000000000000000000000000000", m.hash, m.hash);
        write_bytes("d/save.sync", t, strlen(t));
    }
    if (is("own-folder")) folder = "cloud/game";
    if (is("own-folder-slash")) folder = "cloud/GAME//";
    if (is("off")) folder = "0";
    if (is("off-empty")) folder = "";
    if (is("icloud")) folder = "icloud";
    if (is("no-title")) title = "";
    if (is("slash-title")) title = "a/b";
    if (is("unset")) unsetenv("DM_SAVE_SYNC"); else setenv("DM_SAVE_SYNC", folder, 1);
    if (is("exit-only") || is("exit-slash")) { SAY("after the exit: %d\n", save_sync_after_exit(is("exit-slash") ? "d/save//" : save, title)); return; }
    save_sync_committed(); SAY("before the mount: %d\n", save_sync_flush(1));
    save_sync_mount(save, title); SAY("mounted\n"); save_sync_mount("another", "one");
    SAY("flush: %d\n", save_sync_flush(20000));
    if (is("swap-stops") || is("title")) return;
    sleep(is("backup-of-theirs-twice"));   // a backup's name has the second
    put("d/save/game.dat", "after a Commit", 1200000000); save_sync_committed(); SAY("flush after a Commit: %d\n", save_sync_flush(20000));
    SAY("and again: %d\n", save_sync_flush(20000)); SAY("after the exit: %d\n", save_sync_after_exit(save, title));
}

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    g_case = argv[1]; umask(022); setenv("TZ", "UTC", 1);
    if (is("packing")) packing(); else if (is("damage")) damage(); else if (is("paths")) paths(); else if (is("decide")) decide(); else session();
    fflush(stdout); _exit(0);
}
