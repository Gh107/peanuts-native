// The host side of local wireless over IP (hle_coop.h): the one co-op node of the process and the glue the nn::ldn / nn::socket hooks share.
#include "hle.h"
#include "../include/pn_rt_env.h"
#include "dm.h"
#include "hle_coop.h"
#include "../peanuts/peanuts_local.h"   // PEANUTS: pn_local_ipv4_at, the devices' own addresses out of the co-op log lines
#include <pthread.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#if NX_COOP_VENDOR
void dm_guest_sleep_ns(int64_t ns);   // hle_thread.c

static _Atomic uint64_t g_ldn_binding;
static coop_node *g_node;
static pthread_once_t g_node_once = PTHREAD_ONCE_INIT;
static _Atomic(coop_node *) g_node_made;   // PEANUTS: the node once node_make has run, for readers that must not make it (dm_coop_node_made)
void dm_coop_set_event(void *ev) { atomic_store(&g_ldn_binding, ev ? hle_system_event_binding(ev) : 0); }
// PEANUTS begin: run logs are shared on issues, so the devices' own network addresses do not go into them (pn_local_ipv4_at); written in pieces as LOG
// writes a line (dm.h), with no buffer of its own: the module's line already takes 640 bytes of a guest thread's stack (coop_logf)
static void c_log(void *u, const char *line) {
    (void)u;
    flockfile(stderr);
    int red = !strncmp(line, "[RED] ", 6);   // a red line stays one: [RED] first, as every red line
    fputs(red ? "[dm] [RED] coop: " : "[dm] coop: ", stderr);
    if (red) line += 6;
    for (const char *p = line; *p;) {
        size_t n = pn_local_ipv4_at(line, p);
        if (n) { fputs("<lan>", stderr); p += n; } else fputc(*p++, stderr);
    }
    fputc('\n', stderr);
    funlockfile(stderr);
}
// PEANUTS end
static void c_sleep(void *u, int64_t ns) { (void)u; dm_guest_sleep_ns(ns); }
static void c_state(void *u, int st) { (void)u; (void)st; uint64_t binding = atomic_load(&g_ldn_binding); if (binding) hle_signal_system_event_binding(binding); }   // PEANUTS: no log line, the module logs its state changes (cldn_set_state)
static const char *c_build(void *u) { (void)u; return dm_main_build(); }
// PEANUTS(upstream-candidate): the gameplay mods of this start as the launcher fingerprints them (DM_COOP_MODS=<16 hex digits>: its RomFS mods, code mods and cheats); 0, "none",
// when the line is missing or not 16 hex digits. Peers compare it at the join and refuse another value
static uint64_t c_mods(void *u, char *what, size_t n) {
    (void)u; const char *e = pn_env_get("DM_COOP_MODS");
    uint64_t v = e && strlen(e) == 16 && strspn(e, "0123456789abcdefABCDEF") == 16 ? strtoull(e, NULL, 16) : 0;
    if (what && n) snprintf(what, n, "%s", v ? "DM_COOP_MODS" : "");
    return v;
}

// DM_COOP unset, empty, "off" or "0": no node and no log line, so a run without it is the run it was before. The adapter does not echo the value; the dependency's diagnostics can contain addresses and room codes, so redact logs before sharing
static void node_make(void) {
    const char *e = pn_env_get("DM_COOP");
    if (!e || !*e || !strcmp(e, "off") || !strcmp(e, "0")) return;
    coop_hooks h; memset(&h, 0, sizeof h);
    h.log = c_log; h.sleep_ns = c_sleep; h.on_state = c_state; h.build = c_build; h.mods = c_mods;
    g_node = coop_env_node(&h);
    atomic_store(&g_node_made, g_node);   // PEANUTS: dm_coop_node_made
    if (g_node) LOG("coop: co-op node up (DM_COOP set), main build %.16s", dm_main_build());
    else LOG("[RED] coop: DM_COOP is set but not valid (auto[:port] | join:<IPv4>[:port] | host:<port>): no co-op node, local wireless stays off");
}
coop_node *dm_coop_node(void) { pthread_once(&g_node_once, node_make); return g_node; }
// PEANUTS: the node if the host has made it, else NULL, and never makes it: a reader from the app's side (engine/peanuts/peanuts_local.c) may ask before the
// start's environment holds DM_COOP, and dm_coop_node's pthread_once would then settle on "no node" for the whole run
coop_node *dm_coop_node_made(void) { return atomic_load(&g_node_made); }
// Returns 1 only when an actual local multiplayer room/peers are active or co-op mode is explicit (host/join), not while waiting idle in DM_COOP=auto.
int dm_coop_active_play(void) {
    coop_node *n = dm_coop_node_made();
    if (!n) return 0;
    int role = coop_role(n);
    if (role == COOP_ROLE_HOST || role == COOP_ROLE_JOIN) return 1;
    int st = coop_ldn_state(n);
    return st == COOP_LS_AP_CREATED || st == COOP_LS_STATION_CONNECTED;
}
int dm_coop_vfd(int fd) { coop_node *n = dm_coop_node(); return n && fd >= COOP_FD_BASE && coop_vnet_is(n, fd); }
// PEANUTS(upstream-candidate) begin: the module numbers socket errors as FreeBSD does (coop.h), the game reads them as Horizon numbers them, as Linux does (hle_net.c SK_ENETDOWN).
// 1..34 are the same in both; FreeBSD's socket range 35..65 (EAGAIN .. EHOSTUNREACH) becomes Linux's, so an empty nonblocking receive is 11, not 35 (Linux's EDEADLK)
static int bsd_to_linux(int e) {
    static const unsigned char lx[31] = {11, 115, 114, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 40, 36, 112, 113};
    return e >= 35 && e <= 65 ? lx[e - 35] : e;
}
int dm_coop_ret(int64_t r) { if (r < 0) { dm_sk_seterr(bsd_to_linux((int)-r)); return -1; } return (int)r; }
// PEANUTS(upstream-candidate) end

// PEANUTS begin: a call is logged when its answer differs from that call's last one, at most 16 times; a game asks GetState every frame, and while it
// looks for rooms (Mario Kart 8 Deluxe) the answer changes several times a second: one call must not use up the lines of the calls that matter
void dm_coop_trace(const char *fn, int64_t r) {
    static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
    static const char *seen_fn[64]; static int64_t seen_r[64]; static int lines[64];
    if (!dm_coop_node()) return;
    pthread_mutex_lock(&mu);
    int i = 0;
    while (i < 64 && seen_fn[i] && seen_fn[i] != fn) i++;
    int log = i < 64 && !(seen_fn[i] == fn && seen_r[i] == r) && lines[i] < 16;
    if (i < 64) { seen_fn[i] = fn; seen_r[i] = r; lines[i] += log; }
    pthread_mutex_unlock(&mu);
    if (log) LOG("coop: %s -> %#llx", fn, (unsigned long long)r);
}
// PEANUTS end
#else
int dm_coop_active_play(void) { return 0; }
#endif
