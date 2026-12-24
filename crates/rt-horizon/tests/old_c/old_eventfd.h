// SPDX-License-Identifier: GPL-3.0-only
// The eventfd table of engine/host/hle_net.c, and what its Poll and Select made of it, as they were in C, one call at a time (no other thread, so what waited there answers OLD_WAIT here):
// compare_eventfd.c holds rt-horizon's eventfd to them.
#ifndef OLD_EVENTFD_H
#define OLD_EVENTFD_H
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
enum { EFD_BASE = 512, EFD_MAX = 64, EFD_SEMAPHORE = 1, EFD_NONBLOCK = 4, SK_O_NONBLOCK = 4, SK_F_GETFD = 1, SK_F_SETFD = 2, SK_F_GETFL = 3, SK_F_SETFL = 4 };
enum { SK_POLLIN = 1, SK_POLLOUT = 4, SK_POLLNVAL = 0x20, SK_POLLRDNORM = 0x40, SK_POLLWRNORM = 4 };
static struct { int used, nonblock, sem; uint64_t count; } g_efd[EFD_MAX];
static int efd_slot(int fd) { int i = fd - EFD_BASE; return i >= 0 && i < EFD_MAX && g_efd[i].used ? i : -1; }   // caller holds g_efd_mu
typedef struct { int32_t fd; int16_t events, revents; } sk_pollfd;
static int efd_ready(int i, int ev) {   // the poll events an eventfd has now. Caller holds g_efd_mu
    return (ev & (SK_POLLIN | SK_POLLRDNORM) & (g_efd[i].count ? ~0 : 0)) | (ev & (SK_POLLOUT | SK_POLLWRNORM) & (g_efd[i].count < UINT64_MAX - 1 ? ~0 : 0));
}
enum { OLD_OK, OLD_WAIT, OLD_AGAIN, OLD_BADF, OLD_INVAL };
static int old_open(uint64_t v, int f) {
    int i = 0;
    while (i < EFD_MAX && g_efd[i].used) i++;
    if (i < EFD_MAX) { g_efd[i].used = 1; g_efd[i].count = v; g_efd[i].nonblock = (f & EFD_NONBLOCK) != 0; g_efd[i].sem = (f & EFD_SEMAPHORE) != 0; }
    return i == EFD_MAX ? -1 : EFD_BASE + i;
}
static int old_close(int fd) { int i = efd_slot(fd); if (i >= 0) g_efd[i].used = 0; return i >= 0; }
static int old_read(int fd, uint64_t *v) {
    int i;
    if ((i = efd_slot(fd)) >= 0 && !g_efd[i].count && !g_efd[i].nonblock) return OLD_WAIT;
    int r = i < 0 ? -2 : !g_efd[i].count ? -1 : 0;
    if (!r) { uint64_t take = g_efd[i].sem ? 1 : g_efd[i].count; g_efd[i].count -= take; if (v) *v = take; }
    return r == -2 ? OLD_BADF : r ? OLD_AGAIN : OLD_OK;
}
static int old_write(int fd, uint64_t v) {
    int i;
    if (v == UINT64_MAX) return OLD_INVAL;
    if ((i = efd_slot(fd)) >= 0 && g_efd[i].count > UINT64_MAX - 1 - v && !g_efd[i].nonblock) return OLD_WAIT;
    int r = i < 0 ? -2 : g_efd[i].count > UINT64_MAX - 1 - v ? -1 : 0;
    if (!r) g_efd[i].count += v;
    return r == -2 ? OLD_BADF : r ? OLD_AGAIN : OLD_OK;
}
static int old_fcntl(int fd, int cmd, long arg, int *out) {   // *out as it was; -1 for the EINVAL
    int i = efd_slot(fd);
    if (i >= 0) {
        if (cmd == SK_F_GETFL) *out = g_efd[i].nonblock ? SK_O_NONBLOCK : 0;
        else if (cmd == SK_F_SETFL) { g_efd[i].nonblock = (arg & SK_O_NONBLOCK) != 0; *out = 0; }
        else if (cmd == SK_F_GETFD || cmd == SK_F_SETFD) *out = 0;
        else *out = -1;
    }
    return i >= 0;
}
static int old_poll(sk_pollfd *p, uint64_t n) {
    int ready = 0;
    for (uint64_t i = 0; i < n; i++) { int k = p[i].fd >= 0 ? efd_slot(p[i].fd) : -1; p[i].revents = (int16_t)(k >= 0 ? efd_ready(k, p[i].events) : 0); ready += p[i].revents != 0; }
    return ready;
}
// dm_sk_select with a poll that never waits. other(fd): the co-op module's virtual sockets; pick: their events of one poll. -1: ENETDOWN, -2: EBADF, -3: nothing to wait on
#define OLD_FDS ((EFD_MAX + 64) * 3)
static int old_select(int nfds, uint64_t *r, uint64_t *w, uint64_t *e, int (*other)(int), void (*pick)(sk_pollfd *, int)) {
    uint64_t *sets[3] = {r, w, e}, want[3][16] = {{0}}; int any = 0;
    if (nfds > 1024) nfds = 1024;
    for (int k = 0; k < 3; k++) for (int fd = 0; sets[k] && fd < nfds; fd++) if (sets[k][fd >> 6] >> (fd & 63) & 1) {
        if (efd_slot(fd) < 0 && !other(fd)) return -1;
        want[k][fd >> 6] |= 1ull << (fd & 63); any = 1;
    }
    if (!any) return -3;
    sk_pollfd p[OLD_FDS]; unsigned char from[sizeof p / sizeof *p];
    int np = 0, ev[3] = {SK_POLLIN, SK_POLLOUT, 0};
    for (int k = 0; k < 3; k++) for (int fd = 0; fd < nfds; fd++) if (want[k][fd >> 6] >> (fd & 63) & 1 && np < OLD_FDS) {
        from[np] = (unsigned char)k; p[np++] = (sk_pollfd){fd, (int16_t)ev[k], 0};
    }
    old_poll(p, (uint64_t)np); pick(p, np);
    int got = 0;
    for (int i = 0; i < np; i++) got += p[i].revents != 0;
    for (int i = 0; i < np; i++) if (p[i].revents & SK_POLLNVAL) return -2;
    for (int k = 0; k < 3; k++) if (sets[k]) for (int fd = 0; fd < nfds; fd++) if (want[k][fd >> 6] >> (fd & 63) & 1) sets[k][fd >> 6] &= ~(1ull << (fd & 63));
    for (int i = 0; i < np; i++) if (p[i].revents) { int k = from[i]; sets[k][p[i].fd >> 6] |= 1ull << (p[i].fd & 63); }
    return got;
}
#endif
