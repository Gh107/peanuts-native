// SPDX-License-Identifier: GPL-3.0-only
// A service of crates/rt-horizon/src/host_os against the C it was ported from (archive/c-reference/engine/host), for the compare_*_service.c beside this file. Both sides get the same
// calls in a process of their own (same_trace.h) and the same stand-ins for the rest of the host, which trace what they are asked. The hooks are taken from the tables by the
// names a game imports. A stand-in a comparison does not bring stops it (host_os/stand_ins.rs). Built and run by tests/test_services_old_c.py.
#pragma once
#include "same_trace.h"
#include "hle.h"
#include "../include/pn_rt_env.h"

#ifdef __aarch64__   // the way into rt-scheduler's big stack, which this library does not hold either: straight to the hook, as from a stack that is not a game's
__asm__(".text\n.globl dm_bigstack_enter\ndm_bigstack_enter: br x16\n");
#endif
// (labels, not functions: a comparison may have the module's own declarations of them)
#ifdef __aarch64__
#define NOT_HERE_(name) __asm__(".text\n.weak " #name "\n" #name ": brk #1\n");
#else
#define NOT_HERE_(name) __asm__(".text\n.weak " #name "\n" #name ": ud2\n");
#endif
#define NOT_HERE(name) NOT_HERE_(name)
#ifndef OWN_COOP   // rt-multiplayer's node, which this library does not hold (compare_offline_service.c has a stand-in that answers)
NOT_HERE(coop_disc_set) NOT_HERE(coop_env_node) NOT_HERE(coop_ldn_add_accept_filter) NOT_HERE(coop_ldn_close_ap)
NOT_HERE(coop_ldn_close_station) NOT_HERE(coop_ldn_connect) NOT_HERE(coop_ldn_connect_private) NOT_HERE(coop_ldn_create_network)
NOT_HERE(coop_ldn_create_network_private) NOT_HERE(coop_ldn_destroy_network) NOT_HERE(coop_ldn_disconnect) NOT_HERE(coop_ldn_disconnect_reason)
NOT_HERE(coop_ldn_finalize) NOT_HERE(coop_ldn_initialize) NOT_HERE(coop_ldn_ipv4) NOT_HERE(coop_ldn_network_config)
NOT_HERE(coop_ldn_network_info) NOT_HERE(coop_ldn_open_ap) NOT_HERE(coop_ldn_open_station) NOT_HERE(coop_ldn_reject)
NOT_HERE(coop_ldn_scan) NOT_HERE(coop_ldn_security_parameter) NOT_HERE(coop_ldn_set_accept_policy) NOT_HERE(coop_ldn_set_advertise)
NOT_HERE(coop_ldn_state) NOT_HERE(coop_role) NOT_HERE(coop_room_snap) NOT_HERE(coop_vnet_bind)
NOT_HERE(coop_vnet_connect) NOT_HERE(coop_vnet_fcntl) NOT_HERE(coop_vnet_getsockname) NOT_HERE(coop_vnet_getsockopt)
NOT_HERE(coop_vnet_ioctl) NOT_HERE(coop_vnet_is) NOT_HERE(coop_vnet_recvfrom) NOT_HERE(coop_vnet_sendto)
NOT_HERE(coop_vnet_setsockopt) NOT_HERE(coop_vnet_socket) NOT_HERE(coop_vnet_close) NOT_HERE(coop_vnet_getpeername)
NOT_HERE(coop_vnet_poll)
#endif
#ifndef OWN_SCHED   // rt-scheduler's, which this library does not hold either
NOT_HERE(pn_sched_latency_slip)
#endif
#ifndef OWN_POLL   // those of the controllers
NOT_HERE(pn_sched_latency_on) NOT_HERE(pn_sched_latency_poll) NOT_HERE(pn_sched_latency_pad)
#endif
#ifndef OWN_PHONE   // rt-gpu-hal's, and Android's sensors
NOT_HERE(pn_hal_os_trim)
NOT_HERE(ALooper_pollOnce) NOT_HERE(ALooper_prepare) NOT_HERE(ALooper_wake) NOT_HERE(ASensorEventQueue_disableSensor) NOT_HERE(ASensorEventQueue_getEvents)
NOT_HERE(ASensorEventQueue_registerSensor) NOT_HERE(ASensorManager_createEventQueue) NOT_HERE(ASensorManager_destroyEventQueue) NOT_HERE(ASensorManager_getDefaultSensor) NOT_HERE(ASensorManager_getInstanceForPackage)
#endif
#ifndef OWN_RATES   // rt-scheduler's of the frame rate, rt-memory's, and the C host's
NOT_HERE(pn_sched_latency_limit) NOT_HERE(pn_sched_limit_next)
NOT_HERE(pn_sched_rate_chosen) NOT_HERE(pn_sched_rate_held) NOT_HERE(pn_sched_rate_limit)
NOT_HERE(pn_mem_fb_find_sim_time) NOT_HERE(pn_mem_fb_set_tick)
__attribute__((weak)) void gate_obs_set(int id, void (*fn)(uint64_t *regs, int param)) { (void)id; (void)fn; }   // pn_hz_app_profile's, of the frame rate's gate
#endif

typedef struct { const char *name; void *fn; const char *why; int nothing; } old_hook;
static old_hook old_hooks[256]; static int old_count;
#undef HLE_FORCE
#undef HLE_FORCE_BIG
#define OLD_HOOK(mangled, why, ret, cname, ...) static ret cname(__VA_ARGS__); \
    __attribute__((constructor)) static void enter_##cname(void) { old_hooks[old_count++] = (old_hook){mangled, (void *)cname, why, !strcmp(#ret, "void")}; } static ret cname(__VA_ARGS__)
#define HLE_FORCE OLD_HOOK
#define HLE_FORCE_BIG OLD_HOOK
// glibc writes a null %p as (nil), the phone's C library and Rust as 0x0
#undef LOG
#define LOG(fmt, ...) do { char *line_, *nil_; if (asprintf(&line_, "[dm] " fmt "\n", ##__VA_ARGS__) < 0) abort(); \
    while ((nil_ = strstr(line_, "(nil)"))) { memcpy(nil_, "0x0", 3); memmove(nil_ + 3, nil_ + 5, strlen(nil_ + 5) + 1); } fputs(line_, stderr); free(line_); } while (0)

static int is_rust; static const hle_force_ent *rust_table;
static void *hook(const char *name) {
    void *hit = NULL;
    for (int i = 0; i < old_count; i++) if (!strcmp(old_hooks[i].name, name)) hit = is_rust ? rust_table[i].fn : old_hooks[i].fn;
    if (!hit) { TRACE("%s is not registered\n", name); abort(); }
    return hit;
}
// The same names with the same reasons, in the same order, and no more of them
static void same_table(const hle_force_ent *table, size_t bytes) {
    rust_table = table;
    if (old_count != (int)(bytes / sizeof *table)) { printf("%d hooks in the old C, %zu in Rust\n", old_count, bytes / sizeof *table); exit(1); }
    for (int i = 0; i < old_count; i++)
        if (strcmp(old_hooks[i].name, table[i].name) || strcmp(old_hooks[i].why, table[i].why)) { printf("DIFF hook %d: %s (%s), not %s (%s)\n", i, table[i].name, table[i].why, old_hooks[i].name, old_hooks[i].why); failures++; }
}
// The same when the C file's hooks are in several tables now: every name once, with its reason, in any order
typedef struct { const hle_force_ent *at; size_t bytes; } force_table;
static void same_tables(const force_table *tables, int n) {
    static hle_force_ent found[256]; int all = 0;
    for (int t = 0; t < n; t++) all += (int)(tables[t].bytes / sizeof *found);
    for (int i = 0; i < old_count; i++)
        for (int t = 0; t < n; t++) for (size_t k = 0; k < tables[t].bytes / sizeof *found; k++) if (!strcmp(tables[t].at[k].name, old_hooks[i].name)) found[i] = tables[t].at[k];
    for (int i = 0; i < old_count; i++) if (!found[i].name) { printf("%s is in no table\n", old_hooks[i].name); exit(1); }
    same_table(found, (size_t)all * sizeof *found);
}
#define TABLE(t) {t, sizeof t}
static void dump(const char *what, const void *p, size_t n) { TRACE("%s", what); for (size_t i = 0; i < n; i++) TRACE(" %02x", ((const uint8_t *)p)[i]); TRACE("\n"); }
static void env(const char *name, const char *value) { if (value) setenv(name, value, 1); else unsetenv(name); pn_env_refresh(); }
#define R(n) ((int)(rnd() % (unsigned)(n)))
#define PICK(list) (list)[R(sizeof(list) / sizeof *(list))]
// What must hold on both sides, whatever the other does
#define CHECK(c, ...) do { if (!(c)) { TRACE("FAIL line %d: ", __LINE__); TRACE(__VA_ARGS__); TRACE("\n"); _exit(3); } } while (0)
static int done(const char *what) { if (!failures) printf("%s: %d hooks, %ld bytes of traces the same\n", what, old_count, traced_bytes); return failures != 0; }
