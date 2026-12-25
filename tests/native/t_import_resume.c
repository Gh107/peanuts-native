// SPDX-License-Identifier: GPL-3.0-only
// An import killed while it writes the .nup goes on where its log ends (crates/rt-host/src/nx_resume.rs), with nximport.c as it is: the process ends at a write or a
// sync, again while it goes on, and the .nup must be the one an import in one go makes. Other inputs, a .nup that lost its end and a log of nothing start over or go
// on as far as they hold. No game data: the importer's fixture dumps (made-up keys), plain, in blocks and solid.
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
static int steps, kill_at;
static void step(void) { if (++steps == kill_at) _exit(9); }
static ssize_t t_pwrite(int fd, const void *b, size_t n, off_t at) { step(); return pwrite(fd, b, n, at); }
static int t_fsync(int fd) { step(); (void)fd; return 0; }
static int t_ftruncate(int fd, off_t n) { step(); return ftruncate(fd, n); }
static int t_unlink(const char *p) { step(); return unlink(p); }
#include "nx_compat.h"
#define pwrite t_pwrite
#define fsync t_fsync
#define ftruncate t_ftruncate
#define unlink t_unlink
#define nx_resume_save t_save
#define nx_resume_load t_load
#include "nximport.c"
#undef nx_resume_save
#undef nx_resume_load
#undef pwrite
#undef fsync
#undef ftruncate
#undef unlink
#include "ncz_fixture.h"

// the log after every written slot or every few, not each 128 MiB; and how many files an import found there
static int every = 1, slots;
static unsigned resumed, parts;   // files, and files in their middle
void nx_resume_save(NxResume *r, NxNode *const *files, uint32_t done, uint64_t end, uint64_t bytes, const NxSha256 *state);
void nx_resume_load(NxResume *r, const uint8_t seed[32], NxNode *const *files, uint32_t nf, uint64_t blob, uint64_t nup_size);
void t_save(NxResume *r, NxNode *const *files, uint32_t n, uint64_t end, uint64_t bytes, const NxSha256 *state) {
    if (++slots % every) return;
    r->synced = end - (128u << 20);
    nx_resume_save(r, files, n, end, bytes, state);
}
void t_load(NxResume *r, const uint8_t seed[32], NxNode *const *files, uint32_t nf, uint64_t blob, uint64_t size) {
    nx_resume_load(r, seed, files, nf, blob, size);
    resumed = r->files;
    parts += r->part > 0;
}

static int fails, checks;
static char dir[500], out[600], done[620];
static void check(int ok, const char *what, int k) { checks++; if (!ok) { fails++; printf("FAIL %s (%d): %s\n", what, k, nximport_last_error()); } }
static int same(const char *a, const char *b) {
    FILE *x = fopen(a, "rb"), *y = fopen(b, "rb"); int c = 0, d = 0;
    if (!x || !y) return 0;
    while (c == d && c != EOF) { c = getc(x); d = getc(y); }
    fclose(x); fclose(y); return c == d;
}
static int import(const char *to, const char **in, int n) {
    steps = slots = 0; resumed = 0;
    return nximport_write_nup(to, in, n, "0100bbbb0000c000", NULL, NULL);
}
// the import in a process that ends at write or sync k; -> it did
static int killed(const char **in, int n, int k) {
    pid_t p = fork(); int st;
    if (!p) { kill_at = k; _exit(import(out, in, n) ? 1 : 0); }
    if (p < 0 || waitpid(p, &st, 0) != p) return 0;
    return WIFEXITED(st) && WEXITSTATUS(st) == 9;
}
static void goes_on(const char *what, const char *ref, const char **in, int n) {
    unlink(out); unlink(done);
    int whole = import(out, in, n) ? 0 : steps; unsigned most = 0;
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
    printf("%s: %d writes, at most %u files kept\n", what, whole, most);
}

int main(int argc, char **argv) {
    char keys[600], ref[600], ref2[600], nsz[600], solid[600]; FxKeys k; FxGame g; FxAddon a, twin, more;
    if (argc < 2) return 2;
    snprintf(dir, sizeof dir, "%s", argv[1]); snprintf(keys, sizeof keys, "%s/prod.keys", dir);
    snprintf(out, sizeof out, "%s/game.nup.part", dir); snprintf(done, sizeof done, "%s.done", out);
    snprintf(ref, sizeof ref, "%s/ref.nup", dir); snprintf(ref2, sizeof ref2, "%s/ref2.nup", dir);
    snprintf(nsz, sizeof nsz, "%s/base-b14.nsz", dir); snprintf(solid, sizeof solid, "%s/base-solid.nsz", dir);
    fx_keys_make(&k, keys);
    if (nximport_keys(keys)) return 2;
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
        every = i < 50 ? 3 : 7;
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
    every = 1;
    check(parts > 20, "files went on in their middle", (int)parts);
    printf("%d checks, %d failed; %u times in the middle of a file\n", checks, fails, parts);
    return fails != 0;
}
