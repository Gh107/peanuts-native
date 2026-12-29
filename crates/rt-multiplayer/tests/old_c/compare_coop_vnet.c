// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-multiplayer/src/local/vnet.rs against the C it was ported from (old_coop_vnet.h):
// identical return values, sockaddr/option/queue/poll/select outputs, and diagnostic log lines
// across socket lifecycle, bind/ephemeral wrap, options/fcntl/ioctl, connect filtering, queue
// overflow/ring wrap, broadcast/multicast/multi-node fanout, readiness polling, and random fuzzing.
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "old_coop_vnet.h"
#include "pn_multiplayer.h"

_Static_assert(PN_VNET_FD_BASE == OLD_VNET_FD_BASE, "FD_BASE");
_Static_assert(PN_VNET_FD_MAX == OLD_VNET_FD_MAX, "FD_MAX");
_Static_assert(PN_VNET_DGRAM_MAX == OLD_VNET_DGRAM_MAX, "DGRAM_MAX");
_Static_assert(PN_VNET_QUEUE_MAX == OLD_VNET_VQ, "QUEUE_MAX");
_Static_assert(PN_VNET_WAIT == OLD_VNET_WAIT, "WAIT");

_Static_assert(sizeof(PnCoopPollFd) == sizeof(old_vnet_pollfd), "PnCoopPollFd size");
_Static_assert(offsetof(PnCoopPollFd, fd) == offsetof(old_vnet_pollfd, fd), "fd offset");
_Static_assert(offsetof(PnCoopPollFd, events) == offsetof(old_vnet_pollfd, events), "events offset");
_Static_assert(offsetof(PnCoopPollFd, revents) == offsetof(old_vnet_pollfd, revents), "revents offset");

_Static_assert(sizeof(PnCoopSendTarget) == sizeof(old_vnet_send_target), "PnCoopSendTarget size");
_Static_assert(offsetof(PnCoopSendTarget, src_port) == offsetof(old_vnet_send_target, src_port), "src_port offset");
_Static_assert(offsetof(PnCoopSendTarget, dst_port) == offsetof(old_vnet_send_target, dst_port), "dst_port offset");
_Static_assert(offsetof(PnCoopSendTarget, dst_ip) == offsetof(old_vnet_send_target, dst_ip), "dst_ip offset");

static uint64_t rs = 0x9e3779b97f4a7c15ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs; }
static void fill(uint8_t *p, size_t n) { for (size_t i = 0; i < n; i++) p[i] = (uint8_t)rnd(); }

static long nf, n_checks;
#define CHECK(c, ...) do { n_checks++; if (!(c) && nf++ < 16) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

typedef struct {
    char *lines[64];
    size_t count;
} log_buf;

static void log_cb(void *user, const char *line) {
    log_buf *b = (log_buf *)user;
    if (b->count < 64) {
        size_t n = strlen(line) + 1;
        char *copy = (char *)malloc(n);
        if (copy) memcpy(copy, line, n);
        b->lines[b->count++] = copy;
    }
}

static void log_clear(log_buf *b) {
    for (size_t i = 0; i < b->count; i++) free(b->lines[i]);
    b->count = 0;
}

typedef struct {
    old_vnet *c;
    struct PnCoopVnet *r;
    log_buf lc, lr;
} vpair;

static void vpair_init(vpair *p) {
    memset(p, 0, sizeof *p);
    p->c = old_vnet_new(log_cb, &p->lc);
    p->r = pn_hz_vnet_new(log_cb, &p->lr);
    CHECK(p->c != NULL && p->r != NULL, "new failed");
}

static void vpair_fini(vpair *p) {
    old_vnet_free(p->c);
    pn_hz_vnet_free(p->r);
    log_clear(&p->lc);
    log_clear(&p->lr);
}

static void check_logs(vpair *p, const char *tag) {
    CHECK(p->lc.count == p->lr.count, "%s: log count c=%zu r=%zu", tag, p->lc.count, p->lr.count);
    size_t n = p->lc.count < p->lr.count ? p->lc.count : p->lr.count;
    for (size_t i = 0; i < n; i++) {
        CHECK(p->lc.lines[i] && p->lr.lines[i] && !strcmp(p->lc.lines[i], p->lr.lines[i]),
              "%s: log[%zu] mismatch:\n  c: %s\n  r: %s", tag, i,
              p->lc.lines[i] ? p->lc.lines[i] : "(null)",
              p->lr.lines[i] ? p->lr.lines[i] : "(null)");
    }
    log_clear(&p->lc);
    log_clear(&p->lr);
}

static void make_sa(uint8_t out[16], uint8_t family, uint32_t ip, uint16_t port) {
    memset(out, 0, 16);
    out[0] = 16;
    out[1] = family;
    out[2] = (uint8_t)(port >> 8);
    out[3] = (uint8_t)port;
    out[4] = (uint8_t)(ip >> 24);
    out[5] = (uint8_t)(ip >> 16);
    out[6] = (uint8_t)(ip >> 8);
    out[7] = (uint8_t)ip;
}

static int32_t do_socket(vpair *p, bool active, int32_t fam, int32_t type, int32_t proto) {
    int32_t rc = old_vnet_socket(p->c, active, fam, type, proto);
    int32_t rr = pn_hz_vnet_socket(p->r, active, fam, type, proto);
    CHECK(rc == rr, "socket(%d,%d,%#x,%d) c=%d r=%d", active, fam, (unsigned)type, proto, rc, rr);
    check_logs(p, "socket");
    return rc;
}

static int32_t do_bind(vpair *p, int32_t fd, const void *sa, uint32_t len, uint32_t subnet, uint32_t own) {
    int32_t rc = old_vnet_bind(p->c, fd, sa, len, subnet, own);
    int32_t rr = pn_hz_vnet_bind(p->r, fd, sa, len, subnet, own);
    CHECK(rc == rr, "bind(%#x) c=%d r=%d", (unsigned)fd, rc, rr);
    check_logs(p, "bind");
    return rc;
}

static int32_t do_close(vpair *p, int32_t fd) {
    int32_t rc = old_vnet_close(p->c, fd);
    int32_t rr = pn_hz_vnet_close(p->r, fd);
    CHECK(rc == rr, "close(%#x) c=%d r=%d", (unsigned)fd, rc, rr);
    check_logs(p, "close");
    return rc;
}

static int32_t do_setsockopt(vpair *p, int32_t fd, int32_t level, int32_t opt, const void *val, uint32_t len) {
    int32_t rc = old_vnet_setsockopt(p->c, fd, level, opt, val, len);
    int32_t rr = pn_hz_vnet_setsockopt(p->r, fd, level, opt, val, len);
    CHECK(rc == rr, "setsockopt(%#x,%#x,%#x) c=%d r=%d", (unsigned)fd, (unsigned)level, (unsigned)opt, rc, rr);
    check_logs(p, "setsockopt");
    return rc;
}

static int32_t do_getsockopt(vpair *p, int32_t fd, int32_t level, int32_t opt, uint32_t init_len, bool nonnull) {
    uint8_t bc[32], br[32];
    memset(bc, 0xA5, sizeof bc);
    memset(br, 0xA5, sizeof br);
    uint32_t lc = init_len, lr = init_len;
    int32_t rc = old_vnet_getsockopt(p->c, fd, level, opt, nonnull ? bc : NULL, nonnull ? &lc : NULL);
    int32_t rr = pn_hz_vnet_getsockopt(p->r, fd, level, opt, nonnull ? br : NULL, nonnull ? &lr : NULL);
    CHECK(rc == rr, "getsockopt(%#x,%#x,%#x) c=%d r=%d", (unsigned)fd, (unsigned)level, (unsigned)opt, rc, rr);
    if (nonnull) {
        CHECK(lc == lr, "getsockopt len c=%u r=%u", lc, lr);
        CHECK(!memcmp(bc, br, sizeof bc), "getsockopt buf mismatch");
    }
    check_logs(p, "getsockopt");
    return rc;
}

static int32_t do_getsockname(vpair *p, int32_t fd, uint32_t init_len, bool nonnull) {
    uint8_t bc[32], br[32];
    memset(bc, 0x5A, sizeof bc);
    memset(br, 0x5A, sizeof br);
    uint32_t lc = init_len, lr = init_len;
    int32_t rc = old_vnet_getsockname(p->c, fd, nonnull ? bc : NULL, nonnull ? &lc : NULL);
    int32_t rr = pn_hz_vnet_getsockname(p->r, fd, nonnull ? br : NULL, nonnull ? &lr : NULL);
    CHECK(rc == rr, "getsockname(%#x) c=%d r=%d", (unsigned)fd, rc, rr);
    if (nonnull) {
        CHECK(lc == lr, "getsockname len c=%u r=%u", lc, lr);
        CHECK(!memcmp(bc, br, sizeof bc), "getsockname buf mismatch");
    }
    return rc;
}

static int32_t do_fcntl(vpair *p, int32_t fd, int32_t cmd, int32_t val) {
    int32_t rc = old_vnet_fcntl(p->c, fd, cmd, val);
    int32_t rr = pn_hz_vnet_fcntl(p->r, fd, cmd, val);
    CHECK(rc == rr, "fcntl(%#x,%d,%#x) c=%d r=%d", (unsigned)fd, cmd, (unsigned)val, rc, rr);
    check_logs(p, "fcntl");
    return rc;
}

static int32_t do_connect(vpair *p, int32_t fd, const void *sa, uint32_t len) {
    int32_t rc = old_vnet_connect(p->c, fd, sa, len);
    int32_t rr = pn_hz_vnet_connect(p->r, fd, sa, len);
    CHECK(rc == rr, "connect(%#x) c=%d r=%d", (unsigned)fd, rc, rr);
    check_logs(p, "connect");
    return rc;
}

static int32_t do_getpeername(vpair *p, int32_t fd, uint32_t init_len, bool nonnull) {
    uint8_t bc[32], br[32];
    memset(bc, 0x3C, sizeof bc);
    memset(br, 0x3C, sizeof br);
    uint32_t lc = init_len, lr = init_len;
    int32_t rc = old_vnet_getpeername(p->c, fd, nonnull ? bc : NULL, nonnull ? &lc : NULL);
    int32_t rr = pn_hz_vnet_getpeername(p->r, fd, nonnull ? br : NULL, nonnull ? &lr : NULL);
    CHECK(rc == rr, "getpeername(%#x) c=%d r=%d", (unsigned)fd, rc, rr);
    if (nonnull) {
        CHECK(lc == lr, "getpeername len c=%u r=%u", lc, lr);
        CHECK(!memcmp(bc, br, sizeof bc), "getpeername buf mismatch");
    }
    return rc;
}

static int32_t do_ioctl(vpair *p, int32_t fd, uint32_t req, int32_t init_val, bool nonnull) {
    int32_t vc = init_val, vr = init_val;
    int32_t rc = old_vnet_ioctl(p->c, fd, req, nonnull ? &vc : NULL);
    int32_t rr = pn_hz_vnet_ioctl(p->r, fd, req, nonnull ? &vr : NULL);
    CHECK(rc == rr, "ioctl(%#x,%#x) c=%d r=%d", (unsigned)fd, req, rc, rr);
    if (nonnull) CHECK(vc == vr, "ioctl val c=%d r=%d", vc, vr);
    return rc;
}

static int64_t do_sendto(vpair *p, int32_t fd, bool ready, uint32_t subnet,
                         const void *buf, uint64_t len, const void *sa, uint32_t salen,
                         PnCoopSendTarget *out_r) {
    old_vnet_send_target tc;
    PnCoopSendTarget tr;
    memset(&tc, 0xCC, sizeof tc);
    memset(&tr, 0xCC, sizeof tr);
    int64_t rc = old_vnet_sendto_prep(p->c, fd, ready, subnet, buf, len, sa, salen, &tc);
    int64_t rr = pn_hz_vnet_sendto_prep(p->r, fd, ready, subnet, buf, len, sa, salen, &tr);
    CHECK(rc == rr, "sendto_prep(%#x,len=%llu) c=%lld r=%lld", (unsigned)fd, (unsigned long long)len, (long long)rc, (long long)rr);
    CHECK(tc.src_port == tr.src_port && tc.dst_port == tr.dst_port && tc.dst_ip == tr.dst_ip,
          "sendto target mismatch c=(%u->%#x:%u) r=(%u->%#x:%u)",
          tc.src_port, tc.dst_ip, tc.dst_port, tr.src_port, tr.dst_ip, tr.dst_port);
    check_logs(p, "sendto");
    if (out_r) *out_r = tr;
    return rr;
}

static void do_deliver(vpair *p, uint32_t sip, uint16_t sport, uint32_t dip, uint16_t dport,
                       const uint8_t *data, size_t len) {
    old_vnet_deliver(p->c, sip, sport, dip, dport, data, len);
    pn_hz_vnet_deliver(p->r, sip, sport, dip, dport, data, len);
    check_logs(p, "deliver");
}

static int64_t do_recv(vpair *p, int32_t fd, bool io_on, uint64_t cap, int32_t flags,
                       uint32_t salen_init, bool want_sa) {
    static uint8_t bc[4200], br[4200];
    size_t touch = cap < sizeof bc ? (size_t)cap + 16 : sizeof bc;
    if (touch > sizeof bc) touch = sizeof bc;
    memset(bc, 0x7E, touch);
    memset(br, 0x7E, touch);
    uint8_t sac[24], sar[24];
    memset(sac, 0x42, sizeof sac);
    memset(sar, 0x42, sizeof sar);
    uint32_t lc = salen_init, lr = salen_init;
    int64_t tc = -777, tr = -777;
    int64_t rc = old_vnet_recvfrom_try(p->c, fd, io_on, cap ? bc : NULL, cap, flags,
                                       want_sa ? sac : NULL, want_sa ? &lc : NULL, &tc);
    int64_t rr = pn_hz_vnet_recvfrom_try(p->r, fd, io_on, cap ? br : NULL, cap, flags,
                                         want_sa ? sar : NULL, want_sa ? &lr : NULL, &tr);
    CHECK(rc == rr, "recvfrom_try(%#x,flags=%#x) c=%lld r=%lld", (unsigned)fd, (unsigned)flags, (long long)rc, (long long)rr);
    CHECK(tc == tr, "recvfrom_try rcvtimeo c=%lld r=%lld", (long long)tc, (long long)tr);
    CHECK(!memcmp(bc, br, touch), "recvfrom_try payload mismatch");
    if (want_sa) {
        CHECK(lc == lr, "recvfrom_try salen c=%u r=%u", lc, lr);
        CHECK(!memcmp(sac, sar, sizeof sac), "recvfrom_try sa mismatch");
    }
    check_logs(p, "recv");
    return rr;
}

static void test_null_table(void) {
    uint8_t sa[16], buf[16];
    make_sa(sa, 2, 0xA9FE0101u, 1234);
    uint32_t sl = 16, ol = 4;
    int32_t val = 1;
    old_vnet_send_target tc = {0};
    PnCoopSendTarget tr = {0};
    int64_t tim_c = 9, tim_r = 9;
    old_vnet_pollfd pc[2] = {{-1, OLD_VNET_POLLIN, -1}, {OLD_VNET_FD_BASE, OLD_VNET_POLLIN | OLD_VNET_POLLOUT, -1}};
    PnCoopPollFd pr[2] = {{-1, OLD_VNET_POLLIN, -1}, {OLD_VNET_FD_BASE, OLD_VNET_POLLIN | OLD_VNET_POLLOUT, -1}};
    uint64_t rd_in[16] = {0}, oc[16], or_[16];
    rd_in[OLD_VNET_FD_BASE >> 6] = 1ull << (OLD_VNET_FD_BASE & 63);

    old_vnet_free(NULL);
    pn_hz_vnet_free(NULL);
    CHECK(old_vnet_is(NULL, OLD_VNET_FD_BASE) == pn_hz_vnet_is(NULL, OLD_VNET_FD_BASE), "null is");
    CHECK(old_vnet_socket(NULL, true, 2, 2, 17) == pn_hz_vnet_socket(NULL, true, 2, 2, 17), "null socket");
    CHECK(old_vnet_bind(NULL, OLD_VNET_FD_BASE, sa, 16, 0xA9FE0100u, 0xA9FE0101u) ==
          pn_hz_vnet_bind(NULL, OLD_VNET_FD_BASE, sa, 16, 0xA9FE0100u, 0xA9FE0101u), "null bind");
    CHECK(old_vnet_close(NULL, OLD_VNET_FD_BASE) == pn_hz_vnet_close(NULL, OLD_VNET_FD_BASE), "null close");
    CHECK(old_vnet_setsockopt(NULL, OLD_VNET_FD_BASE, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_BROADCAST, &val, 4) ==
          pn_hz_vnet_setsockopt(NULL, OLD_VNET_FD_BASE, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_BROADCAST, &val, 4), "null setsockopt");
    CHECK(old_vnet_getsockopt(NULL, OLD_VNET_FD_BASE, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_TYPE, buf, &ol) ==
          pn_hz_vnet_getsockopt(NULL, OLD_VNET_FD_BASE, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_TYPE, buf, &ol), "null getsockopt");
    CHECK(old_vnet_getsockname(NULL, OLD_VNET_FD_BASE, buf, &sl) ==
          pn_hz_vnet_getsockname(NULL, OLD_VNET_FD_BASE, buf, &sl), "null getsockname");
    CHECK(old_vnet_fcntl(NULL, OLD_VNET_FD_BASE, OLD_VNET_F_GETFL, 0) ==
          pn_hz_vnet_fcntl(NULL, OLD_VNET_FD_BASE, OLD_VNET_F_GETFL, 0), "null fcntl");
    CHECK(old_vnet_connect(NULL, OLD_VNET_FD_BASE, sa, 16) ==
          pn_hz_vnet_connect(NULL, OLD_VNET_FD_BASE, sa, 16), "null connect");
    CHECK(old_vnet_getpeername(NULL, OLD_VNET_FD_BASE, buf, &sl) ==
          pn_hz_vnet_getpeername(NULL, OLD_VNET_FD_BASE, buf, &sl), "null getpeername");
    CHECK(old_vnet_ioctl(NULL, OLD_VNET_FD_BASE, OLD_VNET_FIONREAD, &val) ==
          pn_hz_vnet_ioctl(NULL, OLD_VNET_FD_BASE, OLD_VNET_FIONREAD, &val), "null ioctl");
    CHECK(old_vnet_sendto_prep(NULL, OLD_VNET_FD_BASE, true, 0xA9FE0100u, buf, 4, sa, 16, &tc) ==
          pn_hz_vnet_sendto_prep(NULL, OLD_VNET_FD_BASE, true, 0xA9FE0100u, buf, 4, sa, 16, &tr), "null sendto");
    CHECK(old_vnet_recvfrom_try(NULL, OLD_VNET_FD_BASE, true, buf, 16, 0, sa, &sl, &tim_c) ==
          pn_hz_vnet_recvfrom_try(NULL, OLD_VNET_FD_BASE, true, buf, 16, 0, sa, &sl, &tim_r), "null recv");
    CHECK(old_vnet_poll_once(NULL, pc, 2) == pn_hz_vnet_poll_once(NULL, pr, 2), "null poll");
    CHECK(pc[0].revents == pr[0].revents && pc[1].revents == pr[1].revents, "null poll revents");
    CHECK(old_vnet_select_once(NULL, OLD_VNET_FD_BASE + 1, rd_in, NULL, NULL, oc, NULL, NULL) ==
          pn_hz_vnet_select_once(NULL, OLD_VNET_FD_BASE + 1, rd_in, NULL, NULL, or_, NULL, NULL), "null select");
    old_vnet_deliver(NULL, 1, 2, 3, 4, buf, 4);
    pn_hz_vnet_deliver(NULL, 1, 2, 3, 4, buf, 4);
}

static void test_alloc_bind_ephemeral(void) {
    vpair p;
    vpair_init(&p);
    const uint32_t subnet = 0xA9FE2A00u, own = 0xA9FE2A01u;

    // Validation failures
    CHECK(do_socket(&p, false, 2, 2, 17) == -OLD_VNET_ENETDOWN, "inactive");
    CHECK(do_socket(&p, true, 10, 2, 17) == -OLD_VNET_ENETDOWN, "ipv6");
    CHECK(do_socket(&p, true, 2, 1, 6) == -OLD_VNET_ENETDOWN, "tcp");
    CHECK(do_socket(&p, true, 2, 2, 6) == -OLD_VNET_ENETDOWN, "bad proto");

    // Exhaust all 32 slots
    int32_t fds[OLD_VNET_FD_MAX];
    for (int i = 0; i < OLD_VNET_FD_MAX; i++) {
        int32_t flags = (i & 1) ? (2 | OLD_VNET_SOCK_NONBLOCK) : 2;
        fds[i] = do_socket(&p, true, 2, flags, (i & 2) ? 0 : 17);
        CHECK(fds[i] == OLD_VNET_FD_BASE + i, "fd %d", i);
        CHECK(old_vnet_is(p.c, fds[i]) == pn_hz_vnet_is(p.r, fds[i]) && old_vnet_is(p.c, fds[i]) == 1, "is open");
    }
    CHECK(do_socket(&p, true, 2, 2, 17) == -OLD_VNET_EMFILE, "exhausted");
    CHECK(old_vnet_is(p.c, OLD_VNET_FD_BASE - 1) == pn_hz_vnet_is(p.r, OLD_VNET_FD_BASE - 1), "is under");
    CHECK(old_vnet_is(p.c, OLD_VNET_FD_BASE + OLD_VNET_FD_MAX) == pn_hz_vnet_is(p.r, OLD_VNET_FD_BASE + OLD_VNET_FD_MAX), "is over");

    // Reuse middle slot & double close
    CHECK(do_close(&p, fds[11]) == 0, "close 11");
    CHECK(do_close(&p, fds[11]) == -OLD_VNET_EBADF, "double close 11");
    CHECK(old_vnet_is(p.c, fds[11]) == pn_hz_vnet_is(p.r, fds[11]) && old_vnet_is(p.c, fds[11]) == 0, "is closed");
    CHECK(do_socket(&p, true, 2, 2, 17) == fds[11], "reused 11");
    for (int i = 0; i < OLD_VNET_FD_MAX; i++) CHECK(do_close(&p, fds[i]) == 0, "close all");

    // Bind validation, collisions, reuse, ephemeral wrap 65535 -> 49152 skipping bound port
    int32_t s0 = do_socket(&p, true, 2, 2, 17);
    int32_t s1 = do_socket(&p, true, 2, 2, 17);
    int32_t s2 = do_socket(&p, true, 2, 2, 17);
    uint8_t sa[16];
    CHECK(do_bind(&p, s0, NULL, 16, subnet, own) == -OLD_VNET_EINVAL, "null sa");
    make_sa(sa, 2, own, 5000);
    CHECK(do_bind(&p, s0, sa, 7, subnet, own) == -OLD_VNET_EINVAL, "short sa");
    CHECK(do_bind(&p, OLD_VNET_FD_BASE + 20, sa, 16, subnet, own) == -OLD_VNET_EBADF, "bad fd");
    CHECK(do_bind(&p, s0, sa, 16, 0, own) == -OLD_VNET_EADDRNOTAVAIL, "no subnet");
    make_sa(sa, 2, own + 1, 5000);
    CHECK(do_bind(&p, s0, sa, 16, subnet, own) == -OLD_VNET_EADDRNOTAVAIL, "wrong ip");
    make_sa(sa, 2, own, 49153);
    CHECK(do_bind(&p, s0, sa, 16, subnet, own) == 0, "bind 49153");
    CHECK(do_bind(&p, s0, sa, 16, subnet, own) == -OLD_VNET_EINVAL, "double bind");
    CHECK(do_bind(&p, s1, sa, 16, subnet, own) == -OLD_VNET_EADDRINUSE, "port collision");

    // Ephemeral bind: 49152, then skips 49153 (bound by s0) -> 49154
    make_sa(sa, 2, 0, 0);
    CHECK(do_bind(&p, s1, sa, 16, subnet, own) == 0, "eph1");
    CHECK(do_bind(&p, s2, sa, 16, subnet, own) == 0, "eph2");
    do_getsockname(&p, s0, 16, true);
    do_getsockname(&p, s1, 4, true);
    do_getsockname(&p, s2, 0, true);
    do_getsockname(&p, s2, 32, true);
    do_getsockname(&p, s2, 16, false);

    // Close s0 and reuse port 49153; also cycle ephemeral past 65535 -> 49152
    CHECK(do_close(&p, s0) == 0, "close s0");
    s0 = do_socket(&p, true, 2, 2, 17);
    make_sa(sa, 2, own, 49153);
    CHECK(do_bind(&p, s0, sa, 16, subnet, own) == 0, "rebind 49153");
    make_sa(sa, 2, 0, 0);
    for (int step = 0; step < 16400; step++) {
        int32_t t = do_socket(&p, true, 2, 2, 17);
        CHECK(do_bind(&p, t, sa, 16, subnet, own) == 0, "eph wrap %d", step);
        do_getsockname(&p, t, 16, true);
        CHECK(do_close(&p, t) == 0, "close wrap %d", step);
    }
    vpair_fini(&p);
}

static void test_opts_fcntl_ioctl_connect(void) {
    vpair p;
    vpair_init(&p);
    int32_t s = do_socket(&p, true, 2, 2, 17);

    // Default getsockopt values & unknown/multicast options
    const int32_t opts[] = {
        OLD_VNET_SO_BROADCAST, OLD_VNET_SO_RCVBUF, OLD_VNET_SO_SNDBUF,
        OLD_VNET_SO_TYPE, OLD_VNET_SO_ERROR, OLD_VNET_SO_RCVTIMEO, 0x9999
    };
    for (size_t i = 0; i < sizeof opts / sizeof opts[0]; i++) {
        do_getsockopt(&p, s, OLD_VNET_SOL_SOCKET, opts[i], 0, true);
        do_getsockopt(&p, s, OLD_VNET_SOL_SOCKET, opts[i], 2, true);
        do_getsockopt(&p, s, OLD_VNET_SOL_SOCKET, opts[i], 4, true);
        do_getsockopt(&p, s, OLD_VNET_SOL_SOCKET, opts[i], 16, true);
        do_getsockopt(&p, s, OLD_VNET_SOL_SOCKET, opts[i], 24, true);
        do_getsockopt(&p, s, OLD_VNET_SOL_SOCKET, opts[i], 4, false);
    }
    // Multicast join/leave (IPPROTO_IP = 0, IP_ADD_MEMBERSHIP = 12, IP_DROP_MEMBERSHIP = 13): ignored consistently
    uint8_t mreq[8] = {224, 0, 0, 251, 0, 0, 0, 0};
    do_setsockopt(&p, s, 0, 12, mreq, sizeof mreq);
    do_getsockopt(&p, s, 0, 12, 8, true);
    do_setsockopt(&p, s, 0, 13, mreq, sizeof mreq);

    // Set broadcast, rcvbuf, sndbuf, rcvtimeo (including negative & sub-ms rounding)
    uint32_t v = 1;
    do_setsockopt(&p, s, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_BROADCAST, &v, 4);
    v = 0x20000;
    do_setsockopt(&p, s, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_RCVBUF, &v, 4);
    v = 0x40000;
    do_setsockopt(&p, s, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_SNDBUF, &v, 4);
    int64_t tv[2] = {2, 1};
    do_setsockopt(&p, s, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_RCVTIMEO, tv, 16);
    do_getsockopt(&p, s, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_RCVTIMEO, 16, true);
    do_getsockopt(&p, s, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_RCVTIMEO, 8, true);
    tv[0] = -1; tv[1] = 500;
    do_setsockopt(&p, s, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_RCVTIMEO, tv, 16);
    do_getsockopt(&p, s, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_RCVTIMEO, 16, true);
    tv[0] = 0; tv[1] = 1500;
    do_setsockopt(&p, s, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_RCVTIMEO, tv, 16);
    do_getsockopt(&p, s, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_RCVTIMEO, 16, true);
    do_setsockopt(&p, s, OLD_VNET_SOL_SOCKET, OLD_VNET_SO_BROADCAST, NULL, 0);

    // fcntl Linux vs BSD O_NONBLOCK bit preservation
    do_fcntl(&p, s, OLD_VNET_F_GETFL, 0);
    do_fcntl(&p, s, OLD_VNET_F_SETFL, OLD_VNET_O_NONBLOCK_BSD);
    do_fcntl(&p, s, OLD_VNET_F_GETFL, 0);
    do_fcntl(&p, s, OLD_VNET_F_SETFL, OLD_VNET_O_NONBLOCK | OLD_VNET_O_NONBLOCK_BSD);
    do_fcntl(&p, s, OLD_VNET_F_GETFL, 0);
    do_fcntl(&p, s, OLD_VNET_F_SETFL, 0);
    do_fcntl(&p, s, OLD_VNET_F_GETFL, 0);
    do_fcntl(&p, s, 99, 0);

    // ioctl FIONREAD, FIONBIO, unknown
    do_ioctl(&p, s, OLD_VNET_FIONREAD, -1, true);
    do_ioctl(&p, s, OLD_VNET_FIONBIO, 1, true);
    do_fcntl(&p, s, OLD_VNET_F_GETFL, 0);
    do_ioctl(&p, s, OLD_VNET_FIONBIO, 0, true);
    do_ioctl(&p, s, OLD_VNET_FIONBIO, 0, false);
    do_ioctl(&p, s, 0x12345678u, 0, true);

    // connect, getpeername, AF_UNSPEC
    do_getpeername(&p, s, 16, true);
    uint8_t sa[16];
    make_sa(sa, 10, 0xA9FE0102u, 7777);
    CHECK(do_connect(&p, s, sa, 16) == -OLD_VNET_EINVAL, "connect bad fam");
    CHECK(do_connect(&p, s, sa, 4) == -OLD_VNET_EINVAL, "connect short");
    make_sa(sa, 2, 0xA9FE0102u, 7777);
    CHECK(do_connect(&p, s, sa, 16) == 0, "connect ok");
    do_getsockname(&p, s, 16, true);
    do_getpeername(&p, s, 16, true);
    do_getpeername(&p, s, 6, true);
    make_sa(sa, 0, 0, 0);
    CHECK(do_connect(&p, s, sa, 2) == 0, "disconnect");
    CHECK(do_getpeername(&p, s, 16, true) == -OLD_VNET_ENOTCONN, "after disconnect");
    vpair_fini(&p);
}

static void test_queues_fanout_poll_select(void) {
    // 3 virtual nodes sharing subnet 169.254.7.0/24 (.1, .2, .3)
    const uint32_t subnet = 0xA9FE0700u;
    const uint32_t ips[3] = {subnet | 1u, subnet | 2u, subnet | 3u};
    vpair nodes[3];
    int32_t fds[3];
    uint8_t sa[16];
    for (int i = 0; i < 3; i++) {
        vpair_init(&nodes[i]);
        fds[i] = do_socket(&nodes[i], true, 2, 2, 17);
        // Node 0 binds wildcard :49530, Node 1 binds own IP :49530, Node 2 binds wildcard :49530
        make_sa(sa, 2, i == 1 ? ips[i] : 0, 49530);
        CHECK(do_bind(&nodes[i], fds[i], sa, 16, subnet, ips[i]) == 0, "bind node %d", i);
    }

    // Multicast & out-of-subnet sendto_prep rejected with -ENETUNREACH
    uint8_t msg[256];
    fill(msg, sizeof msg);
    const uint32_t bad_dsts[] = {0xE0000001u, 0xE00000FBu, 0xEFFFFFFAu, 0x0A000001u, 0xA9FE0801u};
    for (size_t i = 0; i < sizeof bad_dsts / sizeof bad_dsts[0]; i++) {
        make_sa(sa, 2, bad_dsts[i], 49530);
        CHECK(do_sendto(&nodes[0], fds[0], true, subnet, msg, 16, sa, 16, NULL) == -OLD_VNET_ENETUNREACH,
              "reject %#x", bad_dsts[i]);
    }
    CHECK(do_sendto(&nodes[0], fds[0], true, subnet, msg, OLD_VNET_DGRAM_MAX + 1, sa, 16, NULL) == -OLD_VNET_EMSGSIZE, "oversize");
    CHECK(do_sendto(&nodes[0], fds[0], true, subnet, msg, 8, NULL, 0, NULL) == -OLD_VNET_EDESTADDRREQ, "no dst");

    // Broadcast fanout: subnet broadcast & global broadcast from node 0 -> delivered to nodes 1 and 2, not node 0
    const uint32_t bcasts[2] = {subnet | 0xFFu, 0xFFFFFFFFu};
    for (int b = 0; b < 2; b++) {
        make_sa(sa, 2, bcasts[b], 49530);
        PnCoopSendTarget t;
        CHECK(do_sendto(&nodes[0], fds[0], true, subnet, msg, 220, sa, 16, &t) == 220, "bcast %d", b);
        for (int j = 1; j < 3; j++) {
            do_deliver(&nodes[j], ips[0], t.src_port, t.dst_ip, t.dst_port, msg, 220);
        }
    }
    // Node 1 bound to its specific IP (.2) so subnet/global broadcast dst_ip does NOT match bind_ip; node 2 (wildcard) gets both
    do_ioctl(&nodes[1], fds[1], OLD_VNET_FIONREAD, -1, true);
    do_ioctl(&nodes[2], fds[2], OLD_VNET_FIONREAD, -1, true);
    CHECK(do_recv(&nodes[1], fds[1], true, 256, OLD_VNET_MSG_DONTWAIT, 16, true) == -OLD_VNET_EAGAIN, "node1 bound ip");
    CHECK(do_recv(&nodes[2], fds[2], true, 16, OLD_VNET_MSG_PEEK | OLD_VNET_MSG_TRUNC, 16, true) == 220, "node2 peek trunc");
    CHECK(do_recv(&nodes[2], fds[2], true, 256, 0, 16, true) == 220, "node2 recv 1");
    CHECK(do_recv(&nodes[2], fds[2], true, 256, 0, 16, true) == 220, "node2 recv 2");

    // Queue overflow & ring wrap (push 300 datagrams into 256-slot ring, including zero-length and 4096-byte)
    static uint8_t big[OLD_VNET_DGRAM_MAX];
    for (int i = 0; i < 300; i++) {
        size_t len = (i == 100) ? 0 : (i == 299) ? OLD_VNET_DGRAM_MAX : (size_t)((i * 13) % 240 + 1);
        for (size_t j = 0; j < len; j++) big[j] = (uint8_t)(i + j);
        do_deliver(&nodes[1], ips[0], (uint16_t)(40000 + i), ips[1], 49530, big, len);
    }
    // Oversized delivery ignored
    do_deliver(&nodes[1], ips[0], 45000, ips[1], 49530, big, OLD_VNET_DGRAM_MAX + 1);

    // Poll & select before and after draining
    old_vnet_pollfd pc[3] = {
        {-1, OLD_VNET_POLLIN, -1},
        {fds[1], OLD_VNET_POLLIN | OLD_VNET_POLLRDNORM | OLD_VNET_POLLOUT, -1},
        {OLD_VNET_FD_BASE + 30, OLD_VNET_POLLIN, -1},
    };
    PnCoopPollFd pr[3] = {
        {-1, OLD_VNET_POLLIN, -1},
        {fds[1], OLD_VNET_POLLIN | OLD_VNET_POLLRDNORM | OLD_VNET_POLLOUT, -1},
        {OLD_VNET_FD_BASE + 30, OLD_VNET_POLLIN, -1},
    };
    CHECK(old_vnet_poll_once(nodes[1].c, pc, 3) == pn_hz_vnet_poll_once(nodes[1].r, pr, 3), "poll ready");
    for (int i = 0; i < 3; i++) CHECK(pc[i].revents == pr[i].revents, "poll revents %d", i);

    uint64_t rd[16] = {0}, wr[16] = {0}, ex[16] = {0};
    uint64_t oc[3][16], or_[3][16];
    memset(oc, 0xA5, sizeof oc);
    memset(or_, 0xA5, sizeof or_);
    rd[fds[1] >> 6] |= 1ull << (fds[1] & 63);
    wr[fds[1] >> 6] |= 1ull << (fds[1] & 63);
    ex[fds[1] >> 6] |= 1ull << (fds[1] & 63);
    int32_t sc = old_vnet_select_once(nodes[1].c, 2000, rd, wr, ex, oc[0], oc[1], oc[2]);
    int32_t sr = pn_hz_vnet_select_once(nodes[1].r, 2000, rd, wr, ex, or_[0], or_[1], or_[2]);
    CHECK(sc == sr && sc == 2, "select ready c=%d r=%d", sc, sr);
    CHECK(!memcmp(oc, or_, sizeof oc), "select bitsets");
    CHECK(old_vnet_select_once(nodes[1].c, -1, rd, NULL, NULL, oc[0], NULL, NULL) ==
          pn_hz_vnet_select_once(nodes[1].r, -1, rd, NULL, NULL, or_[0], NULL, NULL), "select neg");

    // Drain all 256 surviving datagrams and verify FIFO + blocking wait / io_on=false
    for (int i = 0; i < OLD_VNET_VQ; i++) {
        do_ioctl(&nodes[1], fds[1], OLD_VNET_FIONREAD, -1, true);
        do_recv(&nodes[1], fds[1], true, OLD_VNET_DGRAM_MAX, 0, 16, true);
    }
    CHECK(do_recv(&nodes[1], fds[1], true, 64, 0, 16, true) == OLD_VNET_WAIT, "wait when empty");
    CHECK(do_recv(&nodes[1], fds[1], false, 64, 0, 16, true) == -OLD_VNET_EAGAIN, "io_off eagain");

    // Connected socket peer filtering & log throttling (>500 sends/recvs/deliveries)
    make_sa(sa, 2, ips[0], 49530);
    CHECK(do_connect(&nodes[1], fds[1], sa, 16) == 0, "connect node1");
    do_deliver(&nodes[1], ips[2], 49530, ips[1], 49530, msg, 12); // wrong src IP -> dropped
    do_deliver(&nodes[1], ips[0], 49531, ips[1], 49530, msg, 12); // wrong src port -> dropped
    CHECK(do_recv(&nodes[1], fds[1], true, 64, OLD_VNET_MSG_DONTWAIT, 16, true) == -OLD_VNET_EAGAIN, "peer filter");
    for (int i = 0; i < 510; i++) {
        do_sendto(&nodes[0], fds[0], true, subnet, msg, 16, sa, 16, NULL);
        do_deliver(&nodes[1], ips[0], 49530, ips[1], 49530, msg, 16);
        do_recv(&nodes[1], fds[1], true, 64, 0, 16, true);
    }
    for (int i = 0; i < 3; i++) {
        do_close(&nodes[i], fds[i]);
        vpair_fini(&nodes[i]);
    }
}

static void test_fuzz(void) {
    vpair p;
    vpair_init(&p);
    const uint32_t subnet = 0xA9FE3300u, own = 0xA9FE3301u;
    uint8_t sa[16], buf[256];
    static const uint32_t ips[] = {0, 0xA9FE3301u, 0xA9FE3302u, 0xA9FE33FFu, 0xFFFFFFFFu, 0xE0000001u, 0x0A000001u};
    static const uint16_t ports[] = {0, 49152, 49153, 49530, 49531, 50000, 65535};
    static const int32_t opts[] = {
        OLD_VNET_SO_BROADCAST, OLD_VNET_SO_RCVBUF, OLD_VNET_SO_SNDBUF,
        OLD_VNET_SO_RCVTIMEO, OLD_VNET_SO_TYPE, OLD_VNET_SO_ERROR, 0x1234
    };

    for (int step = 0; step < 20000; step++) {
        unsigned op = (unsigned)(rnd() % 16);
        int32_t fd = OLD_VNET_FD_BASE + (int32_t)(rnd() % (OLD_VNET_FD_MAX + 4)) - 2;
        switch (op) {
            case 0: {
                bool active = (rnd() % 10) != 0;
                int32_t fam = (rnd() % 10) ? 2 : 10;
                int32_t ty = ((rnd() % 10) ? 2 : 1) | ((rnd() & 1) ? OLD_VNET_SOCK_NONBLOCK : 0);
                int32_t pr = (rnd() % 3 == 0) ? 0 : (rnd() % 5 == 0) ? 6 : 17;
                do_socket(&p, active, fam, ty, pr);
                break;
            }
            case 1: {
                uint32_t ip = ips[rnd() % (sizeof ips / sizeof ips[0])];
                uint16_t port = ports[rnd() % (sizeof ports / sizeof ports[0])];
                make_sa(sa, 2, ip, port);
                uint32_t sl = (rnd() % 16 == 0) ? (uint32_t)(rnd() % 8) : 16;
                do_bind(&p, fd, (rnd() % 20 == 0) ? NULL : sa, sl, (rnd() % 12) ? subnet : 0, own);
                break;
            }
            case 2:
                if (rnd() % 4 == 0) do_close(&p, fd);
                break;
            case 3: {
                int32_t level = (rnd() % 5) ? OLD_VNET_SOL_SOCKET : 0;
                int32_t opt = opts[rnd() % (sizeof opts / sizeof opts[0])];
                if (opt == OLD_VNET_SO_RCVTIMEO) {
                    int64_t tv[2] = {(int64_t)(rnd() % 20) - 2, (int64_t)(rnd() % 2000000) - 1000};
                    do_setsockopt(&p, fd, level, opt, tv, (rnd() % 4) ? 16 : 8);
                } else {
                    uint32_t v = (uint32_t)rnd();
                    do_setsockopt(&p, fd, level, opt, (rnd() % 8) ? &v : NULL, (uint32_t)(rnd() % 8));
                }
                break;
            }
            case 4: {
                int32_t level = (rnd() % 5) ? OLD_VNET_SOL_SOCKET : 0;
                int32_t opt = opts[rnd() % (sizeof opts / sizeof opts[0])];
                uint32_t il = (uint32_t)(rnd() % 24);
                do_getsockopt(&p, fd, level, opt, il, (rnd() % 8) != 0);
                break;
            }
            case 5:
                do_getsockname(&p, fd, (uint32_t)(rnd() % 24), (rnd() % 8) != 0);
                break;
            case 6: {
                int32_t cmd = (rnd() % 3 == 0) ? OLD_VNET_F_GETFL : (rnd() % 2) ? OLD_VNET_F_SETFL : 7;
                int32_t v = (rnd() % 3 == 0) ? OLD_VNET_O_NONBLOCK : (rnd() % 2) ? OLD_VNET_O_NONBLOCK_BSD : 0;
                do_fcntl(&p, fd, cmd, v);
                break;
            }
            case 7: {
                uint8_t fam = (rnd() % 5 == 0) ? 0 : (rnd() % 8 == 0) ? 10 : 2;
                uint32_t ip = ips[rnd() % (sizeof ips / sizeof ips[0])];
                uint16_t port = ports[rnd() % (sizeof ports / sizeof ports[0])];
                make_sa(sa, fam, ip, port);
                uint32_t sl = (fam == 0 && (rnd() & 1)) ? 2 : (rnd() % 10 == 0) ? 4 : 16;
                do_connect(&p, fd, (rnd() % 16 == 0) ? NULL : sa, sl);
                break;
            }
            case 8:
                do_getpeername(&p, fd, (uint32_t)(rnd() % 24), (rnd() % 8) != 0);
                break;
            case 9: {
                uint32_t req = (rnd() % 3 == 0) ? OLD_VNET_FIONREAD : (rnd() % 2) ? OLD_VNET_FIONBIO : 0xDEADu;
                do_ioctl(&p, fd, req, (int32_t)(rnd() % 3), (rnd() % 8) != 0);
                break;
            }
            case 10:
            case 11: {
                uint64_t len = (rnd() % 20 == 0) ? (OLD_VNET_DGRAM_MAX + 5) : (rnd() % sizeof buf);
                if (len <= sizeof buf) fill(buf, (size_t)len);
                uint32_t ip = ips[rnd() % (sizeof ips / sizeof ips[0])];
                uint16_t port = ports[rnd() % (sizeof ports / sizeof ports[0])];
                make_sa(sa, 2, ip, port);
                bool has_sa = (rnd() % 4) != 0;
                do_sendto(&p, fd, (rnd() % 8) != 0, (rnd() % 10) ? subnet : 0,
                          buf, len, has_sa ? sa : NULL, has_sa ? 16 : 0, NULL);
                break;
            }
            case 12:
            case 13: {
                size_t len = (rnd() % 20 == 0) ? 0 : (size_t)(rnd() % sizeof buf);
                fill(buf, len);
                uint32_t sip = ips[rnd() % (sizeof ips / sizeof ips[0])];
                uint16_t sport = ports[rnd() % (sizeof ports / sizeof ports[0])];
                uint32_t dip = ips[rnd() % (sizeof ips / sizeof ips[0])];
                uint16_t dport = ports[rnd() % (sizeof ports / sizeof ports[0])];
                do_deliver(&p, sip, sport, dip, dport, buf, len);
                break;
            }
            case 14: {
                int32_t flags = ((rnd() % 4 == 0) ? OLD_VNET_MSG_PEEK : 0) |
                                ((rnd() % 4 == 0) ? OLD_VNET_MSG_TRUNC : 0) |
                                ((rnd() % 3 == 0) ? OLD_VNET_MSG_DONTWAIT : 0);
                uint64_t cap = (rnd() % 10 == 0) ? 0 : (rnd() % 256);
                do_recv(&p, fd, (rnd() % 4) != 0, cap, flags, (uint32_t)(rnd() % 24), (rnd() % 4) != 0);
                break;
            }
            default: {
                if (rnd() & 1) {
                    old_vnet_pollfd pc[6];
                    PnCoopPollFd pr[6];
                    uint64_t nfds = rnd() % 7;
                    for (uint64_t i = 0; i < nfds; i++) {
                        int32_t pfd = (rnd() % 6 == 0) ? -1 : OLD_VNET_FD_BASE + (int32_t)(rnd() % (OLD_VNET_FD_MAX + 2)) - 1;
                        int16_t ev = (int16_t)(rnd() & 0x7f);
                        pc[i] = (old_vnet_pollfd){pfd, ev, -1};
                        pr[i] = (PnCoopPollFd){pfd, ev, -1};
                    }
                    int32_t rc = old_vnet_poll_once(p.c, pc, nfds);
                    int32_t rr = pn_hz_vnet_poll_once(p.r, pr, nfds);
                    CHECK(rc == rr, "fuzz poll c=%d r=%d", rc, rr);
                    for (uint64_t i = 0; i < nfds; i++)
                        CHECK(pc[i].revents == pr[i].revents, "fuzz poll revents");
                } else {
                    uint64_t ins[3][16] = {{0}}, oc[3][16], or_[3][16];
                    memset(oc, 0xA5, sizeof oc);
                    memset(or_, 0xA5, sizeof or_);
                    int32_t nfds = OLD_VNET_FD_BASE + OLD_VNET_FD_MAX + 2;
                    for (int i = 0; i < 6; i++) {
                        int32_t sfd = OLD_VNET_FD_BASE + (int32_t)(rnd() % OLD_VNET_FD_MAX);
                        if (old_vnet_is(p.c, sfd) || (rnd() % 10 == 0)) {
                            int k = (int)(rnd() % 3);
                            ins[k][sfd >> 6] |= 1ull << (sfd & 63);
                        }
                    }
                    int32_t rc = old_vnet_select_once(p.c, nfds, ins[0], ins[1], ins[2], oc[0], oc[1], oc[2]);
                    int32_t rr = pn_hz_vnet_select_once(p.r, nfds, ins[0], ins[1], ins[2], or_[0], or_[1], or_[2]);
                    CHECK(rc == rr, "fuzz select c=%d r=%d", rc, rr);
                    if (rc >= 0) CHECK(!memcmp(oc, or_, sizeof oc), "fuzz select bits");
                }
                break;
            }
        }
        CHECK(old_vnet_is(p.c, fd) == pn_hz_vnet_is(p.r, fd), "fuzz is");
    }
    for (int i = 0; i < OLD_VNET_FD_MAX; i++) {
        if (old_vnet_is(p.c, OLD_VNET_FD_BASE + i)) do_close(&p, OLD_VNET_FD_BASE + i);
    }
    vpair_fini(&p);
}

int main(void) {
    test_null_table();
    test_alloc_bind_ephemeral();
    test_opts_fcntl_ioctl_connect();
    test_queues_fanout_poll_select();
    test_fuzz();
    printf("compare_coop_vnet: %ld checks, %ld failures\n", n_checks, nf);
    return nf != 0;
}
