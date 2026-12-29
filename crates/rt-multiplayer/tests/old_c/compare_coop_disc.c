// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/coop_disc.rs against the C it was ported from (old_coop_disc.h): identical TXT parsing and encoding,
// host LAN address ranking, subnet picking, candidate assembly, instance name checks and IPv4 list formatting.
#include <limits.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include "old_coop_disc.h"
#include "pn_multiplayer.h"

_Static_assert(sizeof(PnCoopAddr) == sizeof(old_caddr) && offsetof(PnCoopAddr, ip) == offsetof(old_caddr, ip) &&
               offsetof(PnCoopAddr, mask) == offsetof(old_caddr, mask) && offsetof(PnCoopAddr, is_public) == offsetof(old_caddr, is_public),
               "PnCoopAddr layout matches old_caddr");
_Static_assert(sizeof(PnCoopDiscTxt) == sizeof(old_cdisc_txt) && offsetof(PnCoopDiscTxt, proto) == offsetof(old_cdisc_txt, proto) &&
               offsetof(PnCoopDiscTxt, build) == offsetof(old_cdisc_txt, build) && offsetof(PnCoopDiscTxt, mods) == offsetof(old_cdisc_txt, mods) &&
               offsetof(PnCoopDiscTxt, txt_ip) == offsetof(old_cdisc_txt, txt_ip) && offsetof(PnCoopDiscTxt, txt_x) == offsetof(old_cdisc_txt, txt_x) &&
               offsetof(PnCoopDiscTxt, txt_nx) == offsetof(old_cdisc_txt, txt_nx) && offsetof(PnCoopDiscTxt, has_txt) == offsetof(old_cdisc_txt, has_txt),
               "PnCoopDiscTxt layout matches old_cdisc_txt");

static uint64_t rs = 0x9E3779B97F4A7C15ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs; }
static long nf, parsed_ok, parsed_bad, made_cnt, ranked_cnt, cand_cnt, promoted_cnt, unpromoted_cnt, names_ok, names_bad, lists_cnt;
#define CHECK(c, ...) do { if (!(c) && nf++ < 12) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static uint32_t sample_ip(void) {
    static const uint32_t bases[] = {
        0x00000000u, 0x00010203u, 0xFFFFFFFFu, 0xE00000FBu, 0xEFFFFFFFu, 0xF0000001u,
        0x7F000001u, 0x7F010203u, 0x0A000000u, 0xAC100000u, 0xAC1F0000u, 0xAC0F0000u,
        0xAC200000u, 0xC0A80000u, 0xA9FE0000u, 0x08080808u, 0x64400000u
    };
    uint32_t base = bases[rnd() % (sizeof bases / sizeof bases[0])];
    if (base == 0 || base == 0xFFFFFFFFu) return base;
    return (base & 0xFFFF0000u) | (uint32_t)(rnd() & 0xFFFFu);
}

static uint32_t sample_mask(void) {
    static const uint32_t masks[] = {0u, 0xFF000000u, 0xFFF00000u, 0xFFFF0000u, 0xFFFFFF00u, 0xFFFFFF80u, 0xFFFFFFFFu};
    return masks[rnd() % (sizeof masks / sizeof masks[0])];
}

static void compare_txt(const uint8_t *buf, size_t len, const char *label) {
    old_cdisc_txt a; PnCoopDiscTxt b;
    memset(&a, 0x5A, sizeof a); memset(&b, 0x5A, sizeof b);
    int ra = old_cdisc_txt_parse(buf, len, &a);
    int rb = pn_coop_disc_txt_parse(buf, len, &b);
    CHECK(ra == rb && a.has_txt == b.has_txt, "%s: ret C=%d Rust=%d", label, ra, rb);
    if (ra) {
        parsed_ok++;
        CHECK(a.proto == b.proto && a.mods == b.mods && a.txt_ip == b.txt_ip && a.txt_nx == b.txt_nx && !strcmp(a.build, b.build),
              "%s: fields differ (proto %d/%d, mods %llx/%llx, ip %08x/%08x, nx %d/%d, build '%s'/'%s')",
              label, a.proto, b.proto, (unsigned long long)a.mods, (unsigned long long)b.mods, a.txt_ip, b.txt_ip, a.txt_nx, b.txt_nx, a.build, b.build);
        for (int i = 0; i < a.txt_nx; i++)
            CHECK(a.txt_x[i] == b.txt_x[i], "%s: txt_x[%d] %08x vs %08x", label, i, a.txt_x[i], b.txt_x[i]);
    } else {
        parsed_bad++;
        CHECK(b.has_txt == 0 && b.proto == 0 && b.build[0] == 0 && b.mods == 0 && b.txt_ip == 0 && b.txt_nx == 0,
              "%s: failed parse did not clear output", label);
    }
}

static void test_txt_parse_and_make(void) {
    static const char hex[] = "0123456789abcdefABCDEF";
    // Structured valid & mutated TXT records
    for (long r = 0; r < 8000; r++) {
        uint8_t buf[1400]; size_t at = 0;
        char kv[120];
        int drop = (int)(rnd() % 12);
        if (drop != 0) {
            int p = (rnd() % 8 == 0) ? (int)(rnd() % 70000) : (int)(1 + rnd() % 65535);
            if (rnd() % 20 == 0) snprintf(kv, sizeof kv, "p=000%u", (unsigned)(rnd() % 99));
            else if (rnd() % 25 == 0) snprintf(kv, sizeof kv, "p=12a");
            else snprintf(kv, sizeof kv, "p=%d", p);
            at = old_txt_put(buf, sizeof buf, at, kv);
        }
        if (drop != 1) {
            if (rnd() % 4 == 0) strcpy(kv, "b=-");
            else {
                size_t bl = (rnd() % 10 == 0) ? (size_t)(rnd() % 20) : 16;
                kv[0] = 'b'; kv[1] = '=';
                for (size_t i = 0; i < bl; i++) kv[2 + i] = (rnd() % 40 == 0) ? 'g' : hex[rnd() % (sizeof hex - 1)];
                kv[2 + bl] = 0;
            }
            at = old_txt_put(buf, sizeof buf, at, kv);
        }
        if (drop != 2) {
            size_t ml = (rnd() % 12 == 0) ? (size_t)(rnd() % 20) : 16;
            kv[0] = 'm'; kv[1] = '=';
            for (size_t i = 0; i < ml; i++) kv[2 + i] = (rnd() % 40 == 0) ? 'z' : hex[rnd() % (sizeof hex - 1)];
            kv[2 + ml] = 0;
            at = old_txt_put(buf, sizeof buf, at, kv);
        }
        if (rnd() % 2 == 0) {
            uint32_t ip = sample_ip();
            if (rnd() % 15 == 0) snprintf(kv, sizeof kv, "a=256.0.0.1");
            else if (rnd() % 15 == 0) snprintf(kv, sizeof kv, "a=01.002.003.004");
            else if (rnd() % 15 == 0) snprintf(kv, sizeof kv, "a=1.2.3.4.");
            else snprintf(kv, sizeof kv, "a=%u.%u.%u.%u", ip >> 24, ip >> 16 & 0xFF, ip >> 8 & 0xFF, ip & 0xFF);
            at = old_txt_put(buf, sizeof buf, at, kv);
        }
        if (rnd() % 2 == 0) {
            int nx = (int)(rnd() % 5);
            if (nx == 0) strcpy(kv, "x=");
            else {
                uint32_t xs[4];
                for (int i = 0; i < nx; i++) xs[i] = sample_ip();
                memcpy(kv, "x=", 2);
                int l = old_addr_list(kv + 2, sizeof kv - 3, xs, nx);
                if (rnd() % 15 == 0) { kv[2 + l] = ','; kv[3 + l] = 0; }
            }
            at = old_txt_put(buf, sizeof buf, at, kv);
        }
        if (rnd() % 3 == 0) at = old_txt_put(buf, sizeof buf, at, "z=unknown_future");
        if (rnd() % 3 == 0) at = old_txt_put(buf, sizeof buf, at, "noequals");
        if (rnd() % 10 == 0 && at > 0) at--;   // truncated tail
        compare_txt(buf, at, "structured");
    }

    // Oversized (>1300), empty, NULL, and random fuzz bytes
    uint8_t big[1310];
    size_t at = old_txt_put(big, sizeof big, 0, "p=2");
    at = old_txt_put(big, sizeof big, at, "b=-");
    at = old_txt_put(big, sizeof big, at, "m=0000000000000000");
    while (at <= 1300) at = old_txt_put(big, sizeof big, at, "z=1234567890");
    compare_txt(big, at, "oversized");
    compare_txt(big, 0, "empty");
    compare_txt(NULL, 0, "null");
    for (int r = 0; r < 2000; r++) {
        uint8_t fuzz[128]; size_t n = rnd() % sizeof fuzz;
        for (size_t i = 0; i < n; i++) fuzz[i] = (uint8_t)rnd();
        compare_txt(fuzz, n, "fuzz");
    }

    // txt_put parity across lengths and caps
    for (int r = 0; r < 2000; r++) {
        char kv[270]; size_t l = rnd() % 265;
        for (size_t i = 0; i < l; i++) kv[i] = (char)('a' + (i % 26));
        kv[l] = 0;
        size_t cap = rnd() % 300, pos = rnd() % (cap + 5);
        uint8_t a[300], b[300];
        memset(a, 0xCC, sizeof a); memset(b, 0xCC, sizeof b);
        size_t ra = old_txt_put(a, cap, pos, kv);
        size_t rb = pn_coop_disc_txt_put(b, cap, pos, kv);
        CHECK(ra == rb && !memcmp(a, b, sizeof a), "txt_put l=%zu cap=%zu pos=%zu: C=%zu Rust=%zu", l, cap, pos, ra, rb);
    }

    // txt_make parity across caps, builds (NULL, empty, 16-hex, >80 chars), protos, mods, nip 0..6
    char long_build[100];
    memset(long_build, 'a', 99); long_build[99] = 0;
    const char *builds[] = {NULL, "", "-", "0123456789abcdef", "ABCDEF0123456789", long_build};
    for (int r = 0; r < 3000; r++) {
        int proto = (rnd() % 10 == 0) ? -(int)(rnd() % 100) : (int)(rnd() % 70000);
        const char *bld = builds[rnd() % (sizeof builds / sizeof builds[0])];
        uint64_t mods = rnd();
        uint32_t ips[6]; int nip = (int)(rnd() % 7);
        for (int i = 0; i < 6; i++) ips[i] = sample_ip();
        size_t cap = (rnd() % 3 == 0) ? (size_t)(rnd() % 80) : 200;
        uint8_t a[200], b[200];
        memset(a, 0xAA, sizeof a); memset(b, 0xAA, sizeof b);
        size_t la = old_cdisc_txt_make(a, cap, proto, bld, mods, ips, nip);
        size_t lb = pn_coop_disc_txt_make(b, cap, proto, bld, mods, ips, nip);
        CHECK(la == lb && !memcmp(a, b, sizeof a), "txt_make cap=%zu nip=%d: C=%zu Rust=%zu", cap, nip, la, lb);
        made_cnt++;
        if (cap == 200 && proto >= 1 && proto <= 65535 && bld != long_build) compare_txt(b, lb, "roundtrip");
    }
    // Explicit INT_MIN / INT_MAX proto boundaries in txt_make
    const int boundary_protos[] = {INT_MIN, -1, 0, 1, 65535, INT_MAX};
    for (size_t i = 0; i < sizeof boundary_protos / sizeof boundary_protos[0]; i++) {
        uint8_t a[200], b[200];
        memset(a, 0xAA, sizeof a); memset(b, 0xAA, sizeof b);
        size_t la = old_cdisc_txt_make(a, sizeof a, boundary_protos[i], NULL, 0, NULL, 0);
        size_t lb = pn_coop_disc_txt_make(b, sizeof b, boundary_protos[i], NULL, 0, NULL, 0);
        CHECK(la == lb && !memcmp(a, b, sizeof a), "txt_make proto=%d: C=%zu Rust=%zu", boundary_protos[i], la, lb);
        made_cnt++;
    }
}

static void test_host_addrs(void) {
    for (int r = 0; r < 10000; r++) {
        old_caddr ma[80]; PnCoopAddr mb[80];
        int n = (int)(rnd() % 81);
        for (int i = 0; i < n; i++) {
            uint32_t ip = (rnd() % 6 == 0 && i > 0) ? ma[rnd() % (unsigned)i].ip : sample_ip();
            uint32_t mask = sample_mask();
            int pub = (int)(rnd() % 2);
            ma[i] = (old_caddr){ip, mask, pub};
            mb[i] = (PnCoopAddr){ip, mask, pub};
        }
        uint32_t route = (n > 0 && rnd() % 2 == 0) ? ma[rnd() % (unsigned)n].ip : sample_ip();
        int max = (int)(rnd() % 12);
        uint32_t oa[16], ob[16];
        memset(oa, 0x33, sizeof oa); memset(ob, 0x33, sizeof ob);
        int ra = old_cdisc_host_addrs(ma, n, route, oa, max);
        int rb = pn_coop_disc_host_addrs(mb, n, route, ob, max);
        CHECK(ra == rb && !memcmp(oa, ob, sizeof oa), "host_addrs n=%d max=%d: C=%d Rust=%d", n, max, ra, rb);
        ranked_cnt++;
    }
}

static void test_cand_addrs(void) {
    for (int r = 0; r < 10000; r++) {
        old_cdisc_txt ta; PnCoopDiscTxt tb;
        memset(&ta, 0, sizeof ta); memset(&tb, 0, sizeof tb);
        old_caddr ma[16]; PnCoopAddr mb[16];
        int nm = (int)(rnd() % 17);
        for (int i = 0; i < nm; i++) {
            uint32_t ip = sample_ip(), mask = sample_mask(); int pub = (int)(rnd() % 2);
            ma[i] = (old_caddr){ip, mask, pub};
            mb[i] = (PnCoopAddr){ip, mask, pub};
        }
        // Mix pure random candidates with targeted same-subnet and exact self-IP hits to thoroughly exercise pick_index vs old_cdisc_pick.
        uint32_t resp = (rnd() % 3 == 0) ? 0 : sample_ip();
        ta.txt_ip = tb.txt_ip = (nm > 0 && rnd() % 3 == 0) ? (ma[rnd() % (unsigned)nm].ip ^ (uint32_t)(rnd() % 3)) : sample_ip();
        int nx = (int)(rnd() % 4);
        ta.txt_nx = tb.txt_nx = nx;
        for (int i = 0; i < nx; i++) {
            uint32_t ip = (nm > 0 && rnd() % 3 == 0) ? (ma[rnd() % (unsigned)nm].ip ^ (uint32_t)(rnd() % 4)) : sample_ip();
            ta.txt_x[i] = tb.txt_x[i] = ip;
        }
        int max = (int)(rnd() % 7);
        uint32_t oa[8], ob[8], no_mine[8];
        memset(oa, 0x77, sizeof oa); memset(ob, 0x77, sizeof ob); memset(no_mine, 0x77, sizeof no_mine);
        int use_txt = (int)(rnd() % 10 != 0);
        int ra = old_cdisc_cand_addrs(resp, use_txt ? &ta : NULL, ma, nm, oa, max);
        int rb = pn_coop_disc_cand_addrs(resp, use_txt ? &tb : NULL, mb, nm, ob, max);
        CHECK(ra == rb && !memcmp(oa, ob, sizeof oa), "cand_addrs nm=%d max=%d: C=%d Rust=%d", nm, max, ra, rb);
        if (ra > 1) {
            int r0 = old_cdisc_cand_addrs(resp, use_txt ? &ta : NULL, NULL, 0, no_mine, max);
            if (r0 == ra && oa[0] != no_mine[0]) promoted_cnt++; else unpromoted_cnt++;
        }
        cand_cnt++;
    }
}

static void test_name_ok_and_addr_list(void) {
    // Every single byte value 0..255
    for (int ch = 0; ch < 256; ch++) {
        char s[4] = {'a', (char)ch, 'b', 0};
        int ra = old_cdisc_name_ok(s, 4), rb = pn_coop_disc_name_ok(s, 4);
        CHECK(ra == rb, "name_ok byte 0x%02x: C=%d Rust=%d", ch, ra, rb);
        if (ra) names_ok++; else names_bad++;
    }
    // Unterminated / exact boundary / empty / random
    for (int r = 0; r < 2000; r++) {
        char s[80]; size_t max = 1 + (size_t)(rnd() % 70);
        for (size_t i = 0; i < sizeof s; i++) s[i] = (char)(0x20 + rnd() % 95);
        if (rnd() % 3 != 0) s[rnd() % (max + 5)] = 0;
        if (rnd() % 5 == 0) s[rnd() % max] = (char)(rnd() % 2 ? 0x7F : (rnd() % 0x20));
        int ra = old_cdisc_name_ok(s, max), rb = pn_coop_disc_name_ok(s, max);
        CHECK(ra == rb, "name_ok max=%zu: C=%d Rust=%d", max, ra, rb);
        if (ra) names_ok++; else names_bad++;
    }
    CHECK(pn_coop_disc_name_ok(NULL, 64) == 0 && pn_coop_disc_name_ok("abc", 0) == 0, "name_ok null/zero");

    // addr_list for n >= 1 vs old C, plus Rust edge cases n == 0 / cap == 0
    for (int r = 0; r < 5000; r++) {
        uint32_t ips[8]; int n = 1 + (int)(rnd() % 8);
        for (int i = 0; i < n; i++) ips[i] = sample_ip();
        size_t cap = 1 + (size_t)(rnd() % 120);
        char a[128], b[128];
        memset(a, 0x44, sizeof a); memset(b, 0x44, sizeof b);
        int ra = old_addr_list(a, cap, ips, n);
        int rb = pn_coop_disc_addr_list(b, cap, ips, n);
        CHECK(ra == rb && !strcmp(a, b) && strlen(b) == (size_t)rb, "addr_list n=%d cap=%zu: C=%d '%s' Rust=%d '%s'", n, cap, ra, a, rb, b);
        lists_cnt++;
    }
    char z[8] = "abcdefg";
    CHECK(pn_coop_disc_addr_list(z, sizeof z, NULL, 0) == 0 && z[0] == 0, "addr_list empty terminates");
    CHECK(pn_coop_disc_addr_list(z, 0, NULL, 0) == 0, "addr_list cap 0");
}

int main(void) {
    test_txt_parse_and_make();
    test_host_addrs();
    test_cand_addrs();
    test_name_ok_and_addr_list();
    CHECK(parsed_ok > 500 && parsed_bad > 500 && made_cnt >= 3000 && ranked_cnt >= 10000 && cand_cnt >= 10000 && promoted_cnt > 500 && unpromoted_cnt > 500 && names_ok > 500 && names_bad > 500 && lists_cnt >= 5000,
          "a case was never tried");
    printf("coop disc: %ld ok + %ld bad TXT, %ld made, %ld ranked, %ld cands (%ld promoted / %ld kept), %ld/%ld names, %ld lists, %ld failures\n",
           parsed_ok, parsed_bad, made_cnt, ranked_cnt, cand_cnt, promoted_cnt, unpromoted_cnt, names_ok, names_bad, lists_cnt, nf);
    return nf != 0;
}
