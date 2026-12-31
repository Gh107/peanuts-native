// SPDX-License-Identifier: GPL-3.0-only
// An import killed while it writes the .nup goes on where its log ends (crates/archives/src/import/resume.rs): the process ends at a write or a sync, again
// while it goes on, and the .nup must be the one an import in one go makes. Other inputs, a .nup that lost its end and a log of nothing start over or go
// on as far as they hold. No game data: the importer's fixture dumps (made-up keys), plain, in blocks and solid.
#define _GNU_SOURCE
#include <fcntl.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
#include "ncz_fixture.h"

extern char **environ;

static int steps, kill_at;
static int disk(int what, const char *path) {
    (void)path;
    if ((what == ST_WRITE || what == ST_TRUNCATE || what == ST_SYNC || what == ST_REMOVE) && ++steps == kill_at) _exit(9);
    return what == ST_SYNC ? -1 : 0;   // (the test's own disk does not wait for each)
}
// the writer's slot is 16 KiB, not 4 MiB, so that the fixture's files go through several, and the log follows every slot or every few, not each 128 MiB
#define SLOT (16u << 10)
static int every;
static void log_every(int slots) { every = slots; nx_test_tune(1, (uint64_t)slots * SLOT - SLOT + 1); }

static int fails, checks;
static char dir[500], out[600], done[620], keys[600];
static const char *self;
static void check(int ok, const char *what, int k) { checks++; if (!ok) { fails++; printf("FAIL %s (%d): %s\n", what, k, nximport_last_error()); } }
static int same(const char *a, const char *b) {
    FILE *x = fopen(a, "rb"), *y = fopen(b, "rb"); int c = 0, d = 0;
    if (!x || !y) return 0;
    while (c == d && c != EOF) { c = getc(x); d = getc(y); }
    fclose(x); fclose(y); return c == d;
}
static uint64_t resumed, parts;   // the files the last import found there, and how often one began in the middle of a file
static int import(const char *to, const char **in, int n) {
    steps = 0;
    int rc = nximport_write_nup(to, in, n, "0100bbbb0000c000", NULL, NULL);
    resumed = nx_test_kept(0); parts += nx_test_kept(1) != 0;
    return rc;
}
// the import in a process that ends at write or sync k; -> it did. A new process of this program (main's "kill"), not a fork that goes on: on macOS the
// Rust's threads wait on libdispatch semaphores, and the semaphore this process's main thread made is a Mach port a fork's child does not have (libdispatch
// aborts there, "mach semaphore API failure", or a wait on the name never ends)
static int killed(const char **in, int n, int k) {
    char at[16], logs[16]; const char *args[16] = { self, dir, "kill", at, logs };
    snprintf(at, sizeof at, "%d", k); snprintf(logs, sizeof logs, "%d", every);
    for (int i = 0; i < n && i < 10; i++) args[5 + i] = in[i];
    pid_t p; int st; fflush(stdout);
    if (posix_spawn(&p, self, NULL, NULL, (char *const *)args, environ) || waitpid(p, &st, 0) != p) return 0;
    return WIFEXITED(st) && WEXITSTATUS(st) == 9;
}
static void goes_on(const char *what, const char *ref, const char **in, int n) {
    unlink(out); unlink(done);
    int whole = import(out, in, n) ? 0 : steps; uint64_t most = 0;
    check(whole > 20 && same(out, ref) && access(done, F_OK), what, 0);
    for (int i = 1; i <= 12; i++) {
        int k = whole * i / 12;
        unlink(out); unlink(done);
        check(killed(in, n, k), what, k);
        if (i % 3 == 0) check(killed(in, n, 4), what, -k);   // and once more, just after it went on
        check(!import(out, in, n) && same(out, ref) && access(done, F_OK), what, k);
        if (resumed > most) most = resumed;
        if (i > 9) check(resumed > 0 && steps < whole, "files were kept", k);
    }
    printf("%s: %d writes, at most %llu files kept\n", what, whole, (unsigned long long)most);
}

int main(int argc, char **argv) {
    char ref[600], ref2[600], nsz[600], solid[600]; FxKeys k; FxGame g; FxAddon a, twin, more;
    if (argc < 2) return 2;
    self = argv[0]; snprintf(dir, sizeof dir, "%s", argv[1]); snprintf(keys, sizeof keys, "%s/prod.keys", dir);
    snprintf(out, sizeof out, "%s/game.nup.part", dir); snprintf(done, sizeof done, "%s.done", out);
    // killed(): <dir> kill <k> <log every> <inputs>, with the keys and the fixture's files there already
    if (argc > 5 && !strcmp(argv[2], "kill")) {
        if (nximport_keys(keys)) return 2;
        nx_test_disk_hook(disk); nx_test_tune(0, SLOT); log_every(atoi(argv[4])); nximport_set_keep_base(1); kill_at = atoi(argv[3]);
        return import(out, (const char **)argv + 5, argc - 5) ? 1 : 0;
    }
    snprintf(ref, sizeof ref, "%s/ref.nup", dir); snprintf(ref2, sizeof ref2, "%s/ref2.nup", dir);
    snprintf(nsz, sizeof nsz, "%s/base-b14.nsz", dir); snprintf(solid, sizeof solid, "%s/base-solid.nsz", dir);
    fx_keys_make(&k, keys);
    if (nximport_keys(keys)) return 2;
    nx_test_disk_hook(disk); nx_test_tune(0, SLOT); log_every(1);
    fx_game(&k, dir, "plain", 0x0100BBBB0000C000ull, 0, 0, &g); uint64_t rnd = fx_state;
    fx_addon(&k, dir, "dlc", 0x0100BBBB0000C000ull, 1, FX_TIK_COMMON, 3, &a);
    fx_state = rnd;   // the same files again: the writer takes each one's bytes back
    fx_addon(&k, dir, "twin", 0x0100BBBB0000C000ull, 2, FX_TIK_COMMON, 3, &twin);
    fx_addon(&k, dir, "more", 0x0100BBBB0000C000ull, 3, FX_TIK_COMMON, 3, &more);   // other files after them, where theirs were
    NzOpt b14 = { .bexp = 14 }, sol = { .bexp = 0 };
    if (nz_convert(g.base, nsz, &b14) || nz_convert(g.base, solid, &sol)) return 2;
    const char *plain[] = { g.base, g.upd, a.path, twin.path, more.path }, *blocks[] = { nsz, g.upd, a.path, twin.path, more.path };
    const char *solids[] = { solid, g.upd, a.path, twin.path, more.path }, *less[] = { g.base, g.upd };
    nximport_set_keep_base(1);
    check(!import(ref, plain, 5) && !import(ref2, less, 2), "the references", 0);
    goes_on("plain", ref, plain, 5); goes_on("blocks", ref, blocks, 5); goes_on("solid", ref, solids, 5);

    int whole = import(out, plain, 5) ? 0 : steps;
    // the same .nup from other files: a compressed base is the same NCA, so what is there stays; an import without the add-on is another one
    unlink(out); check(killed(plain, 5, whole - 9), "a kill", 1);
    check(!import(out, blocks, 5) && same(out, ref) && resumed > 0, "the base compressed since", 1);
    unlink(out); check(killed(plain, 5, whole - 9), "a kill", 2);
    check(!import(out, less, 2) && same(out, ref2) && !resumed, "without the add-on", 2);
    // the .nup lost its end (its log did not): as far as it reaches
    unlink(out); check(killed(plain, 5, whole - 9), "a kill", 3);
    { struct stat st; check(!stat(out, &st) && !truncate(out, st.st_size / 2), "cut", 3); }
    check(!import(out, plain, 5) && same(out, ref) && resumed > 0, "half a .nup", 3);
    unlink(out); check(killed(plain, 5, whole - 9), "a kill", 4); unlink(out);
    check(!import(out, plain, 5) && same(out, ref) && !resumed, "no .nup", 4);
    // no log, a log of nothing, an earlier app's leftover
    unlink(out); check(killed(plain, 5, whole - 9), "a kill", 5); unlink(done);
    check(!import(out, plain, 5) && same(out, ref) && !resumed, "no log", 5);
    unlink(out); check(killed(plain, 5, whole - 9), "a kill", 6); check(!truncate(done, 0) && !truncate(done, 4096), "zeros", 6);
    check(!import(out, plain, 5) && same(out, ref) && !resumed, "a log of zeros", 6);
    // Where the twin's files go in and are taken back, killed at every step: once with the log of this .nup, once with the log of one deleted since, which must
    // not speak for the new one
    for (int i = 0; i < 100; i++) {
        log_every(i < 50 ? 3 : 7);
        if (i % 50 == 0) { unlink(out); unlink(done); whole = import(out, plain, 5) ? 0 : steps; }
        int k = whole * 86 / 100 - 2 * (i % 50);
        unlink(out);
        check(killed(plain, 5, k), "a kill", 1000 + i);
        check(!import(out, plain, 5) && same(out, ref), "a kill at the twin's files", 1000 + i);
        unlink(out);
        check(killed(plain, 5, whole - 1), "a kill at the end", 2000 + i);
        unlink(out);
        check(killed(plain, 5, k), "and one while it starts over", 2000 + i);
        check(!import(out, plain, 5) && same(out, ref), "a log older than its .nup", 2000 + i);
    }
    check(parts > 20, "files went on in their middle", (int)parts);
    printf("%d checks, %d failed; %llu times in the middle of a file\n", checks, fails, (unsigned long long)parts);
    return fails != 0;
}
