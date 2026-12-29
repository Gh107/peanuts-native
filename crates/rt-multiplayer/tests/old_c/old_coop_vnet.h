// SPDX-License-Identifier: GPL-3.0-only
// engine/peanuts/coop/coop_vnet.c virtual UDP socket table as it was in C (pokopia-native's, MIT: engine/peanuts/coop/LICENSE),
// for compare_coop_vnet.c and talk_coop_auth.c. Not built into any host. Every name has old_vnet_ in front.
#pragma once
#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define OLD_VNET_FD_BASE 0x100
#define OLD_VNET_FD_MAX 32
#define OLD_VNET_DGRAM_MAX 4096
#define OLD_VNET_VQ 256
#define OLD_VNET_WAIT (-1001)

#define OLD_VNET_EBADF 9
#define OLD_VNET_EINVAL 22
#define OLD_VNET_EMFILE 24
#define OLD_VNET_ENOTTY 25
#define OLD_VNET_EAGAIN 35
#define OLD_VNET_EDESTADDRREQ 39
#define OLD_VNET_EMSGSIZE 40
#define OLD_VNET_EADDRINUSE 48
#define OLD_VNET_EADDRNOTAVAIL 49
#define OLD_VNET_ENETDOWN 50
#define OLD_VNET_ENETUNREACH 51
#define OLD_VNET_ENOTCONN 57

#define OLD_VNET_SOCK_NONBLOCK 0x20000000
#define OLD_VNET_SOL_SOCKET 0xffff
#define OLD_VNET_SO_BROADCAST 0x20
#define OLD_VNET_SO_SNDBUF 0x1001
#define OLD_VNET_SO_RCVBUF 0x1002
#define OLD_VNET_SO_RCVTIMEO 0x1006
#define OLD_VNET_SO_ERROR 0x1007
#define OLD_VNET_SO_TYPE 0x1008
#define OLD_VNET_BUF_DEFAULT 0x10000u
#define OLD_VNET_MSG_PEEK 0x2
#define OLD_VNET_MSG_TRUNC 0x10
#define OLD_VNET_MSG_DONTWAIT 0x80
#define OLD_VNET_F_GETFL 3
#define OLD_VNET_F_SETFL 4
#define OLD_VNET_O_NONBLOCK 0x800
#define OLD_VNET_O_NONBLOCK_BSD 4
#define OLD_VNET_FIONREAD 0x4004667Fu
#define OLD_VNET_FIONBIO 0x8004667Eu
#define OLD_VNET_POLLIN 0x1
#define OLD_VNET_POLLOUT 0x4
#define OLD_VNET_POLLNVAL 0x20
#define OLD_VNET_POLLRDNORM 0x40
#define OLD_VNET_LOG_FIRST 8
#define OLD_VNET_LOG_EVERY 500

typedef void (*old_vnet_log_fn)(void *user, const char *line);

typedef struct {
    uint16_t src_port;
    uint16_t dst_port;
    uint32_t dst_ip;
} old_vnet_send_target;

typedef struct {
    int32_t fd;
    int16_t events;
    int16_t revents;
} old_vnet_pollfd;

typedef struct old_vnet_dgram {
    uint32_t src_ip;
    uint16_t src_port;
    uint16_t len;
    uint8_t data[];
} old_vnet_dgram;

typedef struct old_vnet_sock {
    int used, nonblock, bcast, bound;
    uint32_t bind_ip;
    uint16_t port;
    int connected;
    uint32_t peer_ip;
    uint16_t peer_port;
    int64_t rcvtimeo_ms;
    int nbflag;
    uint32_t rcvbuf, sndbuf;
    old_vnet_dgram *q[OLD_VNET_VQ];
    int qh, qn;
    uint64_t sends, recvs, drops, bsends;
} old_vnet_sock;

typedef struct old_vnet {
    old_vnet_sock sk[OLD_VNET_FD_MAX];
    uint16_t next_eph;
    uint64_t log_dgrams;
    old_vnet_log_fn log_cb;
    void *log_user;
    char hex_scratch[192 * 2 + 1];
} old_vnet;

#if defined(__GNUC__) || defined(__clang__)
__attribute__((format(printf, 2, 3)))
#endif
static inline void old_vnet_logf(old_vnet *v, const char *fmt, ...) {
    if (!v || !v->log_cb) return;
    char buf[640];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    v->log_cb(v->log_user, buf);
}

static inline old_vnet_sock *old_vnet_get(old_vnet *v, int fd) {
    if (!v || fd < OLD_VNET_FD_BASE || fd >= OLD_VNET_FD_BASE + OLD_VNET_FD_MAX) return NULL;
    old_vnet_sock *s = &v->sk[fd - OLD_VNET_FD_BASE];
    return s->used ? s : NULL;
}

static inline const old_vnet_sock *old_vnet_get_const(const old_vnet *v, int fd) {
    if (!v || fd < OLD_VNET_FD_BASE || fd >= OLD_VNET_FD_BASE + OLD_VNET_FD_MAX) return NULL;
    const old_vnet_sock *s = &v->sk[fd - OLD_VNET_FD_BASE];
    return s->used ? s : NULL;
}

static inline int old_vnet_want_log(uint64_t k) {
    return k < OLD_VNET_LOG_FIRST || k % OLD_VNET_LOG_EVERY == 0;
}

static inline void old_vnet_ipstr(char *o, uint32_t ip) {
    snprintf(o, 16, "%u.%u.%u.%u", ip >> 24, (ip >> 16) & 0xFFu, (ip >> 8) & 0xFFu, ip & 0xFFu);
}

static inline const char *old_vnet_hexstr(old_vnet *v, const void *p, size_t len) {
    static const char hx[] = "0123456789abcdef";
    char *o = v->hex_scratch;
    if (!p || !len) { o[0] = 0; return o; }
    const uint8_t *b = (const uint8_t *)p;
    size_t k = len < 192 ? len : 192;
    for (size_t i = 0; i < k; i++) {
        o[2 * i] = hx[b[i] >> 4];
        o[2 * i + 1] = hx[b[i] & 15];
    }
    o[2 * k] = 0;
    return o;
}

static inline void old_vnet_sa_put(void *sa, uint32_t *salen, uint32_t ip, uint16_t port) {
    if (!sa || !salen) return;
    uint8_t b[16] = {16, 2, (uint8_t)(port >> 8), (uint8_t)port,
                     (uint8_t)(ip >> 24), (uint8_t)(ip >> 16), (uint8_t)(ip >> 8), (uint8_t)ip};
    size_t n = *salen < 16 ? *salen : 16;
    if (n) memcpy(sa, b, n);
    *salen = 16;
}

static inline int old_vnet_vip_is_bcast(uint32_t subnet, uint32_t ip) {
    return ip == 0xFFFFFFFFu || (subnet && ip == (subnet | 0xFFu));
}

static inline int old_vnet_port_used(const old_vnet *v, uint16_t port) {
    for (int i = 0; i < OLD_VNET_FD_MAX; i++)
        if (v->sk[i].used && v->sk[i].bound && v->sk[i].port == port) return 1;
    return 0;
}

static inline void old_vnet_autobind(old_vnet *v, old_vnet_sock *s) {
    do {
        s->port = v->next_eph++;
        if (v->next_eph < 49152) v->next_eph = 49152;
    } while (old_vnet_port_used(v, s->port));
    s->bound = 1;
    s->bind_ip = 0;
}

static inline void old_vnet_q_free(old_vnet_sock *s) {
    while (s->qn) {
        free(s->q[s->qh]);
        s->q[s->qh] = NULL;
        s->qh = (s->qh + 1) % OLD_VNET_VQ;
        s->qn--;
    }
    s->qh = 0;
}

static inline old_vnet *old_vnet_new(old_vnet_log_fn log_cb, void *log_user) {
    old_vnet *v = (old_vnet *)calloc(1, sizeof *v);
    if (!v) return NULL;
    v->next_eph = 49152;
    v->log_cb = log_cb;
    v->log_user = log_user;
    return v;
}

static inline void old_vnet_free(old_vnet *v) {
    if (!v) return;
    for (int i = 0; i < OLD_VNET_FD_MAX; i++) old_vnet_q_free(&v->sk[i]);
    free(v);
}

static inline int32_t old_vnet_is(const old_vnet *v, int32_t fd) {
    return old_vnet_get_const(v, fd) != NULL ? 1 : 0;
}

static inline int32_t old_vnet_socket(old_vnet *v, bool ldn_active, int32_t family, int32_t type, int32_t proto) {
    if (family != 2 || (type & 0xffff) != 2 || (proto != 0 && proto != 17) || !ldn_active || !v)
        return -OLD_VNET_ENETDOWN;
    for (int i = 0; i < OLD_VNET_FD_MAX; i++) {
        old_vnet_sock *s = &v->sk[i];
        if (s->used) continue;
        memset(s, 0, sizeof *s);
        s->used = 1;
        s->nonblock = !!(type & OLD_VNET_SOCK_NONBLOCK);
        old_vnet_logf(v, "sock: Socket(%d, %#x, %d) -> virtual %#x%s", family, (unsigned)type, proto,
                      (unsigned)(OLD_VNET_FD_BASE + i), s->nonblock ? " (non-blocking)" : "");
        return OLD_VNET_FD_BASE + i;
    }
    return -OLD_VNET_EMFILE;
}

static inline int32_t old_vnet_bind(old_vnet *v, int32_t fd, const void *sa, uint32_t len, uint32_t subnet, uint32_t own_ip) {
    const uint8_t *a = (const uint8_t *)sa;
    if (!a || len < 8) return -OLD_VNET_EINVAL;
    uint16_t port = (uint16_t)((uint16_t)a[2] << 8 | a[3]);
    uint32_t ip = (uint32_t)a[4] << 24 | (uint32_t)a[5] << 16 | (uint32_t)a[6] << 8 | a[7];
    old_vnet_sock *s = old_vnet_get(v, fd);
    int32_t r = 0;
    if (!s) r = -OLD_VNET_EBADF;
    else if (s->bound) r = -OLD_VNET_EINVAL;
    else if (ip && !(subnet && ip == own_ip)) r = -OLD_VNET_EADDRNOTAVAIL;
    else if (port && old_vnet_port_used(v, port)) r = -OLD_VNET_EADDRINUSE;
    else if (!port) { old_vnet_autobind(v, s); s->bind_ip = ip; }
    else { s->port = port; s->bind_ip = ip; s->bound = 1; }
    if (s) {
        char b[16];
        old_vnet_ipstr(b, ip);
        old_vnet_logf(v, "sock: Bind(%#x, %s:%u) -> %d", (unsigned)fd, b, s->port, r);
    }
    return r;
}

static inline int32_t old_vnet_close(old_vnet *v, int32_t fd) {
    old_vnet_sock *s = old_vnet_get(v, fd);
    if (!s) return -OLD_VNET_EBADF;
    old_vnet_logf(v, "sock: Close(%#x): %llu sent (%llu broadcast), %llu received, %llu dropped by a full queue",
                  (unsigned)fd, (unsigned long long)s->sends, (unsigned long long)s->bsends,
                  (unsigned long long)s->recvs, (unsigned long long)s->drops);
    old_vnet_q_free(s);
    memset(s, 0, sizeof *s);
    return 0;
}

static inline int32_t old_vnet_setsockopt(old_vnet *v, int32_t fd, int32_t level, int32_t opt, const void *val, uint32_t len) {
    uint32_t x = 0;
    if (val && len) memcpy(&x, val, len < 4 ? len : 4);
    old_vnet_sock *s = old_vnet_get(v, fd);
    if (s && level == OLD_VNET_SOL_SOCKET && opt == OLD_VNET_SO_BROADCAST) s->bcast = x != 0;
    if (s && level == OLD_VNET_SOL_SOCKET && opt == OLD_VNET_SO_RCVBUF) s->rcvbuf = x;
    if (s && level == OLD_VNET_SOL_SOCKET && opt == OLD_VNET_SO_SNDBUF) s->sndbuf = x;
    if (s && level == OLD_VNET_SOL_SOCKET && opt == OLD_VNET_SO_RCVTIMEO && val && len >= 16) {
        int64_t sec, usec;
        memcpy(&sec, val, 8);
        memcpy(&usec, (const uint8_t *)val + 8, 8);
        s->rcvtimeo_ms = (sec < 0 || usec < 0) ? 0 : sec * 1000 + (usec + 999) / 1000;
    }
    if (s) {
        old_vnet_logf(v, "sock: SetSockOpt(%#x, level %#x, option %#x, %u bytes, %#x)%s",
                      (unsigned)fd, (unsigned)level, (unsigned)opt, len, x,
                      level == OLD_VNET_SOL_SOCKET && opt == OLD_VNET_SO_BROADCAST ? ": SO_BROADCAST" : "");
    }
    return s ? 0 : -OLD_VNET_EBADF;
}

static inline int32_t old_vnet_getsockopt(const old_vnet *v, int32_t fd, int32_t level, int32_t opt, void *val, uint32_t *len) {
    const old_vnet_sock *s = old_vnet_get_const(v, fd);
    if (s && val && len) {
        uint32_t x = 0;
        if (level == OLD_VNET_SOL_SOCKET && opt == OLD_VNET_SO_RCVTIMEO && *len >= 16) {
            int64_t t[2] = {s->rcvtimeo_ms / 1000, (s->rcvtimeo_ms % 1000) * 1000};
            memset(val, 0, *len);
            memcpy(val, t, 16);
            *len = 16;
            return 0;
        }
        if (level == OLD_VNET_SOL_SOCKET && opt == OLD_VNET_SO_BROADCAST) x = (uint32_t)s->bcast;
        else if (level == OLD_VNET_SOL_SOCKET && opt == OLD_VNET_SO_RCVBUF) x = s->rcvbuf ? s->rcvbuf : OLD_VNET_BUF_DEFAULT;
        else if (level == OLD_VNET_SOL_SOCKET && opt == OLD_VNET_SO_SNDBUF) x = s->sndbuf ? s->sndbuf : OLD_VNET_BUF_DEFAULT;
        else if (level == OLD_VNET_SOL_SOCKET && opt == OLD_VNET_SO_TYPE) x = 2;
        else if (level == OLD_VNET_SOL_SOCKET && opt == OLD_VNET_SO_ERROR) x = 0;
        if (*len) {
            memset(val, 0, *len);
            memcpy(val, &x, *len < 4 ? *len : 4);
        }
        if (*len > 4) *len = 4;
    }
    return s ? 0 : -OLD_VNET_EBADF;
}

static inline int32_t old_vnet_getsockname(const old_vnet *v, int32_t fd, void *sa, uint32_t *len) {
    const old_vnet_sock *s = old_vnet_get_const(v, fd);
    if (s) old_vnet_sa_put(sa, len, s->bind_ip, s->bound ? s->port : 0);
    return s ? 0 : -OLD_VNET_EBADF;
}

static inline int32_t old_vnet_fcntl(old_vnet *v, int32_t fd, int32_t cmd, int32_t val) {
    old_vnet_sock *s = old_vnet_get(v, fd);
    int32_t r = s ? 0 : -OLD_VNET_EBADF;
    if (s && cmd == OLD_VNET_F_GETFL)
        r = 2 | (s->nonblock ? (s->nbflag ? s->nbflag : OLD_VNET_O_NONBLOCK) : 0);
    if (s && cmd == OLD_VNET_F_SETFL) {
        s->nbflag = (val & OLD_VNET_O_NONBLOCK) ? OLD_VNET_O_NONBLOCK
                  : (val & OLD_VNET_O_NONBLOCK_BSD) ? OLD_VNET_O_NONBLOCK_BSD : 0;
        s->nonblock = s->nbflag != 0;
        old_vnet_logf(v, "sock: Fcntl(%#x, F_SETFL, %#x)", (unsigned)fd, (unsigned)val);
    }
    return r;
}

static inline int32_t old_vnet_connect(old_vnet *v, int32_t fd, const void *sa, uint32_t len) {
    const uint8_t *a = (const uint8_t *)sa;
    old_vnet_sock *s = old_vnet_get(v, fd);
    int32_t r = s ? 0 : -OLD_VNET_EBADF;
    if (s && a && len >= 2 && a[1] == 0) s->connected = 0;
    else if (s && (!a || len < 8 || a[1] != 2)) r = -OLD_VNET_EINVAL;
    else if (s) {
        s->peer_port = (uint16_t)((uint16_t)a[2] << 8 | a[3]);
        s->peer_ip = (uint32_t)a[4] << 24 | (uint32_t)a[5] << 16 | (uint32_t)a[6] << 8 | a[7];
        s->connected = 1;
        if (!s->bound) old_vnet_autobind(v, s);
        char d[16];
        old_vnet_ipstr(d, s->peer_ip);
        old_vnet_logf(v, "sock: Connect(%#x, %s:%u)", (unsigned)fd, d, s->peer_port);
    }
    return r;
}

static inline int32_t old_vnet_getpeername(const old_vnet *v, int32_t fd, void *sa, uint32_t *len) {
    const old_vnet_sock *s = old_vnet_get_const(v, fd);
    int32_t r = !s ? -OLD_VNET_EBADF : !s->connected ? -OLD_VNET_ENOTCONN : 0;
    if (!r) old_vnet_sa_put(sa, len, s->peer_ip, s->peer_port);
    return r;
}

static inline int32_t old_vnet_ioctl(old_vnet *v, int32_t fd, uint32_t request, void *data) {
    old_vnet_sock *s = old_vnet_get(v, fd);
    int32_t r = s ? 0 : -OLD_VNET_EBADF;
    if (s && request == OLD_VNET_FIONREAD) {
        int32_t avail = s->qn ? (int32_t)s->q[s->qh]->len : 0;
        if (data) memcpy(data, &avail, 4);
    } else if (s && request == OLD_VNET_FIONBIO) {
        int32_t on = 0;
        if (data) memcpy(&on, data, 4);
        s->nonblock = on != 0;
    } else if (s) {
        r = -OLD_VNET_ENOTTY;
    }
    return r;
}

static inline int64_t old_vnet_sendto_prep(old_vnet *v, int32_t fd, bool ldn_ready, uint32_t subnet,
                                           const void *buf, uint64_t len, const void *sa, uint32_t salen,
                                           old_vnet_send_target *out_target) {
    const uint8_t *a = (const uint8_t *)sa;
    if (len > OLD_VNET_DGRAM_MAX) return -OLD_VNET_EMSGSIZE;
    uint16_t dport = 0;
    uint32_t dst = 0;
    if (a && salen >= 8) {
        dport = (uint16_t)((uint16_t)a[2] << 8 | a[3]);
        dst = (uint32_t)a[4] << 24 | (uint32_t)a[5] << 16 | (uint32_t)a[6] << 8 | a[7];
    }
    old_vnet_sock *s = old_vnet_get(v, fd);
    int64_t r = (int64_t)len;
    if (s && !(a && salen >= 8)) {
        if (!s->connected) return -OLD_VNET_EDESTADDRREQ;
        dport = s->peer_port;
        dst = s->peer_ip;
    }
    if (!s) r = -OLD_VNET_EBADF;
    else if (!ldn_ready || !subnet) r = -OLD_VNET_ENETUNREACH;
    else if (!old_vnet_vip_is_bcast(subnet, dst) && (dst & 0xFFFFFF00u) != subnet) r = -OLD_VNET_ENETUNREACH;
    if (r < 0) {
        if (s && old_vnet_want_log(s->sends)) {
            char d[16];
            old_vnet_ipstr(d, dst);
            old_vnet_logf(v, "sock: SendTo(%#x, %llu bytes, %s:%u) -> -%lld", (unsigned)fd,
                          (unsigned long long)len, d, dport, (long long)-r);
        }
        return r;
    }
    if (!s->bound) old_vnet_autobind(v, s);
    int bc = old_vnet_vip_is_bcast(subnet, dst);
    uint64_t k = s->sends++;
    if (bc) {
        uint64_t b = s->bsends++;
        if (old_vnet_want_log(b)) {
            char d[16];
            old_vnet_ipstr(d, dst);
            old_vnet_logf(v, "sock: broadcast #%llu on %#x, %llu bytes to %s:%u%s: %s",
                          (unsigned long long)b, (unsigned)fd, (unsigned long long)len, d, dport,
                          s->bcast ? "" : " (SO_BROADCAST not set)",
                          old_vnet_hexstr(v, buf, (size_t)(b < OLD_VNET_LOG_FIRST ? len : (len < 4 ? len : 4))));
        }
    } else if (old_vnet_want_log(k)) {
        char d[16];
        old_vnet_ipstr(d, dst);
        old_vnet_logf(v, "sock: send #%llu on %#x, %llu bytes to %s:%u%s%s",
                      (unsigned long long)k, (unsigned)fd, (unsigned long long)len, d, dport,
                      k < OLD_VNET_LOG_FIRST ? ": " : "",
                      k < OLD_VNET_LOG_FIRST ? old_vnet_hexstr(v, buf, (size_t)len) : "");
    }
    if (out_target) {
        out_target->src_port = s->port;
        out_target->dst_port = dport;
        out_target->dst_ip = dst;
    }
    return r;
}

static inline int64_t old_vnet_recvfrom_try(old_vnet *v, int32_t fd, bool io_on, void *buf, uint64_t len,
                                            int32_t flags, void *sa, uint32_t *salen, int64_t *out_rcvtimeo_ms) {
    old_vnet_sock *s = old_vnet_get(v, fd);
    if (!s) return -OLD_VNET_EBADF;
    if (s->qn) {
        old_vnet_dgram *d = s->q[s->qh];
        uint64_t c = d->len < len ? d->len : len;
        if (c && buf) memcpy(buf, d->data, (size_t)c);
        old_vnet_sa_put(sa, salen, d->src_ip, d->src_port);
        if (!(flags & OLD_VNET_MSG_PEEK)) {
            if (old_vnet_want_log(s->recvs)) {
                char a[16];
                old_vnet_ipstr(a, d->src_ip);
                old_vnet_logf(v, "sock: received #%llu on %#x: %u bytes from %s:%u",
                              (unsigned long long)s->recvs, (unsigned)fd, d->len, a, d->src_port);
            }
            s->q[s->qh] = NULL;
            s->qh = (s->qh + 1) % OLD_VNET_VQ;
            s->qn--;
            s->recvs++;
        }
        int64_t full = d->len;
        if (!(flags & OLD_VNET_MSG_PEEK)) free(d);
        return (flags & OLD_VNET_MSG_TRUNC) ? full : (int64_t)c;
    }
    if (s->nonblock || (flags & OLD_VNET_MSG_DONTWAIT) || !io_on) return -OLD_VNET_EAGAIN;
    if (out_rcvtimeo_ms) *out_rcvtimeo_ms = s->rcvtimeo_ms;
    return OLD_VNET_WAIT;
}

static inline int16_t old_vnet_events(const old_vnet_sock *s, int16_t want) {
    int16_t r = 0;
    if (s->qn) r = (int16_t)(r | (want & (OLD_VNET_POLLIN | OLD_VNET_POLLRDNORM)));
    r = (int16_t)(r | (want & OLD_VNET_POLLOUT));
    return r;
}

static inline int32_t old_vnet_poll_once(const old_vnet *v, old_vnet_pollfd *fds, uint64_t nfds) {
    if (!nfds || !fds) return 0;
    int32_t ready = 0;
    for (uint64_t i = 0; i < nfds; i++) {
        fds[i].revents = 0;
        if (fds[i].fd < 0) continue;
        const old_vnet_sock *s = old_vnet_get_const(v, fds[i].fd);
        fds[i].revents = s ? old_vnet_events(s, fds[i].events) : OLD_VNET_POLLNVAL;
        ready += fds[i].revents != 0;
    }
    return ready;
}

static inline int32_t old_vnet_select_once(const old_vnet *v, int32_t nfds,
                                           const uint64_t *rd_in, const uint64_t *wr_in, const uint64_t *ex_in,
                                           uint64_t *rd_out, uint64_t *wr_out, uint64_t *ex_out) {
    if (nfds < 0) return -OLD_VNET_EINVAL;
    if (nfds > 1024) nfds = 1024;
    int words = (nfds + 63) / 64;
    const uint64_t *ins[3] = {rd_in, wr_in, ex_in};
    uint64_t *outs[3] = {rd_out, wr_out, ex_out};
    for (int k = 0; k < 3; k++)
        if (outs[k] && words > 0) memset(outs[k], 0, (size_t)words * 8);
    int32_t ready = 0;
    for (int fd = 0; fd < nfds; fd++) {
        for (int k = 0; k < 3; k++) {
            if (!ins[k] || !((ins[k][fd >> 6] >> (fd & 63)) & 1u)) continue;
            const old_vnet_sock *s = old_vnet_get_const(v, fd);
            if (!s) return -OLD_VNET_EBADF;
            int ok = k == 0 ? s->qn > 0 : k == 1;
            if (ok) {
                if (outs[k]) outs[k][fd >> 6] |= 1ull << (fd & 63);
                ready++;
            }
        }
    }
    return ready;
}

static inline void old_vnet_deliver(old_vnet *v, uint32_t src_ip, uint16_t src_port,
                                    uint32_t dst_ip, uint16_t dst_port, const uint8_t *p, size_t len) {
    if (!v || len > OLD_VNET_DGRAM_MAX || (len > 0 && !p)) return;
    for (int i = 0; i < OLD_VNET_FD_MAX; i++) {
        old_vnet_sock *s = &v->sk[i];
        if (!s->used || !s->bound || s->port != dst_port || (s->bind_ip && s->bind_ip != dst_ip)) continue;
        if (s->connected && (src_ip != s->peer_ip || src_port != s->peer_port)) return;
        old_vnet_dgram *d = (old_vnet_dgram *)malloc(sizeof *d + (len ? len : 1));
        if (!d) return;
        d->src_ip = src_ip;
        d->src_port = src_port;
        d->len = (uint16_t)len;
        if (len) memcpy(d->data, p, len);
        if (s->qn == OLD_VNET_VQ) {
            free(s->q[s->qh]);
            s->q[s->qh] = NULL;
            s->qh = (s->qh + 1) % OLD_VNET_VQ;
            s->qn--;
            s->drops++;
        }
        s->q[(s->qh + s->qn) % OLD_VNET_VQ] = d;
        s->qn++;
        uint64_t k = v->log_dgrams++;
        if (old_vnet_want_log(k)) {
            char a[16], b[16];
            old_vnet_ipstr(a, src_ip);
            old_vnet_ipstr(b, dst_ip);
            old_vnet_logf(v, "sock: delivered #%llu to %#x: %zu bytes from %s:%u to %s:%u%s%s",
                          (unsigned long long)k, (unsigned)(OLD_VNET_FD_BASE + i), len, a, src_port, b, dst_port,
                          k < OLD_VNET_LOG_FIRST ? ": " : "",
                          k < OLD_VNET_LOG_FIRST ? old_vnet_hexstr(v, p, len) : "");
        }
        return;
    }
}
