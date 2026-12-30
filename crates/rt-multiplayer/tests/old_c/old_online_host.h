// SPDX-License-Identifier: GPL-3.0-only
// Forced in ahead of the archived pn_net.c and pn_ssl.c (archive/c-reference/engine/peanuts/net) for compare_online_host.c: the rules they call by their C names, and hooks that are
// registered as they are. On the phone PN_FORCE_BIG registers a stub that goes to the thread's big host stack.
#pragma once
#include "online_rules.h"
#include "pn_net.h"   // the archived one
#include <arpa/inet.h>
#include <sys/socket.h>
#undef PLAT_TABLE   // gcc for x86 puts 24 bytes on 16-byte boundaries, and the table would have gaps
#define PLAT_TABLE(name) __attribute__((used, aligned(8), section(#name)))
#undef PN_FORCE_BIG
#define PN_FORCE_BIG(mangled, why, ret, cname, ...)                                                     \
    static ret cname(__VA_ARGS__) __attribute__((used, noinline));                                     \
    __asm__(".globl " #cname "_bs\n.set " #cname "_bs, " #cname "\n");   /* the name pn_ssl.c's BOTH registers */ \
    PLAT_TABLE(pnforce) static const hle_force_ent pn_force_##cname = {mangled, (void *)cname, why};    \
    static ret cname(__VA_ARGS__)
static inline uint32_t pn_mp_onet_hash(const char *s) { uint32_t h = 2166136261u; while (*s) h = (h ^ (uint8_t)*s++) * 16777619u; return h; }   // the table's; Rust has a map
