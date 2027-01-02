// SPDX-License-Identifier: GPL-3.0-only
// Online play's network calls (crates/rt-multiplayer/src/online/host) against the C they were ported from (archive/c-reference/engine/peanuts/net: pn_net.c, pn_ssl.c). Built twice by
// tests/test_online_host_old_c.py, with the one (-DOLD_C) and with the other; each run makes the same calls through the names a game imports, and prints what came back, the error and
// the log. The test compares the two texts, less what differs between any two runs (ports, times, addresses in memory).
// All of it on 127.0.0.0/8: the servers are threads here, the TLS one is Mbed TLS's own, and no name is asked of a DNS server.
#include "hle.h"
#include "online_hooks.h"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <poll.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdarg.h>
#include <stdbool.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>
#include <mbedtls/ctr_drbg.h>
#include <mbedtls/entropy.h>
#include <mbedtls/error.h>
#include <mbedtls/net_sockets.h>
#include <mbedtls/pem.h>
#include <mbedtls/ssl.h>
#include <mbedtls/x509_crt.h>
#include <psa/crypto.h>
#include "pn_multiplayer.h"   // behind Mbed TLS's headers: it asserts the sizes and numbers the Rust writes down

static __attribute__((format(printf, 1, 2))) void SAY(const char *what, ...) {   // a line in one write, so that another thread's log does not land in it
    char b[8192]; va_list a; va_start(a, what); int n = vsnprintf(b, sizeof b - 1, what, a); va_end(a); if (n > (int)sizeof b - 2) n = sizeof b - 2; b[n++] = '\n';
    if (write(1, b, (size_t)n) != n) abort();
}
#define MUST(c) do { if (!(c)) { SAY("the test itself failed: line %d: %s (%s)", __LINE__, #c, strerror(errno)); exit(2); } } while (0)
static void nap(int ms) { nanosleep(&(struct timespec){ms / 1000, ms % 1000 * 1000000L}, NULL); }
static int64_t now_ms(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000 + t.tv_nsec / 1000000; }

// ---------- the rest of the host ----------
module_t *g_mod; int g_nmod;
static __thread int t_errno = 0;   // the game's errno
static int *guest_errno(void) { return &t_errno; }
void *guest_sym(const char *name) { return !strcmp(name, "__errno_location") ? (void *)guest_errno : NULL; }
module_t *module_of(const void *p) { (void)p; return NULL; }
static __thread int t_waiting; static __thread int64_t t_since; static _Atomic int waits, waiting; static _Atomic int64_t longest;
void dm_thread_native_wait(int entering) {   // each wait is bracketed, and short
    if (entering == t_waiting) { SAY("FAIL: native waits are not in pairs"); exit(1); }
    t_waiting = entering; atomic_fetch_add(&waiting, entering ? 1 : -1);
    if (entering) { t_since = now_ms(); atomic_fetch_add(&waits, 1); }
    else { int64_t ms = now_ms() - t_since, was = atomic_load(&longest); while (ms > was && !atomic_compare_exchange_weak(&longest, &was, ms)) {} }
}
static void until_waiting(int threads) { while (atomic_load(&waiting) != threads) nap(1); nap(20); }   // a fixed time raced a loaded machine
void *dm_bigstack_caller(void *ra) { return ra; }
#ifdef __aarch64__   // no hook goes there on a computer, but the library may name it
__asm__(".text\n.weak dm_bigstack_enter\ndm_bigstack_enter: br x16\n");
#endif
typedef struct coop_node coop_node;
coop_node *dm_coop_node(void) { return NULL; }   // local wireless over IP: engine/host/tests/t_pn_net_coop.c
int dm_coop_vfd(int fd) { (void)fd; return 0; }
int dm_coop_ret(int64_t r) { (void)r; return -1; }
int dm_sk_geterr(void) { return 0; }
void dm_nifm_local_mode(int on) { SAY("offline: local mode %d", on); }
// Two eventfds of the offline sockets': 600 is never ready, 601 is readable from the `offline_ready_after`th look on
static int offline_looks, offline_ready_after = 1 << 30;
int dm_sk_poll(void *fds, uint64_t n, int ms) {
    g_pollfd *p = fds; int ready = 0, now = ++offline_looks >= offline_ready_after;
    if (ms) SAY("offline: Poll of %llu, %d ms", (unsigned long long)n, ms);
    for (uint64_t i = 0; i < n; i++) { p[i].revents = p[i].fd == 601 && now ? p[i].events & POLLIN : 0; ready += p[i].revents != 0; }
    return ready;
}
int dm_sk_select(int nfds, uint64_t *r, uint64_t *w, uint64_t *e, const int64_t *tv) {
    int now = ++offline_looks >= offline_ready_after, bits = 0;
    if (!tv || tv[0] || tv[1]) SAY("offline: Select of %d, sets %d%d%d", nfds, !!r, !!w, !!e);
    for (int i = 0; i < (nfds + 63) / 64; i++) { uint64_t keep = now && i == 601 / 64 ? 1ull << 601 % 64 : 0; if (r) { r[i] &= keep; bits += r[i] != 0; } if (w) w[i] = 0; if (e) e[i] = 0; }
    return bits;
}
static int offline_close(int fd) { SAY("offline: Close(%d)", fd); return fd == 600 ? 0 : -1; }
static int offline_fcntl(int fd, int cmd, long arg) { SAY("offline: Fcntl(%d, %d, %ld)", fd, cmd, arg); return 77; }
const void *plat_table(const char *name, unsigned long *size) {   // swforce
    static const hle_force_ent t[] = {{"nnsocketClose", (void *)offline_close, ""}, {"_ZN2nn6socket5FcntlEiNS0_12FcntlCommandEz", (void *)offline_fcntl, ""}, {"_ZN2nn6socket5CloseEi", (void *)offline_close, ""}};
    *size = !strcmp(name, "swforce") ? sizeof t : 0; return *size ? t : NULL;
}
#if defined(OLD_C) && defined(DM_RUNTIME_PROFILE)
dm_game_profile_t g_profile;   // pn_online_display_version, which only the account asks
#endif

// ---------- the calls, with what they say ----------
static long said(const char *what, long r) { int e = pn_sk_Errno(); SAY("%s = %ld, error %d, errno %d", what, r, r < 0 ? e : 0, r < 0 ? t_errno : 0); return r; }
#define CALL(call) said(#call, (long)(call))
static uint32_t result(const char *what, uint32_t r) { SAY("%s = %#x", what, r); return r; }
#define SSL(call) result(#call, call)
typedef struct { uint8_t len, family; uint8_t port[2]; uint8_t addr[4]; uint8_t zero[8]; } guest_sa;
static guest_sa at(const char *ip, uint16_t port) { guest_sa a = {16, 2, {(uint8_t)(port >> 8), (uint8_t)port}, {0}, {0}}; struct in_addr in; MUST(inet_pton(AF_INET, ip, &in) == 1); memcpy(a.addr, &in, 4); return a; }
static uint16_t port_of(const guest_sa *a) { return (uint16_t)(a->port[0] << 8 | a->port[1]); }
static void say_sa(const char *what, const guest_sa *a, unsigned len) { SAY("%s: len %u family %u ip %u.%u.%u.%u port %s, room %u", what, a->len, a->family, a->addr[0], a->addr[1], a->addr[2], a->addr[3], port_of(a) ? "set" : "0", len); }
static uint16_t bound(int g) { guest_sa a; unsigned n = sizeof a; MUST(pn_sk2_GetSockName(g, &a, &n) == 0); return port_of(&a); }
static uint32_t sum(const uint8_t *p, size_t n) { uint32_t h = 1; for (size_t i = 0; i < n; i++) h = h * 31 + p[i]; return h; }
static int listener(const char *ip, uint16_t *port) {   // a server of the test's own, not the game's
    int s = socket(AF_INET, SOCK_STREAM, 0), one = 1; struct sockaddr_in a = {.sin_family = AF_INET}; socklen_t l = sizeof a;
    MUST(inet_pton(AF_INET, ip, &a.sin_addr) == 1 && !setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one) && !bind(s, (struct sockaddr *)&a, sizeof a) && !listen(s, 8) && !getsockname(s, (struct sockaddr *)&a, &l));
    *port = ntohs(a.sin_port); return s;
}
static uint16_t closed_port(void) { uint16_t p; int s = listener("127.0.0.1", &p); close(s); return p; }

// ---------- sockets ----------
static int pair(int *peer, uint16_t *port_out) {   // a game's blocking TCP socket, connected; peer: the test's own end
    uint16_t port; int s = listener("127.0.0.1", &port), g = pn_sk_Socket(2, 1, 6); guest_sa a = at("127.0.0.1", port);
    MUST(g >= 3 && pn_sk2_Connect(g, &a, sizeof a) == 0 && (*peer = accept(s, NULL, NULL)) >= 0); close(s);
    if (port_out) *port_out = port;
    return g;
}
typedef struct { int fd, ms; const char *data; size_t n; } later;
static void *send_later(void *p) { later *l = p; nap(l->ms); MUST(send(l->fd, l->data, l->n, MSG_NOSIGNAL) == (ssize_t)l->n); return NULL; }
static uint32_t g_sum; static size_t g_got;
static void *slow_reader(void *p) { static uint8_t b[1 << 20]; int fd = *(int *)p; ssize_t r; size_t n = 0; uint32_t h = 1; nap(150); while ((r = recv(fd, b, sizeof b, 0)) > 0) { for (ssize_t i = 0; i < r; i++) h = h * 31 + b[i]; n += (size_t)r; } g_sum = h; g_got = n; return NULL; }
typedef struct { int g; long r; int error; g_pollfd p; uint64_t set[16]; } blocked;
static void *blocked_recv(void *p) { blocked *b = p; char c[8]; b->r = pn_sk2_Recv(b->g, c, sizeof c, 0); b->error = pn_sk_Errno(); return NULL; }
static void *blocked_poll(void *p) { blocked *b = p; b->p = (g_pollfd){b->g, POLLIN, 0}; b->r = pn_sk_Poll(&b->p, 1, -1); return NULL; }
static void *blocked_select(void *p) { blocked *b = p; b->set[b->g / 64] = 1ull << b->g % 64; b->r = pn_sk_Select(512, b->set, NULL, NULL, NULL); return NULL; }
static void *blocked_accept(void *p) { blocked *b = p; b->r = pn_sk2_Accept(b->g, NULL, NULL); b->error = pn_sk_Errno(); return NULL; }

static void sockets(void) {
    SAY("== making and closing");
    CALL(pn_sk_Socket(28, 1, 6)); CALL(pn_sk_Socket(1, 1, 0)); CALL(pn_sk_Socket(2, 9, 0)); CALL(pn_sk_Socket(2, 1, 17));
    int u = CALL(pn_sk_Socket(2, 2, 17)), t = CALL(pn_csk_Socket(2, 1, 6)), nb = CALL(pn_sk_Socket(2, 0x20000001, 6)), nb2 = CALL(pn_sk_Socket(2, 0x802, 17));
    static const int bad[] = {-1, 0, 2, 40, 256, 511, 512, 600, 1 << 20};
    for (unsigned i = 0; i < sizeof bad / sizeof *bad; i++) {
        int g = bad[i]; char b[4]; guest_sa a = at("127.0.0.1", 9); unsigned n = sizeof a; int v = 0; SAY("-- descriptor %d", g);
        CALL(pn_sk_Close(g)); CALL(pn_csk_Close(g)); CALL(pn_sk2_Bind(g, &a, sizeof a)); CALL(pn_sk2_Connect(g, &a, sizeof a)); CALL(pn_sk_Listen(g, 1)); CALL(pn_sk2_Accept(g, &a, &n)); CALL(pn_sk_Shutdown(g, 2));
        CALL(pn_sk2_GetPeerName(g, &a, &n)); CALL(pn_sk2_GetSockName(g, &a, &n)); n = 4; CALL(pn_sk2_GetSockOpt(g, 0xffff, 4, &v, &n)); CALL(pn_sk2_SetSockOpt(g, 0xffff, 4, &v, 4)); CALL(pn_sk2_Fcntl(g, 3, 0));
        CALL(((int (*)(int, int, long))online_hook("nnsocketFcntl"))(g, 3, 0)); CALL(pn_sk2_Recv(g, b, 4, 0)); CALL(pn_sk2_Send(g, b, 4, 0)); CALL(pn_sk2_RecvFrom(g, b, 4, 0, &a, &n)); CALL(pn_sk2_SendTo(g, b, 4, 0, &a, sizeof a));
    }
    SAY("== the mode of a socket");
    static const long fcntls[][2] = {{3, 0}, {4, 0x800}, {3, 0}, {4, 0}, {3, 0}, {4, 4}, {3, 0}, {4, 2}, {3, 0}, {1, 0}, {2, 1}, {5, 0}, {99, 1}};
    for (unsigned i = 0; i < sizeof fcntls / sizeof *fcntls; i++) { CALL(pn_sk2_Fcntl(t, (int)fcntls[i][0], fcntls[i][1])); CALL(((int (*)(int, int, long))online_hook("_ZN2nn6socket5FcntlEiiz"))(nb, (int)fcntls[i][0], fcntls[i][1])); }
    CALL(pn_sk2_Fcntl(nb2, 3, 0)); CALL(pn_sk2_Fcntl(u, 3, 0));

    SAY("== options");
    static const int levels[] = {0xffff, 0, 6, 17, 1}, options[] = {0, 1, 2, 3, 4, 8, 9, 10, 11, 12, 13, 0x20, 0x80, 0x100, 0x200, 0x400, 0x1001, 0x1002, 0x1003, 0x1004, 0x1007, 0x1008, 0x9999};
    for (unsigned l = 0; l < sizeof levels / sizeof *levels; l++) for (unsigned o = 0; o < sizeof options / sizeof *options; o++) for (int k = 0; k < 2; k++) {
        int g = k ? u : t, v[4] = {1, 0, 0, 0}; unsigned n = sizeof v; long r = pn_sk2_GetSockOpt(g, levels[l], options[o], v, &n); int e = r < 0 ? pn_sk_Errno() : 0;
        SAY("get %#x %#x of %s: %ld error %d, %u bytes, %d %d", levels[l], options[o], k ? "UDP" : "TCP", r, e, n, v[0], v[1]);
        v[0] = 1; r = pn_sk2_SetSockOpt(g, levels[l], options[o], v, 4); e = r < 0 ? pn_sk_Errno() : 0; SAY("set: %ld error %d", r, e);
        r = pn_sk2_SetSockOpt(g, levels[l], options[o], NULL, 0); SAY("set to nothing: %ld error %d", r, r < 0 ? pn_sk_Errno() : 0);
    }
    CALL(pn_sk2_GetSockOpt(t, 0xffff, 4, NULL, NULL));

    pn_sk_Close(u); u = pn_sk_Socket(2, 2, 17); pn_sk_Close(t); t = pn_sk_Socket(2, 1, 6);   // without the buffers of 1 byte

    SAY("== addresses");
    guest_sa a = at("127.0.0.1", 0), any = at("0.0.0.0", 0); unsigned char six[28] = {28, 28};
    CALL(pn_sk2_Bind(u, NULL, 0)); CALL(pn_sk2_Bind(u, &a, 7)); CALL(pn_sk2_Bind(u, six, sizeof six)); CALL(pn_sk2_Bind(u, &a, 8)); CALL(pn_sk2_Bind(u, &a, sizeof a)); CALL(pn_sk2_Bind(nb2, &any, sizeof any));
    a = at("127.0.0.1", bound(u)); CALL(pn_sk2_Bind(nb, &(guest_sa){16, 2, {0, 0}, {1, 1, 1, 1}, {0}}, 16));   // not an address of this computer
    for (unsigned room = 0; room <= 20; room += 4) {
        guest_sa b[2]; memset(b, 0xee, sizeof b); unsigned n = room;
        CALL(pn_sk2_GetSockName(u, b, &n));
        // The assigned port can itself start with 0xee. Check both bytes against the bound address.
        MUST(port_of(b) == (room >= 4 ? port_of(&a) : 0xeeee));
        if (room < 4) memset(b[0].port, 0, sizeof b[0].port);
        say_sa("name", b, n);
    }
    CALL(pn_sk2_GetSockName(u, NULL, NULL)); { guest_sa b; unsigned n = sizeof b; CALL(pn_sk2_GetPeerName(u, &b, &n)); }

    SAY("== datagrams");
    char b[64] = {0}; guest_sa from; unsigned n = sizeof from;
    CALL(pn_sk2_SendTo(u, "one", 3, 0, &a, sizeof a)); CALL(pn_sk2_SendTo(u, "second", 6, 0x80, &a, sizeof a)); CALL(pn_sk2_SendTo(u, "", 0, 0, &a, sizeof a)); CALL(pn_sk2_SendTo(u, "x", 1, 0, six, sizeof six)); CALL(pn_sk2_SendTo(u, "x", 1, 0, NULL, 0));
    CALL(pn_sk2_RecvFrom(u, b, sizeof b, 2, &from, &n)); SAY("peeked %.3s", b); say_sa("from", &from, n); CALL(pn_sk2_RecvFrom(u, b, sizeof b, 0, &from, &n)); n = 6; memset(&from, 0xee, sizeof from); CALL(pn_sk2_RecvFrom(u, b, 2, 0, &from, &n)); SAY("cut to %.2s, room %u, family %u", b, n, from.family);
    CALL(pn_sk2_Recv(u, b, sizeof b, 0)); CALL(pn_sk2_Recv(u, b, sizeof b, 0x80)); CALL(pn_sk2_Recv(u, b, sizeof b, 0x40)); CALL(pn_sk2_Recv(nb2, b, sizeof b, 0));
    CALL(pn_sk2_Connect(nb2, &a, sizeof a)); CALL(pn_sk2_Send(nb2, "sent", 4, 0)); CALL(pn_sk2_RecvFrom(u, b, sizeof b, 0, NULL, NULL)); { guest_sa p; n = sizeof p; CALL(pn_sk2_GetPeerName(nb2, &p, &n)); say_sa("peer", &p, n); }

    SAY("== a time limit");
    int64_t tv[2] = {0, 250000}; CALL(pn_sk2_SetSockOpt(u, 0xffff, 0x1006, tv, sizeof tv)); CALL(pn_sk2_SetSockOpt(u, 0xffff, 0x1006, tv, 8)); { int64_t v[2] = {0}; n = sizeof v; CALL(pn_sk2_GetSockOpt(u, 0xffff, 0x1006, v, &n)); SAY("%lld s %lld us", (long long)v[0], (long long)v[1]); }
    int before = atomic_load(&waits); int64_t t0 = now_ms(); CALL(pn_sk2_Recv(u, b, sizeof b, 0)); int64_t took = now_ms() - t0; SAY("a receive of 250 ms: %s, in slices: %s", took >= 250 && took < 5000 ? "right" : "WRONG", atomic_load(&waits) - before >= 3 ? "yes" : "NO");

    SAY("== a server");
    int s = CALL(pn_sk_Socket(2, 1, 6)); guest_sa sa = at("127.0.0.1", 0); CALL(pn_sk2_Accept(s, NULL, NULL)); CALL(pn_sk2_Bind(s, &sa, sizeof sa)); CALL(pn_sk_Listen(s, 4)); sa = at("127.0.0.1", bound(s));
    CALL(pn_sk2_SetSockOpt(s, 0xffff, 0x1006, tv, sizeof tv)); n = sizeof from; CALL(pn_sk2_Accept(s, &from, &n)); CALL(pn_sk2_Fcntl(s, 4, 0x800)); CALL(pn_sk2_Accept(s, &from, &n)); CALL(pn_sk2_Fcntl(s, 4, 0)); tv[1] = 0; CALL(pn_sk2_SetSockOpt(s, 0xffff, 0x1006, tv, sizeof tv));
    CALL(pn_sk2_Fcntl(nb, 4, 0x800)); long r = pn_sk2_Connect(nb, &sa, sizeof sa); SAY("a connect without blocking: %s", r == 0 || pn_sk_Errno() == EINPROGRESS ? "on its way" : "WRONG");
    g_pollfd p = {nb, POLLOUT, 0}; CALL(pn_sk_Poll(&p, 1, 2000)); SAY("revents %#x", p.revents); int err = -1; n = 4; CALL(pn_sk2_GetSockOpt(nb, 0xffff, 0x1007, &err, &n)); SAY("SO_ERROR %d", err);
    int c = CALL(pn_sk2_Accept(s, &from, &n)); n = sizeof from; CALL(pn_sk2_GetPeerName(c, &from, &n)); say_sa("peer", &from, n); CALL(pn_sk2_Fcntl(c, 3, 0)); CALL(pn_sk2_Connect(nb, &sa, sizeof sa));
    CALL(pn_sk2_Send(nb, "hello", 5, 0)); CALL(pn_sk2_Recv(c, b, 2, 2)); CALL(pn_sk2_Recv(c, b, sizeof b, 0)); SAY("%.5s", b); CALL(pn_sk2_Recv(c, b, sizeof b, 0x80)); n = sizeof from; CALL(pn_sk2_Send(c, "back", 4, 0)); CALL(pn_sk2_RecvFrom(nb, b, sizeof b, 0, &from, &n)); say_sa("from of a stream", &from, n);
    CALL(pn_sk_Shutdown(nb, 7)); CALL(pn_sk_Shutdown(nb, 1)); CALL(pn_sk2_Send(nb, "x", 1, 0)); CALL(pn_sk2_Recv(c, b, sizeof b, 0)); CALL(pn_csk_Close(c)); nap(30); p = (g_pollfd){nb, POLLIN, 0}; CALL(pn_sk_Poll(&p, 1, 2000)); CALL(pn_sk2_Recv(nb, b, sizeof b, 0));

    SAY("== connects that fail");
    sa = at("127.0.0.1", closed_port()); int d = CALL(pn_sk_Socket(2, 1, 6)); CALL(pn_sk2_Connect(d, &sa, sizeof sa)); CALL(pn_sk2_Connect(d, NULL, 0)); CALL(pn_sk2_Connect(d, six, sizeof six));
    int d2 = CALL(pn_sk_Socket(2, 0x20000001, 6)); r = pn_sk2_Connect(d2, &sa, sizeof sa); SAY("without blocking: %s", r < 0 ? "not at once" : "WRONG"); p = (g_pollfd){d2, POLLOUT, 0}; pn_sk_Poll(&p, 1, 2000); err = -1; n = 4; pn_sk2_GetSockOpt(d2, 0xffff, 0x1007, &err, &n); SAY("in the end %d or already said", err == ECONNREFUSED || err == 0 ? ECONNREFUSED : err);
    { int lp[2]; uint16_t port; lp[0] = listener("127.0.0.1", &port); char st[96]; pn_online_state(st, sizeof st); SAY("state: %s", strchr(st, 'c')); close(lp[0]); char cut[8]; SAY("cut: %zu %s", pn_online_state(cut, sizeof cut), cut); }

    SAY("== long transfers");
    int peer; int g = pair(&peer, NULL); pthread_t th, th2;
    static uint8_t big[6 << 20]; for (size_t i = 0; i < sizeof big; i++) big[i] = (uint8_t)(i * 7 + (i >> 9)); before = atomic_load(&waits);
    pthread_create(&th, NULL, slow_reader, &peer); CALL(pn_sk2_Send(g, big, sizeof big, 0)); CALL(pn_sk_Shutdown(g, 1)); pthread_join(th, NULL); SAY("%zu bytes arrived, %s, it waited: %s", g_got, g_sum == sum(big, sizeof big) ? "whole" : "DAMAGED", atomic_load(&waits) > before ? "yes" : "NO");
    close(peer); CALL(pn_sk_Close(g));
    g = pair(&peer, NULL); later one = {peer, 60, "first ", 6}, two = {peer, 200, "second", 6}; pthread_create(&th, NULL, send_later, &one); pthread_create(&th2, NULL, send_later, &two);
    memset(b, 0, sizeof b); CALL(pn_sk2_Recv(g, b, 12, 0x100)); SAY("all of it: %s", b); pthread_join(th, NULL); pthread_join(th2, NULL);
    tv[1] = 150000; CALL(pn_sk2_SetSockOpt(g, 0xffff, 0x1006, tv, sizeof tv)); MUST(send(peer, "part", 4, 0) == 4); CALL(pn_sk2_Recv(g, b, 12, 0x100)); MUST(send(peer, "tail", 4, 0) == 4); close(peer); CALL(pn_sk2_Recv(g, b, 12, 0x100)); CALL(pn_sk2_Recv(g, b, 12, 0x100));
    tv[1] = 200000; int g2 = pair(&peer, NULL); CALL(pn_sk2_SetSockOpt(g2, 0xffff, 0x1005, tv, sizeof tv)); r = pn_sk2_Send(g2, big, sizeof big, 0); SAY("nobody reads: %s", r > 0 && r < (long)sizeof big ? "part of it, after its time" : "WRONG"); while (pn_sk2_Send(g2, big, 4096, 0x40) > 0) {} CALL(pn_sk2_Send(g2, big, 4096, 0x40)); CALL(pn_sk2_Send(g2, big, 4096, 0)); close(peer); 
    CALL(pn_sk_Close(g)); pn_sk_Close(g2);

    SAY("== Poll and Select");
    g = pair(&peer, NULL); g_pollfd ps[6] = {{g, POLLIN, 9}, {-1, POLLIN, 9}, {600, POLLIN, 9}, {601, POLLIN, 9}, {u, POLLIN | POLLOUT, 9}, {40, POLLIN, 9}};
#define POLL(n, ms) do { CALL(pn_sk_Poll(ps, n, ms)); for (int i_ = 0; i_ < (n); i_++) SAY("  fd %d: %#x", i_, ps[i_].revents); } while (0)
    POLL(0, 0); POLL(1, 0); POLL(1, 30); POLL(6, 0); ps[4].events = POLLIN; POLL(6, 120); offline_looks = 0; offline_ready_after = 4; POLL(4, 5000); offline_ready_after = 1 << 30; MUST(send(peer, "x", 1, 0) == 1); POLL(6, 5000); POLL(1, -1);
    { g_pollfd none[2] = {{600, POLLIN, 9}, {40, POLLOUT, 9}}; CALL(pn_sk_Poll(none, 2, 7)); CALL(pn_sk_Poll(NULL, 0, 3)); }
    uint64_t rd[16], wr[16], ex[16]; int64_t zero[2] = {0, 0}, soon[2] = {0, 60000}, minus[2] = {-1, 0};
#define SET(s, fd) (s)[(fd) / 64] |= 1ull << (fd) % 64
#define SELECT(count, r_, w_, e_, tv_) do { CALL(pn_sk_Select(count, r_, w_, e_, tv_)); SAY("  %llx %llx.%llx, %llx, %llx", (unsigned long long)rd[0], (unsigned long long)rd[9], (unsigned long long)rd[15], (unsigned long long)wr[0], (unsigned long long)ex[0]); } while (0)
#define SETS() do { memset(rd, 0, sizeof rd); memset(wr, 0, sizeof wr); memset(ex, 0, sizeof ex); SET(rd, g); SET(rd, u); SET(wr, g); SET(ex, g); } while (0)
    SETS(); SELECT(512, rd, wr, ex, zero); SETS(); SELECT(1024, rd, wr, ex, NULL); SETS(); SELECT(5000, rd, NULL, NULL, soon); SETS(); SELECT(g, rd, wr, ex, soon); SETS(); SELECT(g + 1, rd, wr, ex, minus);
    pn_sk2_Recv(g, b, 1, 0); SETS(); SET(rd, 601); offline_looks = 0; offline_ready_after = 4; SELECT(1024, rd, NULL, NULL, NULL); offline_ready_after = 1 << 30; SETS(); SET(rd, 600); SET(rd, 40); SELECT(1024, rd, NULL, ex, soon);
    memset(rd, 0, sizeof rd); SET(rd, 600); SELECT(1024, rd, NULL, NULL, soon); SELECT(0, NULL, NULL, NULL, soon); SELECT(-3, rd, NULL, NULL, soon); close(peer); CALL(pn_sk_Close(g));

    SAY("== closing a socket that another thread waits on (any order)");
    void *(*const how[])(void *) = {blocked_recv, blocked_poll, blocked_select, blocked_accept};
    for (int i = 0; i < 4; i++) {
        blocked w = {.g = -1}; g = pn_sk_Socket(2, i == 3 ? 1 : 2, 0); guest_sa lo = at("127.0.0.1", 0); MUST(pn_sk2_Bind(g, &lo, sizeof lo) == 0 && (i != 3 || pn_sk_Listen(g, 1) == 0)); w.g = g;
        pthread_create(&th, NULL, how[i], &w); until_waiting(1); CALL(pn_sk_Close(g)); pthread_join(th, NULL); SAY("it ends: %ld error %d, revents %#x, readable %d", w.r, w.error, w.p.revents, (int)(w.set[g / 64] >> g % 64 & 1)); int again = pn_sk_Socket(2, 2, 17); SAY("its number is free again: %s", again == g ? "yes" : "NO"); pn_sk_Close(again);
    }
    SAY("== all numbers taken");
    static int all[600]; int k = 0; while (k < 600 && (all[k] = pn_sk_Socket(2, 2, 17)) >= 0) k++; SAY("%d more, the last %d, then %d", k, k ? all[k - 1] : 0, pn_sk_Errno()); for (int i = 0; i < k; i++) if (all[i] >= 256 && all[i] < 288) SAY("WRONG: %d is a virtual socket's", all[i]);
    while (k) pn_sk_Close(all[--k]);
    CALL(pn_sk_Close(u)); CALL(pn_sk_Close(t)); CALL(pn_csk_Close(nb)); CALL(pn_sk_Close(nb2)); CALL(pn_sk_Close(nb2)); CALL(pn_sk_Close(s)); CALL(pn_sk_Close(d)); CALL(pn_sk_Close(d2));
    ((void (*)(int))online_hook("nnsocketSetLastErrno"))(1234); SAY("%d %d %d", pn_csk_Errno(), pn_sk_Errno(), ((int (*)(void))online_hook("_ZN2nn6socket12GetLastErrorEv"))());
    SAY("no native wait was longer than its slice: %s", atomic_load(&longest) < 1000 ? "right" : "WRONG");
}

// ---------- names ----------
typedef struct { int32_t flags, family, socktype, protocol; uint32_t len; void *part[2]; struct info *next; } info_;
struct info { int32_t flags, family, socktype, protocol; uint32_t len; void *part[2]; struct info *next; };
static void say_list(int typed, struct info *i) {   // +0x18 and +0x20: the name and the address, for the typed form the other way round
    for (; i; i = i->next) {
        int swapped = typed;
#ifdef OLD_C   // the C used the C library's struct addrinfo, whose last two are Android's; glibc has them the other way round
        swapped = !typed;
#endif
        const char *name = i->part[swapped]; const guest_sa *a = i->part[!swapped];
        SAY("  flags %#x family %d type %d protocol %d len %u name %s", i->flags, i->family, i->socktype, i->protocol, i->len, name ? name : "(none)"); say_sa("  at", a, 0); SAY("  port %u", port_of(a));
    }
}
static void lookup(const char *hook, const char *node, const char *serv, const int32_t *hints) {
    int typed = !strcmp(hook, "_ZN2nn6socket11GetAddrInfoEPKcS2_PKNS0_8AddrInfoEPPS3_"); struct info *l = (void *)1; t_errno = 0;
    int r = ((int (*)(const char *, const char *, const void *, void *, void *, long))online_hook(hook))(node, serv, hints, &l, NULL, 0);
    SAY("%s %s %s = %d %s, list %s", hook, node ? strlen(node) > 60 ? "(long)" : node : "(null)", serv ? serv : "(null)", r, ((const char *(*)(int))online_hook("nnsocketGAIStrError"))(r), l ? "made" : "none");
    say_list(typed, l); ((void (*)(void *))online_hook(typed ? "_ZN2nn6socket12FreeAddrInfoEPNS0_8AddrInfoE" : "nnsocketFreeAddrInfo"))(l);
}
static void names(void) {
    static const char *const hooks[] = {"nnsocketGetAddrInfo", "nnsocketGetAddrInfoWithOptions", "_ZN2nn6socket11GetAddrInfoEPKcS2_PK8addrinfoPPS3_", "_ZN2nn6socket11GetAddrInfoEPKcS2_PKNS0_8AddrInfoEPPS3_"};
    static const int32_t stream[12] = {AI_NUMERICHOST | AI_NUMERICSERV, 2, 1, 6}, canon[12] = {AI_CANONNAME | AI_NUMERICHOST, 0, 2, 17}, passive[12] = {AI_PASSIVE | 0x40000000, 2, 1, 0}, six[12] = {AI_NUMERICHOST, 28, 1, 0}, odd[12] = {AI_NUMERICHOST, 0x0502, 1, 6};
    char lng[400]; memset(lng, 'a', sizeof lng); lng[399] = 0;
    for (int i = 0; i < 4; i++) {
        lookup(hooks[i], "127.0.0.1", "8080", stream); lookup(hooks[i], "127.0.0.9", NULL, canon); lookup(hooks[i], NULL, "80", passive); lookup(hooks[i], "127.0.0.1", NULL, six); lookup(hooks[i], "127.0.0.1", "1", odd);
        lookup(hooks[i], "not a number", NULL, stream); lookup(hooks[i], "127.0.0.1", "no port", stream); lookup(hooks[i], NULL, NULL, stream); lookup(hooks[i], lng, NULL, stream); lookup(hooks[i], "127.0.0.1", lng + 330, stream);
        lookup(hooks[i], "api.nintendo.net", "443", NULL); lookup(hooks[i], "API.Nintendo.Net", NULL, canon); lookup(hooks[i], "nncs2-lp1.n.n.srv.nintendo.net", "10025", stream); lookup(hooks[i], "nncs1-lp1.n.n.srv.nintendo.net", NULL, stream);
        lookup(hooks[i], "a.provider.test", NULL, stream); lookup(hooks[i], "exact.test", NULL, stream); lookup(hooks[i], "not.exact.test", NULL, stream);
    }
    SAY("%d", ((int (*)(const char *, const char *, const void *, void *))online_hook(hooks[0]))("127.0.0.1", NULL, stream, NULL));
    for (int i = -12; i < 16; i++) SAY("%d %s", i, ((const char *(*)(int))online_hook("_ZN2nn6socket11GAIStrErrorENS0_7AiErrnoE"))(i));
    static const char *const hosts[] = {"127.0.0.1", "api.nintendo.net", "nncs2-lp1.n.n.srv.nintendo.net", "127.0.0.7"};
    for (unsigned i = 0; i < 4; i++) { struct hostent *h = ((void *(*)(const char *, const void *, long))online_hook("nnsocketGetHostByNameWithOptions"))(hosts[i], NULL, 0); MUST(h); SAY("%s: %s type %d length %d aliases %s", hosts[i], h->h_name, h->h_addrtype, h->h_length, h->h_aliases[0] ? "some" : "none"); for (char **a = h->h_addr_list; *a; a++) SAY("  %u.%u.%u.%u", (uint8_t)a[0][0], (uint8_t)a[0][1], (uint8_t)a[0][2], (uint8_t)a[0][3]); }
    lng[300] = 0; MUST(((void *(*)(const char *, const void *, long))online_hook("nnsocketGetHostByNameWithOptions"))(lng, NULL, 0) == NULL); SAY("too long: %d, %d", pn_sk_Errno(), t_errno);

    SAY("== the address of a name that was redirected");
    static const char *const ips[] = {"127.0.0.1", "127.0.0.2", "127.0.0.9"}; uint16_t port = closed_port();
    for (int i = 0; i < 3; i++) { int g = pn_sk_Socket(2, 1, 6); guest_sa a = at(ips[i], port); CALL(pn_sk2_Connect(g, &a, sizeof a)); pn_sk_Close(g); }

    SAY("== nsd");
    static const char *const fqdns[] = {"", "%", "nncs1-%.n.n.srv.nintendo.net", "%%%", "api.accounts.nintendo.com", "accounts.nintendo.com", "xaccounts.nintendo.com", "e97b8a9d672e4ce4845ec6947cd66ef6-sb-api.accounts.nintendo.com", "e97b8a9d672e4ce4845ec6947cd66ef6-sb.accounts.nintendo.com", "plain.example"};
    for (unsigned i = 0; i < sizeof fqdns / sizeof *fqdns; i++) for (int k = 0; k < 2; k++) { char in[0x100] = "", out[0x104]; memset(out, 0x55, sizeof out); strcpy(in, fqdns[i]); uint32_t r = ((uint32_t (*)(char *, const char *))online_hook(k ? "_ZN2nn3nsd9ResolveExEPNS0_4FqdnERKS1_" : "_ZN2nn3nsd7ResolveEPNS0_4FqdnERKS1_"))(out, in); SAY("%#x %s, then %#x", r, out, (uint8_t)out[strlen(out) + 1]); }
    { char full[0x100], out[0x100]; memset(full, 'b', sizeof full); full[255] = 0; full[250] = '%'; full[251] = '%'; ((uint32_t (*)(char *, const char *))online_hook("_ZN2nn3nsd7ResolveEPNS0_4FqdnERKS1_"))(out, full); SAY("%zu %s", strlen(out), out); full[80] = '%'; ((uint32_t (*)(char *, const char *))online_hook("_ZN2nn3nsd7ResolveEPNS0_4FqdnERKS1_"))(out, full); SAY("%zu", strlen(out)); SAY("%#x", ((uint32_t (*)(char *, const char *))online_hook("_ZN2nn3nsd7ResolveEPNS0_4FqdnERKS1_"))(NULL, full)); }

    SAY("== nifm and pctl");
    SAY("available %d", ((int (*)(void))online_hook("_ZN2nn4nifm18IsNetworkAvailableEv"))()); uint32_t v[5] = {9, 9, 9, 9, 9}; SAY("address %#x %#x", ((uint32_t (*)(uint32_t *))online_hook("_ZN2nn4nifm26GetCurrentPrimaryIpAddressEP7in_addr"))(v), v[0]);
    SAY("config %#x", ((uint32_t (*)(uint32_t *, uint32_t *, uint32_t *, uint32_t *, uint32_t *))online_hook("_ZN2nn4nifm22GetCurrentIpConfigInfoEPNS_6socket6InAddrES3_S3_S3_S3_"))(v, v + 1, v + 2, v + 3, v + 4)); SAY("%#x %#x %#x %#x %#x", v[0], v[1], v[2], v[3], v[4]);
    ((void (*)(void))online_hook("_ZN2nn4nifm20SubmitNetworkRequestEv"))(); SAY("on hold %d", ((int (*)(void))online_hook("_ZN2nn4nifm22IsNetworkRequestOnHoldEv"))()); SAY("handled %u", ((unsigned (*)(void))online_hook("_ZN2nn4nifm31HandleNetworkRequestErrorResultEv"))());
    pn_nifm_LocalMode(1); pn_nifm_LocalMode(2); uint8_t proxy[8]; memset(proxy, 7, sizeof proxy); SAY("proxy %#x %d %d %d", ((uint32_t (*)(void *))online_hook("_ZN2nn4nifm22GetCurrentProxySettingEPNS0_12ProxySettingE"))(proxy), proxy[0], proxy[3], proxy[4]);
    SAY("pctl %u %u %u", ((unsigned (*)(unsigned))online_hook("_ZN2nn4pctl32CheckFreeCommunicationPermissionEb"))(1), ((unsigned (*)(unsigned))online_hook("_ZN2nn4pctl25TryBeginFreeCommunicationEb"))(0), ((unsigned (*)(void))online_hook("_ZN2nn4pctl28IsFreeCommunicationAvailableEv"))());
}

static void redirect(void) {   // where the redirect goes, without going there: a socket's address in the log is in full for a configured server only
    int g = CALL(pn_sk_Socket(2, 2, 17)); static const char *const ips[] = {"51.178.29.194", "164.132.111.120", "127.0.0.1", "127.0.0.4", "203.0.113.5"};
    for (int i = 0; i < 5; i++) { guest_sa a = at(ips[i], 0); CALL(pn_sk2_Bind(g, &a, sizeof a)); }
}

// ---------- the table ----------
static const char *const all_hooks[] = {
#include "hook_names.inc"   // every name the C registers, by the test
};
static void table(void) {
    SAY("%d", pn_force_lookup("nnsocketNothing") == NULL);
    for (unsigned i = 0; i < sizeof all_hooks / sizeof *all_hooks; i++) for (int k = 0; k < 2; k++) if (!pn_force_lookup(all_hooks[i])) SAY("%s: no hook", all_hooks[i]);
}

// ---------- nn::ssl ----------
static mbedtls_entropy_context t_ent; static mbedtls_ctr_drbg_context t_rng;
static void rng(void) { mbedtls_entropy_init(&t_ent); mbedtls_ctr_drbg_init(&t_rng); MUST(!mbedtls_ctr_drbg_seed(&t_rng, mbedtls_entropy_func, &t_ent, NULL, 0) && psa_crypto_init() == PSA_SUCCESS); }
static void write_pem(const char *dir, const char *name, const unsigned char *b, size_t n) { char p[512]; snprintf(p, sizeof p, "%s/%s", dir, name); FILE *f = fopen(p, "wb"); MUST(f && fwrite(b, 1, n, f) == n && !fclose(f)); }
static void certificate(const char *dir, const char *name, const char *subject, const char *dns, mbedtls_pk_context *key, const char *issuer, mbedtls_pk_context *signer, int ca) {
    mbedtls_x509write_cert w; mbedtls_x509write_crt_init(&w); mbedtls_x509write_crt_set_version(&w, MBEDTLS_X509_CRT_VERSION_3); mbedtls_x509write_crt_set_md_alg(&w, MBEDTLS_MD_SHA256);
    mbedtls_x509write_crt_set_subject_key(&w, key); mbedtls_x509write_crt_set_issuer_key(&w, signer); unsigned char serial[1] = {(unsigned char)(1 + strlen(name))};
    MUST(!mbedtls_x509write_crt_set_subject_name(&w, subject) && !mbedtls_x509write_crt_set_issuer_name(&w, issuer) && !mbedtls_x509write_crt_set_serial_raw(&w, serial, 1) && !mbedtls_x509write_crt_set_validity(&w, "20200101000000", "20991231235959") && !mbedtls_x509write_crt_set_basic_constraints(&w, ca, -1));
    if (dns) { mbedtls_x509_san_list san = {.node = {.type = MBEDTLS_X509_SAN_DNS_NAME, .san.unstructured_name = {.p = (unsigned char *)(uintptr_t)dns, .len = strlen(dns)}}}; MUST(!mbedtls_x509write_crt_set_subject_alternative_name(&w, &san)); }
    static unsigned char pem[4096]; MUST(!mbedtls_x509write_crt_pem(&w, pem, sizeof pem, mbedtls_ctr_drbg_random, &t_rng)); write_pem(dir, name, pem, strlen((char *)pem)); mbedtls_x509write_crt_free(&w);
}
static void make_certificates(const char *dir) {   // once for both runs
    rng(); static const char *const keys[] = {"ca.key", "server.key", "self.key"}; mbedtls_pk_context k[3]; static unsigned char pem[4096];
    for (int i = 0; i < 3; i++) { mbedtls_pk_init(&k[i]); MUST(!mbedtls_pk_setup(&k[i], mbedtls_pk_info_from_type(MBEDTLS_PK_ECKEY)) && !mbedtls_ecp_gen_key(MBEDTLS_ECP_DP_SECP256R1, mbedtls_pk_ec(k[i]), mbedtls_ctr_drbg_random, &t_rng) && !mbedtls_pk_write_key_pem(&k[i], pem, sizeof pem)); write_pem(dir, keys[i], pem, strlen((char *)pem)); }
    certificate(dir, "ca.pem", "CN=Test CA,O=Test", NULL, &k[0], "CN=Test CA,O=Test", &k[0], 1); certificate(dir, "server.pem", "CN=api.nintendo.net,O=Test", "api.nintendo.net", &k[1], "CN=Test CA,O=Test", &k[0], 0); certificate(dir, "self.pem", "CN=private-server", NULL, &k[2], "CN=private-server", &k[2], 0);
    static unsigned char der[512]; int n = mbedtls_pk_write_pubkey_der(&k[2], der, sizeof der); unsigned char h[32]; MUST(n > 0 && !mbedtls_sha256(der + sizeof der - n, (size_t)n, h, 0)); char pin[80] = "*="; for (int i = 0; i < 32; i++) sprintf(pin + 2 + 2 * i, "%02x", h[i]); write_pem(dir, "self.pin", (unsigned char *)pin, 66);
}
typedef struct { int s; const char *dir, *cert, *key; const char **alpn; int version, max, turns; size_t big; } tls_server;
static uint8_t g_big[200000]; static _Atomic int g_go;   // the server answers once the client has seen that nothing is there yet
static _Atomic int g_met = 1;   // the same for the handshake: a server as quick as the client left it nothing to wait for
static int whole(mbedtls_ssl_context *ssl, uint8_t *b, size_t n, int out) { for (size_t i = 0; i < n;) { int r = out ? mbedtls_ssl_write(ssl, b + i, n - i) : mbedtls_ssl_read(ssl, b + i, n - i); if (r == MBEDTLS_ERR_SSL_RECEIVED_NEW_SESSION_TICKET) continue; if (r <= 0) return r; i += (size_t)r; } return (int)n; }
static void *serve(void *p) {   // one connection: a request, an answer in two records, then `big` bytes each way, and a closure
    tls_server *t = p; char f[512]; mbedtls_ssl_context ssl; mbedtls_ssl_config conf; mbedtls_x509_crt crt; mbedtls_pk_context key; mbedtls_ssl_init(&ssl); mbedtls_ssl_config_init(&conf); mbedtls_x509_crt_init(&crt); mbedtls_pk_init(&key);
    snprintf(f, sizeof f, "%s/%s", t->dir, t->cert); MUST(!mbedtls_x509_crt_parse_file(&crt, f)); snprintf(f, sizeof f, "%s/%s", t->dir, t->key); MUST(!mbedtls_pk_parse_keyfile(&key, f, NULL, mbedtls_ctr_drbg_random, &t_rng));
    MUST(!mbedtls_ssl_config_defaults(&conf, MBEDTLS_SSL_IS_SERVER, MBEDTLS_SSL_TRANSPORT_STREAM, MBEDTLS_SSL_PRESET_DEFAULT)); mbedtls_ssl_conf_rng(&conf, mbedtls_ctr_drbg_random, &t_rng); MUST(!mbedtls_ssl_conf_own_cert(&conf, &crt, &key));
    if (t->max) mbedtls_ssl_conf_max_tls_version(&conf, t->max);
    if (t->alpn) MUST(!mbedtls_ssl_conf_alpn_protocols(&conf, t->alpn));
    MUST(!mbedtls_ssl_setup(&ssl, &conf)); mbedtls_net_context net = {accept(t->s, NULL, NULL)}; MUST(net.fd >= 0); mbedtls_ssl_set_bio(&ssl, &net, mbedtls_net_send, mbedtls_net_recv, NULL);
    while (!atomic_load(&g_met)) nap(1);
    char b[256]; int r = mbedtls_ssl_handshake(&ssl); if (r) goto end;
    if ((r = mbedtls_ssl_read(&ssl, (unsigned char *)b, sizeof b)) <= 0) goto end;
    while (!atomic_load(&g_go)) nap(1);
    static const char answer[] = "HTTP/1.1 200 OK\r\nX-Token: hidden\r\n\r\n"; MUST(whole(&ssl, (uint8_t *)(uintptr_t)answer, sizeof answer - 1, 1) > 0); MUST(whole(&ssl, (uint8_t *)(uintptr_t)"0123456789", 10, 1) > 0);
    if (t->big) { static uint8_t got[sizeof g_big]; r = whole(&ssl, got, t->big, 0); if (r <= 0 || memcmp(got, g_big, t->big)) SAY("WRONG: the server got something else (%d)", r); MUST(whole(&ssl, got, t->big, 1) > 0); }
    mbedtls_ssl_close_notify(&ssl);
end:
    mbedtls_ssl_free(&ssl); mbedtls_net_free(&net); mbedtls_ssl_config_free(&conf); mbedtls_x509_crt_free(&crt); mbedtls_pk_free(&key); return NULL;
}
typedef struct { char object[64]; } game_object;   // only its address counts
static game_object ctx, conn[80];
static int connected(const char *ip, uint16_t port) { int g = pn_sk_Socket(2, 1, 6); guest_sa a = at(ip, port); MUST(g >= 0 && pn_sk2_Connect(g, &a, sizeof a) == 0); return g; }
static void state(void) { char st[96]; pn_online_state(st, sizeof st); SAY("state: %s", st); }
static void ends(const void *c) { uint32_t last = 9, verify = 9; int n = -5; SSL(cn_last(c, &last)); SSL(cn_verify_err(c, &verify)); SSL(cn_pending(c, &n)); SAY("last %#x, verify %#x, pending %d", last, verify, n); }
static const char request[] = "GET /v1/users/1234567890/friends/abcdefghijklmnop0?token=secret HTTP/1.1\r\n\r\n";

static void session(const char *dir, int max, const char **server_alpn, const char *client_alpn, int blocking, size_t big) {   // a whole session with the redirected server
    pthread_t th; uint16_t port; tls_server t = {.dir = dir, .cert = "server.pem", .key = "server.key", .alpn = server_alpn, .max = max, .big = big}; t.s = listener("127.0.0.1", &port); atomic_store(&g_go, 0); atomic_store(&g_met, blocking); pthread_create(&th, NULL, serve, &t);
    const void *c = &conn[0]; int g = connected("127.0.0.1", port); SSL(cn_create(c, &ctx)); SSL(cn_option(c, 0, 1)); SSL(cn_option(c, 1, 1)); SSL(cn_option(c, 2, 0)); SSL(cn_host(c, "api.nintendo.net", 100)); SSL(cn_set_alpn(c, (const uint8_t *)client_alpn, client_alpn ? (unsigned)strlen(client_alpn) : 0));
    static char der[4096]; SSL(cn_certbuf(c, der, sizeof der)); uint32_t detail[4] = {9, 9, 9, 9}, st = 9, ln = 9, got = 9, in = EV_WRITE; uint8_t name[16] = {0}; SSL(cn_certdetail(c, detail, NULL, 0)); SSL(cn_get_alpn(c, &st, name, &ln, sizeof name)); SAY("ALPN before: %u %u", st, ln);
    SSL(cn_poll(c, &got, &in, 10)); SAY("events %u", got); SSL(cn_iomode(c, 1)); SSL(cn_handshake(c, NULL, NULL)); SSL(cn_socket(c, 77)); SSL(cn_socket(c, g)); if (!blocking) SSL(cn_iomode(c, 2));
    uint32_t size = 9, count = 9, r; int tries = 0; while ((r = cn_handshake(c, &size, &count)) == R_WOULD_BLOCK) { atomic_store(&g_met, 1); in = EV_READ; cn_poll(c, &got, &in, 1000); if (tries++ > 100) break; }
    atomic_store(&g_met, 1);   // also when it failed at once
    SAY("handshake %#x, tries %s, %u certificates", r, blocking == !tries ? "right" : "WRONG", count);
    mbedtls_x509_crt own; char f[512]; mbedtls_x509_crt_init(&own); snprintf(f, sizeof f, "%s/server.pem", dir); MUST(!mbedtls_x509_crt_parse_file(&own, f)); SAY("the server's certificate: %s", size == own.raw.len && !memcmp(der, own.raw.p, size) ? "right" : "WRONG");
    SSL(cn_certdetail(c, detail, NULL, 0)); SAY("detail %s", detail[0] == own.raw.len && *(char **)(detail + 2) == der ? "right" : "WRONG"); SSL(cn_certdetail(c, detail, f, 0)); SAY("detail %d", *(char **)(detail + 2) == f); SSL(cn_certdetail(c, detail, NULL, 1)); SSL(cn_certdetail(c, NULL, NULL, 0)); mbedtls_x509_crt_free(&own);
    SSL(cn_get_alpn(c, &st, name, &ln, sizeof name)); SAY("ALPN: %u %.*s", st, (int)ln, name); SSL(cn_get_alpn(c, &st, name, &ln, 2)); SAY("ALPN cut: %u", ln); SSL(cn_get_alpn(c, NULL, NULL, NULL, 0)); state(); ends(c);
    int n = 9; char b[64]; memset(b, 0, sizeof b); in = EV_READ | EV_WRITE; SSL(cn_poll(c, &got, &in, 1000)); SAY("events %u", got); in = EV_READ; int64_t t0 = now_ms(); SSL(cn_poll(c, &got, &in, 30)); SAY("events %u after its time: %d", got, now_ms() - t0 >= 30);
    SSL(cn_write(c, request, &n, sizeof request - 1)); SAY("%d written", n); if (!blocking) { SSL(cn_read(c, b, &n, sizeof b)); SAY("%d read", n); } atomic_store(&g_go, 1); SSL(cn_poll(c, &got, &in, 5000)); SAY("events %u", got);
#define AGAIN(call) do { while ((r = (call)) == R_WOULD_BLOCK) { in = EV_READ; cn_poll(c, &got, &in, 1000); } SAY("%s = %#x", #call, r); } while (0)
    AGAIN(cn_peek(c, b, &n, 8)); SAY("%d peeked %.8s", n, b); ends(c); AGAIN(cn_peek(c, b, &n, 4)); AGAIN(cn_read(c, b, &n, 5)); SAY("%d read %.5s", n, b); ends(c);
    g_pollfd p = {g, POLLIN, 0}; CALL(pn_sk_Poll(&p, 1, 0)); SAY("the game's own socket is readable by it: %#x", p.revents); int k = 0; while (k < 31) { MUST(!(r = cn_read(c, b + k, &n, 31 - (unsigned)k)) || r == R_WOULD_BLOCK); if (r) cn_poll(c, &got, &in, 1000); else k += n; } SAY("the rest: %d %.10s", k, b);
    if (big) { size_t i = 0; while (i < big) { r = cn_write(c, (char *)g_big + i, &n, (unsigned)(big - i)); if (r == R_WOULD_BLOCK) { in = EV_WRITE; cn_poll(c, &got, &in, 1000); continue; } MUST(!r && n > 0); i += (size_t)n; } static uint8_t back[sizeof g_big]; i = 0; while (i < 10 + big) { static char tmp[65536]; r = cn_read(c, tmp, &n, sizeof tmp); if (r == R_WOULD_BLOCK) { in = EV_READ; cn_poll(c, &got, &in, 1000); continue; } if (r || n <= 0) { SAY("WRONG: %#x %d at %zu", r, n, i); break; } for (int j = 0; j < n; j++, i++) if (i >= 10 && i - 10 < big) back[i - 10] = (uint8_t)tmp[j]; } SAY("%zu bytes back: %s", big, !memcmp(back, g_big, big) ? "whole" : "DAMAGED"); }
    pthread_join(th, NULL); nap(20); if (!big) { k = 0; while (k < 10) { r = cn_read(c, b, &n, sizeof b); if (r == R_WOULD_BLOCK) { cn_poll(c, &got, &in, 1000); continue; } MUST(!r && n > 0); k += n; } }
    AGAIN(cn_read(c, b, &n, sizeof b)); SAY("closed: %d", n); AGAIN(cn_read(c, b, &n, sizeof b)); SAY("still: %d", n); SAY("the older forms: %d %d", ((int (*)(const void *, char *, unsigned))online_hook("_ZN2nn3ssl10Connection4ReadEPcj"))(c, b, 4), ((int (*)(const void *))online_hook("_ZN2nn3ssl10Connection7PendingEv"))(c));
    ends(c); CALL(pn_sk_Close(g)); SSL(cn_destroy(c)); SSL(cn_destroy(c)); state(); close(t.s);
}
static void refused(const char *what, const char *dir, const char *cert, const char *key, const char *ip, const char *host) {
    SAY("== refused or not: %s", what); pthread_t th; uint16_t port; tls_server t = {.dir = dir, .cert = cert, .key = key}; t.s = listener(ip, &port); atomic_store(&g_go, 1); pthread_create(&th, NULL, serve, &t); const void *c = &conn[1]; int g = connected(ip, port), n = 9; char b[64];
    SSL(cn_create(c, &ctx)); if (host) SSL(cn_host(c, host, (unsigned)strlen(host))); SSL(cn_socket(c, g)); CALL(pn_sk2_Fcntl(g, 3, 0)); uint32_t r = SSL(cn_handshake(c, NULL, NULL)); ends(c); if (!r) SSL(cn_write(c, request, &n, sizeof request - 1)); SSL(cn_read(c, b, &n, 8)); SAY("%d", n); if (r) { SSL(cn_handshake(c, NULL, NULL)); SSL(cn_write(c, "x", &n, 1)); SAY("%d", n); } SSL(cn_destroy(c)); pthread_join(th, NULL); close(t.s); state();
}
static void resolve_all(void) { static const char *const n[] = {"api.nintendo.net", "nncs2-lp1.n.n.srv.nintendo.net"}; for (int i = 0; i < 2; i++) { void *l = NULL; MUST(!((int (*)(const char *, const char *, const void *, void *))online_hook("nnsocketGetAddrInfo"))(n[i], NULL, NULL, &l)); ((void (*)(void *))online_hook("nnsocketFreeAddrInfo"))(l); } }
static void ssl_common(void) { rng(); for (size_t i = 0; i < sizeof g_big; i++) g_big[i] = (uint8_t)(i * 13 + (i >> 8)); static const char *const none[] = {NULL}; void pn_trust_set_system_dirs(const char *const *dirs); pn_trust_set_system_dirs(none); }

static void ssl_sessions(const char *dir) {
    ssl_common(); static const char *h1[] = {"http/1.1", NULL}, *other[] = {"spdy", NULL}; SSL(ctx_create(&ctx, 1)); SSL(ctx_create(&ctx, 1)); resolve_all();
    SAY("== TLS 1.3"); session(dir, 0, h1, "\x02h2\x08http/1.1", 1, 0); SAY("== TLS 1.2"); session(dir, MBEDTLS_SSL_VERSION_TLS1_2, h1, "\x08http/1.1", 1, 0); SAY("== no ALPN, long"); session(dir, 0, NULL, NULL, 1, sizeof g_big); SAY("== long, 1.2, not taken"); session(dir, MBEDTLS_SSL_VERSION_TLS1_2, NULL, "\x02h2", 1, 100000); (void)other;
    SAY("== the certificate does not fit"); { pthread_t th; uint16_t port; tls_server t = {.dir = dir, .cert = "server.pem", .key = "server.key"}; t.s = listener("127.0.0.1", &port); pthread_create(&th, NULL, serve, &t); const void *c = &conn[2]; char tiny[16]; uint32_t size = 9, count = 9; SSL(cn_create(c, &ctx)); SSL(cn_host(c, "127.0.0.1", 9)); SSL(cn_socket(c, connected("127.0.0.1", port))); SSL(cn_certbuf(c, tiny, sizeof tiny)); SSL(((uint32_t (*)(const void *, uint32_t *, uint32_t *, char *, unsigned))online_hook("_ZN2nn3ssl10Connection11DoHandshakeEPjS2_Pcj"))(c, &size, &count, tiny, 1)); SAY("%u %u", size, count); SSL(cn_destroy(c)); pthread_join(th, NULL); close(t.s); }
    SSL(ctx_destroy(&ctx));
}
static void ssl_nonblocking(const char *dir) { ssl_common(); static const char *h1[] = {"http/1.1", NULL}; resolve_all(); session(dir, 0, h1, "\x08http/1.1", 0, sizeof g_big); session(dir, MBEDTLS_SSL_VERSION_TLS1_2, h1, "\x08http/1.1", 0, 50000); }
static void ssl_refusals(const char *dir) {
    ssl_common(); resolve_all(); refused("the redirect's server, no name given", dir, "server.pem", "server.key", "127.0.0.1", NULL); refused("another name", dir, "server.pem", "server.key", "127.0.0.1", "other.nintendo.net"); refused("off the redirect", dir, "server.pem", "server.key", "127.0.0.3", "api.nintendo.net"); refused("off the redirect, no name", dir, "server.pem", "server.key", "127.0.0.3", NULL);
    refused("self-signed", dir, "self.pem", "self.key", "127.0.0.1", "api.nintendo.net"); refused("self-signed off the redirect", dir, "self.pem", "self.key", "127.0.0.3", "api.nintendo.net"); refused("the authority itself", dir, "ca.pem", "ca.key", "127.0.0.1", "api.nintendo.net");
    SAY("== no TLS at all"); uint16_t port; int s = listener("127.0.0.1", &port), n = 9; char b[8]; for (int i = 0; i < 2; i++) { const void *c = &conn[3]; SSL(cn_create(c, &ctx)); SSL(cn_host(c, "api.nintendo.net", 16)); int g = connected("127.0.0.1", port), peer = accept(s, NULL, NULL); if (i) MUST(send(peer, "HTTP/1.1 400 Bad Request\r\n\r\n", 28, 0) == 28); else { shutdown(peer, SHUT_WR); } SSL(cn_socket(c, g)); SSL(cn_read(c, b, &n, 8)); SAY("%d", n); ends(c); SSL(cn_destroy(c)); close(peer); } close(s); state();
}
static void ssl_objects(void) {
    ssl_common(); char other; uint64_t id = 99; const void *c = &conn[0]; uint32_t v = 9; int n = 9; char b[8] = {0};
    SAY("== a connection never created"); SSL(cn_destroy(c)); SSL(cn_socket(c, 3)); SSL(cn_host(c, "a", 1)); SSL(cn_iomode(c, 2)); SSL(cn_option(c, 0, 1)); SSL(cn_handshake(c, &v, &v)); SSL(cn_certbuf(c, b, 8)); SSL(cn_certdetail(c, b, b, 0)); SSL(cn_set_alpn(c, NULL, 0)); SSL(cn_get_alpn(c, &v, NULL, &v, 0)); SSL(cn_read(c, b, &n, 8)); SSL(cn_write(c, b, &n, 8)); SSL(cn_peek(c, b, &n, 8)); SSL(cn_pending(c, &n)); SSL(cn_poll(c, &v, NULL, 0)); SSL(cn_verify_err(c, &v)); SSL(cn_last(c, &v)); SAY("left alone: %u %d", v, n);
    static const char *const one[] = {"nnsslConnectionSetVerifyOption", "nnsslConnectionSetSessionCacheMode"}; for (int i = 0; i < 2; i++) SSL(((uint32_t (*)(const void *, int))online_hook(one[i]))(c, 1));
#define ID(hook, o) do { id = 99; SSL(((uint32_t (*)(const void *, uint64_t *))online_hook(hook))(o, &id)); SAY("id %llu", (unsigned long long)id); } while (0)
    ID("nnsslConnectionGetConnectionId", c); SAY("older: %d %d %d", ((int (*)(const void *, char *, unsigned))online_hook("_ZN2nn3ssl10Connection4ReadEPcj"))(c, b, 4), ((int (*)(const void *, const char *, unsigned))online_hook("_ZN2nn3ssl10Connection5WriteEPKcj"))(c, b, 4), ((int (*)(const void *))online_hook("_ZN2nn3ssl10Connection7PendingEv"))(c));
    SAY("== contexts"); ID("nnsslContextGetContextId", &ctx); ID("nnsslContextGetContextId", &ctx); ID("nnsslContextGetContextId", NULL); SSL(ctx_create(&other, 0x102)); ID("nnsslContextGetContextId", &other);
    id = 99; SSL(((uint32_t (*)(const void *, uint64_t *, const char *, unsigned, int))online_hook("_ZN2nn3ssl7Context15ImportServerPkiEPmPKcjNS0_17CertificateFormatE"))(&ctx, &id, b, 8, 1)); SAY("id %llu", (unsigned long long)id); SSL(((uint32_t (*)(const void *, uint64_t *, const char *, const char *, unsigned, unsigned))online_hook("_ZN2nn3ssl7Context15ImportClientPkiEPmPKcS4_jj"))(&conn[70], &id, b, b, 8, 4)); SAY("id %llu", (unsigned long long)id); SSL(((uint32_t (*)(const void *, uint64_t *, int))online_hook("_ZN2nn3ssl7Context19RegisterInternalPkiEPmNS1_11InternalPkiE"))(&ctx, NULL, 1)); SSL(((uint32_t (*)(const void *, uint64_t))online_hook("_ZN2nn3ssl7Context9RemovePkiEm"))(&ctx, 1));
    SAY("== connections"); SSL(cn_create(c, &conn[60])); ID("nnsslConnectionGetConnectionId", c); ID("nnsslConnectionGetContextId", c); SSL(cn_create(&conn[1], NULL)); ID("nnsslConnectionGetContextId", &conn[1]); SSL(cn_create(c, &ctx)); ID("nnsslConnectionGetConnectionId", c); SSL(cn_destroy(c)); ID("nnsslConnectionGetConnectionId", c);
    for (int i = 0; i < 2; i++) SSL(((uint32_t (*)(const void *, int))online_hook(one[i]))(c, 1)); SSL(cn_iomode(c, 2)); SSL(cn_poll(c, &v, NULL, 0)); SSL(cn_read(c, b, &n, 8)); SSL(cn_write(c, b, &n, 8)); SAY("%d", n); SSL(cn_socket(c, 3)); SSL(cn_socket(c, -1)); ends(c); { char lng[400]; memset(lng, 'h', sizeof lng); SSL(cn_host(c, lng, sizeof lng)); SSL(cn_host(c, "cut.here", 3)); SSL(cn_host(c, NULL, 3)); }
    static const char *const lists[] = {"", "\x01""a", "\x05""abc", "\x02h2\x09http/1.1", "\x01""a\x01""b\x01""c\x01""d\x01""e\x01""f\x01""g\x01""h\x01""i"}; for (int i = 0; i < 5; i++) SSL(cn_set_alpn(c, (const uint8_t *)lists[i], (unsigned)strlen(lists[i])));
    { uint8_t w[1 + 64 + 2 + 63 * 5 + 10]; memset(w, 'p', sizeof w); w[0] = 64; SSL(cn_set_alpn(c, w, sizeof w)); for (int i = 0; i < 5; i++) w[i * 64] = 63; SSL(cn_set_alpn(c, w, 320)); uint8_t zero[] = {1, 'a', 0, 1, 'b'}; SSL(cn_set_alpn(c, zero, sizeof zero)); v = 9; SSL(cn_get_alpn(c, &v, NULL, NULL, 0)); SAY("offered: %u", v); SSL(cn_set_alpn(c, NULL, 5)); SSL(cn_get_alpn(c, &v, NULL, NULL, 0)); SAY("nothing offered: %u", v); }
    SAY("== too many"); for (int i = 2; i < 70; i++) { uint32_t r = cn_create(&conn[i], &ctx); if (r) { SAY("%d: %#x", i, r); if (r && i > 67) break; } } for (int i = 0; i < 70; i++) SSL(cn_destroy(&conn[i])); state();
    for (int i = 0; i < 70; i++) { uint32_t r = ctx_create(&conn[i], 1); if (r) SAY("context %d: %#x", i, r); } for (int i = 0; i < 70; i++) ctx_destroy(&conn[i]); SSL(ctx_destroy(&ctx)); SSL(ctx_destroy(&other));
}
static void ssl_threads(const char *dir) {   // a reader, a writer and a Poll share a connection, over and over; the bytes are the same whoever carries them
    (void)dir; ssl_common(); uint16_t port; int s = listener("127.0.0.1", &port); const void *c = &conn[0]; SSL(cn_create(c, &ctx)); int g = connected("127.0.0.1", port), peer = accept(s, NULL, NULL); SSL(cn_socket(c, g)); SAY("== destroyed while it waits (any order)");
    typedef struct { const void *c; uint32_t r; } shared; shared w[3] = {{c, 1}, {c, 1}, {c, 1}}; pthread_t th[3];
    void *rd(void *p) { shared *x = p; char b[8]; int n; x->r = cn_read(x->c, b, &n, 8); return NULL; } void *wr(void *p) { shared *x = p; int n; x->r = cn_write(x->c, "x", &n, 1); return NULL; } void *po(void *p) { shared *x = p; uint32_t got, in = EV_READ; x->r = cn_poll(x->c, &got, &in, UINT32_MAX); return NULL; }
    pthread_create(&th[0], NULL, rd, &w[0]); pthread_create(&th[1], NULL, wr, &w[1]); pthread_create(&th[2], NULL, po, &w[2]); until_waiting(3); SAY("destroy %#x", cn_destroy(c)); for (int i = 0; i < 3; i++) { pthread_join(th[i], NULL); SAY("%#x", w[i].r); } close(peer); close(s); state();
}

// ---------- the signing key ----------
#ifdef OLD_C
int pn_random(void *unused, unsigned char *out, size_t n); int pn_rsa_sign_sha256(const unsigned char hash[32], unsigned char *sig, size_t sig_cap, size_t *sig_len);
static size_t sign(const unsigned char *h, unsigned char *out) { size_t n = 0; return pn_rsa_sign_sha256(h, out, 512, &n) ? 0 : n; }
static bool fill(unsigned char *out, size_t n) { return !pn_random(NULL, out, n); }
#else
size_t pn_test_online_sign(const unsigned char *h, unsigned char *out); bool pn_test_online_random(unsigned char *out, size_t n);
#define sign pn_test_online_sign
#define fill pn_test_online_random
#endif
static void signing(void) {
    unsigned char h[32] = {1, 2, 3}, a[512] = {0}, b[512] = {0}; size_t n = sign(h, a), m = sign(h, b); SAY("a signature of %zu bytes, %s", n, n == m && !memcmp(a, b, n) ? "the same for the same digest" : "WRONG"); h[0] = 9; m = sign(h, b); SAY("another for another: %s", n == m && memcmp(a, b, n) ? "yes" : "NO");
    unsigned char r[2][32] = {{0}}; int one = fill(r[0], 32), two = fill(r[1], 32); SAY("random: %d %d %s", one, two, memcmp(r[0], r[1], 32) ? "differs" : "WRONG");
}

int main(int argc, char **argv) {
    const char *what = argc > 1 ? argv[1] : "", *dir = argc > 2 ? argv[2] : "."; MUST(dup2(1, 2) == 2);   // the log among the answers
    signal(SIGPIPE, SIG_IGN);
    if (!strcmp(what, "certificates")) make_certificates(dir);
    else if (!strcmp(what, "table")) table();
    else if (!strcmp(what, "sockets")) sockets();
    else if (!strcmp(what, "names")) names();
    else if (!strcmp(what, "redirect")) redirect();
    else if (!strcmp(what, "sessions")) ssl_sessions(dir);
    else if (!strcmp(what, "nonblocking")) ssl_nonblocking(dir);
    else if (!strcmp(what, "refusals")) ssl_refusals(dir);
    else if (!strcmp(what, "objects")) ssl_objects();
    else if (!strcmp(what, "threads")) ssl_threads(dir);
    else if (!strcmp(what, "signing")) signing();
    else MUST(!"a part this test has");
    SAY("done"); return 0;
}
