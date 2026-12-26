// SPDX-License-Identifier: GPL-3.0-only
// The thread classes of engine/host/hle_thread.c and the recording thread's priority of engine/gfx/vk_android/vka_exec.c as they were in C, the settings and the system's
// answers as arguments. compare_thread_sched.c checks crates/rt-scheduler/src/thread_sched.rs against them.
#pragma once
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
enum { PLAT_QOS_UTILITY = 0x11, PLAT_QOS_USER_INITIATED = 0x19, PLAT_QOS_USER_INTERACTIVE = 0x21 };
static int g_qos_map, g_qos_e1 = 44, g_qos_e2 = 59;
static void old_map_init(const char *e, const char *d) {
    g_qos_map = e && atoi(e);
    if (d) sscanf(d, "%d,%d", &g_qos_e1, &g_qos_e2);
}
static uint32_t old_prio_qos(int prio) {
    if (!g_qos_map) return PLAT_QOS_USER_INTERACTIVE;
    return prio <= g_qos_e1 ? PLAT_QOS_USER_INTERACTIVE : prio <= g_qos_e2 ? PLAT_QOS_USER_INITIATED : PLAT_QOS_UTILITY;
}
static int old_lends(uint32_t waiter, uint32_t owner) { return g_qos_map && waiter > owner; }
typedef struct { int tid, orig, cur; } old_nice;
static int old_replay_nice(old_nice *s, int t, int p, int err, int want, int *set) {   // 1: setpriority(*set)
    if (t != s->tid) { s->tid = t; s->orig = err ? 0 : p; s->cur = 1000; }
    if (want < -20 || want > 19) want = -8;
    if (want == s->cur) return 0;
    *set = want ? want : s->orig;
    s->cur = want;
    return 1;
}
