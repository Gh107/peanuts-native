// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/hle_count.rs against the C it was ported from (old_hle_count.h): the same imports, calls and SVCs to both, then the same stubs, files and log lines.
// On AArch64 the stubs run, elsewhere the test adds to the count a stub names. Built and run by tests/test_hle_count_old_c.py.
#include <dirent.h>
#include <signal.h>
#include <sys/wait.h>
#include "old_hle_count.h"
#include "pn_horizon.h"

#define CHECK(c) do { if (!(c)) { printf("DIFF line %d: %s\n", __LINE__, #c); exit(1); } } while (0)
static char dir[512], old_file[600], new_file[600];
static int on, pid;
static const char *pn_env_get(const char *key) { return !on ? NULL : strcmp(key, "DM_HLECOUNT") ? "0.1,,0.4s" : old_file; }

static uint64_t rs = 88172645463325252ull;
static unsigned rnd(unsigned n) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return (unsigned)((rs >> 7) % n); }

typedef double fn_t(long, long, long, long, long, long, long, long, long, double);
#define FN(n) static double fn##n(long a, long b, long c, long d, long e, long f, long g, long h, long i, double x) { return x * n + (double)(a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g + 8 * h + 9 * i); }
FN(1) FN(2) FN(3) FN(4) FN(5)
static fn_t *const fns[] = {fn1, fn2, fn3, fn4, fn5};
static const char *const kinds[] = {"HLE", "STUB", "FORCE"};

static char *text(const char *path) {
    static char buf[2][1 << 20]; static int k; char *b = buf[k ^= 1];
    FILE *f = fopen(path, "r"); CHECK(f); size_t n = fread(b, 1, sizeof buf[0] - 1, f); b[n] = 0; fclose(f); return b;
}
static size_t lines_in(const char *s) {
    size_t n = 0;
    for (const char *p = s; *p; p++) n += (*p == '\n');
    return n;
}
static int complete(const char *s, size_t min_lines) {
    size_t len = strlen(s);
    return len > 0 && s[len - 1] == '\n' && (!min_lines || lines_in(s) >= min_lines);
}
static void same_files(const char *suffix, size_t min_lines) {
    char a[700], b[700];
    snprintf(a, sizeof a, "%s/old-%d.tsv%s", dir, pid, suffix);
    snprintf(b, sizeof b, "%s/new-%d.tsv%s", dir, pid, suffix);
    char *old = "", *new = "";
    for (int i = 0; i < 1000; i++) {
        if (!access(a, R_OK) && !access(b, R_OK)) {
            old = text(a);
            new = text(b);
            if (complete(old, min_lines) && complete(new, min_lines) && !strcmp(old, new))
                return;
        }
        usleep(5000);
    }
    if (!access(a, R_OK) && !access(b, R_OK)) { old = text(a); new = text(b); }
    CHECK(*old && !strcmp(old, new));
}
// Runs `what` in a child whose log goes to a file, and gives its wait status
static int child(void (*what)(int), int new, const char *log) {
    fflush(stdout); pid_t pid = fork(); CHECK(pid >= 0);
    if (!pid) { CHECK(freopen(log, "w", stderr)); setvbuf(stderr, NULL, _IONBF, 0); what(new); _exit(0); }
    int status; CHECK(waitpid(pid, &status, 0) == pid); return status;
}
static void too_many(int new) {
    static char names[HC_MAX + 1][8];
    for (int i = 0; i <= HC_MAX; i++) {
        snprintf(names[i], 8, "f%d", i);
        void *stub = new ? pn_hz_count_wrap("HLE", names[i], (void *)fn1) : hlecount_wrap("HLE", names[i], (void *)fn1);
        if (i < HC_MAX && stub == (void *)fn1) _exit(3);
    }
}
static void off(int new) {
    (void)new; unsetenv("DM_HLECOUNT"); on = 0;
    CHECK(pn_hz_count_wrap("HLE", "a", (void *)fn1) == (void *)fn1 && hlecount_wrap("HLE", "a", (void *)fn1) == (void *)fn1);
    pn_hz_count_svc(1); pn_hz_count_seal(0); pn_hz_count_flush(); hlecount_svc(1); hlecount_seal(); hlecount_flush();
}
static void call(uint32_t *stub, void *fn) {
#ifdef __aarch64__
    fn_t *f, *direct; memcpy(&f, &stub, sizeof f); memcpy(&direct, &fn, sizeof direct); long a = rnd(1000), i = rnd(1000); double x = rnd(1000) / 8.0;
    CHECK(f(a, 2, 3, 4, 5, 6, 7, 8, i, x) == direct(a, 2, 3, 4, 5, 6, 7, 8, i, x));
#else
    (void)fn; uint64_t count; memcpy(&count, stub + 6, 8); atomic_fetch_add((_Atomic uint64_t *)(uintptr_t)count, 1);
#endif
}

enum { N = 4000 };
static void compare(void) {
    snprintf(old_file, sizeof old_file, "%s/old-%%d.tsv", dir); snprintf(new_file, sizeof new_file, "%s/new-%%d.tsv", dir);
    setenv("DM_HLECOUNT", new_file, 1); setenv("DM_HLECOUNT_AT", "0.1,,0.4s", 1); on = 1;
    char log_old[700], log_new[700]; snprintf(log_old, sizeof log_old, "%s/a.log", dir); snprintf(log_new, sizeof log_new, "%s/b.log", dir);

    CHECK(child(off, 0, log_old) == 0 && !*text(log_old));
    int a = child(too_many, 0, log_old), b = child(too_many, 1, log_new);
    CHECK(WIFSIGNALED(a) && WTERMSIG(a) == SIGABRT && WIFSIGNALED(b) && WTERMSIG(b) == SIGABRT);
    CHECK(strstr(text(log_old), "FATAL DM_HLECOUNT more than 8192 entries") && !strcmp(text(log_old), text(log_new)));

    static char names[600][16]; static uint32_t *old[N], *new[N]; static void *fn[N];
    for (int i = 0; i < 600; i++) snprintf(names[i], sizeof names[i], i % 7 ? "name_%d" : "\xc3\xa9\xff%d", i);   // a name need not be text
    hlecount_svc(9); pn_hz_count_svc(9);   // before the first import: not counted
    for (int i = 0; i < N; i++) {
        char copy[16]; int n = (int)rnd(600); memcpy(copy, names[n], sizeof copy); fn[i] = i == 7 ? NULL : (void *)fns[rnd(5)];
        old[i] = hlecount_wrap(kinds[i % 3], names[n], fn[i]); new[i] = pn_hz_count_wrap(kinds[i % 3], copy, fn[i]);
        if (!fn[i]) { CHECK(!old[i] && !new[i]); continue; }
        CHECK(old[i] - old[0] == new[i] - new[0] && !memcmp(old[i], new[i], 24) && !memcmp(old[i] + 8, new[i] + 8, 8));
    }
    fflush(stderr); int err = dup(2); CHECK(freopen(log_old, "w", stderr));
    g_t0_ns = now_ns(); hlecount_seal(); uint32_t *x, *y; x = hlecount_wrap("HLE", "late", (void *)fn1); hlecount_wrap("HLE", "later", (void *)fn1);
    CHECK(freopen(log_new, "w", stderr));
    pn_hz_count_seal(0); y = pn_hz_count_wrap("HLE", "late", (void *)fn1); pn_hz_count_wrap("HLE", "later", (void *)fn1);
    CHECK((void *)x == (void *)fn1 && (void *)y == (void *)fn1 && strstr(text(log_old), "(late)") && !strcmp(text(log_old), text(log_new)));
    CHECK(freopen("/dev/null", "w", stderr));
    for (int i = 0; i < 20000; i++) { int k = (int)rnd(N); if (fn[k]) { call(old[k], fn[k]); call(new[k], fn[k]); } }
    for (int i = 0; i < 5000; i++) { int s = (int)rnd(300) - 20; if (s == 5) continue; hlecount_svc(s); pn_hz_count_svc(s); }
    size_t nsvc = 0; for (int k = 0; k < 256; k++) if (atomic_load(&g_hsvc[k])) nsvc++;
    size_t need = 1 + g_nhc + nsvc;
    same_files(".0.1", need); same_files(".0.4s", need);
    for (int i = 0; i < 100; i++) { call(old[0], fn[0]); call(new[0], fn[0]); }
    hlecount_flush(); pn_hz_count_flush(); same_files("", need);
    dup2(err, 2); char path[700]; snprintf(path, sizeof path, "%s/new-%d.tsv", dir, pid); char *t = text(path);
    CHECK(strstr(t, "SVC\t0\t") && strstr(t, "SVC\t0xff\t") && !strstr(t, "SVC\t0x100") && !strstr(t, "SVC\t0x5\t") && strstr(t, "\tname_1\t"));
    unlink(path); snprintf(path, sizeof path, "%s/old-%d.tsv", dir, pid); unlink(path);   // the exit handlers write both again
    printf("%u stubs, 4000 imports, the calls, SVCs, two snapshots and the log: as the old C\n", g_nhc);
}
int main(void) {
    const char *tmp = getenv("TMPDIR"); snprintf(dir, sizeof dir, "%s/hle_count.XXXXXX", tmp && *tmp ? tmp : "/tmp"); CHECK(mkdtemp(dir));
    int status; pid = fork(); CHECK(pid >= 0);
    if (!pid) { pid = (int)getpid(); compare(); exit(0); }
    CHECK(waitpid(pid, &status, 0) == pid);
    if (!status) same_files("", 0);
    DIR *d = opendir(dir); struct dirent *e; CHECK(d);
    while ((e = readdir(d))) if (*e->d_name != '.') { char path[1200]; snprintf(path, sizeof path, "%s/%s", dir, e->d_name); unlink(path); }
    closedir(d); rmdir(dir); return status != 0;
}
