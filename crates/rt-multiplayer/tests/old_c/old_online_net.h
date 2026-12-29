// SPDX-License-Identifier: GPL-3.0-only
// Pure helpers of engine/peanuts/net/pn_net.c as they were in C, for compare_online_net.c.
// Not built into any host. Every private helper has old_onet_ in front.
#pragma once
#include <arpa/inet.h>
#include <poll.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <strings.h>

// Declared in rt-config (linked via librt_host.a), matching pn_net.c's PN_HAS_RT_CONFIG branch.
bool pn_rt_online_host_matches_redirect(const char *host, const char *suffixes_csv, const char *exact_csv);

enum {
    OLD_ONET_AF_INET = 2,
    OLD_ONET_REDIRECT_MAX = 32,
    OLD_ONET_HOST_MAX = 128,
    OLD_ONET_FD_SETSIZE = 1024,
    OLD_ONET_REDIR_NONE = 0,
    OLD_ONET_REDIR_SERVER = 1,
    OLD_ONET_REDIR_NAT = 2,
    OLD_ONET_SA_OK = 0,
    OLD_ONET_SA_EINVAL = 1,
    OLD_ONET_SA_EAFNOSUPPORT = 2,
    OLD_ONET_F_GETFD = 1,
    OLD_ONET_F_SETFD = 2,
    OLD_ONET_F_GETFL = 3,
    OLD_ONET_F_SETFL = 4,
    OLD_ONET_O_NONBLOCK = 0x800,
    OLD_ONET_O_NONBLOCK_BSD = 4,
    OLD_ONET_O_ACCMODE = 3,
    OLD_ONET_LINUX_MSG_DONTWAIT = 0x40,
    OLD_ONET_BSD_MSG_DONTWAIT = 0x80,
};

// Linux (x86_64 / aarch64 / Android) socket option constants for cross-OS differential checks.
enum {
    OLD_LINUX_SOL_SOCKET = 1,
    OLD_LINUX_SO_REUSEADDR = 2,
    OLD_LINUX_SO_TYPE = 3,
    OLD_LINUX_SO_ERROR = 4,
    OLD_LINUX_SO_BROADCAST = 6,
    OLD_LINUX_SO_SNDBUF = 7,
    OLD_LINUX_SO_RCVBUF = 8,
    OLD_LINUX_SO_KEEPALIVE = 9,
    OLD_LINUX_SO_OOBINLINE = 10,
    OLD_LINUX_SO_LINGER = 13,
    OLD_LINUX_SO_REUSEPORT = 15,
    OLD_LINUX_SO_RCVLOWAT = 18,
    OLD_LINUX_SO_SNDLOWAT = 19,
    OLD_LINUX_SO_RCVTIMEO = 20,
    OLD_LINUX_SO_SNDTIMEO = 21,
    OLD_LINUX_IPPROTO_IP = 0,
    OLD_LINUX_IP_TOS = 1,
    OLD_LINUX_IP_TTL = 2,
    OLD_LINUX_IP_HDRINCL = 3,
    OLD_LINUX_IP_MULTICAST_IF = 32,
    OLD_LINUX_IP_MULTICAST_TTL = 33,
    OLD_LINUX_IP_MULTICAST_LOOP = 34,
    OLD_LINUX_IP_ADD_MEMBERSHIP = 35,
    OLD_LINUX_IP_DROP_MEMBERSHIP = 36,
    OLD_LINUX_IPPROTO_TCP = 6,
    OLD_LINUX_TCP_NODELAY = 1,
    OLD_LINUX_TCP_MAXSEG = 2,
    OLD_LINUX_TCP_KEEPIDLE = 4,
    OLD_LINUX_TCP_KEEPINTVL = 5,
    OLD_LINUX_TCP_KEEPCNT = 6,
};

typedef struct {
    uint8_t len;
    uint8_t family;
    uint16_t port;
    uint32_t addr;
    uint8_t zero[8];
} old_onet_sockaddr_in;

typedef struct {
    uint32_t addr;
    char host[OLD_ONET_HOST_MAX];
} old_onet_red_ent;

typedef struct {
    uint32_t count;
    old_onet_red_ent entries[OLD_ONET_REDIRECT_MAX];
} old_onet_red_cache;

static uint32_t old_onet_hash(const char *s) {
    uint32_t h = 2166136261u;
    while (*s) {
        h = (h ^ (uint8_t)*s++) * 16777619u;
    }
    return h;
}

static int old_onet_sa_in(const void *g, unsigned glen, uint16_t *port, uint32_t *addr) {
    if (!g || glen < 8) {
        return OLD_ONET_SA_EINVAL;
    }
    const old_onet_sockaddr_in *s = (const old_onet_sockaddr_in *)g;
    if (s->family != OLD_ONET_AF_INET) {
        return OLD_ONET_SA_EAFNOSUPPORT;
    }
    *port = s->port;
    *addr = s->addr;
    return OLD_ONET_SA_OK;
}

static void old_onet_sa_out(int is_af_inet, uint16_t port, uint32_t addr, void *g, unsigned *glen) {
    if (!g || !glen) {
        return;
    }
    old_onet_sockaddr_in s = {.len = sizeof s};
    if (is_af_inet) {
        s.family = OLD_ONET_AF_INET;
        s.port = port;
        s.addr = addr;
    }
    memcpy(g, &s, *glen < sizeof s ? *glen : sizeof s);
    *glen = sizeof s;
}

static int old_onet_nextendo_addr(uint32_t a, const char *server, const char *nat) {
    struct in_addr x;
    if (server && server[0] && inet_pton(AF_INET, server, &x) == 1 && x.s_addr == a) {
        return 1;
    }
    if (nat && nat[0] && inet_pton(AF_INET, nat, &x) == 1 && x.s_addr == a) {
        return 1;
    }
    return 0;
}

static const char *old_onet_log_ip(uint32_t a, const char *server, const char *nat, char *b) {
    if (old_onet_nextendo_addr(a, server, nat)) {
        inet_ntop(AF_INET, &a, b, INET_ADDRSTRLEN);
        return b;
    }
    if (snprintf(b, INET_ADDRSTRLEN, "%u.*.*.*", (unsigned)(ntohl(a) >> 24)) < 0) {
        b[0] = 0;
    }
    return b;
}

static int old_onet_host_is(const char *host, const char *dom) {
    size_t h = strlen(host);
    size_t d = strlen(dom);
    if (h == d) {
        return !strcasecmp(host, dom);
    }
    return h > d && host[h - d - 1] == '.' && !strcasecmp(host + h - d, dom);
}

static int old_onet_redirect_of(const char *host, const char *server, const char *nat,
                                const char *redir_sfx, const char *redir_exact) {
    if (!host || !*host) {
        return OLD_ONET_REDIR_NONE;
    }
    if (!server || !server[0]) {
        return OLD_ONET_REDIR_NONE;
    }
    size_t n = strlen(host);
    size_t sfx = strlen(".n.n.srv.nintendo.net");
    if (nat && nat[0] && !strncasecmp(host, "nncs2-", 6) && n > sfx && !strcasecmp(host + n - sfx, ".n.n.srv.nintendo.net")) {
        return OLD_ONET_REDIR_NAT;
    }
    static const char *const doms[] = {"nintendo.net", "nintendo.com", "nintendowifi.net", "nintendo.co.jp", "demonware.net"};
    for (unsigned i = 0; i < sizeof doms / sizeof *doms; i++) {
        if (old_onet_host_is(host, doms[i])) {
            return OLD_ONET_REDIR_SERVER;
        }
    }
    if (pn_rt_online_host_matches_redirect(host, redir_sfx, redir_exact)) {
        return OLD_ONET_REDIR_SERVER;
    }
    return OLD_ONET_REDIR_NONE;
}

static void old_onet_remember(old_onet_red_cache *c, uint32_t addr, const char *host) {
    unsigned i = 0;
    while (i < c->count && c->entries[i].addr != addr) {
        i++;
    }
    if (i == c->count && c->count < OLD_ONET_REDIRECT_MAX) {
        c->count++;
    }
    if (i < c->count) {
        c->entries[i].addr = addr;
        if (snprintf(c->entries[i].host, sizeof c->entries[i].host, "%s", host) < 0) {
            c->entries[i].host[0] = 0;
        }
    }
}

static int old_onet_lookup(const old_onet_red_cache *c, uint32_t addr, char *out, size_t cap) {
    for (unsigned i = 0; i < c->count; i++) {
        if (c->entries[i].addr == addr) {
            if (snprintf(out, cap, "%s", c->entries[i].host) < 0) {
                out[0] = 0;
            }
            return 1;
        }
    }
    return 0;
}

static int old_onet_opt_host(int lvl, int opt, int *hl, int *ho) {
    switch (lvl) {
    case 0xffff:
        *hl = OLD_LINUX_SOL_SOCKET;
        switch (opt) {
        case 0x0004: *ho = OLD_LINUX_SO_REUSEADDR; return 1;
        case 0x0008: *ho = OLD_LINUX_SO_KEEPALIVE; return 1;
        case 0x0020: *ho = OLD_LINUX_SO_BROADCAST; return 1;
        case 0x0080: *ho = OLD_LINUX_SO_LINGER; return 1;
        case 0x0100: *ho = OLD_LINUX_SO_OOBINLINE; return 1;
        case 0x0200: *ho = OLD_LINUX_SO_REUSEPORT; return 1;
        case 0x1001: *ho = OLD_LINUX_SO_SNDBUF; return 1;
        case 0x1002: *ho = OLD_LINUX_SO_RCVBUF; return 1;
        case 0x1003: *ho = OLD_LINUX_SO_SNDLOWAT; return 1;
        case 0x1004: *ho = OLD_LINUX_SO_RCVLOWAT; return 1;
        case 0x1005: *ho = OLD_LINUX_SO_SNDTIMEO; return 1;
        case 0x1006: *ho = OLD_LINUX_SO_RCVTIMEO; return 1;
        case 0x1007: *ho = OLD_LINUX_SO_ERROR; return 1;
        case 0x1008: *ho = OLD_LINUX_SO_TYPE; return 1;
        default: return 0;
        }
    case OLD_LINUX_IPPROTO_IP:
        *hl = OLD_LINUX_IPPROTO_IP;
        switch (opt) {
        case 2: *ho = OLD_LINUX_IP_HDRINCL; return 1;
        case 3: *ho = OLD_LINUX_IP_TOS; return 1;
        case 4: *ho = OLD_LINUX_IP_TTL; return 1;
        case 9: *ho = OLD_LINUX_IP_MULTICAST_IF; return 1;
        case 10: *ho = OLD_LINUX_IP_MULTICAST_TTL; return 1;
        case 11: *ho = OLD_LINUX_IP_MULTICAST_LOOP; return 1;
        case 12: *ho = OLD_LINUX_IP_ADD_MEMBERSHIP; return 1;
        case 13: *ho = OLD_LINUX_IP_DROP_MEMBERSHIP; return 1;
        default: return 0;
        }
    case OLD_LINUX_IPPROTO_TCP:
        *hl = OLD_LINUX_IPPROTO_TCP;
        switch (opt) {
        case 1: *ho = OLD_LINUX_TCP_NODELAY; return 1;
        case 2: *ho = OLD_LINUX_TCP_MAXSEG; return 1;
        case 0x100: *ho = OLD_LINUX_TCP_KEEPIDLE; return 1;
        case 0x200: *ho = OLD_LINUX_TCP_KEEPINTVL; return 1;
        case 0x400: *ho = OLD_LINUX_TCP_KEEPCNT; return 1;
        default: return 0;
        }
    default:
        return 0;
    }
}

static int old_onet_sockopt_timeout_ms(const void *v, unsigned n, int64_t *out) {
    if (!v || n < 16) {
        return 0;
    }
    const int64_t *tv = (const int64_t *)v;
    int64_t ms = tv[0] * 1000 + (tv[1] + 999) / 1000;
    *out = ms > 0 ? ms : 0;
    return 1;
}

static int old_onet_fcntl(int cmd, long arg, int host_acc, int *nb) {
    switch (cmd) {
    case OLD_ONET_F_GETFL:
        return (host_acc & OLD_ONET_O_ACCMODE) | (*nb ? OLD_ONET_O_NONBLOCK : 0);
    case OLD_ONET_F_SETFL:
        *nb = (arg & (OLD_ONET_O_NONBLOCK | OLD_ONET_O_NONBLOCK_BSD)) != 0;
        return 0;
    case OLD_ONET_F_GETFD:
    case OLD_ONET_F_SETFD:
        return 0;
    default:
        return -1;
    }
}

static int old_onet_sock_nb(int type) {
    return (type & (0x20000000 | 0x800)) != 0;
}

static int old_onet_msg_host(int f) {
    return (f & ~OLD_ONET_BSD_MSG_DONTWAIT) | (f & OLD_ONET_BSD_MSG_DONTWAIT ? OLD_ONET_LINUX_MSG_DONTWAIT : 0);
}

static int old_onet_msg_dontwait(int f) {
    return (f & (OLD_ONET_LINUX_MSG_DONTWAIT | OLD_ONET_BSD_MSG_DONTWAIT)) != 0;
}

static int64_t old_onet_select_timeout_ms(const int64_t *tv) {
    return tv ? tv[0] * 1000 + tv[1] / 1000 : -1;
}

static short old_onet_fdset_events(const uint64_t *r, const uint64_t *w, const uint64_t *e, int fd) {
    short ev = 0;
    if (r && (r[fd >> 6] >> (fd & 63) & 1)) {
        ev |= POLLIN;
    }
    if (w && (w[fd >> 6] >> (fd & 63) & 1)) {
        ev |= POLLOUT;
    }
    if (e && (e[fd >> 6] >> (fd & 63) & 1)) {
        ev |= POLLPRI;
    }
    return ev;
}

static void old_onet_fdset_set_events(int fd, short ev, uint64_t *r, uint64_t *w, uint64_t *e) {
    if (r && (ev & POLLIN)) {
        r[fd >> 6] |= 1ull << (fd & 63);
    }
    if (w && (ev & POLLOUT)) {
        w[fd >> 6] |= 1ull << (fd & 63);
    }
    if (e && (ev & POLLPRI)) {
        e[fd >> 6] |= 1ull << (fd & 63);
    }
}

static void old_onet_fdset_clear(int nfds, uint64_t *r, uint64_t *w, uint64_t *e) {
    if (nfds <= 0) {
        return;
    }
    if (nfds > OLD_ONET_FD_SETSIZE) {
        nfds = OLD_ONET_FD_SETSIZE;
    }
    size_t bytes = (size_t)((nfds + 63) / 64) * 8;
    if (r) {
        memset(r, 0, bytes);
    }
    if (w) {
        memset(w, 0, bytes);
    }
    if (e) {
        memset(e, 0, bytes);
    }
}

static int old_onet_fdset_apply_revents(int fd, short events, short revents,
                                        uint64_t *r, uint64_t *w, uint64_t *e) {
    int bits = 0;
    if (r && (events & POLLIN) && (revents & (POLLIN | POLLHUP | POLLERR))) {
        r[fd >> 6] |= 1ull << (fd & 63);
        bits++;
    }
    if (w && (events & POLLOUT) && (revents & (POLLOUT | POLLERR))) {
        w[fd >> 6] |= 1ull << (fd & 63);
        bits++;
    }
    if (e && (events & POLLPRI) && (revents & POLLPRI)) {
        e[fd >> 6] |= 1ull << (fd & 63);
        bits++;
    }
    return bits;
}

static int old_onet_fdset_merge(int nfds, uint64_t *r, uint64_t *w, uint64_t *e,
                                const uint64_t *or_s, const uint64_t *ow_s, const uint64_t *oe_s) {
    if (nfds <= 0) {
        return 0;
    }
    if (nfds > OLD_ONET_FD_SETSIZE) {
        nfds = OLD_ONET_FD_SETSIZE;
    }
    int words = (nfds + 63) / 64;
    int bits = 0;
    uint64_t *dsts[3] = {r, w, e};
    const uint64_t *srcs[3] = {or_s, ow_s, oe_s};
    for (int k = 0; k < 3; k++) {
        if (!dsts[k] || !srcs[k]) {
            continue;
        }
        for (int x = 0; x < words; x++) {
            dsts[k][x] |= srcs[k][x];
            bits += __builtin_popcountll(srcs[k][x]);
        }
    }
    return bits;
}
