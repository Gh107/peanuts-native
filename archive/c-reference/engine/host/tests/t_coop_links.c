// Peanuts Co-op's links under stress and bad input (engine/peanuts/coop/coop_mpnet.c, built in here so its static parsers can be called directly):
// - a station that stops reading: game datagrams for it are dropped once its link holds DGRAM_TX_MAX bytes, the link stays (host and station side)
// - links that never join: at most PENDING_PER_IP from one address; with every slot taken the oldest unjoined one makes room for a real station
// - malformed frames at host_frame, station_frame and conn_read, and NetworkInfos at cldn_info_sane
// - `fuzz <seconds>`: random and mutated frames after a valid HELLO (and JOIN), at a host over 127.0.0.1 and at a station's parser
// Plain C on 127.0.0.1 only, no host headers; built with ASan and UBSan
#include "coop_mpnet.c"
#include <arpa/inet.h>
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/sockios.h>
#include <netinet/in.h>
#include <poll.h>
#include <signal.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

static int checks, failures;
#define CHECK(c, what) do { checks++; if (!(c)) { failures++; fprintf(stderr, "FAIL: %s (line %d)\n", what, __LINE__); } } while (0)
static void quiet(void *u, const char *l) { (void)u; if (getenv("COOP_LOG")) fprintf(stderr, "  [coop] %s\n", l); }
static void msleep(int ms) { struct timespec t = {ms / 1000, (ms % 1000) * 1000000L}; nanosleep(&t, NULL); }

// ---------- frames and raw links ----------
static size_t frm(uint8_t *o, int type, const void *b, size_t n) { put32(o, (uint32_t)(n + 1)); o[4] = (uint8_t)type; if (n) memcpy(o + 5, b, n); return 5 + n; }
static void sendf(int s, int type, const void *b, size_t n) {
    static uint8_t o[5 + MP_FRAME_MAX]; size_t k = frm(o, type, b, n);
    if (send(s, o, k, MSG_NOSIGNAL | MSG_DONTWAIT) < 0) {}
}
static int dial_from(uint32_t src, uint16_t port, int rcvbuf) {   // a raw link to the host on 127.0.0.1 from a loopback address of our choice
    int s = socket(AF_INET, SOCK_STREAM, 0);
    if (rcvbuf) setsockopt(s, SOL_SOCKET, SO_RCVBUF, &rcvbuf, sizeof rcvbuf);
    struct sockaddr_in a = {.sin_family = AF_INET};
    if (src) { a.sin_addr.s_addr = htonl(src); if (bind(s, (struct sockaddr *)&a, sizeof a)) { perror("bind"); exit(2); } }
    a.sin_port = htons(port); a.sin_addr.s_addr = htonl(0x7F000001);
    if (connect(s, (struct sockaddr *)&a, sizeof a)) { perror("connect"); exit(2); }
    return s;
}
static void hello(int s) { uint8_t b[MP_HELLO_LEN] = {0}; put32(b, MP_MAGIC); put16(b + 4, MP_PROTO); b[6] = 1; b[7] = 0x42; sendf(s, M_HELLO, b, sizeof b); }
static void drain(int s) { uint8_t b[65536]; while (recv(s, b, sizeof b, MSG_DONTWAIT) > 0) {} }
static int link_closed(int s) {   // the host closed this raw link within about 2 s
    uint8_t b[4096]; struct pollfd p = {s, POLLIN, 0};
    for (int i = 0; i < 20; i++) if (poll(&p, 1, 100) > 0) { ssize_t k = recv(s, b, sizeof b, MSG_DONTWAIT); if (k == 0 || (k < 0 && errno != EAGAIN)) return 1; }
    return 0;
}
static int closed_now(int s) {   // the host has closed this raw link (whatever it sent before is read and dropped)
    uint8_t b[4096];
    for (;;) { ssize_t k = recv(s, b, sizeof b, MSG_DONTWAIT); if (k > 0) continue; return k == 0 || errno != EAGAIN; }
}
static uint64_t zero_sec_hash(void) { uint64_t h = 0xcbf29ce484222325ull; for (int i = 0; i < 0x44; i++) { h ^= 0; h *= 0x100000001b3ull; } return h; }
static void join_body(uint8_t *j, const uint8_t *netid) {   // a JOIN for the network netid with an all-zero SecurityConfig, version 0, build unknown
    memset(j, 0, MP_JOIN_LEN); memcpy(j, netid, 0x20); memcpy(j + 0x20, "visitor", 7); put64(j + 0x52, zero_sec_hash());
}

// ---------- nodes ----------
static coop_node *host_node(const char *spec) {
    coop_cfg c; char err[200];
    if (coop_cfg_parse(&c, spec, "11111111111111112222222222222222", err, sizeof err) != 1) { fprintf(stderr, "cfg: %s\n", err); exit(2); }
    c.hooks.log = quiet; c.discovery = 0;
    coop_node *n = coop_create(&c);
    uint8_t netcfg[0x20] = {0}, sec[0x44] = {0}, user[0x30] = {0};
    netcfg[0x12] = 8; memcpy(user, "host", 4);
    if (!n || coop_ldn_initialize(n) || coop_ldn_open_ap(n) || coop_ldn_create_network(n, netcfg, sec, user)) { fprintf(stderr, "host setup failed\n"); exit(2); }
    return n;
}
static int joined_links(coop_node *n) { int k = 0; cnode_lock(n); for (int i = 0; i < HOST_CONNS; i++) k += n->hc[i].state == CONN_READY && n->hc[i].node > 0; cnode_unlock(n); return k; }
static int held_links(coop_node *n) { int k = 0; cnode_lock(n); for (int i = 0; i < HOST_CONNS; i++) k += n->hc[i].state != CONN_FREE; cnode_unlock(n); return k; }
// A raw station joins host n: HELLO, SCAN_REQ, JOIN, the host's game reads the NetworkInfo, ACCEPT. Its datagrams then ride the link (it never says UHELLO)
static int raw_join(coop_node *n, int rcvbuf) {
    int s = dial_from(0, coop_port(n), rcvbuf); hello(s); msleep(100); drain(s);
    uint8_t info[LDN_NETINFO], j[MP_JOIN_LEN];
    coop_ldn_network_info(n, info);
    join_body(j, info); sendf(s, M_JOIN, j, sizeof j);
    for (int i = 0; i < 50 && !joined_links(n); i++) msleep(20);
    coop_ldn_network_info(n, info);   // the game reads the NetworkInfo: the ACCEPT goes
    msleep(100); drain(s);
    return s;
}

// A NetworkInfo the game may read: the host's, with node 1 (a station) added
static void info_with_station(coop_node *h, uint8_t *info) {
    coop_ldn_network_info(h, info);
    uint8_t *l = info + 0x50, *nd = l + 0x18 + 0x40;
    put32(nd, (get32(l + 0x18) & 0xFFFFFF00u) | 2); nd[0xA] = 1; nd[0xB] = 1; memcpy(nd + 0xC, "station", 8);
    l[0x17] = 2;
}

// ---------- 1. cldn_info_sane ----------
static void t_info_sane(const uint8_t *good) {
    uint8_t p[LDN_NETINFO]; char why[96];
#define MUT(stmt, want, what) do { memcpy(p, good, LDN_NETINFO); uint8_t *l = p + 0x50; (void)l; stmt; CHECK(cldn_info_sane(p, why, sizeof why) == (want), what); } while (0)
    MUT((void)0, 1, "the host's own NetworkInfo with a station is sane");
    MUT(p[0x26] = 33, 0, "an Ssid of 33 bytes");
    MUT(p[0x26] = 0xFF, 0, "an Ssid of 255 bytes");
    MUT(p[0x4B] = 1, 0, "NetworkType other than Ldn");
    MUT(l[0x16] = 0, 0, "NodeCountMax 0");
    MUT(l[0x16] = 9, 0, "NodeCountMax over 8");
    MUT(l[0x17] = 0, 0, "NodeCount 0");
    MUT(l[0x16] = 1, 0, "NodeCount 2 over NodeCountMax 1");
    MUT(l[0x17] = 3, 0, "NodeCount 3 with two nodes listed");
    MUT(put16(l + 0x21A, LDN_ADV_MAX + 1), 0, "AdvertiseDataSize over 0x180");
    MUT(put16(l + 0x21A, 0xFFFF), 0, "AdvertiseDataSize 0xFFFF");
    MUT(put16(l + 0x21A, LDN_ADV_MAX), 1, "AdvertiseDataSize 0x180 exactly");
    MUT(put32(l + 0x18, 0x0A000001u), 0, "a host address outside 169.254/16");
    MUT(put32(l + 0x18, get32(l + 0x18) + 1), 0, "a host address that does not end in .1");
    MUT(l[0x18 + 0x40 + 0xA] = 2, 0, "node 1 that says it is node 2");
    MUT(l[0x18 + 0x40 + 0xB] = 2, 0, "node 1 with IsConnected 2");
    MUT(put32(l + 0x18 + 0x40, get32(l + 0x18 + 0x40) + 5), 0, "node 1 at another address");
    MUT(memset(l + 0x18 + 0x40 + 0xC, 'a', 33), 0, "node 1's name without its NUL");
    MUT(l[0x18 + 0xB] = 0; l[0x17] = 1, 0, "node 0 (the host) not listed");
    MUT((l[0x18 + 0x40 * 5 + 0xB] = 0, memset(l + 0x18 + 0x40 * 5, 0x77, 0xB)), 1, "a slot that is not connected may hold junk (it is zeroed)");
    memcpy(p, good, LDN_NETINFO); p[0x50 + 0x21C + 4] = 0x55; put16(p + 0x50 + 0x21A, 2);
    CHECK(cldn_info_sane(p, why, sizeof why) && p[0x50 + 0x21C + 4] == 0, "advertise bytes past the size are zeroed");
#undef MUT
}

// ---------- 2. host_frame and conn_read, called directly on a host's link (a socket pair; the node lock held so the I/O thread keeps out) ----------
typedef struct { coop_node *n; conn *c; peer *p; int far; } tl;   // a test link: far is our end
static tl tl_host(coop_node *n, int state) {
    int sv[2]; socketpair(AF_UNIX, SOCK_STREAM, 0, sv);
    fcntl(sv[0], F_SETFL, O_NONBLOCK); fcntl(sv[1], F_SETFL, O_NONBLOCK);
    conn *c = NULL;
    for (int i = HOST_CONNS - 1; i >= 0 && !c; i--) if (n->hc[i].state == CONN_FREE) c = &n->hc[i];
    conn_init(c, sv[0], state); c->peer_ip = 0x7F000009u; c->peer_port = 1;
    return (tl){n, c, NULL, sv[1]};
}
static void tl_free(tl *t) {
    if (!t->p && t->c->node > 0) cmp_host_drop(t->n, t->c);
    close(t->c->s); conn_init(t->c, CSOCK_BAD, CONN_FREE); close(t->far);
    if (t->p) { t->p->used = 0; }
}
static void tl_feed(tl *t, const void *b, size_t n) { if (n && send(t->far, b, n, MSG_NOSIGNAL) < 0) {} conn_read(t->n, t->c, t->p); }
static void tl_frame(tl *t, int type, const void *b, size_t n) { static uint8_t o[5 + MP_FRAME_MAX]; tl_feed(t, o, frm(o, type, b, n)); }
static int tl_reply(tl *t) {   // the type of the first frame the node sent back on this link, or 0
    uint8_t b[8192]; ssize_t k = recv(t->far, b, sizeof b, MSG_DONTWAIT);
    return k >= 5 ? b[4] : 0;
}
static void t_host_frames(coop_node *h) {
    uint8_t hb[MP_HELLO_LEN] = {0}; put32(hb, MP_MAGIC); put16(hb + 4, MP_PROTO); hb[6] = 1;
    cnode_lock(h);
    uint64_t bad0;
#define BAD(setup, what) do { tl t = tl_host(h, CONN_HELLO); bad0 = h->bad_input; setup; CHECK(h->bad_input == bad0 + 1 && t.c->closing == 2, what); tl_free(&t); } while (0)
    BAD(({ uint8_t z[5] = {0}; tl_feed(&t, z, 5); }), "conn_read: frame length 0");
    BAD(({ uint8_t z[5]; put32(z, MP_FRAME_MAX + 1); z[4] = M_HELLO; tl_feed(&t, z, 5); }), "conn_read: frame length over MP_FRAME_MAX");
    BAD(({ uint8_t z[5]; put32(z, 0xFFFFFFFFu); z[4] = M_HELLO; tl_feed(&t, z, 5); }), "conn_read: frame length 0xFFFFFFFF");
    BAD(tl_frame(&t, M_PING, NULL, 0), "host_frame: a PING before the HELLO");
    BAD(tl_frame(&t, M_HELLO, hb, 5), "host_frame: a HELLO of 5 bytes");
    BAD(({ uint8_t x[MP_HELLO_LEN]; memcpy(x, hb, sizeof x); x[0] ^= 1; tl_frame(&t, M_HELLO, x, sizeof x); }), "host_frame: a HELLO with a bad magic");
    BAD(tl_frame(&t, M_HELLO, hb, 10), "host_frame: a HELLO cut after the protocol");
    {   // another protocol: told this host's, closed after it, not counted as malformed
        tl t = tl_host(h, CONN_HELLO); bad0 = h->bad_input;
        uint8_t x[MP_HELLO_LEN]; memcpy(x, hb, sizeof x); put16(x + 4, 77); tl_frame(&t, M_HELLO, x, sizeof x);
        CHECK(h->bad_input == bad0 && t.c->closing == 1 && tl_reply(&t) == M_WELCOME, "host_frame: another protocol gets a WELCOME and a close");
        tl_free(&t);
    }
    {   // a truncated frame waits for the rest; the peer's close then ends the link without a malformed count
        tl t = tl_host(h, CONN_HELLO); bad0 = h->bad_input;
        uint8_t o[64] = {0}; size_t on = frm(o, M_HELLO, hb, sizeof hb); tl_feed(&t, o, 12);
        CHECK(t.c->rxn == 12 && !t.c->closing && t.c->state == CONN_HELLO, "conn_read: a frame cut short is kept until the rest comes");
        tl_feed(&t, o + 12, on - 12);
        CHECK(t.c->state == CONN_READY && t.c->rxn == 0 && tl_reply(&t) == M_WELCOME, "conn_read: and read whole once it does");
        tl_frame(&t, M_PING, NULL, 0); CHECK(tl_reply(&t) == M_PONG, "a PING gets a PONG");
        put32(o, 100); tl_feed(&t, o, 30); shutdown(t.far, SHUT_WR); conn_read(h, t.c, NULL);
        CHECK(h->bad_input == bad0 && t.c->closing == 3, "conn_read: a link closed in the middle of a frame is closed, not malformed");
        tl_free(&t);
    }
    {   // a READY link that has not joined
        tl t = tl_host(h, CONN_HELLO); tl_frame(&t, M_HELLO, hb, sizeof hb); tl_reply(&t);
        uint8_t j[MP_JOIN_LEN], netid[0x20]; memcpy(netid, h->info, 0x20);
        bad0 = h->bad_input; uint64_t rj = h->refused_join, rx = h->st_tcp_rx;
        join_body(j, netid); j[0] ^= 1; tl_frame(&t, M_JOIN, j, sizeof j);
        CHECK(h->refused_join == rj + 1 && tl_reply(&t) == M_REFUSE && t.c->node <= 0 && !t.c->closing, "host_frame: a JOIN for another network is refused, the link stays");
        uint8_t dg[MP_DG_HDR + 8] = {0}; tl_frame(&t, M_DGRAM, dg, sizeof dg);
        CHECK(h->st_tcp_rx == rx && !t.c->closing, "host_frame: a datagram before joining is ignored");
        tl_frame(&t, 200, "zz", 2); tl_frame(&t, M_LEAVE, NULL, 0); tl_frame(&t, M_ACCEPT, NULL, 0);
        CHECK(h->bad_input == bad0 && !t.c->closing && t.c->state == CONN_READY, "host_frame: unknown types, a LEAVE before joining and a station's ACCEPT are ignored");
        tl_free(&t);
        BAD(({ tl_frame(&t, M_HELLO, hb, sizeof hb); tl_frame(&t, M_JOIN, j, 0x40); }), "host_frame: a JOIN cut short");
        BAD(({ tl_frame(&t, M_HELLO, hb, sizeof hb); join_body(j, netid); memcpy(j + 0x5A, "zzzzzzzzzzzzzzzz", 16); tl_frame(&t, M_JOIN, j, sizeof j); }),
            "host_frame: a JOIN whose build ID is not 16 hex digits");
    }
#undef BAD
    cnode_unlock(h);
}

// ---------- 3. station_frame and conn_read on a station's link to a host (a node that is not started: nothing else touches it) ----------
static tl tl_station(coop_node *n, int state) {
    int sv[2]; socketpair(AF_UNIX, SOCK_STREAM, 0, sv);
    fcntl(sv[0], F_SETFL, O_NONBLOCK); fcntl(sv[1], F_SETFL, O_NONBLOCK);
    peer *p = &n->pr[0]; p->used = 1; p->ip = 0x7F000001u; p->port = 1; p->udp_port = 0; p->compat = 0;
    conn_init(&p->c, sv[0], state); p->c.peer_ip = p->ip; p->c.peer_port = 1;
    return (tl){n, &p->c, p, sv[1]};
}
static void station_reset(coop_node *s) {   // back to a station that scanned the host and waits for its ACCEPT
    s->ls = COOP_LS_STATION; s->upi = -1; s->self = 0; s->token = 0; s->subnet = 0; s->have_info = 0;
    s->join_wait = 1; s->join_peer = 0; s->join_done = 0; s->join_result = COOP_LDN_CONNECT_TIMEOUT;
}
static void t_station_frames(coop_node *s, const uint8_t *good) {
    uint8_t w[MP_WELCOME_LEN] = {0}; put32(w, MP_MAGIC); put16(w + 4, MP_PROTO);
    uint8_t sr[1 + MP_IDENT_LEN + LDN_NETINFO] = {1}; memcpy(sr + 1 + MP_IDENT_LEN, good, LDN_NETINFO);
    uint8_t acc[9 + LDN_NETINFO]; acc[0] = 1; put64(acc + 1, 0x1234); memcpy(acc + 9, good, LDN_NETINFO);
    uint64_t bad0;
    cnode_lock(s);
    station_reset(s);
#define BAD(state, setup, what) do { tl t = tl_station(s, state); bad0 = s->bad_input; setup; CHECK(s->bad_input == bad0 + 1 && t.c->closing == 2, what); tl_free(&t); } while (0)
    BAD(CONN_HELLO, tl_frame(&t, M_SCAN_RESP, sr, sizeof sr), "station_frame: a SCAN_RESP before the WELCOME");
    BAD(CONN_HELLO, tl_frame(&t, M_WELCOME, w, 6), "station_frame: a WELCOME cut after the protocol");
    BAD(CONN_HELLO, ({ uint8_t x[MP_WELCOME_LEN]; memcpy(x, w, sizeof x); memcpy(x + 8, "GGGGGGGGGGGGGGGG", 16); tl_frame(&t, M_WELCOME, x, sizeof x); }),
        "station_frame: a WELCOME whose build ID is not hex");
    BAD(CONN_READY, tl_frame(&t, M_SCAN_RESP, sr, 3), "station_frame: a SCAN_RESP of 3 bytes");
    BAD(CONN_READY, tl_frame(&t, M_SCAN_RESP, sr, 1 + MP_IDENT_LEN + 0x100), "station_frame: a SCAN_RESP that says it has a NetworkInfo, cut short");
    BAD(CONN_READY, ({ uint8_t x[sizeof sr]; memcpy(x, sr, sizeof x); x[1] = '!'; tl_frame(&t, M_SCAN_RESP, x, sizeof x); }), "station_frame: a SCAN_RESP with a bad build ID");
    BAD(CONN_READY, tl_frame(&t, M_ACCEPT, acc, 100), "station_frame: an ACCEPT cut short");
    BAD(CONN_READY, tl_frame(&t, M_REFUSE, "ab", 2), "station_frame: a REFUSE of 2 bytes");
    {
        tl t = tl_station(s, CONN_HELLO); bad0 = s->bad_input;
        uint8_t x[MP_WELCOME_LEN]; memcpy(x, w, sizeof x); put16(x + 4, 9); tl_frame(&t, M_WELCOME, x, sizeof x);
        CHECK(s->bad_input == bad0 && t.p->compat == -2 && t.c->closing == 1, "station_frame: a host of another protocol is hidden, not malformed");
        tl_free(&t);
    }
    tl t = tl_station(s, CONN_HELLO);
    tl_frame(&t, M_WELCOME, w, sizeof w);
    CHECK(t.c->state == CONN_READY && !t.c->closing, "station_frame: a good WELCOME");
    t.p->scan_wait = 1; bad0 = s->bad_input;
    { uint8_t x[sizeof sr]; memcpy(x, sr, sizeof x); x[1 + MP_IDENT_LEN + 0x26] = 40; tl_frame(&t, M_SCAN_RESP, x, sizeof x); }
    CHECK(s->bad_input == bad0 + 1 && !t.p->scan_has && t.p->scan_done && !t.c->closing, "station_frame: a scanned NetworkInfo with an Ssid of 40 bytes is not listed");
    tl_frame(&t, M_SCAN_RESP, sr, sizeof sr);
    CHECK(t.p->scan_has && !memcmp(t.p->scan_info, good, 0x20), "station_frame: a good one is");
    // ACCEPTs the game must not read: the station leaves and Connect fails, the link stays
    static const char *bad_acc[] = {
        "station_frame: an ACCEPT for node 3, which is not this station", "station_frame: an ACCEPT for node 0 (the host's)",
        "station_frame: an ACCEPT for node 200", "station_frame: an ACCEPT with NodeCount over NodeCountMax",
        "station_frame: an ACCEPT with AdvertiseDataSize 0x400", "station_frame: an ACCEPT with an Ssid of 200 bytes",
        "station_frame: an ACCEPT for another network than the one scanned",
    };
    for (size_t i = 0; i < sizeof bad_acc / sizeof bad_acc[0]; i++) {
        station_reset(s); bad0 = s->bad_input;
        uint8_t x[sizeof acc]; memcpy(x, acc, sizeof x);
        switch (i) {
        case 0: x[0] = 3; break;
        case 1: x[0] = 0; break;
        case 2: x[0] = 200; break;
        case 3: x[9 + 0x50 + 0x17] = 9; break;
        case 4: put16(x + 9 + 0x50 + 0x21A, 0x400); break;
        case 5: x[9 + 0x26] = 200; break;
        default: x[9 + 0x10] ^= 1; break;
        }
        tl_frame(&t, M_ACCEPT, x, sizeof x);
        CHECK(s->bad_input == bad0 + 1 && s->join_done && s->join_result == COOP_LDN_CONNECT_REJECTED && s->ls == COOP_LS_STATION && !t.c->closing &&
              tl_reply(&t) == M_LEAVE, bad_acc[i]);
    }
    s->join_wait = 0; s->join_done = 0;
    tl_frame(&t, M_ACCEPT, acc, sizeof acc);
    CHECK(!s->join_done && tl_reply(&t) == M_LEAVE && s->ls == COOP_LS_STATION, "station_frame: an ACCEPT nobody waits for gets a LEAVE");
    station_reset(s);
    tl_frame(&t, M_ACCEPT, acc, sizeof acc);
    CHECK(s->join_done && s->join_result == 0 && s->ls == COOP_LS_STATION_CONNECTED && s->self == 1 && s->upi == 0, "station_frame: the good ACCEPT joins");
    // joined: SYNCs the game must not read are ignored, the link stays
    static const char *bad_sync[] = {
        "station_frame: a SYNC with NodeCount 9", "station_frame: a SYNC without this station", "station_frame: a SYNC on another subnet",
        "station_frame: a SYNC for another network", "station_frame: a SYNC with AdvertiseDataSize 0x181",
    };
    for (size_t i = 0; i < sizeof bad_sync / sizeof bad_sync[0]; i++) {
        bad0 = s->bad_input; uint64_t gen = s->info_gen;
        uint8_t x[LDN_NETINFO]; memcpy(x, good, sizeof x);
        switch (i) {
        case 0: x[0x50 + 0x17] = 9; break;
        case 1: x[0x50 + 0x18 + 0x40 + 0xB] = 0; x[0x50 + 0x17] = 1; break;
        case 2: put32(x + 0x68, get32(x + 0x68) ^ 0x100); put32(x + 0x68 + 0x40, get32(x + 0x68 + 0x40) ^ 0x100); break;
        case 3: x[0] ^= 1; break;
        default: put16(x + 0x50 + 0x21A, 0x181); break;
        }
        tl_frame(&t, M_SYNC, x, sizeof x);
        CHECK(s->bad_input == bad0 + 1 && s->info_gen == gen && !t.c->closing && s->ls == COOP_LS_STATION_CONNECTED, bad_sync[i]);
    }
    { uint64_t gen = s->info_gen; tl_frame(&t, M_SYNC, good, LDN_NETINFO); CHECK(s->info_gen == gen + 1, "station_frame: a good SYNC is taken"); }
    { uint8_t d[MP_DG_HDR + 4] = {0}; put32(d, 0x0A000002u); put32(d + 4, 0xFFFFFFFFu); tl_frame(&t, M_DGRAM, d, sizeof d); tl_frame(&t, M_DGRAM, d, 5); }
    CHECK(!t.c->closing, "station_frame: datagrams from outside the network or cut short are dropped, the link stays");
    tl_frame(&t, M_KICK, "\xC8", 1);
    CHECK(s->ls == COOP_LS_STATION && s->reason == COOP_DR_SIGNAL_LOST, "station_frame: a KICK with reason 200 ends the join as a lost signal");
    bad0 = s->bad_input;
    tl_frame(&t, M_SYNC, good, 10);
    CHECK(s->bad_input == bad0 + 1 && t.c->closing == 2, "station_frame: a SYNC cut short closes the link");
    tl_free(&t);
#undef BAD
    station_reset(s); s->join_wait = 0; s->ls = COOP_LS_NONE;
    cnode_unlock(s);
}

// ---------- 4. a station that stops reading ----------
static void t_stalled(void) {
    // the host: a raw station joins and then never reads; 1,460-byte broadcasts ride its link (too big for one unfragmented UDP packet)
    coop_node *n = host_node("host:0");
    int st = raw_join(n, 4096);
    CHECK(joined_links(n) == 1, "the raw station joined");
    {   // malformed datagrams from a joined station: ignored, the link stays
        uint64_t rx = n->st_tcp_rx;
        static uint8_t d[MP_DG_HDR + COOP_DGRAM_MAX + 1];
        sendf(st, M_DGRAM, d, 5); sendf(st, M_DGRAM, d, sizeof d); msleep(100);
        CHECK(n->st_tcp_rx == rx && joined_links(n) == 1, "a joined station's datagrams cut short or over 4,096 bytes are dropped, the link stays");
    }
    int fd = coop_vnet_socket(n, 2, 2, 17);
    uint32_t sub = 0, mask = 0; coop_ldn_ipv4(n, &sub, &mask);
    uint8_t sa[16] = {16, 2, 0xC1, 0x7A, 169, 254, (uint8_t)(sub >> 8), 255};
    static uint8_t dg[1460]; memset(dg, 0x5A, sizeof dg);
    size_t maxq = 0; int maxk = 0;
    uint64_t drops0 = n->rate_drops;
    for (int t = 0; t < 3 * 60; t++) {   // 3 s at 600 a second (ten players at 60); the station pings once a second and never reads
        for (int r = 0; r < 10; r++) coop_vnet_sendto(n, fd, dg, sizeof dg, 0, sa, 16);
        if (t % 60 == 0) sendf(st, M_PING, NULL, 0);
        cnode_lock(n);
        for (int i = 0; i < HOST_CONNS; i++) if (n->hc[i].node > 0) { if (n->hc[i].txn > maxq) maxq = n->hc[i].txn; int k = 0; if (!ioctl(n->hc[i].s, SIOCOUTQNSD, &k) && k > maxk) maxk = k; }
        cnode_unlock(n);
        msleep(16);
    }
    coop_stats s; coop_get_stats(n, &s);
    printf("stalled station: %zu bytes most in the host's link buffer, %d most unsent in the kernel; %llu datagrams dropped, %llu sent on the link\n", maxq, maxk,
           (unsigned long long)(s.rate_drops - drops0), (unsigned long long)s.tcp_tx);
    CHECK(maxq <= DGRAM_TX_MAX + 5 + MP_DG_HDR + COOP_DGRAM_MAX + 64, "the host's buffer for a stalled station stays near 64 KiB");
    CHECK(maxk <= 2 * 16384, "the kernel holds at most about 16 KiB unsent for it (TCP_NOTSENT_LOWAT)");
    CHECK(s.rate_drops - drops0 > 1000, "datagrams for it are dropped and counted");
    CHECK(s.links == 1 && joined_links(n) == 1, "the stalled station is not dropped");
    drain(st);
    for (int t = 0; t < 50; t++) { drain(st); msleep(20); }
    uint64_t tx = n->st_tcp_tx;
    coop_vnet_sendto(n, fd, dg, sizeof dg, 0, sa, 16);
    CHECK(n->st_tcp_tx == tx + 1, "once it reads again, datagrams go to it again");
    coop_vnet_close(n, fd);
    close(st); coop_destroy(n);

    // the station: its link to the host stops taking bytes (a socket pair nobody reads); its datagrams for the host are dropped the same way
    coop_cfg c; char err[200];
    if (coop_cfg_parse(&c, "join:127.0.0.1:1", "33333333333333334444444444444444", err, sizeof err) != 1) exit(2);
    c.hooks.log = quiet; c.tcp_only = 1;
    coop_node *sn = coop_create(&c);
    int sv[2]; socketpair(AF_UNIX, SOCK_STREAM, 0, sv); fcntl(sv[0], F_SETFL, O_NONBLOCK);
    int small = 4096; setsockopt(sv[0], SOL_SOCKET, SO_SNDBUF, &small, sizeof small); setsockopt(sv[1], SOL_SOCKET, SO_RCVBUF, &small, sizeof small);
    cnode_lock(sn);
    peer *p = &sn->pr[0]; p->used = 1; p->ip = 0x7F000001u; conn_init(&p->c, sv[0], CONN_READY);
    sn->ls = COOP_LS_STATION_CONNECTED; sn->upi = 0; sn->self = 1; sn->subnet = 0xA9FE0500u;
    size_t most = 0;
    for (int i = 0; i < 3000; i++) { cmp_route(sn, 1, 0xA9FE0502u, 5000, 0xA9FE0501u, 5000, dg, sizeof dg); if (p->c.txn > most) most = p->c.txn; }
    CHECK(most <= DGRAM_TX_MAX + 5 + MP_DG_HDR + COOP_DGRAM_MAX && sn->rate_drops > 2000 && !p->c.closing, "a station's link to a stalled host: near 64 KiB, the rest dropped, the link kept");
    uint8_t r[LDN_NETINFO] = {0}; size_t was = p->c.txn;
    cmp_send_frame(sn, &p->c, M_SYNC, r, LDN_NETINFO);
    CHECK(p->c.txn == was + 5 + LDN_NETINFO && !p->c.closing, "control frames still queue past it");
    close(sv[0]); conn_init(&p->c, CSOCK_BAD, CONN_FREE); p->used = 0; sn->ls = COOP_LS_NONE; sn->upi = -1;
    cnode_unlock(sn);
    close(sv[1]); coop_destroy(sn);
}

// ---------- 5. links that never join ----------
static void t_unjoined(void) {
    // 16 links from one address that say HELLO and answer PINGs: at most 4 are held, and a real station (another address) still joins
    coop_node *h = host_node("host:0");
    uint16_t port = coop_port(h);
    int s[16];
    for (int i = 0; i < 16; i++) { s[i] = dial_from(0x7F000002u, port, 0); hello(s[i]); msleep(60); }
    for (int t = 0; t < 4; t++) { for (int i = 0; i < 16; i++) { sendf(s[i], M_PING, NULL, 0); drain(s[i]); } msleep(250); }
    int held = held_links(h);
    printf("unjoined links: %d of 16 from one address held\n", held);
    CHECK(held == PENDING_PER_IP, "16 unjoined links from one address: 4 held");
    coop_cfg c; char err[200];
    char spec[64]; snprintf(spec, sizeof spec, "join:127.0.0.1:%u", port);
    if (coop_cfg_parse(&c, spec, "33333333333333334444444444444444", err, sizeof err) != 1) exit(2);
    c.hooks.log = quiet; c.discovery = 0;
    coop_node *st = coop_create(&c);
    static uint8_t found[LDN_NETINFO * 2]; int nf = 0; uint8_t filter[0x60] = {0}, sec[0x44] = {0}, us[0x30] = {0};
    memcpy(us, "Station", 7);
    assert(coop_ldn_initialize(st) == 0 && coop_ldn_open_station(st) == 0);
    CHECK(coop_ldn_scan(st, found, &nf, 2, filter, 0) == 0 && nf == 1, "the real station finds the host");
    CHECK(coop_ldn_connect(st, found, sec, us, 0, 0) == 0 && coop_ldn_state(st) == COOP_LS_STATION_CONNECTED, "and joins");
    coop_ldn_finalize(st);
    for (int i = 0; i < 16; i++) close(s[i]);
    coop_destroy(h);

    // every slot taken by unjoined links (four addresses, four each): the oldest makes room for the real station, a joined one never does
    h = host_node("host:0"); port = coop_port(h);
    int victim = raw_join(h, 0);
    CHECK(joined_links(h) == 1, "a raw station joins first");
    int k = 0;
    for (int a = 0; a < 4; a++) for (int i = 0; i < 4 && k < 15; i++, k++) { s[k] = dial_from(0x7F000003u + (uint32_t)a, port, 0); hello(s[k]); msleep(30); }
    for (int t = 0; t < 30 && held_links(h) < 16; t++) msleep(20);
    CHECK(held_links(h) == 16, "15 unjoined links and the joined one fill every slot");
    int late = dial_from(0x7F000002u, port, 0); hello(late);
    sendf(victim, M_PING, NULL, 0);
    CHECK(!link_closed(late), "a 17th link gets a slot");
    CHECK(link_closed(s[0]), "the oldest link of an address with 4 unjoined links was closed for it");
    sendf(victim, M_PING, NULL, 0);
    CHECK(joined_links(h) == 1 && !link_closed(victim), "the joined station was not");
    sendf(victim, M_PING, NULL, 0);
    snprintf(spec, sizeof spec, "join:127.0.0.1:%u", port);
    coop_cfg_parse(&c, spec, "33333333333333334444444444444444", err, sizeof err); c.hooks.log = quiet; c.discovery = 0;
    coop_destroy(st); st = coop_create(&c);
    assert(coop_ldn_initialize(st) == 0 && coop_ldn_open_station(st) == 0);
    nf = 0;
    CHECK(coop_ldn_scan(st, found, &nf, 2, filter, 0) == 0 && nf == 1 && coop_ldn_connect(st, found, sec, us, 0, 0) == 0, "a real station still joins a full host");
    CHECK(joined_links(h) == 2, "the host has both stations");
    coop_ldn_finalize(st); coop_destroy(st);
    for (int i = 0; i < 15; i++) close(s[i]);
    close(late); close(victim); coop_destroy(h);

    // a real station's scanning link (one, from its own address) opened first, then 15 links from 4 other addresses fill every slot: a link from a
    // fifth address takes the place of one of theirs, not the station's
    h = host_node("host:0"); port = coop_port(h);
    int honest = dial_from(0, port, 0); hello(honest); msleep(60);
    k = 0;
    for (int a = 0; a < 4; a++) for (int i = 0; i < 4 && k < 15; i++, k++) { s[k] = dial_from(0x7F000003u + (uint32_t)a, port, 0); hello(s[k]); msleep(30); }
    for (int t = 0; t < 30 && held_links(h) < 16; t++) msleep(20);
    CHECK(held_links(h) == 16, "the station's link and 15 others fill every slot");
    late = dial_from(0x7F000007u, port, 0); hello(late);
    sendf(honest, M_PING, NULL, 0);
    CHECK(link_closed(s[0]), "a link from the address with the most unjoined links (its oldest) makes room");
    CHECK(!link_closed(honest), "the station's one scanning link, the oldest of all, stays");
    CHECK(held_links(h) == 16, "and the new link holds the freed slot");
    for (int i = 0; i < 15; i++) close(s[i]);
    close(late); close(honest); coop_destroy(h);

    // 9 links queued at once (the listen backlog holds 8 + 1) at a full host: zap[] holds 8 evicted sockets until the poll ends, so 8 are let in
    // and the 9th is refused at once; no evicted socket is closed while the poll's results are still being read
    h = host_node("host:0"); port = coop_port(h);
    for (int a = 0; a < 4; a++) for (int i = 0; i < 4; i++) { s[a * 4 + i] = dial_from(0x7F000003u + (uint32_t)a, port, 0); hello(s[a * 4 + i]); msleep(60); }
    for (int t = 0; t < 30 && held_links(h) < 16; t++) msleep(20);
    CHECK(held_links(h) == 16, "16 unjoined links from 4 addresses fill every slot");
    msleep(1100);   // RATE_ACCEPTS refills
    int q[9];
    cnode_lock(h);   // the I/O thread waits: the 9 links queue in the listen backlog and are accepted in one host_accept
    for (int i = 0; i < 9; i++) { q[i] = dial_from(0x7F00000Au + (uint32_t)i, port, 0); hello(q[i]); }
    cnode_unlock(h);
    msleep(300);
    int in_new = 0, in_old = 0;
    cnode_lock(h);
    for (int i = 0; i < HOST_CONNS; i++) {
        if (h->hc[i].state == CONN_FREE) continue;
        uint32_t ip = h->hc[i].peer_ip;
        in_new += ip >= 0x7F00000Au && ip < 0x7F00000Au + 9; in_old += ip >= 0x7F000003u && ip < 0x7F000007u;
    }
    int nz = h->nzap;
    cnode_unlock(h);
    int closed_new = 0, closed_old = 0;
    for (int i = 0; i < 9; i++) closed_new += closed_now(q[i]);
    for (int i = 0; i < 16; i++) closed_old += closed_now(s[i]);
    printf("9 queued links at a full host: %d let in, %d refused; %d old links closed, zap after the poll %d\n", in_new, closed_new, closed_old, nz);
    CHECK(in_new == 8 && closed_new == 1, "9 queued links: 8 let in, the 9th refused at once");
    CHECK(in_old == 8 && closed_old == 8 && nz == 0, "8 old links closed, after the poll");
    for (int i = 0; i < 16; i++) close(s[i]);
    for (int i = 0; i < 9; i++) close(q[i]);
    coop_destroy(h);
}

// ---------- fuzz ----------
static uint64_t rs = 0x9E3779B97F4A7C15ull;
static uint32_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return (uint32_t)rs; }
static size_t mutate(uint8_t *b, size_t n, size_t cap) {   // a few changes to a valid body: bytes, a cut, a longer tail
    int k = 1 + (int)(rnd() % 4);
    for (int i = 0; i < k; i++) {
        switch (rnd() % 6) {
        case 0: case 1: if (n) b[rnd() % n] ^= (uint8_t)(1 << (rnd() % 8)); break;
        case 2: if (n) b[rnd() % n] = (uint8_t)rnd(); break;
        case 3: if (n) n = rnd() % n; break;
        case 4: { size_t add = rnd() % 64; if (n + add > cap) add = cap - n; for (size_t j = 0; j < add; j++) b[n + j] = (uint8_t)rnd(); n += add; break; }
        case 5: if (n >= 2) { size_t at = rnd() % (n - 1); put16(b + at, rnd() % 3 ? (uint32_t)(rnd() % 0x500) : 0xFFFF); } break;
        }
    }
    return n;
}
static void fuzz(int secs) {
    coop_node *h = host_node("host:0");
    uint16_t port = coop_port(h);
    int64_t end = cplat_now_ms() + secs * 1000LL / 2;
    long links = 0, frames = 0, joins = 0;
    static uint8_t o[5 + MP_FRAME_MAX + 64], b[MP_FRAME_MAX];
    while (cplat_now_ms() < end) {   // the host over 127.0.0.1: a valid HELLO, often a valid JOIN, then mutated frames of every type
        int s = dial_from(0, port, 0); links++;
        hello(s);
        uint8_t info[LDN_NETINFO]; coop_ldn_network_info(h, info);
        if (rnd() % 3) { uint8_t j[MP_JOIN_LEN]; join_body(j, info); sendf(s, M_JOIN, j, sizeof j); msleep(5); coop_ldn_network_info(h, info); joins++; }
        for (int i = 0; i < 100; i++) {
            int type = rnd() % 10 ? (int)(1 + rnd() % 13) : (int)(rnd() & 0xFF); size_t n = 0;
            switch (type) {
            case M_HELLO: memset(b, 0, MP_HELLO_LEN); put32(b, MP_MAGIC); put16(b + 4, MP_PROTO); n = MP_HELLO_LEN; break;
            case M_JOIN: join_body(b, info); n = MP_JOIN_LEN; break;
            case M_DGRAM: { uint32_t sub = get32(info + 0x68) & 0xFFFFFF00u; put32(b, sub | 2); put32(b + 4, rnd() % 2 ? sub | 0xFF : sub | (1 + rnd() % 9));
                            put16(b + 8, 5000); put16(b + 10, 5000); n = MP_DG_HDR + rnd() % 1600; memset(b + MP_DG_HDR, 0x33, n - MP_DG_HDR); break; }
            case M_SCAN_RESP: case M_ACCEPT: case M_SYNC: n = 9 + LDN_NETINFO; b[0] = 1; memcpy(b + 9, info, LDN_NETINFO); break;
            default: n = rnd() % 32; for (size_t j = 0; j < n; j++) b[j] = (uint8_t)rnd(); break;
            }
            if (rnd() % 4) n = mutate(b, n, sizeof b);
            size_t k = frm(o, type, b, n);
            if (rnd() % 16 == 0) put32(o, rnd() % 2 ? rnd() : (uint32_t)(n + 1 + rnd() % 8));   // a wrong frame length
            if (send(s, o, rnd() % 32 ? k : rnd() % k, MSG_NOSIGNAL | MSG_DONTWAIT) < 0) break;   // and now and then a frame cut short
            frames++;
            drain(s);
            if (i % 25 == 0) coop_ldn_network_info(h, info);
        }
        msleep(5); close(s);
        if (links % 10 == 0) msleep(500);   // under RATE_ACCEPTS
    }
    coop_stats st; coop_get_stats(h, &st);
    printf("fuzz host: %ld links (%ld with a JOIN), %ld frames; bad_input %llu, rate_drops %llu, refused_join %llu\n", links, joins, frames,
           (unsigned long long)st.bad_input, (unsigned long long)st.rate_drops, (unsigned long long)st.refused_join);
    uint8_t good[LDN_NETINFO]; info_with_station(h, good);
    coop_destroy(h);

    // a station's parser through conn_read: a valid WELCOME, a scan and an ACCEPT now and then, and mutated host frames of every type
    coop_cfg c; char err[200];
    if (coop_cfg_parse(&c, "join:127.0.0.1:1", "33333333333333334444444444444444", err, sizeof err) != 1) exit(2);
    c.hooks.log = quiet; c.tcp_only = 1;
    coop_node *sn = coop_create(&c);
    end = cplat_now_ms() + secs * 1000LL / 2; long sframes = 0, sjoins = 0;
    cnode_lock(sn);
    while (cplat_now_ms() < end) {
        station_reset(sn);
        tl t = tl_station(sn, CONN_HELLO);
        uint8_t w[MP_WELCOME_LEN] = {0}; put32(w, MP_MAGIC); put16(w + 4, MP_PROTO);
        tl_frame(&t, M_WELCOME, w, sizeof w);
        t.p->scan_wait = 1; memcpy(t.p->scan_info, good, LDN_NETINFO);
        for (int i = 0; i < 200 && t.c->state != CONN_FREE && !t.c->closing; i++) {
            int type = rnd() % 10 ? (int)(1 + rnd() % 13) : (int)(rnd() & 0xFF); size_t n = 0;
            switch (type) {
            case M_WELCOME: memcpy(b, w, sizeof w); n = sizeof w; break;
            case M_SCAN_RESP: b[0] = 1; memset(b + 1, 0, MP_IDENT_LEN); memcpy(b + 1 + MP_IDENT_LEN, good, LDN_NETINFO); n = 1 + MP_IDENT_LEN + LDN_NETINFO; break;
            case M_ACCEPT: b[0] = (uint8_t)(rnd() % 3 ? 1 : rnd()); put64(b + 1, rnd()); memcpy(b + 9, good, LDN_NETINFO); n = 9 + LDN_NETINFO;
                           if (sn->ls != COOP_LS_STATION_CONNECTED) station_reset(sn); break;
            case M_SYNC: memcpy(b, good, LDN_NETINFO); n = LDN_NETINFO; break;
            case M_REFUSE: put32(b, rnd()); n = 4; break;
            case M_KICK: b[0] = (uint8_t)rnd(); n = rnd() % 2; break;
            case M_DGRAM: put32(b, 0xA9FE0000u | (rnd() & 0xFFFF)); put32(b + 4, rnd() % 2 ? 0xFFFFFFFFu : rnd()); put16(b + 8, 1); put16(b + 10, 1);
                          n = MP_DG_HDR + rnd() % 1600; memset(b + MP_DG_HDR, 7, n - MP_DG_HDR); break;
            default: n = rnd() % 32; for (size_t j = 0; j < n; j++) b[j] = (uint8_t)rnd(); break;
            }
            if (rnd() % 4) n = mutate(b, n, sizeof b);
            size_t k = frm(o, type, b, n);
            if (rnd() % 16 == 0) put32(o, rnd() % 2 ? rnd() : (uint32_t)(n + 1 + rnd() % 8));
            tl_feed(&t, o, rnd() % 32 ? k : rnd() % k);
            sframes++; sjoins += sn->ls == COOP_LS_STATION_CONNECTED;
            drain(t.far);
        }
        tl_free(&t);
    }
    printf("fuzz station: %ld frames (%ld while joined); bad_input %llu\n", sframes, sjoins, (unsigned long long)sn->bad_input);
    station_reset(sn); sn->join_wait = 0; sn->ls = COOP_LS_NONE;
    cnode_unlock(sn);
    coop_destroy(sn);
}

int main(int argc, char **argv) {
    signal(SIGPIPE, SIG_IGN);
    if (argc > 2 && !strcmp(argv[1], "fuzz")) {
        if (argc > 3) rs = strtoull(argv[3], NULL, 0) | 1;
        fuzz(atoi(argv[2]));
        printf("co-op fuzz: done, no sanitizer report\n");
        return 0;
    }
    coop_node *h = host_node("host:0");
    uint8_t good[LDN_NETINFO]; info_with_station(h, good);
    t_info_sane(good);
    t_host_frames(h);
    coop_cfg c; char err[200];
    if (coop_cfg_parse(&c, "join:127.0.0.1:1", "33333333333333334444444444444444", err, sizeof err) != 1) return 2;
    c.hooks.log = quiet; c.tcp_only = 1;
    coop_node *s = coop_create(&c);
    t_station_frames(s, good);
    coop_destroy(s);
    coop_destroy(h);
    t_stalled();
    t_unjoined();
    printf("co-op links and bad input: %d checks, %d failed\n", checks, failures);
    return failures != 0;
}
