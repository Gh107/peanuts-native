// SPDX-License-Identifier: GPL-3.0-only
// rt-horizon's ue_cvar.rs against the C it was (old_ue_cvar.h): the same random main, variables, profile, switch and phone, and the same values set by the game between frames; then the
// same values, the same prepared writes and the same log lines from each. Both decide once in a process, so every main has a process of its own. It also fails when a line was never
// logged or a kind of frame never came. Built and run by tests/test_ue_cvar_old_c.py.
//
// Left out, since the Rust differs on purpose: a program that loaded no main, where the C logged that it found no variable.
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>
#include "old_ue_cvar.h"

enum { MAINS = 3000, FRAMES = 40, SPAN = 0x100, VALUES = 0x80, UNREADABLE = 0xe0 };
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
#define PICK(a) ((a)[R(sizeof(a) / sizeof *(a))])
#define NEED(c) do { if (!(c)) { printf("line %d: %s failed\n", __LINE__, #c); exit(2); } } while (0)

static const char *const kinds[] = {"left as the game sets it (DM_", "left as the game sets it (game", "[RED] ", "raised to", "(RAM-capped))", "pool)\n", "(game thread)", "(render thread)"};
enum { KINDS = sizeof kinds / sizeof *kinds };
static struct { long frames, failed, writes, full, no_base, not_made, bad_pointer, odd, seen[KINDS]; } *all;

// each side has a main of its own; what one is asked for is kept as an offset in it
static _Alignas(16) uint8_t image[2][SPAN]; static int side;
typedef struct { int32_t off, n; } call_t;
static call_t calls[2][8]; static int ncall[2];
static int plat_mem_read(uint64_t a, void *out, size_t n) {
    uint64_t off = a - (uint64_t)(uintptr_t)image[side];
    if (off > UNREADABLE || n > UNREADABLE - off) return -1;
    memcpy(out, image[side] + off, n); return 0;
}
static void dm_guest_write_prepare(void *p, size_t n) {
    NEED(ncall[side] < 8); calls[side][ncall[side]++] = (call_t){(int32_t)((uint8_t *)p - image[side]), (int32_t)n};
}

static void a_main(void) {
    static const char *const names[] = {"r.Streaming.PoolSize", "r.Streaming.PoolSize", "t.MaxFPS", "rhi.SyncInterval", "r.Streaming.PoolSiz", "r.Streaming.PoolSizes", "", "0123456789012345678901234567890"};
    static const char *const envs[] = {"0", "1000", "300", "-1", "", " 700 MB", "x", "+512", "4294967296", "4294967396", "99999999999999999999", "-99999999999999999999", "\t\v64"};
    static const int mb[] = {0, 0, 1, 250, 300, 1000, 1000, -5, INT32_MAX};
    static const int caps[] = {0, 300, 400};
    static const char *const others[] = {"rtld", "sdk", "subsdk0", "main2"};
    g_nmod = 1 + (int)R(3); int at = (int)R((unsigned)g_nmod);
    for (int i = 0; i < g_nmod; i++) {
        module_t *m = &g_mod[i]; strcpy(m->name, i == at ? "main" : PICK(others)); m->base = image[0]; m->n_ue_cvar = (int)R(9);
        for (int k = 0; k < m->n_ue_cvar; k++) { memset(m->ue_cvar[k].name, 'z', sizeof m->ue_cvar[k].name); strcpy(m->ue_cvar[k].name, PICK(names)); m->ue_cvar[k].off = R(20) ? 8 * (1 + R(8)) : R(2) ? 0 : 0x1000; }
    }
    if (R(20) == 0) g_mod[at].base = NULL;
    g_profile_mb = PICK(mb); g_ram_cap = PICK(caps);
    if (R(2)) NEED(!setenv("DM_UE_TEXTURE_POOL", PICK(envs), 1)); else NEED(!unsetenv("DM_UE_TEXTURE_POOL"));
}
// as main.c hands it over
static void hand_over(void) {
    for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "main"))
        pn_hz_ue_cvar_main(g_mod[i].base ? image[1] : NULL, g_mod[i].ue_cvar, (size_t)g_mod[i].n_ue_cvar, g_profile_mb, pn_mem_ue_pool_target_mb(g_profile_mb, 0), plat_mem_read, dm_guest_write_prepare);
}
static void a_frame(void) {   // what the game did since the last one
    static const int32_t odd[] = {0, -1, 1, 200, 299, 300, 301, 400, 999, 1000, 1001, INT32_MAX, INT32_MIN};
    static const uint64_t bad[] = {0, 1, 0xfff, 0x1000, ~(uint64_t)0, ~(uint64_t)0 - 3};
    unsigned kind = R(12), at = R(30) ? VALUES + 4 * R(4) : VALUES + R(16);
    if (kind == 0) at = UNREADABLE - 4 * R(3);   // the render thread's, or both, cannot be read
    uint64_t wild = PICK(bad); int32_t v[2] = {PICK(odd), R(3) ? PICK(odd) : (int32_t)rnd()};
    if (kind == 1) wild ? all->bad_pointer++ : all->not_made++;
    all->odd += kind != 1 && at % 4;
    int moved = kind < 2 || R(4);
    for (int s = 0; s < 2; s++) {
        uint64_t p = kind == 1 ? wild : (uint64_t)(uintptr_t)(image[s] + at);
        if (moved) for (unsigned o = 0x18; o <= 0x50; o += 8) memcpy(image[s] + o, &p, 8);
        if (kind > 3) memcpy(image[s] + at, v, sizeof v);
    }
}

static int logfd;
static void compare(int number, int frame) {
    static char log[sizeof old_log]; static uint8_t rel[2][SPAN];
    old_logn = 0; old_log[0] = 0; ncall[0] = ncall[1] = 0;
    side = 0; old_ue_cvar_tick();
    NEED(!ftruncate(logfd, 0)); NEED(lseek(logfd, 0, SEEK_SET) == 0);
    side = 1; dm_ue_cvar_tick();
    ssize_t got = pread(logfd, log, sizeof log - 1, 0); NEED(got >= 0); log[got] = 0;
    NEED(old_logn < sizeof old_log);
    for (int s = 0; s < 2; s++) { memcpy(rel[s], image[s], SPAN); memset(rel[s] + 0x18, 0, 0x40); }   // the pointers are each side's own
    all->frames++; all->writes += ncall[0]; all->full += ncall[0] && !old_logn; all->no_base += !g_mod[0].base && g_nmod == 1;
    for (int k = 0; k < KINDS; k++) all->seen[k] += strstr(old_log, kinds[k]) != NULL;
    if (!memcmp(rel[0], rel[1], SPAN) && ncall[0] == ncall[1] && !memcmp(calls[0], calls[1], (size_t)ncall[0] * sizeof(call_t)) && old_logn == (size_t)got && !memcmp(log, old_log, old_logn)) return;
    if (all->failed++ < 5) printf("DIFF main %d frame %d: %d and %d writes, values %s\n--- C\n%s--- Rust\n%s", number, frame, ncall[0], ncall[1], memcmp(rel[0], rel[1], SPAN) ? "differ" : "same", old_log, log);
}

int main(void) {
    all = mmap(NULL, sizeof *all, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANON, -1, 0); NEED(all != MAP_FAILED);
    int broken = 0;
    for (int n = 0; n < MAINS && !broken; n++) {
        rnd(); fflush(stdout);
        pid_t pid = fork(); NEED(pid >= 0);
        if (!pid) {
            a_main();
            FILE *f = tmpfile(); NEED(f);
            int keep = dup(2); NEED(keep >= 0);
            logfd = fileno(f); NEED(dup2(logfd, 2) == 2);
            side = 1; dm_ue_cvar_tick(); NEED(lseek(logfd, 0, SEEK_END) == 0);   // before main is there: nothing, and nothing decided
            hand_over();
            for (int k = 0; k < FRAMES; k++) { a_frame(); compare(n, k); }
            fflush(stdout); NEED(dup2(keep, 2) == 2);
            _exit(0);
        }
        int st; NEED(waitpid(pid, &st, 0) == pid);
        if (!WIFEXITED(st) || WEXITSTATUS(st)) { printf("main %d: the process ended with %#x\n", n, (unsigned)st); broken = 1; }
        for (int k = 0; k < 4 + n % 7; k++) rnd();
    }
    for (int k = 0; k < KINDS; k++) if (!all->seen[k]) { printf("never logged: %s\n", kinds[k]); broken = 1; }
    if (!all->full || !all->no_base || !all->not_made || !all->bad_pointer || !all->odd) { puts("a kind of frame never came"); broken = 1; }
    printf("%d mains, %ld frames, %ld writes (%ld frames past the last line logged), %ld differences\n", MAINS, all->frames, all->writes, all->full, all->failed);
    return broken || all->failed || all->frames != (long)MAINS * FRAMES;
}
