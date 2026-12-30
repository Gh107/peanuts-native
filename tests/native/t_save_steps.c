// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// A save is the old one or the new one, never a mix, wherever the game is killed and whichever write to the storage fails: rt-horizon's file system on real folders, with the
// Android host's own copies and swaps of a save (fs_host.h). Every call that changes the storage is a step (the linker's
// --wrap, so rt-horizon's too). The game here ignores every result but its Commits', as games do. t_save_steps FOLDER
#include "fs_host.h"
#include <ftw.h>
#include <stdarg.h>
#include <sys/mman.h>
#include <sys/wait.h>

// The storage. NONE: every call goes through; KILL: the process ends before step `at`; ONE: step `at` fails; FULL: from step `at` on there is no space
enum { NONE, KILL, ONE, FULL };
static int how, at;
static struct { int steps, first, told, ro, open, shut, read; } *run;   // what a start left, for the parent: its steps, its first Commit (0 not reached, 1 taken, 2 refused), notices, syncs with the paths free and held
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
static int no_list;   // the next folder of the save's work copy cannot be read
DIR *__real_opendir(const char *p);
DIR *__wrap_opendir(const char *p) {
    if (no_list && strstr(p, ".work")) { no_list = 0; errno = EIO; return NULL; }
    return __real_opendir(p);
}
static void (*meanwhile)(void);   // what another thread of the game does while a save is synced, once
static pthread_t other;
static uint64_t image;   // a file of a RomFS image, open
static void *plays_on(void *p) { ((void (*)(void))p)(); return NULL; }
int __wrap_fsync(int f) {   // (nothing here outlives a power cut, and a real one is slow)
    (void)f;
    if (meanwhile && f >= 0) {
        void (*play)(void) = meanwhile;
        meanwhile = NULL;
        pthread_create(&other, NULL, plays_on, (void *)play), usleep(100000);
    }
    if (pn_test_fs_paths_free()) run->open++; else run->shut++;
    if (image) { char b[5]; size_t n = 0; int64_t size = 0; run->read += !h_fs_ReadFile(&n, image, 0, b, 5) && n == 5 && !memcmp(b, "inner", 5) && !h_fs_GetFileSize(&size, image) && size == 5; }   // (no read waits for the paths)
    return step(0) ? -1 : 0;
}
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
static void finds_no_folder(void) {   // its new "a" cannot even be looked up, and it saves all the same
    h_fs_MountSave("save", NULL), h_fs_DeleteFile("save:/a"), no_list = 1, h_fs_CreateFile("save:/a", 0), commit();
}
static void reads_badly(void) {   // a read that failed is no reason to refuse what it saves then
    int32_t type;
    h_fs_MountSave("save", NULL), no_list = 1, h_fs_GetEntryType(&type, "save:/a"), put_new(), commit();
}
static void saves_twice(void) { saves_once(), put_new(), commit(); }
static void only_mounts(void) { h_fs_MountSave("save", NULL); }
static int busy_then;
static void asks_then(void) { busy_then = dm_fs_save_busy(); }   // while the Commit syncs
static void asks_busy(void) {   // what a host that has to end asks (vka_dev.c hang_save_wait)
    h_fs_MountSave("save", NULL);
    int right = !dm_fs_save_busy();
    put("save:/a", "new a");
    right &= dm_fs_save_busy();
    busy_then = 0, meanwhile = asks_then, h_fs_Commit("save"), pthread_join(other, NULL);
    run->first = right && busy_then && !dm_fs_save_busy();
}
static void saves_nothing(void) { only_mounts(), commit(); run->steps = 0, commit(); put("save:/a", "old a"), commit(); }
static void writes_and_saves(void) { run->first = 0, put("save:/later", "later"), run->first = 0, commit(); }
static void remounts(void) { put("save:/later", "later"), h_fs_Unmount("save"), h_fs_MountSave("save", NULL), h_fs_MountDeviceSave("dev"), commit(); }
static void two_at_once(void (*play)(void)) { h_fs_MountSave("save", NULL), put_new(), meanwhile = play, h_fs_Commit("save"), pthread_join(other, NULL); }
static void two_saves_at_once(void) { two_at_once(writes_and_saves); }
static void a_save_and_a_mount(void) { two_at_once(remounts); }
static void saves_beside_a_reader(void) {
    struct { char magic[8]; uint64_t at, size, n; char data[5]; struct { uint64_t a, b; uint32_t name; uint16_t len; uint8_t kind, flags; } __attribute__((packed)) e[2]; char names[1]; } __attribute__((packed)) f =
        {"DMROMFS1", 37, 49, 2, "inner", {{1, 1, 0, 0, 0, 0}, {32, 5, 0, 1, 1, 0}}, "f"};
    char p[800]; snprintf(p, sizeof p, "%s.img", getenv("DM_SAVE")); int fd = open(p, O_CREAT | O_WRONLY, 0644); if (write(fd, &f, sizeof f) != sizeof f) _exit(3); close(fd); set_env("DM_ROMFS", p);
    if (h_fs_MountRom("rom", NULL, 0) || h_fs_OpenFile(&image, "rom:/f", MODE_READ)) _exit(4);
    h_fs_MountSaveRO("read", 0, NULL), saves_once();
}

// One small change to a save, committed: the next start finds just that
static void one_file_less(void) { h_fs_DeleteFile("save:/kept"); }
static void one_file_moved(void) { h_fs_RenameFile("save:/kept", "save:/d/kept"); }
static void one_folder_more(void) { h_fs_CreateDirectory("save:/empty"); }
static void one_folder_less(void) { h_fs_DeleteDirRec("save:/d"); }
static void one_file_same_size(void) { put("save:/kept", "tpek"); }
static void one_file_empty(void) { h_fs_CreateFile("save:/zero", 0); }
static void (*const small[])(void) = {one_file_less, one_file_moved, one_folder_more, one_folder_less, one_file_same_size, one_file_empty};
static const char *const small_save[] = {"a=old a;b=old b;d{x=old x;}m=old m;", "a=old a;b=old b;d{kept=kept;x=old x;}m=old m;", "a=old a;b=old b;d{x=old x;}empty{}kept=kept;m=old m;",
    "a=old a;b=old b;kept=kept;m=old m;", "a=old a;b=old b;d{x=old x;}kept=tpek;m=old m;", "a=old a;b=old b;d{x=old x;}kept=kept;m=old m;zero=;"};
static int which;
static void one_change(void) { only_mounts(), small[which](), commit(); }

static int cannot_write(void) {   // whether the save is mounted read-only
    uint64_t h; how = NONE;
    Result r = h_fs_OpenFile(&h, "save:/kept", MODE_WRITE); if (!r) h_fs_CloseFile(h);
    return r == RES_FAIL;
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
        run->ro = cannot_write(), run->told = g_nfail;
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
    fresh(), start(finds_no_folder, NONE, 0);
    if (run->first != 2 || !run->told || found(NONE, 0, 0) != 1) wrong("a save without a file that could not be made is taken", NONE, 0, 0, "");
    fresh(), start(reads_badly, NONE, 0);
    if (run->first != 1 || found(NONE, 0, 0) != 2) wrong("a read that failed costs the save", NONE, 0, 0, "");
    for (which = 0; which < (int)(sizeof small / sizeof *small); which++) {
        char got[4096] = "";
        fresh();
        if (start(one_change, NONE, 0) != 1 || run->first != 1) wrong("one small change is not committed", NONE, which, 0, "");
        start(only_mounts, NONE, 0), tree(save, got, sizeof got);
        if (strcmp(got, small_save[which])) wrong("one small change is not in the next start's save", NONE, which, 0, got);
    }
    fresh(), start(saves_once, NONE, 0);
    if (run->shut || run->open < 5) wrong("the game's other files wait while a save is synced", NONE, 0, 0, "");
    for (int k = 0; k < 2; k++) {
        char got[4096] = "";
        fresh();
        if (start(k ? a_save_and_a_mount : two_saves_at_once, NONE, 0) != 1 || run->first != 1) wrong("two threads of the game that save at once", NONE, k, 0, "");
        start(only_mounts, NONE, 0), tree(save, got, sizeof got);
        if (strcmp(got, "a=new a;b=new b, longer than the old one;e{y=new y;}kept=kept;later=later;m=new m;")) wrong("a write beside a Commit is lost", NONE, k, 0, got);
    }
    fresh(), start(saves_beside_a_reader, NONE, 0);
    if (run->open || run->shut < 5) wrong("a save that is also mounted to be read is swapped under its reader", NONE, 0, 0, "");
    if (run->read != run->shut) wrong("a read of an image waits or fails while the paths are held", NONE, run->read, 0, "");
    fresh(), start(saves_nothing, NONE, 0);
    if (run->open || run->shut || found(NONE, 0, 0) != 1) wrong("a Commit with nothing new writes to the storage", NONE, 0, 0, "");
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
