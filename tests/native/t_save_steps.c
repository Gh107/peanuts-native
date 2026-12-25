// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// A save is the old one or the new one, never a mix, wherever the game is killed and whichever write to the storage fails: hle_fs.c as it is, on real folders, with the
// Android host's own copies and swaps of a save (plat.inc: cut out of plat_android.c by tests/test_save_steps.py). Every call that changes the storage is a step (the linker's
// --wrap, so rt-horizon's too). The game here ignores every result but its Commits', as games do. t_save_steps FOLDER
#include "engine/host/hle.h"
#undef HLE_FORCE_BIG
#define HLE_FORCE_BIG(mangled, why, ret, cname, ...) static ret cname(__VA_ARGS__) __attribute__((used)); static ret cname(__VA_ARGS__)   // (without its stub, which is arm64 code)
#include "engine/host/hle_fs.c"
#include <ftw.h>
#include <stdarg.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include "plat.inc"

struct dm_flags g_flag; uint64_t g_t0_ns;
dm_game_profile_t g_profile;
uint64_t plat_clock_ns(clockid_t c) { struct timespec t; clock_gettime(c, &t); return (uint64_t)t.tv_sec * 1000000000 + (uint64_t)t.tv_nsec; }
int plat_mem_region(uint64_t at, uint64_t *start, uint64_t *size, int *prot) { (void)at, (void)start, (void)size, (void)prot; return -1; }
void save_sync_mount(const char *dir, const char *title) { (void)dir, (void)title; }
void save_sync_committed(void) {}
void plat_sha256(const void *p, size_t n, uint8_t out[32]) { (void)p, (void)n; memset(out, 0, 32); }
uint64_t now_ns(void) { return plat_clock_ns(CLOCK_MONOTONIC); }
void dm_guest_write_prepare(void *a, size_t n) { (void)a; (void)n; }
void *dm_bigstack_caller(void *ra) { return ra; }
extern int g_nfail;   // t_fs_stub.c: how often the player was told

// The storage. NONE: every call goes through; KILL: the process ends before step `at`; ONE: step `at` fails; FULL: from step `at` on there is no space
enum { NONE, KILL, ONE, FULL };
static int how, at;
static struct { int steps, first, told, ro; } *run;   // what a start left, for the parent: its steps, its first and last Commit (0 not reached, 1 taken, 2 refused), notices
static int step(int takes_space) {   // whether the call fails, with errno set
    int n = ++run->steps;
    if (how == KILL && n == at) _exit(9);
    if ((how == ONE && n == at) || (how == FULL && n >= at && takes_space)) { errno = takes_space ? ENOSPC : EIO; return 1; }
    return 0;
}
#define WRAP(ret, name, space, params, ...) ret __real_##name params; ret __wrap_##name params { return step(space) ? -1 : __real_##name(__VA_ARGS__); }
WRAP(int, rename, 0, (const char *a, const char *b), a, b)
WRAP(int, unlink, 0, (const char *a), a)
WRAP(int, unlinkat, 0, (int d, const char *a, int f), d, a, f)
WRAP(int, rmdir, 0, (const char *a), a)
WRAP(int, remove, 0, (const char *a), a)
WRAP(int, mkdir, 1, (const char *a, mode_t m), a, m)
WRAP(int, ftruncate, 1, (int f, off_t n), f, n)
WRAP(ssize_t, write, 1, (int f, const void *b, size_t n), f, b, n)
WRAP(ssize_t, pwrite, 1, (int f, const void *b, size_t n, off_t o), f, b, n, o)
int __wrap_fsync(int f) { (void)f; return step(0) ? -1 : 0; }   // (nothing here outlives a power cut, and a real one is slow)
int __real_open(const char *p, int flags, ...);
int __wrap_open(const char *p, int flags, ...) {
    va_list v; va_start(v, flags); int mode = flags & O_CREAT ? va_arg(v, int) : 0; va_end(v);
    return flags & (O_CREAT | O_TRUNC) && step(1) ? -1 : __real_open(p, flags, mode);
}

// The game
static void put(const char *path, const char *s) {
    uint64_t h = 0;
    h_fs_CreateFile(path, 0);
    h_fs_OpenFile(&h, path, MODE_WRITE);
    h_fs_SetFileSize(h, (int64_t)strlen(s));
    h_fs_WriteFile(h, 0, s, strlen(s), NULL);
    h_fs_CloseFile(h);
}
static void put_new(void) {
    h_fs_DeleteFile("save:/a"), put("save:/a", "new a");                                                       // deleted and written again
    put("save:/m.tmp", "new m"), h_fs_DeleteFile("save:/m"), h_fs_RenameFile("save:/m.tmp", "save:/m");         // written aside and moved over the old one
    h_fs_DeleteDirRec("save:/d");
    h_fs_CreateDirectory("save:/e"), put("save:/e/y", "new y");
    put("save:/b", "new b, longer than the old one");
}
static void commit(void) { Result r = h_fs_Commit("save"); if (!run->first) run->first = r ? 2 : 1; }
static void old_save(void) {
    h_fs_MountSave("save", NULL);
    put("save:/a", "old a"), put("save:/b", "old b"), put("save:/m", "old m"), put("save:/kept", "kept"), h_fs_CreateDirectory("save:/d"), put("save:/d/x", "old x"), commit();
}
static void saves_once(void) { h_fs_MountSave("save", NULL), put_new(), commit(); }
static void saves_twice(void) { saves_once(), put_new(), commit(); }
static void only_mounts(void) { h_fs_MountSave("save", NULL); }
static void asks_busy(void) {   // what a host that has to end asks (vka_dev.c hang_save_wait)
    h_fs_MountSave("save", NULL);
    int right = !dm_fs_save_busy();
    put("save:/a", "new a");
    right &= dm_fs_save_busy();
    h_fs_Commit("save");
    right &= !dm_fs_save_busy();
    pthread_mutex_lock(&g_lock);   // as a Commit does
    right &= dm_fs_save_busy();
    pthread_mutex_unlock(&g_lock);
    run->first = right;
}

static char base[600], save[700], quiet[700];
static int start(void (*play)(void), int mode, int n) {   // whether it got to its end
    memset(run, 0, sizeof *run);
    fflush(stdout);
    pid_t p = fork();
    if (!p) {
        int e = open(quiet, O_CREAT | O_WRONLY | O_TRUNC, 0644); dup2(e, 2);
        run->steps = 0, how = mode, at = n;
        play();
        run->ro = g_mnt[0].ro, run->told = g_nfail;
        _exit(0);
    }
    int st; waitpid(p, &st, 0);
    if (WIFSIGNALED(st)) { printf("a start ended with signal %d\n", WTERMSIG(st)); return -1; }
    return WEXITSTATUS(st) == 0;
}
static void tree(const char *d, char *out, size_t cap) {   // a folder as text: names in order, and what the files hold
    struct dirent **v; int n = scandir(d, &v, NULL, alphasort);
    for (int i = 0; i < n; i++) {
        char p[1200], b[64] = {0}; struct stat st;
        snprintf(p, sizeof p, "%s/%s", d, v[i]->d_name);
        if (strcmp(v[i]->d_name, ".") && strcmp(v[i]->d_name, "..") && !lstat(p, &st)) {
            size_t l = strlen(out);
            if (S_ISDIR(st.st_mode)) { snprintf(out + l, cap - l, "%s{", v[i]->d_name); tree(p, out, cap); strncat(out, "}", cap - strlen(out) - 1); }
            else { int f = open(p, O_RDONLY); if (read(f, b, sizeof b - 1) < 0) b[0] = '?'; close(f); snprintf(out + l, cap - l, "%s=%s;", v[i]->d_name, b); }
        }
        free(v[i]);
    }
    if (n >= 0) free(v);
}
static const char *OLD = "a=old a;b=old b;d{x=old x;}kept=kept;m=old m;", *NEW = "a=new a;b=new b, longer than the old one;e{y=new y;}kept=kept;m=new m;";
static int bad;
static void wrong(const char *what, int mode, int n, int k, const char *got) {
    static const char *const names[] = {"none", "killed at", "failed at", "full from"};
    if (bad++ < 20) printf("wrong: %s (%s step %d%s%.0d): %s\n", what, names[mode], n, k ? ", then killed at step " : "", k, got);
}
// The save as the next start finds it, before it writes: 1 old, 2 new, 0 anything else (said)
static int found(int mode, int n, int k) {
    char got[4096] = "", work[4096] = "", w[800];
    int ended = start(only_mounts, NONE, 0), ro = run->ro;
    tree(save, got, sizeof got), snprintf(w, sizeof w, "%s.work", save), tree(w, work, sizeof work);
    int r = !strcmp(got, OLD) ? 1 : !strcmp(got, NEW) ? 2 : 0;
    if (!r) wrong("the save is neither the old nor the new one", mode, n, k, got);
    if (ended != 1 || ro) wrong("the next start cannot write its save", mode, n, k, got);
    else if (strcmp(got, work)) wrong("the game does not see its save", mode, n, k, work);
    snprintf(w, sizeof w, "%s.pend1", save); if (!access(w, F_OK)) wrong("a journal is left", mode, n, k, w);
    return r;
}
static void fresh(void) {
    static int n; static char last[700];
    if (n) swap_rm_tree(last);
    snprintf(last, sizeof last, "%s/%d", base, n++); mkdir(last, 0755);
    snprintf(save, sizeof save, "%s/save", last), setenv("DM_SAVE", save, 1);
    start(old_save, NONE, 0);
}

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    snprintf(base, sizeof base, "%s", argv[1]), snprintf(quiet, sizeof quiet, "%s/log", base), setenv("DM_ROOT", base, 1);
    run = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    int runs = 0, refused = 0, rolled = 0;
    for (int mode = KILL; mode <= FULL; mode++) for (int twice = 0; twice < (mode == KILL ? 1 : 2); twice++) for (int n = 1; ; n++, runs++) {
        fresh();
        int ended = start(twice ? saves_twice : saves_once, mode, n), steps = run->steps, first = run->first, told = run->told;
        if (ended < 0) { bad++; break; }
        if (steps < n) { if (n < 40) wrong("the game wrote less than it should", mode, n, 0, ""); break; }
        int f = found(mode, n, 0);
        if (first == 1 && !told && f != 2) wrong("a Commit was taken and its save is not there", mode, n, 0, "");
        if (first == 2 && ended && !told) wrong("a Commit was refused and the player was not told", mode, n, 0, "");
        if (twice && mode == ONE && f != 2 && !told) wrong("one failed write, and the game's next save did not go through", mode, n, 0, "");
        refused += first == 2;
    }
    for (int n = 1; ; n++) {   // killed, and the start that puts it right is killed too
        fresh();
        if (start(saves_once, KILL, n)) break;
        int journal = 0;   // a marker with its text
        for (int i = 1; i <= 2; i++) { char m[800]; struct stat st; snprintf(m, sizeof m, "%s.pend%d", save, i); journal |= !stat(m, &st) && st.st_size; }
        for (int k = 1; journal; k++, runs++, rolled++) {
            fresh(), start(saves_once, KILL, n);
            if (start(only_mounts, KILL, k)) break;
            if (found(KILL, n, k) != 2) wrong("a save under its journal is the new one", KILL, n, k, "");
        }
    }
    fresh();
    if (start(asks_busy, NONE, 0) != 1 || !run->first) wrong("a save is busy from its first write to its Commit", NONE, 0, 0, "");
    fresh(), start(saves_once, KILL, 1);
    for (int k = 1; k <= 2; k++) {   // a power cut while a marker was written: the file is there, its text is not
        char m[800]; snprintf(m, sizeof m, "%s.pend%d", save, k);
        int f = open(m, O_CREAT | O_WRONLY, 0600); if (ftruncate(f, 120)) return 2;
        close(f);
        if (found(NONE, 0, k) != 1) wrong("a marker without its text is no journal", NONE, 0, k, "");
    }
    printf("%d runs, %d with a refused Commit, %d with a second kill, %d wrong\n", runs, refused, rolled, bad);
    return bad || !refused || !rolled;
}
