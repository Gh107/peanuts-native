// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/eventfd.rs against the C it was ported from (old_eventfd.h): random calls to both, on the same descriptors. Built and run by
// tests/test_eventfd_old_c.py.
#include <stdio.h>
#include "old_eventfd.h"
#include "pn_horizon.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
#define PICK(list) (list)[R(sizeof(list) / sizeof *(list))]
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

static PnEventFds table;
static int fd_any(void) {
    static const int odd[] = {-1, 0, 7, 256, 511, 576, 1023, 1024, INT32_MIN, INT32_MAX};
    return R(15) ? EFD_BASE + (int)R(EFD_MAX) : PICK(odd);
}
static uint64_t value(void) {
    static const uint64_t edge[] = {0, 1, UINT64_MAX, UINT64_MAX - 1, UINT64_MAX - 2, 1ull << 63};
    return R(3) ? R(5) : PICK(edge);
}
static int16_t events(void) { return (int16_t)(R(4) ? R(8) | (R(2) ? 0x40 : 0) : rnd()); }

// the co-op module's side: 32 virtual sockets, of which some are open and some have events
static uint32_t open_, closing; static int16_t vevents[32];
static int known(int fd) { return fd >= 256 && fd < 288 && open_ >> (fd - 256) & 1; }
static bool known_rs(void *context, int fd) { SAME(context == &table, "the context"); return known(fd); }
static void pick(sk_pollfd *p, int n) { for (int i = 0; i < n; i++) if (p[i].fd < 512) p[i].revents = closing >> (p[i].fd - 256) & 1 ? SK_POLLNVAL : p[i].events & vevents[p[i].fd - 256]; }

static void compare_select(long *seen) {
    static const int counts[] = {-1, 0, 256, 512, 513, 575, 576, 1023, 1024, 5000};
    uint64_t a[3][16], b[3][16]; int nfds = R(3) ? 1024 : PICK(counts), given[3], twice = !R(20);
    memset(a, 0, sizeof a);
    open_ = (uint32_t)rnd(); closing = R(10) ? 0 : 1u << R(32);
    for (int i = 0; i < 32; i++) vevents[i] = (int16_t)R(8);
    for (int k = 0; k < 3; k++) {
        given[k] = R(4) != 0;
        for (unsigned n = R(4) ? R(6) : R(90); n; n--) {
            int fd = R(2) ? 256 + (int)R(32) : EFD_BASE + (int)R(EFD_MAX);
            if (R(400) && !known(fd) && !pn_hz_efd_is(&table, fd)) continue;
            a[k][fd >> 6] |= 1ull << (fd & 63);
        }
    }
    memcpy(b, a, sizeof a);
    uint64_t *x[3], *y[3];
    for (int k = 0; k < 3; k++) { x[k] = given[k] ? a[twice ? 0 : k] : NULL; y[k] = given[k] ? b[twice ? 0 : k] : NULL; }
    int was = old_select(nfds, x[0], x[1], x[2], known, pick);
    PnFdSets sets = {y[0], y[1], y[2]}; PnPollFd p[(PN_EFD_MAX + 32) * 3];
    int now = pn_hz_select_polls(&table, nfds, sets, known_rs, &table, p, sizeof p / sizeof *p);
    if (!now) now = -3;
    else if (now > 0) {
        int n = now;
        pn_hz_efd_poll(&table, p, (uint64_t)n); pick((sk_pollfd *)p, n);
        now = 0;
        for (int i = 0; i < n; i++) now += p[i].revents != 0;
        if (!pn_hz_select_answer(sets, p, (size_t)n)) now = -2;
    }
    SAME(was == now && !memcmp(a, b, sizeof a), "select of %d: %d %d", nfds, was, now);
    seen[was < 0 ? -was : 0]++;
}

int main(void) {
    static long seen[5], answers[4];
    _Static_assert(sizeof(sk_pollfd) == sizeof(PnPollFd), "one pollfd");
    for (int i = 0; i < 1000000; i++) {
        int fd = fd_any();
        if (!R(3000)) for (int k = 0; k < EFD_MAX; k++) { old_close(EFD_BASE + k); pn_hz_efd_close(&table, EFD_BASE + k); }
        switch (R(12)) {
            case 0: case 1: { uint64_t v = value(); int f = (int)R(16), a = old_open(v, f), b = pn_hz_efd_open(&table, v, f); SAME(a == b, "open %d %d", a, b); break; }
            case 2: if (R(3)) break; else { int a = old_close(fd), b = pn_hz_efd_close(&table, fd); SAME(a == b, "close %d", fd); break; }
            case 3: case 4: { uint64_t v = 77, w = 77; int a = old_read(fd, &v), b = (int)pn_hz_efd_read(&table, fd, &w); SAME(a == b && v == w, "read %d: %d %d", fd, a, b); answers[a]++; break; }
            case 5: case 6: { uint64_t v = value(); int a = old_write(fd, v), b = (int)pn_hz_efd_write(&table, fd, v); SAME(a == b, "write %d: %d %d", fd, a, b); break; }
            case 7: {
                int cmd = (int)R(6), a = -9, b = -9; long arg = R(2) ? (long)R(8) : (long)rnd();
                int is = old_fcntl(fd, cmd, arg, &a);
                if (pn_hz_efd_is(&table, fd)) { int64_t r = pn_hz_efd_fcntl(&table, fd, cmd, arg); b = r < 0 ? -1 : (int)r; }
                SAME(a == b && is == pn_hz_efd_is(&table, fd), "fcntl %d %d: %d %d", fd, cmd, a, b); break;
            }
            case 8: case 9: {
                sk_pollfd p[9]; PnPollFd q[9]; unsigned n = R(10);
                for (unsigned k = 0; k < n; k++) { p[k] = (sk_pollfd){fd_any(), events(), -1}; q[k] = (PnPollFd){p[k].fd, p[k].events, -1}; }
                int a = old_poll(p, n), b = pn_hz_efd_poll(&table, q, n);
                SAME(a == b && !memcmp(p, q, n * sizeof *p), "poll: %d %d", a, b);
                if (n) SAME(q[0].revents == pn_hz_efd_events(&table, q[0].fd, q[0].events), "the events of %d", q[0].fd);
                break;
            }
            default: compare_select(seen);
        }
    }
    for (int k = 0; k < 4; k++) SAME(seen[k] > 1000 && answers[k] > 1000, "too few of kind %d: %ld %ld", k, seen[k], answers[k]);
    SAME(OLD_OK == PnEfd_Done && OLD_WAIT == PnEfd_Wait && OLD_AGAIN == PnEfd_Again && OLD_BADF == PnEfd_BadFd && OLD_INVAL == PnEfd_Invalid, "the answers' numbers");
    if (failed) { printf("%d differences\n", failed); return 1; }
    puts("eventfd: as the old C");
    return 0;
}
