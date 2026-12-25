// SPDX-License-Identifier: GPL-3.0-only
// The game code taken out of a dump over an earlier version's (nximport_extract_exefs), with nx_direct.c as it is and a fault at every step of the swap, or the process
// killed there: the earlier version stays whole until the new one is in place, or comes back with the next run. And an ExeFS whose hash layers are damaged is refused. No game data: the importer's own fixture. t_extract_exefs FOLDER
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
static int ops, fail_at, fail_for, steps, kill_at, no_stage, folders_stay, hide_main, blind, no_way_back, stuck;
// `fail_for` renames and new folders fail from call `fail_at` on
static int faulty(void) {
    ops++;
    if (!fail_at || ops < fail_at || ops >= fail_at + fail_for) return 0;
    errno = EIO;
    return 1;
}
static void step(void) { if (++steps == kill_at) _exit(9); }
static int ends(const char *p, const char *end) { return strlen(p) > strlen(end) && !strcmp(p + strlen(p) - strlen(end), end); }
static int is_folder(const char *p);
static int t_stat(const char *p, struct stat *st) {
    if (blind && ends(p, "/out/base")) { errno = EIO; return -1; }
    return stat(p, st);
}
static int t_rename(const char *a, const char *b) {
    step();
    if (faulty() || (no_way_back && strstr(a, "/old-"))) { errno = EIO; return -1; }
    if (folders_stay && is_folder(a)) { errno = EPERM; return -1; }   // #2524
    return rename(a, b);
}
static struct dirent *t_readdir(DIR *d) {
    struct dirent *e = readdir(d);
    if (hide_main == 1 && e && !strcmp(e->d_name, "main")) { errno = EIO; return NULL; }   // the listing breaks off
    if (hide_main == 2 && e && !strcmp(e->d_name, "main")) return readdir(d);              // or leaves an entry out
    return e;
}
static DIR *t_opendir(const char *p) { if (stuck && strstr(p, "/old-")) { errno = EIO; return NULL; } return opendir(p); }
static int t_open(const char *p, int how, ...) {
    if (no_way_back && strstr(p, "/old-")) { errno = EIO; return -1; }
    va_list a; va_start(a, how); int mode = how & O_CREAT ? va_arg(a, int) : 0; va_end(a);
    return open(p, how, mode);
}
static int t_mkdir(const char *p, mode_t m) {
    step();
    if (no_stage && ends(p, "/.staging")) { errno = EIO; return -1; }
    return faulty() ? -1 : mkdir(p, m);
}
static int t_unlink(const char *p) {
    step();
    return unlink(p);
}
static int t_rmdir(const char *p) {
    step();
    return rmdir(p);
}
static int t_fsync(int fd) { step(); (void)fd; return 0; }   // (the test's own disk does not wait for each)
#include "nx_compat.h"
#undef nx_mkdir
#define nx_mkdir t_mkdir
#define rename t_rename
#define readdir t_readdir
#define opendir t_opendir
#define open t_open
#define unlink t_unlink
#define rmdir t_rmdir
#define fsync t_fsync
#define stat(p, st) t_stat(p, st)
#include "nx_direct.c"
#undef rename
#undef readdir
#undef opendir
#undef open
#undef unlink
#undef rmdir
#undef fsync
#undef stat
#include "tests/nsp_fixture.h"

static int is_folder(const char *p) { struct stat st; return !lstat(p, &st) && S_ISDIR(st.st_mode); }
static int fails, checks;
#define CHECK(c, ...) do { checks++; if (!(c)) { fails++; printf("wrong (line %d): ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

// The whole folder as one number: every path and every byte
static uint64_t sum(const char *path) {
    uint64_t h = 1469598103934665603ull, all = 0;
    for (const char *c = strrchr(path, '/'); *c; c++) h = (h ^ (uint8_t)*c) * 1099511628211ull;
    DIR *d = opendir(path);
    if (d) {
        struct dirent *e;
        while ((e = readdir(d))) {
            if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
            char q[1400];
            snprintf(q, sizeof q, "%s/%s", path, e->d_name);
            all += sum(q);
        }
        closedir(d);
        return (h ^ all) * 1099511628211ull;
    }
    FILE *f = fopen(path, "rb");
    for (int c; f && (c = fgetc(f)) != EOF;) h = (h ^ (uint8_t)c) * 1099511628211ull;
    if (f) fclose(f);
    return h;
}
static char out[600], tid[17];
static int extract(const char **in, int n) {
    ops = steps = 0;
    return nximport_extract_exefs(out, in, n, tid, NULL, NULL);
}
// In a process of its own, killed at step `at`. 0: it came to its end before
static int killed(const char **in, int n, int at) {
    pid_t child = fork();
    if (!child) { kill_at = at; extract(in, n); _exit(0); }
    int st = 0;
    waitpid(child, &st, 0);
    return st != 0;
}
// What is there after the next run, which itself fails before it changes anything
static uint64_t next_run(const char **in, int n) {
    no_stage = 1;
    CHECK(extract(in, n), "no staging folder can be made");
    no_stage = 0;
    return sum(out);
}

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    const char *dir = argv[1];
    char p[700];
    FxKeys k;
    FxGame g;
    snprintf(p, sizeof p, "%s/prod.keys", dir);
    fx_keys_make(&k, p);
    if (nximport_keys(p)) return 2;
    const uint64_t id = 0x0100AAAA0000B000ull;
    snprintf(tid, sizeof tid, "%016llx", (unsigned long long)id);
    snprintf(out, sizeof out, "%s/out", dir);
    fx_game(&k, dir, "plain", id, 0, 0, &g);
    const char *base[] = {g.base}, *both[] = {g.base, g.upd};
    struct { const char **in; int n; uint64_t sum; } v[2] = {{base, 1, 0}, {both, 2, 0}};
    for (int i = 0; i < 2; i++) {
        CHECK(!extract(v[i].in, v[i].n), "version %d: %s", i, nximport_last_error());
        v[i].sum = sum(out);
    }
    CHECK(v[0].sum != v[1].sum, "the two versions differ");

    int kept = 0, later = 0, taken = 0;
    for (folders_stay = 0; folders_stay < 2; folders_stay++) for (int from = 0; from < 2; from++) for (int to = 0; to < 2; to++) {
        for (int at = 1;; at++) {
            fail_at = 0;
            CHECK(!extract(v[from].in, v[from].n) && sum(out) == v[from].sum, "version %d is there", from);
            // One call fails, or that call and its fallback
            fail_for = 1 + at % 2;
            fail_at = (at + 1) / 2;
            int rc = extract(v[to].in, v[to].n);
            int beyond = ops < fail_at;
            fail_at = 0;
            uint64_t now = sum(out);
            if (rc && now != v[from].sum) { now = next_run(v[to].in, v[to].n); later++; }
            if (rc ? now != v[from].sum : now != v[to].sum) CHECK(0, "folders %s, %d over %d, %d faults from call %d: %s", folders_stay ? "stay" : "move", to, from, fail_for, (at + 1) / 2, rc ? nximport_last_error() : "taken, but not whole");
            checks++;
            kept += !!rc, taken += !rc;
            if (beyond) break;
        }
    }
    int kills = 0;
    for (folders_stay = 0; folders_stay < 2; folders_stay++) for (int from = 0; from < 2; from++) for (int at = 1;; at++) {
        const int to = !from;
        CHECK(!extract(v[from].in, v[from].n) && sum(out) == v[from].sum, "version %d is there", from);
        if (!killed(v[to].in, v[to].n, at)) break;
        no_stage = 1;
        killed(v[to].in, v[to].n, 1 + at % 7);   // and again, maybe while the earlier version comes back
        uint64_t now = next_run(v[to].in, v[to].n);
        if (now != v[from].sum && now != v[to].sum) CHECK(0, "folders %s, %d over %d, killed at step %d: neither version is whole", folders_stay ? "stay" : "move", to, from, at);
        CHECK(!extract(v[to].in, v[to].n) && sum(out) == v[to].sum, "and the run after it works");
        kills++;
    }
    folders_stay = 0;
    CHECK(kills > 40, "%d kills", kills);
    CHECK(kept > 20 && later > 3 && taken >= 8, "%d faults kept the earlier version, %d did not matter", kept, taken);

    for (int how = 1; how < 3; how++) {
        CHECK(!extract(v[0].in, v[0].n) && sum(out) == v[0].sum, "the base is there");
        folders_stay = 1, hide_main = how;
        CHECK(extract(v[1].in, v[1].n), "a file the folder's listing leaves out is noticed (%d)", how);
        folders_stay = hide_main = 0;
        snprintf(p, sizeof p, "%s/base/exefs/main", out);
        CHECK(!access(p, F_OK), "and main is still there");
    }

    CHECK(!extract(v[0].in, v[0].n), "the base again");
    blind = 1;
    CHECK(extract(v[0].in, v[0].n), "a folder that cannot be looked at stops the swap");
    blind = 0;
    CHECK(sum(out) == v[0].sum, "and is not taken for one that is not there");

    // The way back fails too: the earlier version is not deleted with the staging folder
    CHECK(!extract(v[0].in, v[0].n), "the base once more");
    uint64_t code = sum((snprintf(p, sizeof p, "%s/base/exefs", out), p));
    int lost = 0, stayed = 0;
    for (int at = 1; at < 12; at++) {
        no_way_back = fail_for = 1, fail_at = at;
        int rc = extract(v[1].in, v[1].n);
        no_way_back = fail_at = 0;
        snprintf(p, sizeof p, "%s/base/exefs", out);
        int here = !access(p, F_OK) && sum(p) == code;
        snprintf(p, sizeof p, "%s/.staging/old-base/exefs", out);
        int aside = !access(p, F_OK) && sum(p) == code;
        lost += rc && !here && !aside, stayed += rc && !here && aside;
        CHECK(!extract(v[0].in, v[0].n) && sum(out) == v[0].sum, "and the next extract is whole");
    }
    CHECK(!lost && stayed, "%d times the only copy was deleted, %d times it stayed aside", lost, stayed);

    // An earlier staging folder that cannot be cleared: nothing of it comes back
    char q[700];
    snprintf(q, sizeof q, "%s/.staging", out); mkdir(q, 0755);
    snprintf(q, sizeof q, "%s/.staging/old-base", out); mkdir(q, 0755);
    snprintf(p, sizeof p, "%s/stale", q); fclose(fopen(p, "wb"));
    stuck = 1;
    CHECK(extract(v[1].in, v[1].n) && strstr(nximport_last_error(), "cannot clear"), "it stops: %s", nximport_last_error());
    stuck = 0;
    CHECK((unlink)(p) == 0 && !rmdir(q), "the leftover is as it was");
    snprintf(q, sizeof q, "%s/.staging", out); rmdir(q);
    CHECK(sum(out) == v[0].sum, "and the version that was there is whole");

    // A dump inside the folder that is replaced, under another name of that folder too: refused, and everything stays
    char in_place[700], alias[700];
    snprintf(in_place, sizeof in_place, "%s/base/game.nsp", out);
    snprintf(p, sizeof p, "%s/alias", dir);
    CHECK(!symlink(out, p), "a second name of the folder");
    snprintf(alias, sizeof alias, "%s/alias/base/game.nsp", dir);
    CHECK(!(rename)(g.base, in_place), "the dump lies in base/");
    uint64_t with_dump = sum(out);
    for (folders_stay = 0; folders_stay < 2; folders_stay++) for (int i = 0; i < 2; i++) {
        const char *inside[] = {i ? alias : in_place, g.upd};
        CHECK(extract(inside, 1 + i) && strstr(nximport_last_error(), "Move the file"), "a dump that would be deleted is refused: %s", nximport_last_error());
        CHECK(sum(out) == with_dump, "and the folder is as it was, with the dump");
        if (fails) return 1;   // the dump is lost, and the rest needs it
    }
    folders_stay = 0;
    CHECK(!(rename)(in_place, g.base) && !extract(v[1].in, v[1].n) && sum(out) == v[1].sum, "moved out, it imports");

    // A byte of the hash table of the base's ExeFS
    CHECK(!extract(v[1].in, v[1].n), "the update again");
    NxContainer c;
    NxTitle *ts = NULL;
    NxNca n;
    int nt = 0;
    char nca[48];
    CHECK(!nx_container_open(&c, g.base) && !nx_container_titles(&c, &ts, &nt) && nt == 1, "the base opens");
    snprintf(nca, sizeof nca, "%s.nca", ts[0].program);
    const NxEntry *e = nx_container_find(&c, nca);
    CHECK(e && !nx_nca_open(&n, &c, e), "its program opens");
    int s = nx_nca_find_section(&n, NX_FS_PFS0);
    long at = (long)(e->off + n.sec[s].off);
    nx_nca_close(&n);
    nx_container_close(&c);
    free(ts);
    FILE *f = fopen(g.base, "r+b");
    fseek(f, at, SEEK_SET);
    int b = fgetc(f);
    fseek(f, at, SEEK_SET);
    fputc(b ^ 0xff, f);
    fclose(f);
    CHECK(extract(base, 1) && strstr(nximport_last_error(), "ExeFS") && strstr(nximport_last_error(), "checksum"), "damaged hash layers are refused: %s", nximport_last_error());
    CHECK(sum(out) == v[1].sum, "and the earlier version stays");
    printf("extract over an earlier version: %d checks, %d wrong; %d faults kept it (%d with the next run), %d did not matter, %d kills\n", checks, fails, kept, later, taken, kills);
    return fails != 0;
}
