// SPDX-License-Identifier: GPL-3.0-only
// The co-op node through its C interface alone, built once with the archived C (-DOLD) and once with the Rust (tests/test_coop_node_old_c.py):
//   talk_node host <mode> <room> <relay> <tcp>   hosts, prints "port <n>", sends every datagram back, ends after "bye"
//   talk_node join <mode> <room> <relay> <tcp>   0 when the session worked, 3 when no host was found; "-" is no room and no relay
//   talk_node feed-host | feed-station           gives one end every message whole, cut short, too long and with wrong lengths, and prints all it
//                                                answers, logs and counts. Both builds print the same
//   talk_node sockets                            random socket calls on a host's virtual network, and their answers
//   talk_node env                                the environment's node: what it logs and which player it names
//   talk_node config                             what coop_cfg_parse_ex makes of many texts
#ifdef OLD
#include "coop.h"
#include "../../include/pn_multiplayer.h"
#else
#include "pn_multiplayer.h"
#endif
#include <arpa/inet.h>
#include <assert.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#define INFO 0x480
enum { HELLO = 1, WELCOME, SCAN_REQ, SCAN_RESP, JOIN, ACCEPT, REFUSE, SYNC, LEAVE, KICK, DGRAM, PING, PONG };

static int64_t now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000 + t.tv_nsec / 1000000; }
static void nap(int ms) { usleep((useconds_t)ms * 1000); }
static void p16(uint8_t *p, unsigned v) { p[0] = (uint8_t)v; p[1] = (uint8_t)(v >> 8); }
static void p32(uint8_t *p, uint32_t v) { p16(p, v); p16(p + 2, v >> 16); }
static uint32_t g32(const uint8_t *p) { return p[0] | p[1] << 8 | p[2] << 16 | (uint32_t)p[3] << 24; }
static uint64_t fnv(const uint8_t *b, size_t n) { uint64_t h = 0xcbf29ce484222325ull; while (n--) { h ^= *b++; h *= 0x100000001b3ull; } return h; }

// ---------- a node ----------
static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
static char lines[1 << 20], late[1 << 12]; static size_t nlines;
static void keep(void *user, const char *l) {   // log lines, ports of 127.0.0.x and ticks of the clock left out
    (void)user;
    pthread_mutex_lock(&mu);
    if (!strncmp(l, "ldn: Scan: ", 11) || !strncmp(l, "ldn: Connect (", 14)) {   // the game's thread says these, beside what the I/O thread says: always last
        snprintf(late + strlen(late), sizeof late - strlen(late), "%s\n", l); pthread_mutex_unlock(&mu); return;
    }
    while (*l && nlines < sizeof lines - 200) {
        lines[nlines++] = *l;
        if (!strncmp(l, "datagrams on ", 13)) { nlines--; nlines += (size_t)sprintf(lines + nlines, "datagrams on P"); for (l += 13; *l >= '0' && *l <= '9'; l++) {} }
        else if (!strncmp(l, "127.0.0.", 8)) {
            while (*++l && *l != ':' && *l != ' ' && *l != ')') lines[nlines++] = *l;
            if (*l == ':') { lines[nlines++] = ':'; lines[nlines++] = 'P'; while (*++l >= '0' && *l <= '9') {} }
        } else l++;
    }
    lines[nlines++] = '\n'; lines[nlines] = 0;
    pthread_mutex_unlock(&mu);
}
static void show_log(void) { pthread_mutex_lock(&mu); fputs(lines, stdout); fputs(late, stdout); nlines = 0; lines[0] = late[0] = 0; pthread_mutex_unlock(&mu); }
static void tell(void *user, const char *l) { fprintf(stderr, "  %s: %s\n", (const char *)user, l); }
static const char *build(void *user) { (void)user; return "0123456789ABCDEF01234567"; }
static uint64_t mods(void *user, char *what, size_t n) { (void)user; snprintf(what, n, "%s", "cheats"); return 0x55; }
static int tcp_only;
static coop_node *node(const char *mode, const char *room, const char *relay, const char *who) {
    char err[320] = ""; coop_cfg c;
    int inet = strcmp(room, "-") != 0;
    int r = coop_cfg_parse_ex(&c, mode, *who == 'h' ? "11111111111111112222222222222222" : "33333333333333334444444444444444", inet ? "1" : NULL, inet ? room : NULL,
                              strcmp(relay, "-") ? relay : NULL, err, sizeof err);
    if (r != 1) { fprintf(stderr, "%s\n", err); exit(2); }
    c.tcp_only = tcp_only; c.discovery = 0; c.hooks.log = *who == '-' || *who == '=' ? keep : tell; c.hooks.user = (void *)who; c.hooks.build = build; c.hooks.mods = mods;
    coop_node *n = coop_create(&c);
    assert(n);
    return n;
}
static coop_stats stats(coop_node *n) { coop_stats s; coop_get_stats(n, &s); return s; }
static uint8_t netcfg[0x20] = {[0x10] = 1, [0x12] = 3, [0x14] = 1}, sec[0x44] = {1, 0, 3, 0, 'k', 'e', 'y'}, user[0x30] = "player", param[0x20] = "server random 01session 01234567";
static void network(coop_node *n) { assert(!coop_ldn_initialize(n) && !coop_ldn_open_ap(n) && !coop_ldn_create_network_private(n, netcfg, sec, param, user, 0, NULL)); }

// ---------- sessions ----------
static int64_t get(coop_node *n, int s, void *b, size_t max, uint8_t *from, int ms) {
    int64_t r = -35, end = now() + ms;
    while (r == -35 && now() < end) { uint32_t fl = 16; r = coop_vnet_recvfrom(n, s, b, max, 0, from, &fl); if (r == -35) nap(2); }
    return r;
}
static uint8_t b[5000], got[5000];
static int talk_host(char **a) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    coop_node *n = node(a[0], a[1], a[2], "host");
    network(n);
    int s = coop_vnet_socket(n, 2, 2, 17); uint8_t at[16] = {16, 2, 0x13, 0x88}, from[16], info[INFO];
    assert(!coop_vnet_bind(n, s, at, 16) && !coop_vnet_fcntl(n, s, 4, 0x800));
    printf("port %u\n", coop_port(n));
    int64_t r = 0;
    for (int64_t end = now() + 40000; now() < end;) {
        coop_ldn_network_info(n, info);   // the game reads it every frame
        r = get(n, s, b, sizeof b, from, 16);
        if (r == 3 && !memcmp(b, "bye", 3)) break;
        if (r > 0) assert(coop_vnet_sendto(n, s, b, (size_t)r, 0, from, 16) == r);
    }
    coop_stats t = stats(n);
    fprintf(stderr, "  host: %llu proven, %llu failed, %llu bad tags, %llu replays, udp %llu/%llu, tcp %llu/%llu\n", (unsigned long long)t.auth_ok, (unsigned long long)t.auth_fail,
            (unsigned long long)t.bad_tag, (unsigned long long)t.replays, (unsigned long long)t.udp_tx, (unsigned long long)t.udp_rx, (unsigned long long)t.tcp_tx, (unsigned long long)t.tcp_rx);
    int ok = r == 3 && !t.bad_tag && !t.replays && t.tcp_rx && t.auth_ok == (a[1][0] != '-');
    coop_destroy(n);
    return !ok;
}
static int talk_join(char **a) {
    coop_node *n = node(a[0], a[1], a[2], "station");
    static uint8_t info[INFO]; uint8_t filter[0x60] = {0}; int found = 0, ok = 1;
    assert(!coop_ldn_initialize(n) && !coop_ldn_open_station(n));
    for (int i = 0; i < 4 && !found && !stats(n).auth_fail; i++) coop_ldn_scan(n, info, &found, 1, filter, 0);
    if (!found) { coop_destroy(n); return 3; }
    uint32_t r = coop_ldn_connect(n, info, sec, user, 1, 0);
    if (r) { fprintf(stderr, "  station: Connect %#x\n", r); coop_destroy(n); return 4; }
    uint32_t ip = 0, mask = 0; coop_ldn_ipv4(n, &ip, &mask); ip = (ip & mask) | 1;   // the host is .1
    int s = coop_vnet_socket(n, 2, 2, 17); uint8_t to[16] = {16, 2, 0x13, 0x88, (uint8_t)(ip >> 24), (uint8_t)(ip >> 16), (uint8_t)(ip >> 8), (uint8_t)ip};
    coop_vnet_fcntl(n, s, 4, 0x800);
    int udp = a[3][0] != '1';
    for (int i = 0; udp && i < 400 && !stats(n).udp_tx; i++) { coop_vnet_sendto(n, s, "up?", 4, 0, to, 16); get(n, s, got, sizeof got, NULL, 25); }
    nap(200);
    while (get(n, s, got, sizeof got, NULL, 100) > 0) {}
    coop_stats t0 = stats(n);
    for (int i = 0; i < 200 && ok; i++) {   // every tenth is too big for UDP and takes the control link
        size_t k = i % 10 == 9 ? 1460 : 1 + (size_t)i * 5;
        for (size_t j = 0; j < k; j++) b[j] = (uint8_t)(i + j * 7);
        ok = coop_vnet_sendto(n, s, b, k, 0, to, 16) == (int64_t)k && get(n, s, got, sizeof got, NULL, 10000) == (int64_t)k && !memcmp(b, got, k);
        if (!ok) fprintf(stderr, "  station: datagram %d of %zu bytes did not come back\n", i, k);
    }
    coop_stats t = stats(n);
    fprintf(stderr, "  station: %llu over UDP, %llu over the link, %llu bad tags, %llu replays\n", (unsigned long long)(t.udp_tx - t0.udp_tx), (unsigned long long)(t.tcp_tx - t0.tcp_tx),
            (unsigned long long)t.bad_tag, (unsigned long long)t.replays);
    ok = ok && !t.bad_tag && !t.replays && t.udp_tx - t0.udp_tx == (udp ? 180 : 0) && t.tcp_tx - t0.tcp_tx == (udp ? 20 : 200);
    coop_vnet_sendto(n, s, "bye", 3, 0, to, 16);
    nap(200);
    coop_ldn_disconnect(n); coop_destroy(n);
    return !ok;
}

// ---------- raw links ----------
static int raw_listen(uint16_t *port) {
    int l = socket(AF_INET, SOCK_STREAM, 0); struct sockaddr_in a = {.sin_family = AF_INET, .sin_addr.s_addr = htonl(0x7F000001)}; socklen_t n = sizeof a;
    assert(!bind(l, (struct sockaddr *)&a, sizeof a) && !listen(l, 8) && !getsockname(l, (struct sockaddr *)&a, &n)); *port = ntohs(a.sin_port);
    return l;
}
static int raw_dial(uint16_t port) {
    int s = socket(AF_INET, SOCK_STREAM, 0); struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(port), .sin_addr.s_addr = htonl(0x7F000001)};
    assert(!connect(s, (struct sockaddr *)&a, sizeof a));
    return s;
}
static void put(int s, const void *p, size_t n) { if (n && send(s, p, n, MSG_NOSIGNAL) < 0) {} }
static size_t frame(uint8_t *o, int type, const void *body, size_t n) { p32(o, (uint32_t)n + 1); o[4] = (uint8_t)type; if (n) memcpy(o + 5, body, n); return n + 5; }
static void say(int s, int type, const void *body, size_t n) { static uint8_t o[0x5000]; put(s, o, frame(o, type, body, n)); }
// A message and a PING in one send: a node that closes after the message would answer a PING of its own with a reset, which can overtake its answer
static void put_ping(int s, const uint8_t *m, size_t n) { static uint8_t o[0xA000]; assert(n + 5 <= sizeof o); memcpy(o, m, n); put(s, o, n + frame(o + n, PING, NULL, 0)); }
static void say_ping(int s, int type, const void *body, size_t n) { static uint8_t o[0x5000]; put_ping(s, o, frame(o, type, body, n)); }
static int all(int s, uint8_t *p, size_t n) {
    while (n) { struct pollfd f = {s, POLLIN, 0}; if (poll(&f, 1, 8000) <= 0) { printf("  nothing came\n"); return 0; } ssize_t k = recv(s, p, n, 0); if (k <= 0) return 0; p += k; n -= (size_t)k; }
    return 1;
}
// the next frame that is no PING into f; its type, 0 at the end of the stream. Printed with what is random left out: the token, the challenge
static int hear(int s, uint8_t *f, size_t *len) {
    for (;;) {
        uint8_t h[5];
        if (!all(s, h, 5)) return 0;
        size_t n = g32(h) - 1;
        if (n > 0x4000 || !all(s, f, n)) return 0;
        if (h[4] == PING) continue;
        static uint8_t c[0x4000]; memcpy(c, f, n);
        size_t at = h[4] == SCAN_RESP ? 25 : h[4] == ACCEPT ? 9 : 0;
        if (h[4] == ACCEPT) memset(c + 1, 0, 8);
        if (h[4] == WELCOME && n >= 8) memset(c + 6, 0, 2);   // its UDP port
        if ((h[4] == SCAN_RESP || h[4] == ACCEPT || h[4] == SYNC) && n >= at + INFO) memset(c + at + 0x478, 0, 8);
        printf("  <- %d, %zu bytes, %016llx\n", h[4], n, (unsigned long long)fnv(c, n));
        if (len) *len = n;
        return h[4];
    }
}
static void to_end(int s) { static uint8_t f[0x4000]; shutdown(s, SHUT_WR); while (hear(s, f, NULL)) {} close(s); }

// every way a message of n bytes is sent: variant v, 0 when there are no more. The bytes go to o
static size_t variant(uint8_t *o, int type, const uint8_t *body, size_t n, int v) {
    static const int cuts[] = {0, 1, 2, 3, 5, 6, 7, 10, 22, 0x20, 0x59, 0x71, 0x400}, more[] = {1, 100, 0x480};
    static const uint32_t sizes[] = {0, 1, 0x4000, 0x4001, 0x80000000u, 0xFFFFFFFFu};
    if (v == 0) return frame(o, type, body, n);
    v--;
    if (v < 13) { size_t k = (size_t)cuts[v]; return frame(o, type, body, k < n ? k : n); }   // a shorter body, said so
    v -= 13;
    if (v < 2) return frame(o, type, body, n > (size_t)v ? n - 1 - (size_t)v : 0);
    v -= 2;
    if (v < 3) { static uint8_t big[0x2000]; memset(big, 0x3C, sizeof big); memcpy(big, body, n); return frame(o, type, big, n + (size_t)more[v]); }
    v -= 3;
    size_t k = frame(o, type, body, n);
    if (v < 6) { p32(o, sizes[v]); return k; }   // a wrong length
    v -= 6;
    if (v == 0) { p32(o, (uint32_t)n); return k; }
    if (v == 1) { p32(o, (uint32_t)n + 2); return k; }
    if (v == 2) return k - 1 - n / 2;            // cut on the way
    if (v == 3) return 3;
    return 0;
}
static uint64_t rs = 0x9E3779B97F4A7C15ull;
static uint32_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return (uint32_t)(rs >> 8); }
static size_t mutate(uint8_t *p, size_t n) {
    for (int k = 1 + (int)(rnd() % 4); k; k--) {
        uint32_t w = rnd() % 5, v = rnd(), at = n ? rnd() % n : 0;
        if (w < 3 && n) p[at] = (uint8_t)v; else if (w == 3 && n) n = at; else { size_t add = v % 64; memset(p + n, (int)(v >> 8), add); n += add; }
    }
    return n;
}

// ---------- feed-host ----------
static uint8_t hello[23] = {'P', 'C', 'P', '1', 2, 0, 1, 0x42, 9, 9}, join[0x72];
static void make_join(const uint8_t *info, uint64_t mod) {
    uint8_t h[0x44] = {0}; memcpy(h, sec, 7);
    memset(join, 0, sizeof join); memcpy(join, info, 0x20); memcpy(join + 0x20, "visitor", 7); p16(join + 0x50, 1);
    uint64_t x = fnv(h, sizeof h); memcpy(join + 0x52, &x, 8); memcpy(join + 0x5A, "0123456789abcdef", 16); memcpy(join + 0x6A, &mod, 8);
}
static void counts(coop_node *n) {
    coop_stats s = stats(n);
    printf("  bad %llu refused %llu drops %llu src %llu tcp %llu/%llu udp %llu/%llu state %d\n", (unsigned long long)s.bad_input, (unsigned long long)s.refused_join, (unsigned long long)s.rate_drops,
           (unsigned long long)s.refused_src, (unsigned long long)s.tcp_tx, (unsigned long long)s.tcp_rx, (unsigned long long)s.udp_tx, (unsigned long long)s.udp_rx, coop_ldn_state(n));
}
static void game_gets(coop_node *n, int fd) {
    uint8_t from[16]; int64_t r; uint32_t fl = 16;
    while ((r = coop_vnet_recvfrom(n, fd, got, sizeof got, 0x80, from, &fl)) >= 0) { printf("  game: %lld bytes, %016llx from .%u:%u\n", (long long)r, (unsigned long long)fnv(got, (size_t)r), from[7], from[2] << 8 | from[3]); fl = 16; }
}
// a link that has said HELLO (stage 1) and joined (stage 2); its token
static int visitor(coop_node *n, int stage, uint64_t *token) {
    static uint8_t f[0x4000], info[INFO];
    nap(55);   // under the host's new links a second
    int s = raw_dial(coop_port(n)); size_t k;
    if (stage) { say(s, HELLO, hello, sizeof hello); hear(s, f, &k); }
    if (stage == 2) {
        say_ping(s, JOIN, join, sizeof join); hear(s, f, &k);   // the PONG: the JOIN was read
        coop_ldn_network_info(n, info);
        if (hear(s, f, &k) == ACCEPT && token) memcpy(token, f + 1, 8);
    }
    return s;
}
static int feed_host(void) {
    coop_node *n = node("host:0", "-", "-", "-");
    network(n);
    static uint8_t info[INFO], o[0x8000], body[0x3000];
    int fd = coop_vnet_socket(n, 2, 2, 17); uint8_t at[16] = {16, 2, 0x13, 0x88};
    assert(!coop_vnet_bind(n, fd, at, 16) && !coop_ldn_network_info(n, info));
    make_join(info, 0x55); show_log();
    uint8_t dg[12 + 300]; memset(dg, 0x33, sizeof dg);
    uint32_t sub = g32(info + 0x68) & 0xFFFFFF00u; p32(dg, sub | 7); p32(dg + 4, sub | 1); p16(dg + 8, 4000); p16(dg + 10, 5000);
    struct { const char *name; int type, stage; const uint8_t *p; size_t n; } m[] = {
        {"HELLO", HELLO, 0, hello, sizeof hello}, {"JOIN first", JOIN, 0, join, sizeof join}, {"HELLO again", HELLO, 1, hello, sizeof hello}, {"JOIN", JOIN, 1, join, sizeof join},
        {"SCAN_REQ", SCAN_REQ, 1, join, 0}, {"datagram before joining", DGRAM, 1, dg, sizeof dg}, {"JOIN again", JOIN, 2, join, sizeof join}, {"datagram", DGRAM, 2, dg, sizeof dg},
        {"LEAVE", LEAVE, 2, join, 0}, {"ACCEPT", ACCEPT, 2, join, 20}, {"type 200", 200, 2, join, 9}, {"relay UDP", 0xC5, 2, join, 0}, {"AUTH_PROOF", 0x21, 1, join, 32},
    };
    for (size_t i = 0; i < sizeof m / sizeof m[0]; i++) for (int v = 0;; v++) {
        size_t k = variant(o, m[i].type, m[i].p, m[i].n, v);
        if (!k) break;
        printf("%s, variant %d\n", m[i].name, v);
        int s = visitor(n, m[i].stage, NULL);
        put_ping(s, o, k); to_end(s);
        show_log(); game_gets(n, fd); counts(n);
    }
    static const struct { const char *name; int at; uint8_t to; } wrong[] = {{"another network", 0x10, 0xEE}, {"another passphrase", 0x52, 0xEE}, {"an older version", 0x50, 0}, {"a newer version", 0x50, 2},
        {"another build", 0x5A, 'f'}, {"a build that is none", 0x5B, 'g'}, {"an upper case build", 0x64, 'A'}, {"other mods", 0x6A, 1}, {"another protocol", -4, 3}, {"a bad magic", -1, 9}};
    for (size_t i = 0; i < sizeof wrong / sizeof wrong[0]; i++) {
        printf("%s\n", wrong[i].name);
        int s = visitor(n, wrong[i].at > 0, NULL);
        if (wrong[i].at < 0) { memcpy(body, hello, 23); body[-wrong[i].at] = wrong[i].to; say_ping(s, HELLO, body, 23); }
        else { memcpy(body, join, sizeof join); body[wrong[i].at] = wrong[i].to; say_ping(s, JOIN, body, sizeof join); }
        to_end(s); show_log(); counts(n);
    }
    printf("a full network\n");
    int s1 = visitor(n, 2, NULL), s2 = visitor(n, 2, NULL), s3 = visitor(n, 1, NULL);
    say_ping(s3, JOIN, join, sizeof join); to_end(s3); to_end(s2); to_end(s1); show_log(); counts(n);
    for (int p = 0; p < 4; p++) {   // the filter's policies, with this visitor's device on it
        printf("policy %d\n", p);
        uint8_t with[INFO]; int s = visitor(n, 2, NULL); coop_ldn_network_info(n, with); to_end(s);
        printf("  %#x %#x\n", coop_ldn_set_accept_policy(n, p), coop_ldn_add_accept_filter(n, with + 0x50 + 0x18 + 0x40 + 4));
        s = visitor(n, 1, NULL); say_ping(s, JOIN, join, sizeof join); to_end(s); show_log(); counts(n);
    }
    coop_ldn_set_accept_policy(n, 0);
    printf("UDP\n");
    {
        uint64_t token = 0; uint8_t w[32], u[16 + sizeof dg + 4200], r[64], f[64]; size_t k;
        nap(55); int s = raw_dial(coop_port(n)), us = socket(AF_INET, SOCK_DGRAM, 0);
        say(s, HELLO, hello, sizeof hello); assert(all(s, r, 5) && all(s, w, 32));
        struct sockaddr_in to = {.sin_family = AF_INET, .sin_port = htons((uint16_t)(w[6] | w[7] << 8)), .sin_addr.s_addr = htonl(0x7F000001)};
        say_ping(s, JOIN, join, sizeof join); hear(s, body, &k); coop_ldn_network_info(n, info); assert(hear(s, body, &k) == ACCEPT); memcpy(&token, body + 1, 8);
        for (int i = 0; i < 40; i++) {   // before the endpoint is proven, then after; types, tokens and lengths
            int type = i < 10 ? 3 : i < 20 ? 1 : 3; size_t len = i < 10 ? 16 + sizeof dg : i < 20 ? 16 : 16 + sizeof dg;
            memset(u, 0x33, sizeof u); memcpy(u, "PCU1", 4); u[4] = (uint8_t)type; memcpy(u + 8, &token, 8); memcpy(u + 16, dg, sizeof dg);
            switch (i % 10) { case 1: len = 15; break; case 2: len = 3; break; case 3: u[0] ^= 1; break; case 4: u[9] ^= 1; break; case 5: u[4] = 9; break; case 6: len = 27; break;
                              case 7: len = 16 + 12 + 4096; break; case 8: len = 16 + 12 + 4097; break; case 9: len = sizeof u; break; }
            printf(" packet %d of %zu bytes\n", i, len);
            sendto(us, u, len, 0, (struct sockaddr *)&to, sizeof to);
            struct pollfd p = {us, POLLIN, 0};
            if (poll(&p, 1, 60) > 0) { ssize_t q = recv(us, f, sizeof f, 0); if (q >= 16) memset(f + 8, 0, 8); printf("  <- UDP %zd bytes, %016llx\n", q, (unsigned long long)fnv(f, (size_t)q)); }
            say(s, PING, NULL, 0); hear(s, body, &k); game_gets(n, fd); counts(n);
        }
        to_end(s); close(us); show_log();
    }
    printf("random\n");
    for (int i = 0; i < 250; i++) {
        static const int types[] = {HELLO, JOIN, DGRAM, SCAN_REQ, LEAVE, REFUSE};
        int type = types[rnd() % 6], stage = (int)(rnd() % 3);
        const uint8_t *p = type == HELLO ? hello : type == JOIN ? join : dg; size_t len = type == HELLO ? 23 : type == JOIN ? sizeof join : type == DGRAM ? sizeof dg : 8;
        memcpy(body, p, len); len = mutate(body, len); size_t k = frame(o, type, body, len);
        if (rnd() % 8 == 0) o[rnd() % 4] = (uint8_t)rnd();
        printf(" %d: type %d, %zu bytes at stage %d\n", i, type, len, stage);
        int s = visitor(n, stage, NULL); put_ping(s, o, k); to_end(s);
        show_log(); game_gets(n, fd); counts(n);
    }
    printf("%#x\n", coop_ldn_destroy_network(n)); coop_ldn_finalize(n); show_log(); counts(n); coop_destroy(n);
    return 0;
}

// ---------- feed-station ----------
typedef struct { coop_node *n; uint8_t info[INFO]; int found; uint32_t r; } asked;
static void *do_scan(void *p) { asked *a = p; a->found = -1; a->r = coop_ldn_scan(a->n, a->info, &a->found, 1, NULL, 0); return NULL; }
static void *do_connect(void *p) { asked *a = p; a->r = coop_ldn_connect(a->n, a->info, sec, user, 1, 0); return NULL; }
// stage: what the host's variant answers: 0 the HELLO, 1 the SCAN_REQ, 2 the JOIN, 3 nothing: it is said in the session
static void station_case(int stage, const uint8_t *o, size_t k, const uint8_t *good, const uint8_t *welcome) {
    static uint8_t f[0x4000], sr[25 + INFO], ac[9 + INFO]; char mode[40]; size_t len; pthread_t t; asked a;
    uint16_t port; int l = raw_listen(&port);   // this case's own: a node dials again after 500 ms, which the next case must not take for its own
    snprintf(mode, sizeof mode, "join:127.0.0.1:%u", port);
    coop_node *n = a.n = node(mode, "-", "-", "=");
    assert(!coop_ldn_initialize(n) && !coop_ldn_open_station(n));
    int s = accept(l, NULL, NULL), fd = coop_vnet_socket(n, 2, 2, 17); uint8_t at[16] = {16, 2, 0x13, 0x88};
    coop_vnet_bind(n, fd, at, 16);
    hear(s, f, &len);
    if (stage == 0) { put_ping(s, o, k); to_end(s); goto end; }
    say(s, WELCOME, welcome, 32);
    pthread_create(&t, NULL, do_scan, &a); hear(s, f, &len);
    if (stage == 1) { put_ping(s, o, k); to_end(s); pthread_join(t, NULL); printf("  Scan %#x, %d found, %016llx\n", a.r, a.found, a.found > 0 ? (unsigned long long)fnv(a.info, INFO) : 0); goto end; }
    sr[0] = 1; memcpy(sr + 1, welcome + 8, 24); memcpy(sr + 25, good, INFO); say(s, SCAN_RESP, sr, sizeof sr);
    pthread_join(t, NULL); assert(a.found == 1);
    pthread_create(&t, NULL, do_connect, &a); hear(s, f, &len);
    if (stage == 3) { ac[0] = 1; memset(ac + 1, 7, 8); memcpy(ac + 9, good, INFO); say(s, ACCEPT, ac, sizeof ac); pthread_join(t, NULL); printf("  Connect %#x\n", a.r); }
    put_ping(s, o, k);
    if (stage == 3) {
        // until the PONG or the end: all was read. A message that waits for its rest answers nothing
        for (int k = 1; k && k != PONG;) { struct pollfd p = {s, POLLIN, 0}; if (poll(&p, 1, 500) <= 0) break; k = hear(s, f, &len); }
        uint32_t r = coop_ldn_network_info(n, a.info); printf("  info %#x %016llx, state %d\n", r, r ? 0ull : (unsigned long long)fnv(a.info, INFO), coop_ldn_state(n)); game_gets(n, fd);
    }
    to_end(s);
    if (stage == 2) { pthread_join(t, NULL); printf("  Connect %#x\n", a.r); }
end:
    printf("  reason %d\n", coop_ldn_disconnect_reason(n));
    counts(n); coop_destroy(n); show_log();
    close(l);
}
static int feed_station(void) {
    static uint8_t good[INFO], o[0x8000], sr[25 + INFO], ac[9 + INFO], body[0x3000]; uint8_t w[32] = {'P', 'C', 'P', '1', 2, 0, 0, 0}, dg[12 + 300], refuse[4] = {0xCB, 0x86}, kick = 5;
    memcpy(w + 8, "0123456789abcdef", 16); w[24] = 0x55;
    coop_node *h = node("host:0", "-", "-", "-");
    network(h); coop_ldn_network_info(h, good); coop_destroy(h); show_log();
    memset(good + 0x478, 0x11, 8);
    uint8_t *nd = good + 0x68 + 0x40; uint32_t sub = g32(good + 0x68) & 0xFFFFFF00u; p32(nd, sub | 2); nd[0xA] = nd[0xB] = 1; memcpy(nd + 0xC, "station", 8); good[0x67] = 2;
    sr[0] = 1; memcpy(sr + 1, w + 8, 24); memcpy(sr + 25, good, INFO); ac[0] = 1; memset(ac + 1, 7, 8); memcpy(ac + 9, good, INFO);
    memset(dg, 0x44, sizeof dg); p32(dg, sub | 1); p32(dg + 4, sub | 2); p16(dg + 8, 5000); p16(dg + 10, 5000);
    struct { const char *name; int type, stage; const uint8_t *p; size_t n; } m[] = {
        {"WELCOME", WELCOME, 0, w, sizeof w}, {"SCAN_RESP first", SCAN_RESP, 0, sr, sizeof sr}, {"SCAN_RESP", SCAN_RESP, 1, sr, sizeof sr}, {"ACCEPT", ACCEPT, 2, ac, sizeof ac},
        {"REFUSE", REFUSE, 2, refuse, 4}, {"SYNC", SYNC, 3, good, INFO}, {"KICK", KICK, 3, &kick, 1}, {"datagram", DGRAM, 3, dg, sizeof dg}, {"ACCEPT again", ACCEPT, 3, ac, sizeof ac}, {"type 200", 200, 3, dg, 9},
    };
    for (size_t i = 0; i < sizeof m / sizeof m[0]; i++) for (int v = 0;; v++) {
        size_t k = variant(o, m[i].type, m[i].p, m[i].n, v);
        if (!k) break;
        printf("%s, variant %d\n", m[i].name, v);
        station_case(m[i].stage, o, k, good, w);
    }
    // a byte of the NetworkInfo or its message changed: each field that is checked, and random ones
    static const int fields[] = {0, 0x10, 0x26, 0x4B, 0x66, 0x67, 0x68, 0x69, 0x6B, 0x72, 0x73, 0xA8, 0xA9, 0xB2, 0xB3, 0xF3, 0x26A, 0x26B};
    for (int i = 0; i < 3 * 18 * 2 + 120; i++) {
        int type = i % 3, fixed = i < 108; static const int types[] = {SCAN_RESP, ACCEPT, SYNC}, at[] = {25, 9, 0};
        const uint8_t *p = type == 0 ? sr : type == 1 ? ac : good; size_t len = type == 0 ? sizeof sr : type == 1 ? sizeof ac : INFO;
        memcpy(body, p, len);
        if (fixed) { uint8_t *x = body + at[type] + fields[i / 6]; *x = i / 3 % 2 ? (uint8_t)~*x : (uint8_t)(*x + 1); } else len = mutate(body, len);
        printf("change %d of type %d\n", i, types[type]);
        station_case(type + 1, o, frame(o, types[type], body, len), good, w);
    }
    for (int i = 0; i < 24; i++) { static const uint32_t rc[] = {0x40CB, 0x82CB, 0x84CB, 0x86CB, 0xE2CB, 0xE4CB, 0x120CB, 0, 1, 0x2CCB, 0xC0CB, 0xFFFFFFFF};
        if (i < 12) { p32(body, rc[i]); printf("REFUSE %#x\n", rc[i]); station_case(2, o, frame(o, REFUSE, body, 4), good, w); }
        else { body[0] = (uint8_t)(i - 13); printf("KICK %d\n", body[0]); station_case(3, o, frame(o, KICK, body, 1), good, w); } }
    return 0;
}

// ---------- sockets and the environment ----------
static int sockets(void) {
    coop_node *n = node("host:0", "-", "-", "-");
    printf("%d\n", coop_vnet_socket(n, 2, 2, 17));   // before Initialize
    network(n);
    uint8_t info[INFO]; coop_ldn_network_info(n, info); show_log();
    uint32_t own = g32(info + 0x68);
    static const int opts[] = {0x20, 0x1001, 0x1002, 0x1006, 0x1007, 0x1008, 4}; static const uint32_t requests[] = {0x4004667F, 0x8004667E, 5};
    for (int i = 0; i < 20000; i++) {
        int op = (int)(rnd() % 15), fd = (int)(rnd() % 20) ? 0x100 + (int)(rnd() % 6) : (int)(rnd() % 0x140); long long x = -7777; uint32_t len = rnd() % 24;
        uint8_t v[32]; for (int k = 0; k < 32; k++) v[k] = (uint8_t)(rnd() % 3);
        uint32_t ip = rnd() % 3 ? own : rnd() % 2 ? own | 0xFF : rnd(); uint8_t sa[16] = {16, (uint8_t)(rnd() % 8 ? 2 : 0), 0x13, (uint8_t)(0x88 + rnd() % 4), (uint8_t)(ip >> 24), (uint8_t)(ip >> 16), (uint8_t)(ip >> 8), (uint8_t)ip};
        uint64_t set[3] = {0}, w[3][16] = {{0}};
        switch (op) {
        case 0: x = coop_vnet_socket(n, rnd() % 9 ? 2 : 28, rnd() % 9 ? 2 | (rnd() % 2 ? 0x20000000 : 0) : 1, rnd() % 2 ? 17 : (int)(rnd() % 3)); break;
        case 1: if (rnd() % 4) memset(sa + 4, 0, 4); x = coop_vnet_bind(n, fd, sa, rnd() % 9 ? 16 : len); break;
        case 2: x = rnd() % 3 ? coop_vnet_is(n, fd) : coop_vnet_close(n, fd); break;
        case 3: v[6] = v[7] = 0;   // a timeout the old C can multiply
                x = coop_vnet_setsockopt(n, fd, rnd() % 9 ? 0xffff : 6, opts[rnd() % 7], v, len); break;
        case 4: x = coop_vnet_getsockopt(n, fd, 0xffff, opts[rnd() % 7], v, &len); break;
        case 5: x = coop_vnet_getsockname(n, fd, v, &len); break;
        case 6: x = coop_vnet_connect(n, fd, sa, rnd() % 9 ? 16 : len); break;
        case 7: x = coop_vnet_getpeername(n, fd, v, &len); break;
        case 8: x = coop_vnet_ioctl(n, fd, requests[rnd() % 3], v); break;
        case 9: x = coop_vnet_fcntl(n, fd, 3 + (int)(rnd() % 3), rnd() % 2 ? 0x800 : (int)(rnd() % 8)); break;
        case 10: case 11: memset(b, i, sizeof b); x = coop_vnet_sendto(n, fd, b, rnd() % 30 ? rnd() % 300 : 4095 + rnd() % 4, 0, rnd() % 4 ? sa : NULL, 16); break;
        case 12: x = coop_vnet_recvfrom(n, fd, got, rnd() % 400, 0x80 | (int)(rnd() % 4 ? 0 : 2) | (int)(rnd() % 4 ? 0 : 0x10), v, &len); if (x > 0) printf(" %016llx", (unsigned long long)fnv(got, 1)); break;
        case 13: { coop_pollfd p[5]; for (int k = 0; k < 5; k++) p[k] = (coop_pollfd){.fd = rnd() % 6 ? 0x100 + (int)(rnd() % 7) : -1, .events = (int16_t)(rnd() % 0x80)};
                   x = coop_vnet_poll(n, p, rnd() % 6, 0); for (int k = 0; k < 5; k++) printf(" %x", p[k].revents); break; }
        case 14: for (int k = 0; k < 3; k++) { set[k] = (uint64_t)(rnd() & rnd() & 0x3F); w[k][4] = set[k]; }
                 x = coop_vnet_select(n, rnd() % 30 ? 0x100 + (int)(rnd() % 8) : (int)(rnd() % 3000) - 50, w[0], rnd() % 4 ? w[1] : NULL, rnd() % 4 ? w[2] : NULL, 0);
                 printf(" %016llx", (unsigned long long)fnv((uint8_t *)w, sizeof w)); break;
        }
        printf(" %d(%#x) = %lld, %u, %016llx\n", op, fd, x, len, (unsigned long long)fnv(v, sizeof v));
        if (i % 64 == 0) show_log();
    }
    int64_t t = now(); int fd = -1; for (int k = 0; k < 40 && fd < 0; k++) { coop_vnet_close(n, 0x100 + k % 32); fd = coop_vnet_socket(n, 2, 2, 17); }   // the waits: poll, select and a read with a timeout
    coop_pollfd p = {.fd = fd, .events = 1}; uint64_t rd[16] = {0}; int64_t tv[2] = {0, 60000}; rd[fd >> 6] = 1ull << (fd & 63);
    printf("%d %d", coop_vnet_poll(n, &p, 1, 50), coop_vnet_select(n, fd + 1, rd, NULL, NULL, 50));
    coop_vnet_setsockopt(n, fd, 0xffff, 0x1006, tv, 16); printf(" %lld", (long long)coop_vnet_recvfrom(n, fd, got, 9, 0, NULL, NULL));
    t = now() - t; printf(" waited %s\n", t >= 158 && t < 1500 ? "160 ms" : "another time");
    coop_ldn_finalize(n); show_log(); coop_destroy(n);
    return 0;
}
static int env(void) {
    uint8_t uid[16] = {0}; coop_hooks h = {.log = keep, .build = build, .mods = mods};
    coop_node *n = coop_env_node(&h); int named = coop_env_uid(uid);
    printf("node %d, again the same %d, role %d, player %d %016llx\n", !!n, n == coop_env_node(NULL), n ? coop_role(n) : -1, named, (unsigned long long)fnv(uid, 16));
    show_log();
    return 0;
}

// ---------- config ----------
static int config(void) {
    static const char *modes[] = {NULL, "", "off", "0", "auto", "auto:", "auto:0", "auto:70000", "auto:7000", "autos", "host:", "host:0", "host:65535", "host:65536", "host:1x", "join:", "join:127.0.0.1", "join:localhost:5",
        "join:10.0.0.1:0", "join:10.0.0.1:99999", "join:192.168.1.2:47600", "join:8.8.8.8", "join:25.1.2.3", "join:26.1.2.3:4", "join:100.64.0.1", "join:1.2.3", "join:1.2.3.4.5", "join:256.1.1.1", "join:0.0.0.0", "join:224.0.0.1", "nonsense"};
    static const char *uids[] = {NULL, "", "0", "00000000000000000000000000000000", "0123456789abcdefFEDCBA9876543210", "0123456789abcdefFEDCBA987654321g"};
    static const char *inets[] = {NULL, "0", "1", "on", "yes"}, *rooms[] = {NULL, "ABCD-EFGH-JKMN-PQRS", "abcdefghjkmnpqro", "short"}, *relays[] = {NULL, "9.9.9.9", "9.9.9.9:70", "0.0.0.0", "x"};
    for (size_t a = 0; a < sizeof modes / sizeof *modes; a++) for (int u = 0; u < 6; u++) for (int i = 0; i < 5; i++) for (int r = 0; r < 4; r++) for (int y = 0; y < 5; y++) for (int cut = 0; cut < 2; cut++) {
        coop_cfg c; char err[320] = ""; memset(&c, 0xAA, sizeof c);
        int k = coop_cfg_parse_ex(&c, modes[a], uids[u], inets[i], rooms[r], relays[y], err, cut ? 20 : sizeof err);
        if (c.room_new) memset(c.room, 'n', 16);
        printf("%d %d %d %x %u %d %d %d %d %d %.17s %d %x %u %016llx %016llx %s\n", k, c.role, c.scope, c.addr, c.port, c.discovery, c.bind_loopback, c.platform, c.tcp_only, c.auth, c.room, c.room_new, c.relay_ip, c.relay_port,
               (unsigned long long)fnv(c.uid, 16), (unsigned long long)c.lcid, err);
    }
    return 0;
}

int main(int argc, char **argv) {
    signal(SIGPIPE, SIG_IGN);
    tcp_only = argc == 6 && argv[5][0] == '1';
    if (argc == 6 && !strcmp(argv[1], "host")) return talk_host(argv + 2);
    if (argc == 6 && !strcmp(argv[1], "join")) return talk_join(argv + 2);
    if (argc == 2 && !strcmp(argv[1], "feed-host")) return feed_host();
    if (argc == 2 && !strcmp(argv[1], "feed-station")) return feed_station();
    if (argc == 2 && !strcmp(argv[1], "sockets")) return sockets();
    if (argc == 2 && !strcmp(argv[1], "env")) return env();
    if (argc == 2 && !strcmp(argv[1], "config")) return config();
    return 2;
}
