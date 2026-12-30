// Live control's "env KEY=VALUE" lines and the process environment (vka_ctlenv.h; vka_ctl.c apply).
// Live control used to apply a line with setenv / unsetenv as well as in its override table, on the replay thread, while the present, draw and game threads call getenv every
// frame. Bionic's setenv of a new name moves the environ array to a new allocation and frees the old one (unsetenv moves entries down), and getenv walks that array without a
// lock: a read of freed memory. glibc no longer frees old arrays, so this test brings its own setenv / unsetenv with bionic's behaviour (the OpenBSD code bionic carries) and a
// getenv walk built with AddressSanitizer, as bionic's is a plain walk.
// 1. While a reader thread walks the environment and reads the override table, apply() takes 64 rounds of 64 new keys: no setenv / unsetenv call, environ never moves, and
//    AddressSanitizer stays quiet.
// 2. The old order (the same rounds, then setenv / unsetenv for each line as vka_ctl.c did) in a forked child: the reader reads the freed array and AddressSanitizer stops the
//    child. That run is reported, not required (it is a race); "--old" runs only it, in this process.
// 3. What the moved readers see (vka_env_str, VKA_ENV_STR's vka_ctlenv_str cache): the start environment's value, a live value after the generation moves and not before, a cleared
//    switch as unset while the environment still holds the start value, and dropped lines (a full queue, a full table) reported as dropped.
#include "../../gfx/vk_android/vka_ctlenv.h"
#include <assert.h>
#include <fcntl.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;
static char **g_lastenv;   // the array this setenv made (freed when it makes the next), as bionic's lastenv
static _Atomic int g_env_calls;

static char **find(const char *name, size_t n) { for (char **p = environ; p && *p; p++) if (!strncmp(*p, name, n) && (*p)[n] == '=') return p; return NULL; }
int setenv(const char *name, const char *value, int overwrite) {
    atomic_fetch_add(&g_env_calls, 1);
    size_t n = strlen(name); char **p = find(name, n);
    if (p && !overwrite) return 0;
    char *s = malloc(n + strlen(value) + 2); if (!s) return -1; sprintf(s, "%s=%s", name, value);
    if (p) { *p = s; return 0; }   // (the old string is not freed: it may be the start's)
    size_t cnt = 0; while (environ && environ[cnt]) cnt++;
    char **a = malloc((cnt + 2) * sizeof *a); if (!a) { free(s); return -1; }
    if (cnt) memcpy(a, environ, cnt * sizeof *a);
    a[cnt] = s; a[cnt + 1] = NULL;
    char **old = g_lastenv; environ = g_lastenv = a; free(old);   // reallocarray(lastenv, ...): the old array is gone
    return 0;
}
int unsetenv(const char *name) {
    atomic_fetch_add(&g_env_calls, 1);
    size_t n = strlen(name); char **p;
    while ((p = find(name, n))) for (;; p++) if (!(*p = p[1])) break;   // entries move down over it
    return 0;
}
static const char *walk_getenv(const char *name) { size_t n = strlen(name); char **p = find(name, n); return p ? *p + n + 1 : NULL; }

enum { ROUNDS = 64 };
static vka_ctlenv_tab g_tabs[ROUNDS];
static _Atomic int g_cur, g_stop;
static _Atomic unsigned long g_reads;

static void *reader(void *arg) {   // the present / draw / game threads: getenv every frame, and the switches through the table
    (void)arg; unsigned long h = 0; char b[64];
    while (!atomic_load(&g_stop)) {
        const char *v = walk_getenv("T_CTLENV_START"); h += v ? (unsigned char)v[0] : 0;
        h += walk_getenv("T_CTLENV_NONE") != NULL;
        h += (unsigned long)vka_ctlenv_get(&g_tabs[atomic_load(&g_cur)], "T_CTLENV_K0", b, sizeof b);
        atomic_fetch_add(&g_reads, 1);
    }
    return (void *)h;
}

static void rounds(int old_order) {   // ROUNDS x VKA_CTLENV_N new keys through queue + apply, a reader thread running
    pthread_t th; assert(!pthread_create(&th, NULL, reader, NULL));
    while (atomic_load(&g_reads) < 1000) sched_yield();
    static vka_ctlenv_line p[VKA_CTLENV_N]; static int st[VKA_CTLENV_N];
    for (int r = 0; r < ROUNDS; r++) {
        atomic_store(&g_cur, r);
        for (int i = 0; i < VKA_CTLENV_N; i++) { char k[VKA_CTLENV_KEY]; snprintf(k, sizeof k, "T_CTLENV_K%d", r * VKA_CTLENV_N + i); assert(vka_ctlenv_queue(&g_tabs[r], k, i % 7 ? "1" : "") == 1); }
        int n = vka_ctlenv_apply(&g_tabs[r], p, st); assert(n == VKA_CTLENV_N);
        for (int i = 0; i < n; i++) {
            assert(st[i] == 1);
            if (old_order) { if (p[i].val[0]) setenv(p[i].key, p[i].val, 1); else unsetenv(p[i].key); }   // origin's vka_ctl.c apply
        }
    }
    atomic_store(&g_stop, 1); pthread_join(th, NULL);
}

static void test_reader_values(void) {
    vka_ctlenv_tab t = VKA_CTLENV_INIT; vka_ctlenv_strc c; memset(&c, 0, sizeof c); char b[32];
    static vka_ctlenv_line p[VKA_CTLENV_N + 1]; static int st[VKA_CTLENV_N + 1];
    // the start environment's value, before any line
    assert(vka_ctlenv_str(&c, 1, &t, "T_CTLENV_START") && !strcmp(c.v, "16:9"));
    assert(vka_ctlenv_get(&t, "T_CTLENV_START", b, sizeof b) == 1 && !strcmp(b, "16:9"));
    { vka_ctlenv_strc u; memset(&u, 0, sizeof u); assert(vka_ctlenv_str(&u, 1, &t, "T_CTLENV_NONE") == NULL); }   // unset: NULL
    // a live value: read once the generation moved, and not before (the cache holds while nothing changed)
    assert(vka_ctlenv_queue(&t, "T_CTLENV_START", "4:3") == 1);
    assert(!strcmp(vka_ctlenv_str(&c, 1, &t, "T_CTLENV_START"), "16:9"));   // queued, not applied
    assert(vka_ctlenv_apply(&t, p, st) == 1 && st[0] == 1);
    assert(!strcmp(vka_ctlenv_str(&c, 1, &t, "T_CTLENV_START"), "16:9"));   // applied, the generation not bumped yet: the cached value
    assert(!strcmp(vka_ctlenv_str(&c, 2, &t, "T_CTLENV_START"), "4:3"));
    assert(vka_ctlenv_get(&t, "T_CTLENV_START", b, sizeof b) == 1 && !strcmp(b, "4:3"));
    assert(!strcmp(getenv("T_CTLENV_START"), "16:9"));   // the environment keeps the start's
    // a second queued line for the key replaces the first
    assert(vka_ctlenv_queue(&t, "T_CTLENV_START", "21:9") == 1 && vka_ctlenv_queue(&t, "T_CTLENV_START", "5:4") == 1);
    assert(vka_ctlenv_apply(&t, p, st) == 1 && !strcmp(p[0].val, "5:4"));
    assert(!strcmp(vka_ctlenv_str(&c, 3, &t, "T_CTLENV_START"), "5:4"));
    // "env KEY=": unset for the readers, although the environment still has the start's value
    assert(vka_ctlenv_queue(&t, "T_CTLENV_START", "") == 1 && vka_ctlenv_apply(&t, p, st) == 1);
    assert(vka_ctlenv_str(&c, 4, &t, "T_CTLENV_START") == NULL && vka_ctlenv_get(&t, "T_CTLENV_START", b, sizeof b) == 0);
    assert(!strcmp(getenv("T_CTLENV_START"), "16:9"));
    // too long, a full queue, a full table
    char big[VKA_CTLENV_VAL + 1]; memset(big, 'x', VKA_CTLENV_VAL); big[VKA_CTLENV_VAL] = 0;
    assert(vka_ctlenv_queue(&t, "T_CTLENV_BIG", big) == -1 && vka_ctlenv_queue(&t, "", "1") == -1);
    for (int i = 0; i < VKA_CTLENV_N; i++) { char k[VKA_CTLENV_KEY]; snprintf(k, sizeof k, "T_CTLENV_Q%d", i); assert(vka_ctlenv_queue(&t, k, "1") == 1); }
    assert(vka_ctlenv_queue(&t, "T_CTLENV_QX", "1") == 0);   // dropped: the caller logs it (vka_ctl.c dm_gfx_ctl_env)
    assert(vka_ctlenv_queue(&t, "T_CTLENV_Q3", "2") == 1);   // a queued key still takes a new value
    int n = vka_ctlenv_apply(&t, p, st), ok = 0, dropped = 0;   // 1 key in the table already (T_CTLENV_START, cleared): 63 fit, 1 is dropped
    assert(n == VKA_CTLENV_N);
    for (int i = 0; i < n; i++) { ok += st[i] == 1; dropped += st[i] == 0; }
    assert(ok == VKA_CTLENV_N - 1 && dropped == 1 && st[VKA_CTLENV_N - 1] == 0);
    assert(vka_ctlenv_get(&t, "T_CTLENV_Q3", b, sizeof b) == 1 && !strcmp(b, "2"));
    assert(vka_ctlenv_get(&t, "T_CTLENV_Q63", b, sizeof b) == 0);   // the dropped one reads as the environment has it (unset)
}

int main(int argc, char **argv) {
    setenv("T_CTLENV_START", "16:9", 1);   // the launcher's start environment (before any thread)
    if (argc > 1 && !strcmp(argv[1], "--old")) { rounds(1); printf("old order: done without a report\n"); return 0; }
    test_reader_values();
    // 1. the frame boundary as it is: no environment change while the reader runs
    char **env0 = environ; int calls0 = atomic_load(&g_env_calls);
    rounds(0);
    assert(atomic_load(&g_env_calls) == calls0 && environ == env0);
    printf("t_android_ctlenv: %d lines applied beside a getenv reader (%lu reads): no setenv, environ unchanged\n", ROUNDS * VKA_CTLENV_N, (unsigned long)atomic_load(&g_reads));
    // 2. the old order in a child (a race: reported, not required)
    fflush(stdout);
    int pfd[2]; assert(!pipe(pfd));
    pid_t pid = fork();
    if (!pid) { close(pfd[0]); dup2(pfd[1], 2); close(pfd[1]); execl("/proc/self/exe", argv[0], "--old", (char *)NULL); _exit(127); }
    close(pfd[1]);
    static char rep[1 << 16]; size_t got = 0; ssize_t k;   // the child's stderr: the AddressSanitizer report (its first lines name the error and the reader)
    while ((k = read(pfd[0], rep + got, sizeof rep - 1 - got)) > 0) got += (size_t)k;
    rep[got] = 0; close(pfd[0]);
    int ws = 0; waitpid(pid, &ws, 0);
    // only a use-after-free read in the reader's walk of the environment counts (another failure of the child is said as such)
    // (by the reader thread, T1; not by function name: a loaded machine's symbolizer can time out and leave the frames as addresses)
    int uaf = strstr(rep, "AddressSanitizer: heap-use-after-free") && strstr(rep, "READ of size 8 at") && strstr(rep, "thread T1");
    printf("t_android_ctlenv: the old order (setenv / unsetenv at apply): %s\n",
           uaf ? "the reader read the freed environ array (AddressSanitizer: heap-use-after-free in its getenv walk)"
               : WIFEXITED(ws) && WEXITSTATUS(ws) == 0 ? "not caught in this run" : "the child failed without a use-after-free report");
    printf("t_android_ctlenv: OK\n");
    return 0;
}
