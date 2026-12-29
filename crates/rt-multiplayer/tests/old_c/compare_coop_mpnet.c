// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/coop_mpnet.rs against the C it was ported from (old_coop_mpnet.h):
// identical outputs across rate buckets, identity blocks, datagrams, TCP frames, UDP PCU1/PCU3,
// relay PKR1/PRU1 framing, control messages, validation, slot eviction, backoff, and formatting.
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "old_coop_mpnet.h"
#include "pn_multiplayer.h"

_Static_assert(sizeof(PnCoopBucket) == sizeof(old_mp_bucket) &&
               sizeof(PnCoopFailIp) == sizeof(old_mp_fail_ip) &&
               offsetof(PnCoopFailIp, b) == offsetof(old_mp_fail_ip, b),
               "PnCoopFailIp layout mismatch");

static uint64_t rs = 0x123456789ABCDEF1ull;
static uint64_t rnd(void) {
    rs ^= rs << 13;
    rs ^= rs >> 7;
    rs ^= rs << 17;
    return rs >> 7;
}
static void fill(void *p, size_t n) {
    for (size_t i = 0; i < n; i++) {
        ((uint8_t *)p)[i] = (uint8_t)rnd();
    }
}

static long nf = 0;
static long checks = 0;
#define CHECK(c, ...) do { \
    checks++; \
    if (!(c) && nf++ < 15) { \
        printf("FAIL line %d: ", __LINE__); \
        printf(__VA_ARGS__); \
        printf("\n"); \
    } \
} while (0)

typedef struct {
    old_link c;
    PnCoopLink r;
} link_pair;

static void test_rnd_fill(void *p, size_t n) {
    fill(p, n);
}

static void init_pair(link_pair *p, const uint8_t k[32], const uint8_t ns[16], const uint8_t nh[16], int host) {
    fill(p, sizeof *p);
    old_cauth_link_keys(&p->c, k, ns, nh, host);
    cauth_link_keys(&p->r, k, ns, nh, host);
}

static void derive_test_key(uint8_t k_auth[32], uint8_t room_id[16], const uint8_t ns[16], const uint8_t nh[16]) {
    char raw[17], shown[20], norm[17];
    uint8_t p1[32], p2[32];
    old_coop_room_new(raw, test_rnd_fill);
    old_coop_room_format(raw, shown);
    CHECK(old_coop_room_normalize(shown, norm) == 1, "room normalize");
    old_croom_keys(norm, k_auth, room_id);
    old_cauth_proof(k_auth, 1, ns, nh, NULL, 0, p1);
    cauth_proof(k_auth, 1, ns, nh, NULL, 0, p2);
    CHECK(memcmp(p1, p2, 32) == 0, "room proof parity");
}

static void test_buckets(void) {
    int64_t cm = 0, cl = 0, rm = 0, rl = 0;
    int64_t now = 1000;
    for (long i = 0; i < 50000; i++) {
        if (rnd() % 100 == 0) {
            cm = rm = 0;
            cl = rl = 0;
            now = 1000 + (int64_t)(rnd() % 5000);
        }
        now += (int64_t)(rnd() % 300);
        int64_t rate = 1 + (int64_t)(rnd() % 2000);
        int64_t burst = 1 + (int64_t)(rnd() % 4000);
        int64_t n = 1 + (int64_t)(rnd() % 20);
        int a = old_coop_mp_bucket_take(&cm, &cl, now, rate, burst, n);
        int b = pn_coop_mp_bucket_take(&rm, &rl, now, rate, burst, n);
        CHECK(a == b && cm == rm && cl == rl, "bucket_take %ld: C(%d,%lld,%lld) R(%d,%lld,%lld)",
              i, a, (long long)cm, (long long)cl, b, (long long)rm, (long long)rl);
    }
    CHECK(pn_coop_mp_bucket_take(NULL, &rl, 1000, 10, 10, 1) == 0, "bucket_take null milli");
    CHECK(pn_coop_mp_bucket_take(&rm, NULL, 1000, 10, 10, 1) == 0, "bucket_take null last");

    cm = cl = rm = rl = 0;
    now = 5000;
    for (long i = 0; i < 50000; i++) {
        if (rnd() % 150 == 0) {
            cm = rm = 0;
            cl = rl = 0;
            now = 5000;
        }
        now += (int64_t)(rnd() % 2500);
        int64_t per_min = 1 + (int64_t)(rnd() % 60);
        int a = old_coop_mp_fail_left(&cm, &cl, now, per_min);
        int b = pn_coop_mp_fail_left(&rm, &rl, now, per_min);
        CHECK(a == b && cm == rm && cl == rl, "fail_left %ld: C(%d,%lld,%lld) R(%d,%lld,%lld)",
              i, a, (long long)cm, (long long)cl, b, (long long)rm, (long long)rl);
        if (a && (rnd() % 2 == 0)) {
            cm -= 1000;
            rm -= 1000;
        }
    }
    CHECK(pn_coop_mp_fail_left(NULL, &rl, 1000, 6) == 0, "fail_left null");

    old_mp_fail_ip cslots[16];
    PnCoopFailIp rslots[16];
    memset(cslots, 0, sizeof cslots);
    memset(rslots, 0, sizeof rslots);
    uint32_t pool[32];
    for (int i = 0; i < 32; i++) {
        pool[i] = 0xC6336400u + (uint32_t)i;
    }
    for (long i = 0; i < 20000; i++) {
        uint32_t ip = pool[rnd() % 32];
        size_t ci = old_coop_mp_fail_ip_slot(cslots, 16, ip);
        size_t ri = pn_coop_mp_fail_ip_slot(rslots, 16, ip);
        CHECK(ci == ri && memcmp(cslots, rslots, sizeof cslots) == 0, "fail_ip_slot %ld: C %zu R %zu", i, ci, ri);
        cslots[ci].b.last = rslots[ri].b.last = 100 + i;
        cslots[ci].b.milli = rslots[ri].b.milli = (int64_t)(rnd() % 6000);
    }
    CHECK(pn_coop_mp_fail_ip_slot(NULL, 16, 1) == 0 && pn_coop_mp_fail_ip_slot(rslots, 0, 1) == 0, "fail_ip_slot edge");
}

static void test_ident(void) {
    static const char *builds[] = {
        "", "0123456789abcdef", "deadbeef01234567", "0123456789abcdef999999",
        "abc", "0123456789ABCDEF", "zzzzzzzzzzzzzzzz", NULL
    };
    for (size_t i = 0; i < sizeof builds / sizeof builds[0]; i++) {
        uint8_t cb[24], rb[24];
        uint64_t mods = rnd();
        memset(cb, 0xAA, sizeof cb);
        memset(rb, 0xAA, sizeof rb);
        old_coop_mp_ident_put(builds[i], mods, cb);
        pn_coop_mp_ident_put(builds[i], mods, rb);
        CHECK(memcmp(cb, rb, 24) == 0, "ident_put case %zu", i);
    }

    static const char hex[] = "0123456789abcdefABCDEFg\0\xff";
    for (long i = 0; i < 20000; i++) {
        uint8_t raw[24];
        fill(raw, sizeof raw);
        int mode = (int)(rnd() % 4);
        if (mode == 0) {
            memset(raw, 0, 16);
        } else if (mode == 1) {
            for (int j = 0; j < 16; j++) {
                raw[j] = (uint8_t)hex[rnd() % 16];
            }
        } else if (mode == 2) {
            for (int j = 0; j < 16; j++) {
                raw[j] = (uint8_t)hex[rnd() % (sizeof hex - 1)];
            }
        }
        char cb[17], rb[17];
        uint64_t cm = 0x1111, rm = 0x1111;
        memset(cb, 0x55, sizeof cb);
        memset(rb, 0x55, sizeof rb);
        int a = old_coop_mp_ident_get(raw, cb, &cm);
        int b = pn_coop_mp_ident_get(raw, rb, &rm);
        CHECK(a == b && cm == rm && memcmp(cb, rb, sizeof cb) == 0, "ident_get %ld: C %d R %d", i, a, b);
    }
    CHECK(pn_coop_mp_ident_get(NULL, NULL, NULL) == 0, "ident_get null");
}

static void test_dgrams_and_udp_fits(void) {
    for (int auth = 0; auth < 2; auth++) {
        for (int relay = 0; relay < 2; relay++) {
            for (size_t bl = 0; bl <= 1300; bl++) {
                int a = old_coop_mp_udp_fits(auth, bl, relay);
                int b = pn_coop_mp_udp_fits(auth, bl, relay);
                CHECK(a == b, "udp_fits(%d,%zu,%d): C %d R %d", auth, bl, relay, a, b);
            }
            CHECK(pn_coop_mp_udp_fits(auth, SIZE_MAX, relay) == 0, "udp_fits overflow");
        }
    }

    static uint8_t payload[5000], co[5020], ro[5020];
    for (long i = 0; i < 2000; i++) {
        size_t len = (i < 20) ? (size_t)i : (rnd() % 8 == 0 ? 4096 + rnd() % 20 : rnd() % 4100);
        size_t cap = (rnd() % 5 == 0) ? (rnd() % 30) : sizeof co;
        uint32_t sip = (uint32_t)rnd(), dip = (uint32_t)rnd();
        uint16_t sp = (uint16_t)rnd(), dp = (uint16_t)rnd();
        fill(payload, len);
        memset(co, 0x33, cap < 64 ? cap : 64);
        memset(ro, 0x33, cap < 64 ? cap : 64);
        const uint8_t *pptr = (len == 0 && (rnd() % 2)) ? NULL : payload;
        size_t cn = old_coop_mp_dg_build(sip, sp, dip, dp, pptr, len, co, cap);
        size_t rn = pn_coop_mp_dg_build(sip, sp, dip, dp, pptr, len, ro, cap);
        CHECK(cn == rn && (cn == 0 || memcmp(co, ro, cn) == 0), "dg_build %ld: C %zu R %zu", i, cn, rn);
        if (cn > 0) {
            uint32_t csip = 0, cdip = 0, rsip = 0, rdip = 0;
            uint16_t csp = 0, cdp = 0, rsp = 0, rdp = 0;
            int ca = old_coop_mp_dg_parse(co, cn, &csip, &cdip, &csp, &cdp);
            int ra = pn_coop_mp_dg_parse(ro, rn, &rsip, &rdip, &rsp, &rdp);
            CHECK(ca == ra && csip == rsip && cdip == rdip && csp == rsp && cdp == rdp,
                  "dg_parse %ld: C %d R %d", i, ca, ra);
        }
    }
    for (size_t len = 0; len < 16; len++) {
        uint8_t b[16] = {0};
        CHECK(old_coop_mp_dg_parse(b, len, NULL, NULL, NULL, NULL) ==
              pn_coop_mp_dg_parse(b, len, NULL, NULL, NULL, NULL), "dg_parse short %zu", len);
    }
    CHECK(pn_coop_mp_dg_parse(NULL, 20, NULL, NULL, NULL, NULL) == 0, "dg_parse null");
}

static void test_tcp_frames(void) {
    uint8_t k[32], rid[16], ns[16], nh[16];
    fill(ns, sizeof ns);
    fill(nh, sizeof nh);
    derive_test_key(k, rid, ns, nh);
    link_pair host, station;
    init_pair(&host, k, ns, nh, 1);
    init_pair(&station, k, ns, nh, 0);

    static uint8_t body[0x4100], cw[0x4200], rw[0x4200];
    for (long i = 0; i < 600; i++) {
        size_t len = (i % 10 == 0) ? 0 : (i % 25 == 0 ? OLD_MP_FRAME_MAX - 17 : rnd() % 512);
        uint8_t mt = (uint8_t)(1 + rnd() % 200);
        fill(body, len);
        const uint8_t *bptr = (len == 0 && (i & 1)) ? NULL : body;
        size_t cn = old_coop_mp_frame_encode(&host.c, mt, bptr, len, cw, sizeof cw);
        size_t rn = pn_coop_mp_frame_encode(&host.r, mt, bptr, len, rw, sizeof rw);
        CHECK(cn == rn && cn > 0 && memcmp(cw, rw, cn) == 0 && host.c.seq_tx == host.r.seq_tx,
              "frame_encode auth %ld: C %zu R %zu", i, cn, rn);

        // Incomplete read
        uint8_t cmt = 0, rmt = 0;
        size_t cbo = 0, cbl = 0, cfl = 0, rbo = 0, rbl = 0, rfl = 0;
        size_t part = rnd() % cn;
        int cr0 = old_coop_mp_frame_decode(&station.c, rw, part, &cmt, &cbo, &cbl, &cfl);
        int rr0 = pn_coop_mp_frame_decode(&station.r, cw, part, &rmt, &rbo, &rbl, &rfl);
        CHECK(cr0 == 0 && rr0 == 0, "frame_decode incomplete %ld: C %d R %d", i, cr0, rr0);

        // Tampered tag check (before consuming valid frame so seq_rx stays intact)
        rw[cn - 1] ^= 0x01;
        cw[cn - 1] ^= 0x01;
        int cr_bad = old_coop_mp_frame_decode(&station.c, rw, cn, &cmt, &cbo, &cbl, &cfl);
        int rr_bad = pn_coop_mp_frame_decode(&station.r, cw, cn, &rmt, &rbo, &rbl, &rfl);
        CHECK(cr_bad == -2 && rr_bad == -2, "frame_decode bad tag %ld: C %d R %d", i, cr_bad, rr_bad);
        rw[cn - 1] ^= 0x01;
        cw[cn - 1] ^= 0x01;

        // Cross-decode valid frame (Rust wire -> C, C wire -> Rust)
        int cr = old_coop_mp_frame_decode(&station.c, rw, cn, &cmt, &cbo, &cbl, &cfl);
        int rr = pn_coop_mp_frame_decode(&station.r, cw, cn, &rmt, &rbo, &rbl, &rfl);
        CHECK(cr == 1 && rr == 1 && cmt == mt && rmt == mt && cbo == rbo && cbl == rbl && cfl == rfl &&
              cbl == len && cfl == cn && station.c.seq_rx == station.r.seq_rx,
              "frame_decode ok %ld: C %d R %d", i, cr, rr);
    }

    // Plain (unkeyed) frames + bad lengths + small cap
    old_link pc;
    PnCoopLink pr;
    memset(&pc, 0, sizeof pc);
    memset(&pr, 0, sizeof pr);
    for (int i = 0; i < 50; i++) {
        size_t len = (i == 0) ? 0 : (i == 1 ? OLD_MP_FRAME_MAX - 1 : (i == 2 ? OLD_MP_FRAME_MAX : rnd() % 200));
        fill(body, len < sizeof body ? len : sizeof body);
        size_t cap = (i == 3) ? 4 : sizeof cw;
        size_t cn = old_coop_mp_frame_encode(&pc, 5, body, len, cw, cap);
        size_t rn = pn_coop_mp_frame_encode(&pr, 5, body, len, rw, cap);
        CHECK(cn == rn && (cn == 0 || memcmp(cw, rw, cn) == 0), "plain frame_encode %d", i);
        if (cn > 0) {
            uint8_t cmt = 0, rmt = 0;
            size_t cbo = 0, cbl = 0, cfl = 0, rbo = 0, rbl = 0, rfl = 0;
            int cr = old_coop_mp_frame_decode(&pc, cw, cn, &cmt, &cbo, &cbl, &cfl);
            int rr = pn_coop_mp_frame_decode(&pr, rw, cn, &rmt, &rbo, &rbl, &rfl);
            CHECK(cr == 1 && rr == 1 && cmt == rmt && cbo == rbo && cbl == rbl && cfl == rfl,
                  "plain frame_decode %d", i);
        }
    }
    uint8_t bad_len[8] = {0};
    old_mp_put32(bad_len, 0);
    CHECK(old_coop_mp_frame_decode(&pc, bad_len, 8, NULL, NULL, NULL, NULL) == -1 &&
          pn_coop_mp_frame_decode(&pr, bad_len, 8, NULL, NULL, NULL, NULL) == -1, "frame bad len 0");
    old_mp_put32(bad_len, OLD_MP_FRAME_MAX + 1);
    CHECK(old_coop_mp_frame_decode(&pc, bad_len, 8, NULL, NULL, NULL, NULL) == -1 &&
          pn_coop_mp_frame_decode(&pr, bad_len, 8, NULL, NULL, NULL, NULL) == -1, "frame bad len max+1");
    CHECK(pn_coop_mp_frame_decode(&pr, NULL, 0, NULL, NULL, NULL, NULL) == 0, "frame null empty");
}

static void test_udp_and_relay_udp(void) {
    uint8_t k[32], ns[16], nh[16];
    fill(k, sizeof k);
    fill(ns, sizeof ns);
    fill(nh, sizeof nh);
    link_pair host, station;
    init_pair(&host, k, ns, nh, 1);
    init_pair(&station, k, ns, nh, 0);

    uint8_t cb[1500], rb[1500], cx[1600], rx[1600];
    // PCU1 (auth=0)
    for (int i = 0; i < 200; i++) {
        size_t blen = rnd() % 1200;
        uint64_t tok = rnd();
        uint8_t mt = (uint8_t)(1 + rnd() % 3);
        fill(cb + OLD_MP_UDP_HDR, blen);
        memcpy(rb + OLD_MP_UDP_HDR, cb + OLD_MP_UDP_HDR, blen);
        size_t cn = old_coop_mp_udp_encode(0, NULL, mt, tok, cb, blen, sizeof cb);
        size_t rn = pn_coop_mp_udp_encode(0, NULL, mt, tok, rb, blen, sizeof rb);
        CHECK(cn == rn && memcmp(cb, rb, cn) == 0, "udp_encode v2 %d", i);
        uint8_t cmt = 0, rmt = 0;
        uint64_t ctok = 0, rtok = 0;
        size_t cbo = 0, cbl = 0, rbo = 0, rbl = 0;
        int ca = old_coop_mp_udp_parse_v2(rb, rn, &cmt, &ctok, &cbo, &cbl);
        int ra = pn_coop_mp_udp_parse_v2(cb, cn, &rmt, &rtok, &rbo, &rbl);
        CHECK(ca == 1 && ra == 1 && cmt == rmt && ctok == rtok && cbo == rbo && cbl == rbl, "udp_parse_v2 %d", i);
    }

    // PCU3 (auth=1) + PRU1 relay UDP
    for (int i = 0; i < 300; i++) {
        size_t blen = rnd() % 1100;
        uint64_t tok = rnd();
        uint64_t rtok = rnd() | 1ull;
        uint8_t mt = (uint8_t)(1 + rnd() % 3);
        fill(cb + OLD_MP_UDP_HDR3, blen);
        memcpy(rb + OLD_MP_UDP_HDR3, cb + OLD_MP_UDP_HDR3, blen);

        if (i % 2 == 0) {
            size_t cn = old_coop_mp_udp_encode(1, &host.c, mt, tok, cb, blen, sizeof cb);
            size_t rn = pn_coop_mp_udp_encode(1, &host.r, mt, tok, rb, blen, sizeof rb);
            CHECK(cn == rn && memcmp(cb, rb, cn) == 0 && host.c.useq_tx == host.r.useq_tx, "udp_encode v3 %d", i);

            uint8_t cmt = 0, rmt = 0;
            uint64_t ctok = 0, rtok2 = 0, cseq = 0, rseq = 0;
            size_t cbo = 0, cbl = 0, rbo = 0, rbl = 0;
            int ca = old_coop_mp_udp_parse_v3_hdr(rb, rn, &cmt, &ctok, &cseq, &cbo, &cbl);
            int ra = pn_coop_mp_udp_parse_v3_hdr(cb, cn, &rmt, &rtok2, &rseq, &rbo, &rbl);
            CHECK(ca == 1 && ra == 1 && cmt == rmt && ctok == rtok2 && cseq == rseq && cbo == rbo && cbl == rbl,
                  "udp_parse_v3_hdr %d", i);

            // Tampered tag -> -1
            rb[cn - 1] ^= 0x80;
            cb[cn - 1] ^= 0x80;
            CHECK(old_coop_mp_udp_verify_v3(&station.c, rb, rn, cseq) == -1 &&
                  pn_coop_mp_udp_verify_v3(&station.r, cb, cn, rseq) == -1, "udp_verify_v3 bad tag %d", i);
            rb[cn - 1] ^= 0x80;
            cb[cn - 1] ^= 0x80;

            // Valid -> 1, immediate replay -> -2
            CHECK(old_coop_mp_udp_verify_v3(&station.c, rb, rn, cseq) == 1 &&
                  pn_coop_mp_udp_verify_v3(&station.r, cb, cn, rseq) == 1, "udp_verify_v3 ok %d", i);
            CHECK(old_coop_mp_udp_verify_v3(&station.c, rb, rn, cseq) == -2 &&
                  pn_coop_mp_udp_verify_v3(&station.r, cb, cn, rseq) == -2, "udp_verify_v3 replay %d", i);
        } else {
            size_t cn = old_coop_mp_x_data_encode(&host.c, rtok, tok, cb, blen, cx, sizeof cx);
            size_t rn = pn_coop_mp_x_data_encode(&host.r, rtok, tok, rb, blen, rx, sizeof rx);
            CHECK(cn == rn && memcmp(cx, rx, cn) == 0, "x_data_encode %d", i);

            uint8_t cmt = 0, rmt = 0, cfl = 0, rfl = 0;
            uint64_t crt = 0, rrt = 0;
            size_t cio = 0, cil = 0, rio = 0, ril = 0;
            int ca = old_coop_mp_x_parse(rx, rn, &cmt, &cfl, &crt, &cio, &cil);
            int ra = pn_coop_mp_x_parse(cx, cn, &rmt, &rfl, &rrt, &rio, &ril);
            CHECK(ca == 1 && ra == 1 && cmt == rmt && cfl == rfl && crt == rrt && cio == rio && cil == ril,
                  "x_parse %d", i);

            uint64_t cseq = 0, rseq = 0;
            CHECK(old_coop_mp_udp_parse_v3_hdr(rx + cio, cil, NULL, NULL, &cseq, NULL, NULL) == 1 &&
                  pn_coop_mp_udp_parse_v3_hdr(cx + rio, ril, NULL, NULL, &rseq, NULL, NULL) == 1 &&
                  cseq == rseq, "x_parse inner v3 %d", i);
            CHECK(old_coop_mp_udp_verify_v3(&station.c, rx + cio, cil, cseq) == 1 &&
                  pn_coop_mp_udp_verify_v3(&station.r, cx + rio, ril, rseq) == 1, "x_parse inner verify %d", i);
        }
    }

    // Bind & next_bind_ms
    for (int i = 0; i < 100; i++) {
        uint64_t rtok = rnd();
        uint8_t cm[16], rm[16];
        old_coop_mp_x_bind_encode(rtok, cm);
        pn_coop_mp_x_bind_encode(rtok, rm);
        CHECK(memcmp(cm, rm, 16) == 0, "x_bind_encode %d", i);
        int64_t now = (int64_t)(rnd() % 100000);
        int64_t xfast = (int64_t)(rnd() % 100000);
        int xon = (int)(rnd() % 2);
        CHECK(old_coop_mp_x_next_bind_ms(now, xon, xfast) == pn_coop_mp_x_next_bind_ms(now, xon, xfast),
              "x_next_bind_ms %d", i);
    }
}

static void test_relay_tcp(void) {
    uint8_t room[16], ch[32], rh[32], cp[16], rp[16];
    for (int i = 0; i < 200; i++) {
        fill(room, sizeof room);
        uint8_t kind = (uint8_t)(1 + rnd() % 3);
        uint32_t id = (uint32_t)rnd(), cookie = (uint32_t)rnd();
        int want = (int)(rnd() % 2);
        old_coop_mp_relay_hello(kind, (i % 10 == 0) ? NULL : room, id, cookie, want, ch);
        pn_coop_mp_relay_hello(kind, (i % 10 == 0) ? NULL : room, id, cookie, want, rh);
        CHECK(memcmp(ch, rh, 32) == 0, "relay_hello %d", i);
    }
    old_coop_mp_relay_ping(cp);
    pn_coop_mp_relay_ping(rp);
    CHECK(memcmp(cp, rp, 16) == 0, "relay_ping");

    for (int i = 0; i < 500; i++) {
        uint8_t buf[24];
        fill(buf, sizeof buf);
        if (i % 2 == 0) {
            old_mp_put32(buf, OLD_RLY_MAGIC);
        }
        size_t len = (i % 5 == 0) ? (rnd() % 16) : (16 + rnd() % 8);
        uint8_t cmt = 0, rmt = 0, cc = 0, rc = 0;
        uint32_t ca = 0, ra = 0, ck = 0, rk = 0;
        int cr = old_coop_mp_relay_parse_msg(buf, len, &cmt, &cc, &ca, &ck);
        int rr = pn_coop_mp_relay_parse_msg(buf, len, &rmt, &rc, &ra, &rk);
        CHECK(cr == rr && cmt == rmt && cc == rc && ca == ra && ck == rk, "relay_parse_msg %d", i);
    }

    for (int code = -2; code <= 12; code++) {
        const char *cs = old_coop_mp_relay_err(code);
        const char *rs2 = pn_coop_mp_relay_err(code);
        CHECK(strcmp(cs, rs2) == 0, "relay_err %d: '%s' vs '%s'", code, cs, rs2);
    }
}

static void test_control_and_policy(void) {
    uint8_t uid[16], nonce[16], ch[39], rh[39], cw[32], rw[32], cc[22], rc[22];
    for (int i = 0; i < 200; i++) {
        fill(uid, sizeof uid);
        fill(nonce, sizeof nonce);
        uint16_t proto = (uint16_t)(2 + rnd() % 2);
        uint8_t plat = (uint8_t)rnd();
        int auth = (int)(rnd() % 2);
        size_t cn = old_coop_mp_hello_encode(proto, plat, uid, auth, auth ? nonce : NULL, ch);
        size_t rn = pn_coop_mp_hello_encode(proto, plat, uid, auth, auth ? nonce : NULL, rh);
        CHECK(cn == rn && memcmp(ch, rh, cn) == 0, "hello_encode %d", i);

        uint16_t uport = (uint16_t)rnd();
        int full = (int)(rnd() % 2);
        const char *bld = (i % 3 == 0) ? "" : "0123456789abcdef";
        uint64_t mods = rnd();
        old_coop_mp_welcome_encode(proto, uport, full, bld, mods, cw);
        pn_coop_mp_welcome_encode(proto, uport, full, bld, mods, rw);
        CHECK(memcmp(cw, rw, 32) == 0, "welcome_encode %d", i);

        old_coop_mp_chal_encode(nonce, cc);
        pn_coop_mp_chal_encode(nonce, rc);
        CHECK(memcmp(cc, rc, 22) == 0, "chal_encode %d", i);
    }

    // info_lists
    uint8_t info[0x480];
    for (int i = 0; i < 500; i++) {
        memset(info, 0, sizeof info);
        uint32_t subnet = 0xA9FE0000u | ((uint32_t)(rnd() % 256) << 8);
        old_mp_put32(info + 0x68, subnet | 1u);
        int node = (int)(rnd() % 11) - 1;
        if (node > 0 && node < 8) {
            uint8_t *nd = info + 0x50 + 0x18 + 0x40 * node;
            nd[0xB] = (uint8_t)(rnd() % 2);
            nd[0xA] = (uint8_t)(rnd() % 2 ? node : (node ^ 1));
            old_mp_put32(nd, (rnd() % 2) ? (subnet | (uint32_t)(node + 1)) : (subnet | 99u));
        }
        CHECK(old_coop_mp_info_lists(info, node) == pn_coop_mp_info_lists(info, node), "info_lists %d node %d", i, node);
    }
    CHECK(pn_coop_mp_info_lists(NULL, 1) == 0, "info_lists null");

    // refuse_code & kick_reason
    static const uint32_t rcodes[] = {
        0, 1, OLD_LDN_CONNECT_NOT_FOUND, OLD_LDN_CONNECT_REJECTED, OLD_LDN_VERSION_TOO_LOW,
        OLD_LDN_VERSION_TOO_HIGH, OLD_LDN_TOO_MANY_PLAYERS, OLD_LDN_INVALID_STATE, 0xFFFFu
    };
    for (size_t i = 0; i < sizeof rcodes / sizeof rcodes[0]; i++) {
        CHECK(old_coop_mp_refuse_code(rcodes[i]) == pn_coop_mp_refuse_code(rcodes[i]), "refuse_code %zu", i);
    }
    CHECK(old_coop_mp_kick_reason(NULL, 0) == pn_coop_mp_kick_reason(NULL, 0), "kick_reason empty");
    for (int b = 0; b < 256; b++) {
        uint8_t v = (uint8_t)b;
        CHECK(old_coop_mp_kick_reason(&v, 1) == pn_coop_mp_kick_reason(&v, 1), "kick_reason %d", b);
    }

    // peer_compat
    static const char *cblds[] = {"", "0123456789abcdef", "0123456789abcdef111", "0123456789abcdee", "abc", NULL};
    for (size_t a = 0; a < sizeof cblds / sizeof cblds[0]; a++) {
        for (size_t b = 0; b < sizeof cblds / sizeof cblds[0]; b++) {
            for (int m = 0; m < 2; m++) {
                uint64_t lm = 0x1234, pm = m ? 0x1234 : 0x5678;
                CHECK(old_coop_mp_peer_compat(cblds[a], lm, cblds[b], pm) ==
                      pn_coop_mp_peer_compat(cblds[a], lm, cblds[b], pm), "peer_compat %zu %zu %d", a, b, m);
            }
        }
    }

    // accept_slot
    for (long i = 0; i < 10000; i++) {
        int st[16], nd[16], rl[16];
        uint32_t ips[16];
        int64_t op[16];
        int full_bias = (rnd() % 3 != 0);
        for (int j = 0; j < 16; j++) {
            st[j] = full_bias ? (int)(1 + rnd() % 5) : (int)(rnd() % 6);
            nd[j] = (rnd() % 3 == 0) ? (int)(1 + rnd() % 7) : -1;
            ips[j] = 0xC6336400u + (uint32_t)(rnd() % 5);
            rl[j] = (rnd() % 5 == 0) ? 1 : 0;
            op[j] = (int64_t)(rnd() % 20);
        }
        uint32_t in_ip = 0xC6336400u + (uint32_t)(rnd() % 6);
        int can_evict = (int)(rnd() % 2);
        int cp = -9, ce = -9, rp2 = -9, re = -9;
        int cs = old_coop_mp_accept_slot(st, nd, ips, rl, op, 16, in_ip, can_evict, &cp, &ce);
        int rs2 = pn_coop_mp_accept_slot(st, nd, ips, rl, op, 16, in_ip, can_evict, &rp2, &re);
        CHECK(cs == rs2 && cp == rp2 && ce == re,
              "accept_slot %ld: C(%d,%d,%d) R(%d,%d,%d)", i, cs, cp, ce, rs2, rp2, re);
    }

    // dial_backoff_ms
    for (int f = -2; f <= 30; f++) {
        for (int cfg = 0; cfg < 2; cfg++) {
            CHECK(old_coop_mp_dial_backoff_ms(f, cfg) == pn_coop_mp_dial_backoff_ms(f, cfg),
                  "dial_backoff_ms(%d,%d)", f, cfg);
        }
    }

    // ipstr & peer_tag
    static const char *names[] = {"", "host", "a-very-long-instance-name-for-truncation-testing-0123456789", "\x80\xff", NULL};
    for (int i = 0; i < 1000; i++) {
        uint32_t ip = (uint32_t)rnd();
        uint16_t port = (uint16_t)rnd();
        char ca[16], ra[16];
        memset(ca, 0x77, sizeof ca);
        memset(ra, 0x77, sizeof ra);
        old_coop_mp_ipstr(ip, ca);
        pn_coop_mp_ipstr(ip, ra);
        CHECK(strcmp(ca, ra) == 0, "ipstr %#x: '%s' vs '%s'", ip, ca, ra);

        const char *nm = names[rnd() % (sizeof names / sizeof names[0])];
        size_t cap = (i % 4 == 0) ? (size_t)(rnd() % 25) : 96;
        char ct[96], rt[96];
        memset(ct, 0x66, sizeof ct);
        memset(rt, 0x66, sizeof rt);
        old_coop_mp_peer_tag(ip, port, nm, ct, cap);
        pn_coop_mp_peer_tag(ip, port, nm, rt, cap);
        if (cap == 0) {
            CHECK(memcmp(ct, rt, sizeof ct) == 0, "peer_tag cap 0");
        } else {
            CHECK(strcmp(ct, rt) == 0, "peer_tag cap %zu: '%s' vs '%s'", cap, ct, rt);
        }
    }
}

int main(void) {
    test_buckets();
    test_ident();
    test_dgrams_and_udp_fits();
    test_tcp_frames();
    test_udp_and_relay_udp();
    test_relay_tcp();
    test_control_and_policy();
    printf("coop mpnet: %ld checks, %ld failures\n", checks, nf);
    return nf != 0;
}
