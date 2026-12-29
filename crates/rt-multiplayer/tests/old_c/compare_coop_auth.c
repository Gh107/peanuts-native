// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/coop_auth.rs against the C it was ported from (old_coop_auth.h): the same bytes from both, and messages sealed by one and opened by
// the other, whole, cut, altered, moved and repeated. It also fails when one of those was never tried.
#include <stdio.h>
#include <stdlib.h>
#include "old_coop_auth.h"
#include "pn_multiplayer.h"
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static void fill(void *p, size_t n) { for (size_t i = 0; i < n; i++) ((uint8_t *)p)[i] = (uint8_t)rnd(); }
static long nf, rooms[2], opened, refused[4], window[2];
#define CHECK(c, ...) do { if (!(c) && nf++ < 10) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static uint8_t dice[16];
static void random16(void *p, size_t n) { CHECK(n == 16, "%zu random bytes", n); memcpy(p, dice, 16); }

static void room_codes(void) {
    static const char set[] = "0123456789ABCDEFGHJKMNPQRSTVWXYZabcdefghjkmnpqrstvwxyzOoIiLl--  Uu*\x80\xff_\x7f";
    for (long r = 0; r < 40000; r++) {
        char in[40], a[17], b[17], sa[20], sb[20];
        size_t n = rnd() % 4 ? 14 + rnd() % 6 : rnd() % 39, good = rnd() % 4 ? 66 : sizeof set - 1;
        for (size_t i = 0; i < n; i++) in[i] = set[rnd() % good];
        in[n] = 0; memset(a, 0x55, sizeof a); memset(b, 0x55, sizeof b);
        int x = old_coop_room_normalize(in, a), y = coop_room_normalize(in, b);
        CHECK(x == y && !memcmp(a, b, sizeof a), "\"%s\": C %d, Rust %d", in, x, y);
        rooms[x]++;
        if (!x) continue;
        memset(sa, 0x55, sizeof sa); memset(sb, 0x55, sizeof sb);
        old_coop_room_format(a, sa); coop_room_format(b, sb);
        CHECK(!memcmp(sa, sb, sizeof sa), "\"%s\" is shown as %s and %s", in, sa, sb);
        fill(dice, sizeof dice); old_coop_room_new(a, random16); coop_room_new(b, random16);
        CHECK(!memcmp(a, b, sizeof a), "a new code: C %s, Rust %s", a, b);
    }
    char a[17] = "x", b[17] = "x";
    CHECK(!old_coop_room_normalize(NULL, a) && !coop_room_normalize(NULL, b) && !memcmp(a, b, sizeof a), "no code");
    for (const char *s = "ABC\0ABCDEFGH\0"; *s; s += strlen(s) + 1) {   // cut codes
        char x[20], y[20]; memset(x, 0x55, sizeof x); memset(y, 0x55, sizeof y);
        old_coop_room_format(s, x); coop_room_format(s, y); CHECK(!memcmp(x, y, sizeof x), "\"%s\" shown", s);
        uint8_t ka[32], kb[32], ia[16], ib[16];
        old_croom_keys(s, ka, ia); croom_keys(s, kb, ib); CHECK(!memcmp(ka, kb, 32) && !memcmp(ia, ib, 16), "\"%s\": its keys", s);
    }
}

// The two implementations at the two ends of one link: 0 the C, 1 the Rust
typedef struct { old_link c; PnCoopLink r; } end;
static void make(end *e, const uint8_t *k, const uint8_t *ns, const uint8_t *nh, int host) {
    fill(e, sizeof *e);   // both must not care what was there
    old_cauth_link_keys(&e->c, k, ns, nh, host); cauth_link_keys(&e->r, k, ns, nh, host);
    CHECK(e->c.keyed == 1 && e->r.keyed == 1 && !memcmp(&e->c.seq_tx, &e->r.seq_tx, 5 * sizeof e->r.seq_tx) && !(e->r.seq_tx | e->r.seq_rx | e->r.useq_tx | e->r.useq_max | e->r.uwin), "the sequence numbers");
}
static void frame_tag(int rust, const end *e, int tx, uint64_t seq, const uint8_t *m, size_t n, uint8_t *tag) {
    if (rust) cauth_frame_tag(tx ? &e->r.tcp_tx : &e->r.tcp_rx, seq, m, m + 5, n - 5, tag);
    else old_cauth_frame_tag(tx ? &e->c.ktx : &e->c.krx, seq, m, m + 5, n - 5, tag);
}
static void udp_tag(int rust, const end *e, int tx, const uint8_t *m, size_t n, uint8_t *tag) {
    if (rust) cauth_udp_tag(tx ? &e->r.udp_tx : &e->r.udp_rx, m, n, tag);
    else old_cauth_udp_tag(tx ? &e->c.kutx : &e->c.kurx, m, n, tag);
}
static int same(int rust, const uint8_t *a, const uint8_t *b, size_t n) {
    int x = old_cct_eq(a, b, n), y = cct_eq(a, b, n);
    CHECK(x == y && x == !memcmp(a, b, n), "two tags: C %d, Rust %d", x, y);
    return rust ? y : x;
}

static void links(void) {
    static uint8_t m[0x4100];
    for (long r = 0; r < 400; r++) {
        char code[17]; fill(dice, sizeof dice); coop_room_new(code, random16);
        uint8_t k[2][32], id[2][16], ns[16], nh[16], hello[17], p[2][32];
        old_croom_keys(code, k[0], id[0]); croom_keys(code, k[1], id[1]);
        CHECK(!memcmp(k[0], k[1], 32) && !memcmp(id[0], id[1], 16), "%s: the room's keys", code);
        fill(ns, 16); fill(nh, 16); fill(hello, 17);
        for (int host = 0; host < 2; host++) {
            size_t hn = host ? 0 : rnd() % 18;
            old_cauth_proof(k[0], host, ns, nh, hn ? hello : NULL, hn, p[0]); cauth_proof(k[1], host, ns, nh, hn ? hello : NULL, hn, p[1]);
            CHECK(same(0, p[0], p[1], 32), "the proof of the %s", host ? "host" : "station");
        }
        end e[2];
        for (int host = 0; host < 2; host++) make(&e[host], k[0], ns, nh, host);
        for (int i = 0; i < 8; i++) {
            int from = i & 1, to = !from, by = i >> 1 & 1, reader = !by, udp = i >> 2;   // sealed by one implementation, opened by the other, each way
            size_t n = (udp ? 24 : 5) + (rnd() % 16 ? rnd() % 300 : rnd() % 0x4000);
            uint64_t seq = rnd() % 4 ? rnd() % 1000 : rnd() << 7;
            uint8_t tag[16], want[16];
            fill(m, n);
            if (udp) udp_tag(by, &e[from], 1, m, n, tag); else frame_tag(by, &e[from], 1, seq, m, n, tag);
            #define OPEN(at, size) (udp ? udp_tag(reader, &e[to], 0, at, size, want) : frame_tag(reader, &e[to], 0, seq, at, size, want), same(reader, tag, want, 16))
            CHECK(OPEN(m, n), "message %ld.%d: %zu bytes sealed by %s do not open", r, i, n, by ? "Rust" : "C");
            opened++;
            size_t at = rnd() % n; uint8_t bit = (uint8_t)(1u << rnd() % 8);
            m[at] ^= bit; int bad = OPEN(m, n); m[at] ^= bit;
            CHECK(!bad, "message %ld.%d opens with byte %zu altered", r, i, at); refused[0]++;
            if (n > (udp ? 24u : 5u)) { CHECK(!OPEN(m, n - 1), "message %ld.%d opens without its last byte", r, i); refused[1]++; }
            if (!udp) { seq++; CHECK(!OPEN(m, n), "frame %ld.%d opens a second time", r, i); seq--; refused[2]++; }
            // reflected to its sender
            if (udp) udp_tag(reader, &e[from], 0, m, n, want); else frame_tag(reader, &e[from], 0, seq, m, n, want);
            CHECK(!same(reader, tag, want, 16), "message %ld.%d opens at its sender", r, i); refused[3]++;
            tag[rnd() % 16] ^= bit; CHECK(!OPEN(m, n), "message %ld.%d opens with its tag altered", r, i);
        }
    }
}

static void lengths(void) {   // every length around the hash's blocks
    uint8_t k[32], n[16], m[400], a[16], b[16]; end e;
    fill(k, 32); fill(n, 16); make(&e, k, n, n, 1); fill(m, sizeof m);
    for (size_t i = 5; i < sizeof m; i++) {
        udp_tag(0, &e, 1, m, i, a); udp_tag(1, &e, 1, m, i, b); CHECK(!memcmp(a, b, 16), "a datagram of %zu", i);
        frame_tag(0, &e, 1, i, m, i, a); frame_tag(1, &e, 1, i, m, i, b); CHECK(!memcmp(a, b, 16), "a frame of %zu", i);
    }
    uint8_t z[64]; fill(z, sizeof z); cwipe(z + 8, 40);
    for (size_t i = 0; i < sizeof z; i++) if (i >= 8 && i < 48) CHECK(!z[i], "byte %zu is not wiped", i);
    CHECK(cct_eq(z, z + 1, 0) == 1 && old_cct_eq(z, z + 1, 0) == 1, "nothing is the same as nothing");
}

static void replays(void) {
    uint64_t ma = 0, wa = 0, mb = 0, wb = 0;
    for (long r = 0; r < 1000000; r++) {
        if (rnd() % 200 == 0) { ma = mb = rnd() % 2 ? 0 : UINT64_MAX - rnd() % 200; wa = wb = 0; }
        uint64_t jump = rnd() % 64 ? 4 : 200, seq = rnd() % 200 == 0 ? 0 : rnd() % 8 ? ma + rnd() % jump : ma - rnd() % 70;
        int a = old_cauth_replay_ok(&ma, &wa, seq), b = cauth_replay_ok(&mb, &wb, seq);
        CHECK(a == b && ma == mb && wa == wb, "datagram %llu: C %d, Rust %d", (unsigned long long)seq, a, b);
        window[a]++;
    }
}

int main(void) {
    room_codes(); links(); lengths(); replays();
    CHECK(rooms[0] > 1000 && rooms[1] > 1000 && opened && refused[0] && refused[1] && refused[2] && refused[3] && window[0] > 1000 && window[1] > 1000, "a case was never tried");
    printf("coop auth: %ld and %ld room codes, %ld messages opened, %ld altered, %ld cut, %ld repeated, %ld reflected, %ld of %ld datagrams in the window, %ld failures\n",
           rooms[1], rooms[0], opened, refused[0], refused[1], refused[2], refused[3], window[1], window[0] + window[1], nf);
    return nf != 0;
}
