// Exercise the real HLE and stub indexes (rt-horizon host_os/imports.rs) and the forced-takeover index (loader.c) with synthetic tables (plat_table); no game files required.
#include "../hle.h"
#include "../../include/pn_horizon.h"
#include <assert.h>
#include <signal.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>

static hle_ent entries[4];
static hle_force_ent forces[3];
static int have_sections;
const void *plat_table(const char *sect, unsigned long *size) {
    *size = 0;
    if (!have_sections) return NULL;
    if (!strcmp(sect, "swhle")) { *size = sizeof entries; return (uint8_t *)entries; }
    assert(!strcmp(sect, "swforce")); *size = sizeof forces; return (uint8_t *)forces;
}
#include "../loader.c"

struct dm_flags g_flag;
enum { MAX_STUB = 4096 };   // entry.S
uint64_t unimpl_stubs[MAX_STUB];
uint64_t now_ns(void) { return 0; }
uint64_t guest_ns(void) { return 0; }
uint64_t guest_ticks_given(void) { return 0; }
void guest_clock_read_wait(void) {}
uint64_t g_t0_ns;
int svc_nro_deactivate(module_t *m) { m->loaded = 0; return 1; }   // no memory mappings in this fixture
void thr_svc_enter(uint64_t *r, uint64_t a) { (void)r; (void)a; }
void thr_svc_leave(void) {}
void dm_spin_wait(uint64_t r, uint64_t a) { (void)r; (void)a; }
void dm_guest_suspend_wait(void) {}
void pn_clock_poll(uint64_t s, uint64_t *r, int v, uint64_t p) { (void)s; (void)r; (void)v; (void)p; }
uint64_t svc_dispatch(int n, uint64_t *r, uint64_t a) { (void)n; (void)r; (void)a; return 0; }
// DM_HLECOUNT is on, so that each resolution shows in its file: what an import resolves to is a stub with the function at 0x20, and a row says its kind and name
static uint64_t counted(const void *stub) { uint64_t fn; memcpy(&fn, (const char *)stub + 0x20, 8); return fn; }

// Failures run in a child, so duplicate rejection and the hard stub limit are checked without killing the suite.
static void expect_abort(int duplicate) {
    pid_t pid = fork(); assert(pid >= 0);
    if (!pid) {
        struct rlimit lim = {0, 0}; setrlimit(RLIMIT_CORE, &lim);
        freopen("/dev/null", "w", stderr);
        if (duplicate) { forces[2] = forces[0]; force_init(); }
        else resolve_import(NULL, "one_more_missing_symbol");
        _exit(0);
    }
    int status; assert(waitpid(pid, &status, 0) == pid);
    assert(WIFSIGNALED(status) && WTERMSIG(status) == SIGABRT);
}

int main(void) {
    char line[64], want[64]; FILE *f = tmpfile(); assert(f); snprintf(line, sizeof line, "/proc/self/fd/%d", fileno(f)); setenv("DM_HLECOUNT", line, 1);
    // Empty/missing sections must still give misses after lazy initialization, which happens once: in a child
    pid_t pid = fork(); assert(pid >= 0);
    if (!pid) {
        assert(!hle_implements("absent")); assert(!hle_implements("absent"));
        force_init(); assert(!force_lookup("absent")); _exit(0);
    }
    int status; assert(waitpid(pid, &status, 0) == pid && WIFEXITED(status) && !WEXITSTATUS(status));

    // Three different names in the same initial bucket (of the forced index) exercise probing and a duplicate behind a collision.
    char names[3][32]; unsigned found = 0;
    for (unsigned i = 0; found < 3; i++) {
        char candidate[32]; snprintf(candidate, sizeof candidate, "symbol_%u", i);
        if ((sym_hash(candidate) & 15) == 15) strcpy(names[found++], candidate);
    }
    int values[4], forced[3];
    entries[0] = (hle_ent){names[0], &values[0]};
    entries[1] = (hle_ent){names[1], &values[1]};
    entries[2] = (hle_ent){names[1], &values[2]};
    entries[3] = (hle_ent){names[2], &values[3]};
    for (unsigned i = 0; i < 3; i++) forces[i] = (hle_force_ent){names[i], &forced[i], "test"};
    have_sections = 1; force_init();
    for (unsigned i = 0; i < 3; i++) {
        assert(hle_implements(names[i]));
        assert(counted((void *)resolve_import(NULL, names[i])) == (uint64_t)&values[i == 2 ? 3 : i]);
        assert(counted(force_lookup(names[i])) == (uint64_t)&forced[i]);
        assert(g_force_hits[i] == 1);
    }
    assert(!hle_implements("absent") && !force_lookup("absent"));
    assert(counted(force_lookup(names[0])) == (uint64_t)&forced[0] && g_force_hits[0] == 2);
    expect_abort(1);

    // Fill through every growth boundary, then query in reverse using different pointers to the same names.
    static char missing[MAX_STUB][32];
    for (unsigned i = 0; i < MAX_STUB; i++) {
        snprintf(missing[i], sizeof missing[i], "missing_%u", i);
        assert(counted((void *)resolve_import(NULL, missing[i])) == (uint64_t)&unimpl_stubs[i]);
    }
    for (unsigned i = MAX_STUB; i-- > 0;) {
        char copy[32]; strcpy(copy, missing[i]);
        assert(counted((void *)resolve_import(NULL, copy)) == (uint64_t)&unimpl_stubs[i]);
    }
    expect_abort(0);
    pn_hz_count_flush(); assert(fgets(line, sizeof line, f));
    for (unsigned i = 0; i < 6 + MAX_STUB; i++) {
        snprintf(want, sizeof want, "%s\t%s\t0\n", i >= 6 ? "STUB" : i & 1 ? "FORCE" : "HLE", i >= 6 ? missing[i - 6] : names[i / 2]);
        assert(fgets(line, sizeof line, f) && !strcmp(line, want));
    }
    assert(!fgets(line, sizeof line, f));
    puts("Symbol indexes: collisions, duplicate precedence/rejection, misses, wrappers and 4096 reusable stubs: OK");
    return 0;
}
