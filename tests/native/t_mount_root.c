// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// A game deletes the root of a mount and all in it ("save:/"): hle_fs.c as it is, on real folders, with the Android host's own copies and swaps of a save (plat.inc: cut out of
// plat_android.c by tests/test_mount_root.py). Every start of the game is a process of its own; one that is killed leaves its folders as they are. t_mount_root FOLDER
#define dm_game_imports the_game_imports   // t_fs_stub.c's says no to all
#include "engine/host/hle.h"
#undef HLE_FORCE_BIG
#define HLE_FORCE_BIG(mangled, why, ret, cname, ...) static ret cname(__VA_ARGS__) __attribute__((used)); static ret cname(__VA_ARGS__)   // (without its stub, which is arm64 code)
#include "engine/host/hle_fs.c"
#include <ftw.h>
#include <sys/wait.h>
#include "plat.inc"

int the_game_imports(const char *prefix) { (void)prefix; return 1; }   // main mounts account save data too: the device save is one of its own
struct dm_flags g_flag; uint64_t g_t0_ns;
dm_game_profile_t g_profile;
uint64_t plat_clock_ns(clockid_t c) { struct timespec t; clock_gettime(c, &t); return (uint64_t)t.tv_sec * 1000000000 + (uint64_t)t.tv_nsec; }
int plat_mem_region(uint64_t at, uint64_t *start, uint64_t *size, int *prot) { (void)at, (void)start, (void)size, (void)prot; return -1; }
void save_sync_mount(const char *dir, const char *title) { (void)dir, (void)title; }   // (no cloud: save_sync.c)
void save_sync_committed(void) {}
void plat_sha256(const void *p, size_t n, uint8_t out[32]) { (void)p, (void)n; memset(out, 0, 32); }   // (no package is read)
uint64_t now_ns(void) { return plat_clock_ns(CLOCK_MONOTONIC); }
void dm_guest_write_prepare(void *a, size_t n) { (void)a; (void)n; }
void *dm_bigstack_caller(void *ra) { return ra; }

static char base[600], save[700];
static int fails, checks;
#define CHECK(c, ...) do { checks++; if (!(c)) { fails++; printf("wrong (line %d): ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)
static Result put(const char *path, const char *s) {   // as a game writes a file
    uint64_t h;
    h_fs_CreateFile(path, 0);
    Result r = h_fs_OpenFile(&h, path, MODE_WRITE);
    if (r) return r;
    h_fs_SetFileSize(h, (int64_t)strlen(s));
    r = h_fs_WriteFile(h, 0, s, strlen(s), NULL);
    h_fs_CloseFile(h);
    return r;
}
static int has(const char *path, const char *s) {   // s NULL: there is no such file
    char hp[1024], b[64] = {0};
    PATH_LOCK();
    int fd = host_path(path, hp, sizeof hp, NULL) ? open(hp, O_RDONLY) : -1;
    if (fd < 0) return !s;
    ssize_t n = read(fd, b, sizeof b - 1);
    close(fd);
    return s && n >= 0 && !strcmp(b, s);
}

// Starts of the game
static int in_a_start(void (*play)(void)) {   // its failed checks
    fflush(stdout);
    pid_t p = fork();
    if (!p) { fails = checks = 0; if (play) play(); fflush(stdout); _exit(fails ? 1 : 0); }
    int st;
    waitpid(p, &st, 0);
    return !WIFEXITED(st) || WEXITSTATUS(st);
}
static void mount_save(void) { CHECK(h_fs_MountSave("save", NULL) == RES_OK, "the save is mounted"); }
static void first(void) {
    mount_save();
    CHECK(!put("save:/a", "old") && !h_fs_CreateDirectory("save:/d") && !put("save:/d/x", "old x") && !h_fs_Commit("save"), "the first save");
}
static Result (*wipe)(const char *); static const char *root;
static void wiped(void) {
    CHECK(wipe(root) == RES_OK, "%s is deleted", root);
    CHECK(has("save:/a", NULL) && has("save:/d/x", NULL), "all in it is gone");
}
static void wipe_and_save(void) {
    mount_save(), wiped();
    CHECK(!put("save:/b", "new") && !h_fs_CreateDirectory("save:/d") && !put("save:/d/y", "new y"), "written anew at once");
    CHECK(h_fs_Commit("save") == RES_OK, "and committed");
}
static void the_new(void) {
    mount_save();
    CHECK(has("save:/b", "new") && has("save:/d/y", "new y") && has("save:/a", NULL) && has("save:/d/x", NULL), "the next start has the new save and nothing of the old");
}
static void wipe_and_die(void) { mount_save(), wiped(); }
static void write_and_die(void) { mount_save(), wiped(); CHECK(!put("save:/b", "lost"), "written anew"); }
static void the_old(void) { mount_save(); CHECK(has("save:/a", "old") && has("save:/d/x", "old x") && has("save:/b", NULL), "killed before the Commit: the old save is whole"); }
static void wipe_and_commit(void) { mount_save(), wiped(); CHECK(h_fs_Commit("save") == RES_OK, "an empty save is committed"); }
static void nothing(void) { mount_save(); CHECK(has("save:/a", NULL) && has("save:/d/x", NULL), "the next start has an empty save"); CHECK(!put("save:/b", "again") && !h_fs_Commit("save"), "which can be written"); }
static void wipe_and_remount(void) {
    mount_save(), wiped();
    h_fs_Unmount("save"), mount_save();
    CHECK(!put("save:/b", "new") && !h_fs_CreateDirectory("save:/d") && !put("save:/d/y", "new y") && !h_fs_Commit("save"), "after an Unmount and a mount in the same run");
}
static void device_first(void) { CHECK(!h_fs_MountDeviceSave("dev") && !put("dev:/a", "old") && !h_fs_Commit("dev"), "a device save"); }
static void device_wipe(void) {
    mount_save();
    CHECK(!put("save:/a", "account") && !h_fs_Commit("save"), "the account save");
    CHECK(!h_fs_MountDeviceSave("dev") && has("dev:/a", "old") && !h_fs_DeleteDirRec("dev:/") && !put("dev:/b", "new") && !h_fs_Commit("dev"), "the device save is deleted and written anew");
}
static void device_new(void) {
    mount_save();
    CHECK(!h_fs_MountDeviceSave("dev") && has("dev:/a", NULL) && has("dev:/b", "new") && has("save:/a", "account"), "the next start has the new device save, and the account save");
}
static void second_name(void) {
    mount_save();
    CHECK(!h_fs_MountSave("other", NULL) && !h_fs_DeleteDirRec("other:/") && has("save:/a", NULL) && !put("save:/b", "new"), "a save with two names, deleted under one and written under the other");
    CHECK(!h_fs_CreateDirectory("other:/d") && !put("other:/d/y", "new y") && !h_fs_Commit("save"), "and committed");
}
static void no_wipe(void) {
    mount_save();
    CHECK(h_fs_DeleteDir("save:/") != RES_OK && has("save:/a", "old"), "DeleteDirectory leaves a save that is not empty");
    CHECK(h_fs_RenameDir("save:/", "save:/e") != RES_OK && has("save:/a", "old"), "a root is not renamed");
    CHECK(h_fs_CleanDirRec("save:/") == RES_OK && h_fs_DeleteDir("save:/") == RES_OK, "DeleteDirectory of an empty root");
    CHECK(!put("save:/a", "old") && !h_fs_CreateDirectory("save:/d") && !put("save:/d/x", "old x") && !h_fs_Commit("save"), "and it is still there");
    CHECK(h_fs_CreateDirectory("save:/f") == RES_OK && h_fs_DeleteDir("save:/f") == RES_OK && h_fs_DeleteDir("save:/f") != RES_OK && h_fs_DeleteDirRec("save:/d") == RES_OK && has("save:/d/x", NULL), "folders in it go");
}

static void no_move(void) {
    mount_save();
    CHECK(h_fs_MountTemp("tmp") == RES_OK && h_fs_RenameDir("save:/", "tmp:/e") != RES_OK && has("save:/a", "old"), "a root is not moved to another mount");
}
static void dots(void) {   // the name kept with an entry is the one the lookup takes, not the path's last characters
    static const char *const made[][2] = {{"save:/A/.", "save:/A"}, {"save:/B/x/..", "save:/B"}, {"save:/d/../C/./", "save:/C"}, {"save:/e:f", "save:/e:f"}};
    int32_t type; uint64_t h; int64_t n = 0;
    mount_save();
    for (int i = 0; i < 4; i++) {
        CHECK(!h_fs_CreateFile(made[i][0], 0) && !h_fs_GetEntryType(&type, made[i][1]) && type == ENT_FILE, "%s is found as %s", made[i][0], made[i][1]);
        CHECK(!h_fs_RenameFile(made[i][1], "save:/m") && !h_fs_RenameFile("save:/m", made[i][0]) && !h_fs_GetEntryType(&type, made[i][1]), "and after a rename to %s", made[i][0]);
    }
    CHECK(!h_fs_CreateDirectory("save:/g/.") && !put("save:/g/x", "x") && has("save:/g/x", "x"), "a folder made as save:/g/. takes files");
    CHECK(!h_fs_OpenDirectory(&h, "save:/", DIRMODE_FILE | DIRMODE_DIR) && !h_fs_DirCount(&n, h) && n == 7, "every entry is listed: %lld", (long long)n);
}
static void read_only_target(void) {
    mount_save();
    char dir[900]; snprintf(dir, sizeof dir, "%s/ro", base); mkdir(dir, 0755);
    CHECK(!mount("ro", dir, 1), "a read-only mount");
    CHECK(h_fs_RenameFile("save:/a", "ro:/a") == RES_FAIL && has("save:/a", "old") && has("ro:/a", NULL), "a file is not moved to a read-only mount");
    CHECK(h_fs_RenameDir("save:/d", "ro:/d") == RES_FAIL && has("save:/d/x", "old x") && has("ro:/d/x", NULL), "nor is a folder");
}
static void other_mounts(void) {
    static const char *const names[] = {"dev", "tmp", "cache", "sd", "ram"};
    static uint8_t ram[64];
    CHECK(!h_fs_MountDeviceSave("dev") && !h_fs_MountTemp("tmp") && !h_fs_MountCache("cache", 1) && !h_fs_MountSd("sd") && !h_fs_MountRamDisk("ram", ram, sizeof ram), "the other mounts");
    for (int i = 0; i < 5; i++) for (int k = 0; k < 2; k++) {
        char r[32], f[32];
        snprintf(r, sizeof r, "%s:/", names[i]), snprintf(f, sizeof f, "%s:/f", names[i]);
        CHECK(!put(f, "1") && has(f, "1"), "%s", f);
        CHECK((k ? h_fs_DeleteDir(r) != RES_OK && !h_fs_CleanDirRec(r) && !h_fs_DeleteDir(r) : !h_fs_DeleteDirRec(r)) && has(f, NULL), "%s is deleted", r);
        CHECK(!put(f, "2") && has(f, "2"), "%s can be written after that", r);
    }
    CHECK(h_fs_DeleteCache(1) == RES_OK && has("cache:/f", NULL) && !put("cache:/f", "3"), "cache storage deleted while it is mounted");
    h_fs_Unmount("cache");
    char dir[1100];
    CHECK(h_fs_DeleteCache(1) == RES_OK && access(cache_dir(1, dir, sizeof dir), F_OK), "and gone when it is not");
}
static void cannot_empty(void) {   // a folder of the save nobody may change
    char d[900], log[900], text[4096] = {0};
    mount_save();
    snprintf(d, sizeof d, "%s.work/d", save), snprintf(log, sizeof log, "%s/log", base);
    int out = open(log, O_CREAT | O_RDWR | O_TRUNC, 0644), err = dup(2);
    chmod(d, 0555), dup2(out, 2);
    Result r = h_fs_DeleteDirRec("save:/");
    dup2(err, 2), chmod(d, 0755);
    CHECK(pread(out, text, sizeof text - 1, 0) > 0 && strstr(text, "[RED] fs: the root ") && r != RES_OK, "a root that cannot be emptied is said in red");
    char said[32]; snprintf(said, sizeof said, "errno=%d", EACCES);
    CHECK(has("save:/a", NULL) && strstr(text, said), "what can be deleted is, and the line has the first failure");
    CHECK(has("save:/d/x", "old x") && !put("save:/b", "new") && !h_fs_Commit("save"), "and goes on being used");
}

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    snprintf(base, sizeof base, "%s", argv[1]);
    char p[800];
    snprintf(p, sizeof p, "%s/temp", base), setenv("DM_TEMP", p, 1), setenv("DM_ROOT", base, 1);
    snprintf(p, sizeof p, "%s/sd", base), setenv("DM_SDCARD", p, 1);
    static const struct { Result (*wipe)(const char *); const char *root; } how[] = {{h_fs_DeleteDirRec, "save:/"}, {h_fs_DeleteDirRec, "save://"}, {h_fs_DeleteDirRec, "save:/."}, {h_fs_DeleteDirRec, "save:/d/.."}, {h_fs_CleanDirRec, "save:/"},
        {h_fs_DeleteDirRec, "save:"}, {h_fs_DeleteDirRec, "save:\\"}, {h_fs_DeleteDirRec, "save:/./"}, {h_fs_DeleteDirRec, "save:\\d\\..\\"}, {h_fs_DeleteDirRec, "save:/d/.././/"}};
    int n = 0, bad = 0;
#define STARTS(...) do { \
        void (*const plays[])(void) = {first, __VA_ARGS__}; \
        snprintf(save, sizeof save, "%s/save%d", base, n++), setenv("DM_SAVE", save, 1); \
        for (size_t s = 0; s < sizeof plays / sizeof *plays; s++) if (in_a_start(plays[s])) { bad++; printf("   in start %zu of %s, %s\n", s + 1, #__VA_ARGS__, root); } \
    } while (0)
    for (size_t i = 0; i < sizeof how / sizeof *how; i++) {
        wipe = how[i].wipe, root = how[i].root;
        STARTS(wipe_and_save, the_new);
        if (i) continue;
        STARTS(wipe_and_die, the_old, write_and_die, the_old, wipe_and_save, the_new);
        STARTS(wipe_and_commit, nothing);
        STARTS(wipe_and_remount, the_new);
    }
    STARTS(device_first, device_wipe, device_new);
    STARTS(second_name, the_new);
    STARTS(no_wipe);
    STARTS(no_move);
    STARTS(dots);
    STARTS(read_only_target);
    STARTS(other_mounts);
    if (geteuid()) STARTS(cannot_empty);
    else puts("a root that cannot be emptied: not played, nothing is closed to this user (root)");
    printf("%d saves, %d starts went wrong\n", n, bad);
    return bad != 0;
}
