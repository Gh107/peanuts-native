// The host side of local wireless over IP (hle_coop.h): the one co-op node of the process and the glue the nn::ldn / nn::socket hooks share.
#include "hle.h"
#include "../include/pn_rt_env.h"
#include "dm.h"
#include "hle_coop.h"
#include "../include/pn_multiplayer.h"
#include "../peanuts/peanuts_local.h"
#include <pthread.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#if NX_COOP_VENDOR
void dm_guest_sleep_ns(int64_t ns);   // hle_thread.c

static _Atomic uint64_t g_ldn_binding;
static coop_node *g_node;
static pthread_once_t g_node_once = PTHREAD_ONCE_INIT;
static _Atomic(coop_node *) g_node_made;   // the node once node_make has run, for readers that must not make it (dm_coop_node_made)
void dm_coop_set_event(void *ev) { atomic_store(&g_ldn_binding, ev ? hle_system_event_binding(ev) : 0); }
// run logs hide device addresses (pn_local_ipv4_at); written straight to stderr to spare guest stack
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
static void c_sleep(void *u, int64_t ns) { (void)u; dm_guest_sleep_ns(ns); }
static void c_state(void *u, int st) { (void)u; (void)st; uint64_t binding = atomic_load(&g_ldn_binding); if (binding) hle_signal_system_event_binding(binding); }
static const char *c_build(void *u) { (void)u; return dm_main_build(); }
// DM_COOP_MODS=<16 hex digits> fingerprints active gameplay mods/cheats; peers refuse a mismatch.
static uint64_t c_mods(void *u, char *what, size_t n) {
    (void)u; const char *e = pn_env_get("DM_COOP_MODS");
    uint64_t v = e && strlen(e) == 16 && strspn(e, "0123456789abcdefABCDEF") == 16 ? strtoull(e, NULL, 16) : 0;
    if (what && n) snprintf(what, n, "%s", v ? "DM_COOP_MODS" : "");
    return v;
}
// DM_COOP unset/empty/off/0: no node and no log line. Never echoes the value.
static void node_make(void) {
    const char *e = pn_env_get("DM_COOP");
    if (!e || !*e || !strcmp(e, "off") || !strcmp(e, "0")) return;
    coop_hooks h; memset(&h, 0, sizeof h);
    h.log = c_log; h.sleep_ns = c_sleep; h.on_state = c_state; h.build = c_build; h.mods = c_mods;
    g_node = coop_env_node(&h);
    atomic_store(&g_node_made, g_node);   // dm_coop_node_made
    if (g_node) LOG("coop: co-op node up (DM_COOP set), main build %.16s", dm_main_build());
    else LOG("[RED] coop: DM_COOP is set but not valid (auto[:port] | join:<IPv4>[:port] | host:<port>): no co-op node, local wireless stays off");
}
coop_node *dm_coop_node(void) { pthread_once(&g_node_once, node_make); return g_node; }
// Returns the node if already created, else NULL; never creates it (app-side readers must not trigger pthread_once).
coop_node *dm_coop_node_made(void) { return atomic_load(&g_node_made); }
int dm_coop_room_snap(PnLocalRoomSnap *s) { coop_node *n = dm_coop_node_made(); if (!n) return 0; if (s) coop_room_snap(n, s); return 1; }
uint32_t dm_coop_room_reject(uint32_t ip) { coop_node *n = dm_coop_node_made(); return n ? coop_ldn_reject(n, ip) : COOP_LDN_DEVICE_DISABLED; }
int dm_coop_room_disc_set(const char *const *names, const uint32_t *ips, const uint16_t *ports, int count) { coop_node *n = dm_coop_node_made(); return n ? coop_disc_set(n, names, ips, ports, count) : -1; }
int dm_coop_has_node(void) { return dm_coop_node() != NULL; }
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
// FreeBSD socket errnos (coop.h) -> Linux/Horizon numbers (35..65).
static int bsd_to_linux(int e) {
    static const unsigned char lx[31] = {11, 115, 114, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 40, 36, 112, 113};
    return e >= 35 && e <= 65 ? lx[e - 35] : e;
}
int dm_coop_ret(int64_t r) { if (r < 0) { dm_sk_seterr(bsd_to_linux((int)-r)); return -1; } return (int)r; }
// Logs a call only when its return value changes, at most 16 times per call.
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
#else
int dm_coop_active_play(void) { return 0; }
int dm_coop_room_snap(PnLocalRoomSnap *s) { (void)s; return 0; }
uint32_t dm_coop_room_reject(uint32_t ip) { (void)ip; return COOP_LDN_DEVICE_DISABLED; }
int dm_coop_room_disc_set(const char *const *names, const uint32_t *ips, const uint16_t *ports, int count) { (void)names; (void)ips; (void)ports; (void)count; return -1; }
int dm_coop_has_node(void) { return 0; }
#endif
