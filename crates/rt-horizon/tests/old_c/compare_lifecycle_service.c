// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/lifecycle.rs and libc_table.rs against the C they were ported from (services.h): the order in which a graceful exit stops the host, its fallback and
// SIGTERM, and the C library's functions the imports of a game go to. Built and run by tests/test_services_old_c.py.
#include "services.h"
#include <dlfcn.h>
#include <signal.h>
void *guest_sym(const char *name) { TRACE("<sym %s>", name); abort(); }   // no module is asked here
void dm_term_install(void);
#define dm_host_shutdown old_dm_host_shutdown
#define dm_term_install old_dm_term_install
#define pn_hz_count_flush old_count_flush   // the same function, traced
void dm_host_shutdown(const char *why);
void dm_term_install(void);
void dm_cheats_exit(void);   // host_os/cheats.rs on both sides
#include "../../../../archive/c-reference/engine/host/hle_lifecycle.c"
#undef dm_host_shutdown
#undef dm_term_install
#undef pn_hz_count_flush
void pn_hz_count_flush(void); void old_count_flush(void) { pn_hz_count_flush(); }
#undef PLAT_TABLE
#define PLAT_TABLE(name) __attribute__((used, section("oldhle")))
#define hle_ent old_hle_ent
#include "../../../../archive/c-reference/engine/host/hle_table.c"
#undef hle_ent
extern const old_hle_ent __start_oldhle[], __stop_oldhle[], pn_hle_libc[], __start_swhle[], __stop_swhle[];

static uint64_t clock_ns; static int asked_at_once; static void (*late)(void *), (*signalled)(void *);
uint64_t now_ns(void) { return clock_ns += 123456789; }
extern const hle_force_ent pn_hle_diag_force[6];   // the game's log, host_os/game_log.rs on both sides: its pending count is written first
static void game_says(const char *text) { ((void (*)(const void *, const char *, size_t))pn_hle_diag_force[0].fn)(NULL, text, strlen(text)); }
void plat_after_ns(uint64_t ns, void (*fn)(void *), void *ctx) { TRACE("<after %llu %d>", (unsigned long long)ns, ctx != NULL); late = fn; if (asked_at_once) { (is_rust ? dm_host_shutdown : old_dm_host_shutdown)("again"); late(ctx); } }
void plat_on_signal(int sig, void (*fn)(void *), void *ctx) { TRACE("<on %d %d>", sig == SIGTERM, ctx != NULL); signalled = fn; }
void dm_rec_finish(void) {}   // (nothing is recorded here: the Rust ends it itself)
void dm_audio_suspend(int on) { TRACE("<audio %d>", on); }
void dm_gfx_suspend(int on) { TRACE("<graphics %d>", on); }
static void ends(int rust, const void *arg) {
    int way = *(const int *)arg; is_rust = rust; asked_at_once = way == 1; game_says("a line"), game_says("a line"), game_says("a line");
    if (way == 2) { (rust ? dm_term_install : old_dm_term_install)(); signalled(NULL); }
    (rust ? dm_host_shutdown : old_dm_host_shutdown)("GPU hang");
    abort();   // (it does not return)
}
int main(void) {
    static const char *const says[] = {"received GPU hang: graceful exit", "[RED] graceful exit not done in 1.5 seconds", "received SIGTERM: graceful exit"};
    for (int way = 0; way < 3; way++) same_trace(says[way], ends, &way, says[way], 0);
    int n = (int)(__stop_oldhle - __start_oldhle), m = (int)(__stop_swhle - __start_swhle);   // host_os.rs has one more, getentropy
    if (n < 60 || m != n + 1 || &pn_hle_libc[0] < &__start_swhle[0]) { printf("%d functions in the old C, %d in Rust\n", n, m); return 1; }
    for (int i = 0; i < n; i++) {
        int k = 0; while (k < m && strcmp(__start_swhle[k].name, __start_oldhle[i].name)) k++;
        // (glibc's headers send strtol and its like to a C23 form under another name; the phone's do not)
        if (k == m || (__start_swhle[k].fn != __start_oldhle[i].fn && __start_swhle[k].fn != dlsym(RTLD_DEFAULT, __start_oldhle[i].name))) { printf("DIFF %s\n", __start_oldhle[i].name); failures++; }
    }
    return done("lifecycle and the C library's functions");
}
