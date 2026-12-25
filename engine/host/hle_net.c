// Networking (out of scope: online play/friends/store/cloud saves): all hooked up as "network unavailable", the game takes the offline branch.
// Cuts: nifm reports no network; socket only hooks up Initialize (returns success, creates no session), the rest of socket/ssl/friends are hooked up as failures when they come into use.
#include "hle.h"
#include "hle_coop.h"
#include "../include/pn_rt_env.h"
#include "../include/pn_horizon.h"   // the eventfd table and the local UDP sockets (crates/rt-horizon/src/eventfd.rs, udp_local.rs)
#include <stdatomic.h>
#include <errno.h>
#include <pthread.h>
#include <time.h>
HLE_FORCE("_ZN2nn6socket10InitializeERKNS0_6ConfigE", "connects to the bsd socket service; offline, creates no session (cut)", Result, h_socket_Initialize, const void *cfg) { (void)cfg; return RES_OK; }
// SDK 21 (Star Fox) inlines nn::socket::Initialize(const Config &) into the game, and the service connection is this call
HLE_FORCE("_ZN2nn6socket8internal10InitializeEi", "connects to the bsd socket service; offline, creates no session (cut)", Result, h_socket_InitializeInternal, int n) { (void)n; return RES_OK; }
HLE_FORCE("_ZN2nn4nifm10InitializeEv", "connects to the nifm network management service; offline (cut)", Result, h_nifm_Initialize, void) { return RES_OK; }
// The request is asynchronous on Horizon: SubmitNetworkRequest only hands it to the nifm service, and IsNetworkRequestOnHold stays true until the service has evaluated it, so a query
// right after the submission finds it on hold. Pikmin 4 (Unreal Engine 4.26, main+0x203f3b0) relies on that: it starts its BCAT thread, whose Run (main+0x203f510) sets its status
// to 2, submits, waits while on hold and sets 6 (done, offline), and only then stores status 1 itself; answered at once, a thread that ran first finished before that store, the 1 stayed,
// and the boot state machine (main+0x1f2f764, state 7) waited for the status forever at the black loading screen (about 1 boot in 6, 3 in 4 with four at once). Pikmin 4 sleeps 10 ms
// between its queries, so a request that is on hold at the first query is all it needs.
// Each query is an IPC to the nifm service on Horizon, which evaluates the request as it serves them (offline, a rejection), so the request is on hold for the first query after
// the submission and settled at the next. The hold used to be 50 ms of host time: Hades' NetworkPollThread (main+0x27aaa0) polls with SleepThread(0) and cancels after 2,000
// queries, 2,000 IPCs on the Switch but 0.1 ms here, so it cancelled and submitted again forever (1.17 billion queries a minute, a host core). Its stamp, now_ns() | 1, also read
// as settled at once whenever the next query came within the same 42 ns clock tick (30% of Hades' submissions)
static _Atomic int g_nifm_hold;   // queries the pending request still answers "on hold" (0 = none, or settled)
HLE_FORCE("_ZN2nn4nifm20SubmitNetworkRequestEv", "offline: the request is on hold for the first query, then settles as unavailable", void, h_nifm_Submit, void) { atomic_store(&g_nifm_hold, 1); }
HLE_FORCE("_ZN2nn4nifm20CancelNetworkRequestEv", "offline: drops the pending request", void, h_nifm_Cancel, void) { atomic_store(&g_nifm_hold, 0); }
HLE_FORCE("_ZN2nn4nifm22IsNetworkRequestOnHoldEv", "offline: on hold for the first query after the submission", int, h_nifm_OnHold, void) {
    int h = atomic_load(&g_nifm_hold);
    while (h > 0 && !atomic_compare_exchange_weak(&g_nifm_hold, &h, h - 1)) {}
    return h > 0;
}
// in local network mode (SetLocalNetworkMode) with a co-op node the request settles as available, as a console's local communication
// request does without an access point (a game that asks nifm before its local play; Mario Kart 8 Deluxe does not); offline, and outside local
// mode, unavailable as before, so no game takes this for an internet connection
static _Atomic int g_nifm_local;
void dm_nifm_local_mode(int on) { atomic_store(&g_nifm_local, on); }
HLE_FORCE("_ZN2nn4nifm18IsNetworkAvailableEv", "offline: unavailable; in local network mode with a co-op node (DM_COOP), available", int, h_nifm_Available, void) {
    int r = atomic_load(&g_nifm_local) && dm_coop_node() != NULL; if (r) dm_coop_trace(__func__, r); return r; }
// Returns bool (`and w0, w0, #1`, Metroid Dread's sdk+0x336210): whether the system's network screen resolved the error
HLE_FORCE("_ZN2nn4nifm31HandleNetworkRequestErrorResultEv", "offline: not resolved, shows no system network screen", unsigned, h_nifm_HandleErr, void) { return 0; }
HLE_FORCE("_ZN2nn4nifm26GetCurrentPrimaryIpAddressEPNS_6socket6InAddrE", "offline: no IP", Result, h_nifm_GetIp, uint32_t *a) { if (a) *a = 0; return RES_FAIL; }
HLE_FORCE("_ZN2nn4nifm22GetCurrentProxySettingEPNS0_12ProxySettingE", "offline: no proxy setting", Result, h_nifm_GetProxy, void *p) { (void)p; return RES_FAIL; }
// The C wrappers forward to the C++ SSL lifecycle on Horizon. Keep the same count
// offline: Sonic X Shadow Generations drains old references before it initializes.
enum { SSL_NOT_INITIALIZED = 0xca7b, SSL_ALREADY_INITIALIZED = 0x1927b };
static _Atomic unsigned g_ssl_refs;
static Result ssl_init(void) {
    return atomic_fetch_add(&g_ssl_refs, 1) ? SSL_ALREADY_INITIALIZED : RES_OK;
}
static Result ssl_fini(void) {
    unsigned refs = atomic_load(&g_ssl_refs);
    while (refs) {
        if (atomic_compare_exchange_weak(&g_ssl_refs, &refs, refs - 1)) return RES_OK;
    }
    return SSL_NOT_INITIALIZED;
}
HLE_FORCE("nnsslInitialize", "tracks the service's initialization count without a connection (cut)", Result, h_ssl_Initialize, void) { return ssl_init(); }
HLE_FORCE("nnsslFinalize", "releases one initialization reference, if any (cut)", Result, h_ssl_Finalize, void) { return ssl_fini(); }
// ---------- socket: offline, all calls that contact the service return -1 in BSD convention, error code ENETDOWN ----------
// Not cut: Inet* / nnsocketInet* byte order and address text conversion (pure computation).
// Horizon's bsd service numbers its errors as Linux does, not as FreeBSD (libnx convert_errno.c: "Nintendo actually used the Linux errno
// definitions for their FreeBSD build"; yuzu's sockets Errno, Ryujinx's LinuxError). Mario Kart 8 Deluxe's Pia (main+0xb4a404) reads GetLastErrno after a nonblocking RecvFrom and
// waits again on 4, 11, 12 and 16; FreeBSD's EAGAIN, 35, is Linux's EDEADLK, which ended its local session (error 2618-0006), and FreeBSD's ENETDOWN, 50, is Linux's ENOCSI
// the Linux numbers only with a co-op node (DM_COOP); without one every game keeps FreeBSD's ENETDOWN 50 and EAGAIN 35 as before, until a separate
// regression-tested change moves offline too. dm_coop_node_made never makes the node (and is safe under g_efd_mu)
#define SK_ENETDOWN 100
#define SK_ENETDOWN_OFF 50
#define SK_EAGAIN_OFF 35
static int sk_enetdown(void) { return dm_coop_node_made() ? SK_ENETDOWN : SK_ENETDOWN_OFF; }
static __thread int t_skerr = SK_ENETDOWN_OFF;
static int sk_fail(void) { t_skerr = sk_enetdown(); return -1; }
int dm_sk_geterr(void) { return t_skerr; }   // hle_coop.c: the co-op module's socket error code
#define SKF(m, cname, ...) HLE_FORCE(m, "bsd socket service (cut): returns -1/ENETDOWN", int, cname, __VA_ARGS__)
// The calls that wait run on the host's big stack: only there a garbage collector that stops all threads (IL2CPP's, SetThreadActivity) can count one that waits as stopped and read its
// registers (hle_thread.c nat_ctx_ok). It waited for the call to end instead: up to 100 ms at each collection, and for good behind an EventFdRead nobody writes to
#define SKW(m, cname, ...) HLE_FORCE_BIG(m, "bsd socket service (cut): waits on the host's eventfds, or out its timeout", int, cname, __VA_ARGS__)
// Poll / Select with nothing to wait on: the host creates no socket, so a game's descriptors are all -1, or it passes none. POSIX and Horizon's bsd service ignore negative
// descriptors and wait out the timeout, returning 0. Failing at once made Dark Souls Remastered's network thread ("NexusRevolution Socket", main+0x92c7c4) spin a core at 100%
// on Poll(fds, 0, 33 ms), 11,000 calls a second. An endless wait on nothing never returns on hardware; here it returns 0 after 100 ms: a thread in a host hook pauses for a garbage
// collector (IL2CPP's, hle_thread.c) only once the hook returns, and the caller can still see a shutdown
void dm_guest_sleep_ns(int64_t ns);
// the waits of Poll and Select are native waits of the game's thread (hle_thread.c dm_thread_native_wait), as an HLE's condition wait and
// the pacing sleep (nvn_present.c sleep_until_ns) are: the thread cannot come back to game code from one while a stop of all threads holds (dm_guest_stop_all), so the stop
// need not catch it in game code. Unbracketed, a thread that polls in a loop is in game code for microseconds between 100 ms waits, and the stop's signal, sent every
// 100 us for at most 25 ms, never found it there: FINAL FANTASY RESONANCE's Unreal HttpManagerThread (Poll of its wakeup eventfd, 100 ms, from boot on) made all 40 tries
// of a companion's load plan time out, so its guest helper was never installed. Eventfd waits leave the bracket without g_efd_mu (efd_wait), so a thread paused there cannot hold it.
static void sk_sleep_ns(int64_t ns) { dm_thread_native_wait(1); dm_guest_sleep_ns(ns); dm_thread_native_wait(0); }
static int sk_idle(int64_t ms) { sk_sleep_ns((ms < 0 ? 100 : ms) * 1000000); return 0; }   // sk_sleep_ns

// ---------- eventfd: a local counter, not networking, so it is served offline as well ----------
// nn::socket::EventFd is Linux's eventfd on the bsd service: a 64-bit counter that write adds to and read takes (all of it, or 1 with the semaphore flag), readable while
// it is not zero. On a console it works with no network. gRPC (in Nintendo's online library, NPLN) wakes its poller through one: The Legend of Zelda: Ocarina of Time
// (0400486024DEC000) starts that library at boot, its poll engine's initializer (main+0x21f1280) found no wakeup fd while every socket call failed, no engine started and
// gRPC aborted (main+0x21f0c7c). Descriptors 512..575: below select's 1024, and the host makes no other descriptor. Flags as Horizon numbers them (gRPC passes 6:
// nonblocking + close-on-exec); fcntl's O_NONBLOCK, F_GETFL and F_SETFL are FreeBSD's. A failed read or write also sets the C library's errno, which gRPC reads
// (Linux numbers: EAGAIN 11, EINTR 4), beside the socket error code
enum { SK_EBADF = 9, SK_EAGAIN = 11, SK_EINVAL = 22, LIBC_EBADF = 9, LIBC_EAGAIN = 11, LIBC_EINVAL = 22 };   // SK_EAGAIN Linux's (SK_ENETDOWN)
static PnEventFds g_efd;   // under g_efd_mu
static pthread_mutex_t g_efd_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_efd_cv = PTHREAD_COND_INITIALIZER;   // broadcast on every change of a counter
static int efd_err(int sk, int libc) {   // -1 with the socket error code and the guest's errno
    static int *(*loc)(void); t_skerr = sk;
    if (!loc) loc = guest_sym("__errno_location");
    static __thread int *at;   // asked once a thread: a collector's stop in the middle of the game's function would find it on the host's big stack
    if (!at && loc) at = loc();
    if (at) *at = libc;
    return -1;
}
void dm_sk_seterr(int e) { efd_err(e, e); }   // a failed co-op socket call sets the C library's errno too, as the eventfds do (Linux numbers both)
static int efd_wait(int64_t ms) {   // waits for a change of any counter, at most ms (< 0: 100 ms, as an endless wait, sk_idle); 0 when the time is up. Caller holds g_efd_mu
    struct timespec ts; clock_gettime(CLOCK_REALTIME, &ts);
    int64_t ns = ts.tv_nsec + (ms < 0 || ms > 100 ? 100 : ms) * 1000000;
    ts.tv_sec += ns / 1000000000; ts.tv_nsec = ns % 1000000000;
    dm_thread_native_wait(1);   // a native wait (sk_sleep_ns above)
    int r = pthread_cond_timedwait(&g_efd_cv, &g_efd_mu, &ts);
    // leave the native wait without holding g_efd_mu so a pause wait cannot block other eventfd callers
    pthread_mutex_unlock(&g_efd_mu);
    dm_thread_native_wait(0);
    pthread_mutex_lock(&g_efd_mu);
    return r != ETIMEDOUT;
}
static int efd_close(int fd) {   // 1 when fd was an eventfd (now closed)
    pthread_mutex_lock(&g_efd_mu);
    int was = pn_hz_efd_close(&g_efd, fd);
    pthread_mutex_unlock(&g_efd_mu);
    return was;
}
static int64_t efd_fcntl(int fd, int cmd, long arg) {
    pthread_mutex_lock(&g_efd_mu);
    int64_t r = pn_hz_efd_fcntl(&g_efd, fd, cmd, arg);
    pthread_mutex_unlock(&g_efd_mu);
    return r;
}
static int efd_done(PnEfd r) {   // a read's or a write's answer to the game
    int libc = 0, sk = pn_hz_efd_error(r, dm_coop_node_made() != NULL, &libc);
    return sk ? efd_err(sk, libc) : 0;
}
long dm_sk_ret(int64_t r) { return r == PN_SK_NONE ? sk_fail() : r < 0 ? efd_err((int)-r, (int)-r) : (long)r; }   // what Rust says of a socket call: the value, an error below 0, or PN_SK_NONE, a descriptor it does not have: the offline answer
HLE_FORCE("_ZN2nn6socket7EventFdEmNS0_12EventFdFlagsE", "eventfd: a local counter (no network needed)", int, h_sk_EventFd, uint64_t v, int f) {
    pthread_mutex_lock(&g_efd_mu);
    int fd = pn_hz_efd_open(&g_efd, v, f);
    pthread_mutex_unlock(&g_efd_mu);
    if (fd < 0) {
        LOG("[RED] eventfd: more than %d open", PN_EFD_MAX);
        return efd_err(24, 24);   // EMFILE
    }
    { static _Atomic int once; if (!atomic_exchange(&once, 1)) LOG("eventfd: served by the host (first: descriptor %d, flags %#x)", fd, f); }
    return fd;
}
HLE_FORCE_BIG("_ZN2nn6socket11EventFdReadEiPm", "eventfd: takes the counter (or 1 with the semaphore flag)", int, h_sk_EventFdRead, int fd, uint64_t *v) {
    uint64_t took;
    PnEfd r;
    pthread_mutex_lock(&g_efd_mu);
    while ((r = pn_hz_efd_read(&g_efd, fd, &took)) == PnEfd_Wait) efd_wait(-1);
    if (r == PnEfd_Done) pthread_cond_broadcast(&g_efd_cv);
    pthread_mutex_unlock(&g_efd_mu);
    if (r == PnEfd_Done && v) *v = took;
    return efd_done(r);
}
HLE_FORCE_BIG("_ZN2nn6socket12EventFdWriteEim", "eventfd: adds to the counter", int, h_sk_EventFdWrite, int fd, uint64_t v) {
    PnEfd r;
    pthread_mutex_lock(&g_efd_mu);
    while ((r = pn_hz_efd_write(&g_efd, fd, v)) == PnEfd_Wait) efd_wait(-1);
    if (r == PnEfd_Done) pthread_cond_broadcast(&g_efd_cv);
    pthread_mutex_unlock(&g_efd_mu);
    return efd_done(r);
}

// Poll: eventfds are waited on (in slices of at most 100 ms, as an endless wait, sk_idle). A descriptor the host never made (it creates no socket) reports no event: Star Fox's HTTP
// thread polls two with a zero timeout, its wake-up eventfd that failed (-1) and a garbage one, and takes any failure but EINTR as fatal (main+0xbe2efc4). On a console a socket with
// nothing to say reports no event at the timeout, so that is the answer for every such descriptor: nothing ready, the timeout waited out, 0. Failing with ENETDOWN here made the loop abort
// DM_COOP: a poll that has one of the co-op module's virtual sockets in it (descriptors COOP_FD_BASE.. made by coop_vnet_socket) waits in short slices over both kinds: the module's queues for
// the virtual ones (coop_vnet_poll with no wait), the eventfd table for the others. A wait of -1 is the usual 100 ms idle, as sk_idle. The list is passed to the module 64 descriptors at
// a time, so one of any length gets every revents written
static bool sk_virtual(void *cn, int fd) { return cn && fd >= COOP_FD_BASE && coop_vnet_is((coop_node *)cn, fd); }   // a co-op module's socket
static int coop_mixed_poll(coop_node *cn, PnPollFd *p, uint64_t n, int ms) {
    int64_t left = ms < 0 ? 100 : ms;
    for (;;) {
        int ready = 0;
        for (uint64_t base = 0; base < n; base += 64) {
            coop_pollfd v[64];
            uint64_t count = n - base < 64 ? n - base : 64;
            for (uint64_t i = 0; i < count; i++) v[i] = (coop_pollfd){.fd = sk_virtual(cn, p[base + i].fd) ? p[base + i].fd : -1, .events = p[base + i].events};
            int poll_result = coop_vnet_poll(cn, v, count, 0);
            if (poll_result < 0) return dm_coop_ret(poll_result);
            pthread_mutex_lock(&g_efd_mu);
            for (uint64_t i = 0; i < count; i++) {
                p[base + i].revents = v[i].fd >= 0 ? v[i].revents : pn_hz_efd_events(&g_efd, p[base + i].fd, p[base + i].events);
                ready += p[base + i].revents != 0;
            }
            pthread_mutex_unlock(&g_efd_mu);
        }
        if (ready || left <= 0) return ready;
        sk_sleep_ns(2000000);   // a native wait (sk_sleep_ns)
        left -= 2;
    }
}
int dm_sk_poll(void *fds, uint64_t n, int ms) {   // also hle_offline.c's plain pollfd form
    { coop_node *cn = dm_coop_node(); if (cn) { PnPollFd *q = fds; for (uint64_t i = 0; i < n; i++) if (q[i].fd >= COOP_FD_BASE && coop_vnet_is(cn, q[i].fd)) return coop_mixed_poll(cn, q, n, ms); } }
    PnPollFd *p = fds; int any = 0;
    pthread_mutex_lock(&g_efd_mu);
    for (uint64_t i = 0; i < n; i++) if (p[i].fd >= 0) {
        if (pn_hz_efd_is(&g_efd, p[i].fd)) { any = 1; continue; }
        static int once; if (!once++) LOG("socket: Poll of %llu descriptors with one the host never made (fd %d, events %#x; %d ms): nothing ready at the timeout", (unsigned long long)n, p[i].fd, p[i].events, ms);
    }
    if (!any) { pthread_mutex_unlock(&g_efd_mu); for (uint64_t i = 0; i < n; i++) p[i].revents = 0; return sk_idle(ms); }
    uint64_t began = pn_hz_clock();
    int ready;
    for (int64_t left = ms; !(ready = pn_hz_efd_poll(&g_efd, p, n)) && left;) {
        bool changed = efd_wait(left);
        left = pn_hz_poll_left(ms, pn_hz_clock() - began, changed);
    }
    pthread_mutex_unlock(&g_efd_mu);
    return ready;
}
int dm_sk_select(int nfds, const uint64_t *r, const uint64_t *w, const uint64_t *e, const int64_t *tv) {   // fd_set: 1024 bits; timeval: {i64 seconds, i64 microseconds}
    PnFdSets sets = {(uint64_t *)r, (uint64_t *)w, (uint64_t *)e};
    PnPollFd p[(PN_EFD_MAX + PN_UDP_MAX + DM_COOP_FD_MAX) * 3];
    coop_node *cn = dm_coop_node();   // made (once) before the eventfd lock is taken
    pthread_mutex_lock(&g_efd_mu);
    int np = pn_hz_select_polls(&g_efd, nfds, sets, sk_virtual, cn, p, sizeof p / sizeof *p);
    pthread_mutex_unlock(&g_efd_mu);
    if (np < 0) return sk_fail();
    int64_t ms = tv ? tv[0] * 1000 + tv[1] / 1000 : -1;
    if (!np) return sk_idle(ms);
    int got = dm_sk_poll(p, (uint64_t)np, (int)ms);
    if (got < 0) return got;
    if (!pn_hz_select_answer(sets, p, (size_t)np)) return efd_err(SK_EBADF, LIBC_EBADF);   // a virtual socket closed after validation: not Poll's POLLNVAL, and the caller's sets stay as they are
    return got;
}
int64_t dm_sk_udp_open(int a, int b, int c) {   // a UDP socket of the game's own, inside the process (udp_local.rs). None is made without DM_NET_LOOPBACK=1
    int64_t r = pn_hz_udp_open(pn_env_get("DM_NET_LOOPBACK"), a, b, c);
    static _Atomic int once; if (r >= 0 && !atomic_exchange(&once, 1)) LOG("socket: local UDP served inside the process (DM_NET_LOOPBACK; first: descriptor %d)", (int)r);
    return r;
}
int64_t dm_sk_udp_send(int s, const void *b, uint64_t n, const void *a, unsigned al) {
    bool full = false; int64_t r = pn_hz_udp_send(s, b, n, a, al, &full);
    static _Atomic int lost; if (full && atomic_fetch_add(&lost, 1) < 8) LOG("[RED] socket: a local UDP datagram of %llu bytes is lost, the receiver's queue is full (descriptor %d)", (unsigned long long)n, s);
    if (r >= 0) { pthread_mutex_lock(&g_efd_mu); pthread_cond_broadcast(&g_efd_cv); pthread_mutex_unlock(&g_efd_mu); }
    return r;
}
int64_t dm_sk_udp_recv(int s, void *b, uint64_t n, int f, void *a, unsigned *al) {
    PnUdpWait w = {0}; int64_t r;
    pthread_mutex_lock(&g_efd_mu);
    while ((r = pn_hz_udp_recv(&w, s, b, n, f, a, al)) == PN_UDP_WAIT) efd_wait(w.left_ms);
    pthread_mutex_unlock(&g_efd_mu);
    return r;
}
SKF("_ZN2nn6socket6SocketENS0_6FamilyENS0_4TypeENS0_8ProtocolE", h_sk_Socket, int a, int b, int c) { coop_node *cn = dm_coop_node(); if (cn) return dm_coop_ret(coop_vnet_socket(cn, a, b, c)); return dm_sk_ret(dm_sk_udp_open(a, b, c)); }
SKF("_ZN2nn6socket4BindEiPKNS0_8SockAddrEj", h_sk_Bind, int s, const void *a, unsigned n) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_bind(dm_coop_node(), s, a, n)); return dm_sk_ret(pn_hz_udp_bind(s, a, n)); }
SKF("_ZN2nn6socket7ConnectEiPKNS0_8SockAddrEj", h_sk_Connect, int s, const void *a, unsigned n) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_connect(dm_coop_node(), s, a, n)); return dm_sk_ret(pn_hz_udp_connect(s, a, n)); }   // a co-op datagram socket's default destination
SKF("_ZN2nn6socket6ListenEii", h_sk_Listen, int s, int n) { (void)s; (void)n; return sk_fail(); }
SKF("_ZN2nn6socket6AcceptEiPNS0_8SockAddrEPj", h_sk_Accept, int s, void *a, unsigned *n) { (void)s; (void)a; (void)n; return sk_fail(); }
SKF("_ZN2nn6socket5CloseEi", h_sk_Close, int s) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_close(dm_coop_node(), s)); return efd_close(s) ? 0 : sk_fail(); }
SKF("_ZN2nn6socket11GetPeerNameEiPNS0_8SockAddrEPj", h_sk_GetPeerName, int s, void *a, unsigned *n) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_getpeername(dm_coop_node(), s, a, n)); return dm_sk_ret(pn_hz_udp_name(s, a, n, true)); }   // its connected peer
SKF("_ZN2nn6socket11GetSockNameEiPNS0_8SockAddrEPj", h_sk_GetSockName, int s, void *a, unsigned *n) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_getsockname(dm_coop_node(), s, a, n)); return dm_sk_ret(pn_hz_udp_name(s, a, n, false)); }
SKF("_ZN2nn6socket10GetSockOptEiNS0_5LevelENS0_6OptionEPvPj", h_sk_GetSockOpt, int s, int l, int o, void *v, unsigned *n) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_getsockopt(dm_coop_node(), s, l, o, v, n)); return dm_sk_ret(pn_hz_udp_getsockopt(s, l, o, v, n)); }
SKF("_ZN2nn6socket10SetSockOptEiNS0_5LevelENS0_6OptionEPKvj", h_sk_SetSockOpt, int s, int l, int o, const void *v, unsigned n) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_setsockopt(dm_coop_node(), s, l, o, v, n)); return dm_sk_ret(pn_hz_udp_setsockopt(s, l, o, v, n)); }
SKF("_ZN2nn6socket5FcntlEiNS0_12FcntlCommandEz", h_sk_Fcntl, int s, int c, long a) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_fcntl(dm_coop_node(), s, c, (int)a)); return dm_sk_ret(efd_fcntl(s, c, a)); }
// SDK 21 overloads Star Fox imports: plain sockaddr, the ShutdownMethod enum, Read / Write and a name lookup without options; SetAllocator keeps nothing, as no session is created
SKF("_ZN2nn6socket11GetPeerNameEiP8sockaddrPj", h_sk_GetPeerName21, int s, void *a, unsigned *n) { return h_sk_GetPeerName(s, a, n); }   // as the SockAddr overload
SKF("_ZN2nn6socket8ShutdownEiNS0_14ShutdownMethodE", h_sk_Shutdown21, int s, int how) { (void)how; if (dm_coop_vfd(s)) return 0; return dm_sk_ret(pn_hz_udp_shutdown(s)); }
HLE_FORCE_BIG("_ZN2nn6socket4ReadEiPvm", "bsd socket service (cut)", long, h_sk_Read, int s, void *b, unsigned long n) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_recvfrom(dm_coop_node(), s, b, n, 0, NULL, NULL)); return dm_sk_ret(dm_sk_udp_recv(s, b, n, 0, NULL, NULL)); }
HLE_FORCE("_ZN2nn6socket5WriteEiPKvm", "bsd socket service (cut)", long, h_sk_Write, int s, const void *b, unsigned long n) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_sendto(dm_coop_node(), s, b, n, 0, NULL, 0)); return dm_sk_ret(dm_sk_udp_send(s, b, n, NULL, 0)); }
HLE_FORCE("_ZN2nn6socket16GetHostEntByNameEPKc", "name resolution (cut): NULL", void *, h_sk_GetHostEnt21, const char *n) { (void)n; t_skerr = sk_enetdown(); return NULL; }   // sk_enetdown
HLE_FORCE("_ZN2nn6socket12SetAllocatorEPNS_14MemoryResourceE", "socket library allocator; no session is created, ignored", void, h_sk_SetAlloc, void *r) { (void)r; }
SKW("_ZN2nn6socket4PollEPNS0_6PollFdEmi", h_sk_Poll, void *f, unsigned long n, int t) { return dm_sk_poll(f, n, t); }
// The C library's poll (SDK 21's nnmusl, Star Fox): it needs the socket state of the initialization cut above and fails with EFAULT without it, which the game's loop takes as fatal, so it goes
// to the host's Poll too
SKW("poll", h_libc_Poll, void *f, unsigned long n, int t) { return dm_sk_poll(f, n, t); }
SKW("_ZN2nn6socket6SelectEiPNS0_5FdSetES2_S2_PNS0_7TimeValE", h_sk_Select, int n, void *r, void *w, void *e, void *t) { return dm_sk_select(n, r, w, e, t); }
SKF("_ZN2nn6socket17ResolverGetOptionEPNS0_14ResolverOptionENS0_17ResolverOptionKeyE", h_sk_ResGet, void *o, int k) { (void)o; (void)k; return sk_fail(); }
SKF("_ZN2nn6socket17ResolverSetOptionERKNS0_14ResolverOptionE", h_sk_ResSet, const void *o) { (void)o; return sk_fail(); }
HLE_FORCE_BIG("_ZN2nn6socket4RecvEiPvmNS0_7MsgFlagE", "bsd socket service (cut)", long, h_sk_Recv, int s, void *b, unsigned long n, int f) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_recvfrom(dm_coop_node(), s, b, n, f, NULL, NULL)); return dm_sk_ret(dm_sk_udp_recv(s, b, n, f, NULL, NULL)); }
HLE_FORCE_BIG("_ZN2nn6socket8RecvFromEiPvmNS0_7MsgFlagEPNS0_8SockAddrEPj", "bsd socket service (cut)", long, h_sk_RecvFrom, int s, void *b, unsigned long n, int f, void *a, unsigned *al) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_recvfrom(dm_coop_node(), s, b, n, f, a, al)); return dm_sk_ret(dm_sk_udp_recv(s, b, n, f, a, al)); }
HLE_FORCE("_ZN2nn6socket4SendEiPKvmNS0_7MsgFlagE", "bsd socket service (cut)", long, h_sk_Send, int s, const void *b, unsigned long n, int f) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_sendto(dm_coop_node(), s, b, n, f, NULL, 0)); return dm_sk_ret(dm_sk_udp_send(s, b, n, NULL, 0)); }
HLE_FORCE("_ZN2nn6socket11GetAddrInfoEPKcS2_PKNS0_8AddrInfoEPPS3_", "name resolution (cut): EAI_FAIL", int, h_sk_GetAddrInfo, const char *h, const char *s, const void *hint, void **res) {
    (void)h; (void)s; (void)hint; if (res) *res = NULL; return 4;   // EAI_FAIL
}
HLE_FORCE("_ZN2nn6socket12FreeAddrInfoEPNS0_8AddrInfoE", "pairs with GetAddrInfo (cut)", void, h_sk_FreeAddrInfo, void *ai) { (void)ai; }
HLE_FORCE("_ZN2nn6socket16GetHostEntByNameEPKcPKNS0_14ResolverOptionEm", "name resolution (cut): NULL", void *, h_sk_GetHostEnt, const char *n, const void *o, unsigned long c) { (void)n; (void)o; (void)c; t_skerr = sk_enetdown(); return NULL; }   // sk_enetdown
HLE_FORCE("_ZN2nn6socket12GetLastErrorEv", "socket error code kept by the host", int, h_sk_GetLastError, void) { return t_skerr; }
// C interface
SKF("nnsocketSocket", h_nsk_Socket, int a, int b, int c) { return h_sk_Socket(a, b, c); }
SKF("nnsocketBind", h_nsk_Bind, int s, const void *a, unsigned n) { return h_sk_Bind(s, a, n); }
SKF("nnsocketConnect", h_nsk_Connect, int s, const void *a, unsigned n) { return h_sk_Connect(s, a, n); }   // as nn::socket::Connect
SKF("nnsocketClose", h_nsk_Close, int s) { return h_sk_Close(s); }
SKF("nnsocketGetPeerName", h_nsk_GetPeerName, int s, void *a, unsigned *n) { return h_sk_GetPeerName(s, a, n); }   // as nn::socket::GetPeerName
SKF("nnsocketGetSockName", h_nsk_GetSockName, int s, void *a, unsigned *n) { return h_sk_GetSockName(s, a, n); }
SKF("nnsocketGetSockOpt", h_nsk_GetSockOpt, int s, int l, int o, void *v, unsigned *n) { return h_sk_GetSockOpt(s, l, o, v, n); }
SKF("nnsocketSetSockOpt", h_nsk_SetSockOpt, int s, int l, int o, const void *v, unsigned n) { return h_sk_SetSockOpt(s, l, o, v, n); }
SKF("nnsocketFcntl", h_nsk_Fcntl, int s, int c, long a) { return h_sk_Fcntl(s, c, a); }
SKW("nnsocketPoll", h_nsk_Poll, void *f, unsigned long n, int t) { return dm_sk_poll(f, n, t); }
SKF("nnsocketResolverGetOption", h_nsk_ResGet, void *o, int k) { (void)o; (void)k; return sk_fail(); }
SKF("nnsocketResolverSetOption", h_nsk_ResSet, const void *o) { (void)o; return sk_fail(); }
HLE_FORCE_BIG("nnsocketRecv", "bsd socket service (cut)", long, h_nsk_Recv, int s, void *b, unsigned long n, int f) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_recvfrom(dm_coop_node(), s, b, n, f, NULL, NULL)); return dm_sk_ret(dm_sk_udp_recv(s, b, n, f, NULL, NULL)); }
HLE_FORCE("nnsocketSend", "bsd socket service (cut)", long, h_nsk_Send, int s, const void *b, unsigned long n, int f) { if (dm_coop_vfd(s)) return dm_coop_ret(coop_vnet_sendto(dm_coop_node(), s, b, n, f, NULL, 0)); return dm_sk_ret(dm_sk_udp_send(s, b, n, NULL, 0)); }
HLE_FORCE("nnsocketGetHostByNameWithOptions", "name resolution (cut): NULL", void *, h_nsk_GetHost, const char *n, const void *o, unsigned long c) { (void)n; (void)o; (void)c; t_skerr = sk_enetdown(); return NULL; }   // sk_enetdown
HLE_FORCE("nnsocketGetLastErrno", "socket error code kept by the host", int, h_nsk_GetErrno, void) { return t_skerr; }
HLE_FORCE("nnsocketSetLastErrno", "socket error code kept by the host", void, h_nsk_SetErrno, int e) { t_skerr = e; }

// ---------- ssl: offline, Initialize tracks references and a context's Create / Destroy succeed, everything else that contacts the service fails ----------
// A context is a session of the local ssl service, so on Horizon Create works with no network and only a connection needs one; DRAGON QUEST BUILDERS 2 ends its startup when Create fails (main+0x861260).
// Not cut: Context / Connection construction and destruction, Context::GetContextId (only read and write game objects).
#define SSF(m, cname, ...) HLE_FORCE(m, "ssl service (cut): fails", Result, cname, __VA_ARGS__)
HLE_FORCE("_ZN2nn3ssl10InitializeEv", "same lifecycle as nnsslInitialize, creates no session (cut)", Result, h_ssl_InitCpp, void) { return ssl_init(); }
HLE_FORCE("_ZN2nn3ssl8FinalizeEv", "pairs with Initialize (cut)", Result, h_ssl_FinCpp, void) { return ssl_fini(); }
HLE_FORCE("_ZN2nn3ssl7Context6CreateENS1_10SslVersionE", "a session of the local ssl service: succeeds offline, connects to nothing (cut)", Result, h_ssl_CtxCreate, void *self, int v) { (void)self; (void)v; return RES_OK; }
HLE_FORCE("_ZN2nn3ssl7Context7DestroyEv", "pairs with Create (cut)", Result, h_ssl_CtxDestroy, void *self) { (void)self; return RES_OK; }
SSF("_ZN2nn3ssl7Context19RegisterInternalPkiEPmNS1_11InternalPkiE", h_ssl_CtxRegPki, void *self, uint64_t *id, int p) { (void)self; (void)id; (void)p; return RES_FAIL; }
SSF("_ZN2nn3ssl7Context9RemovePkiEm", h_ssl_CtxRemovePki, void *self, uint64_t id) { (void)self; (void)id; return RES_FAIL; }
SSF("_ZN2nn3ssl14BuiltInManager28GetBuiltInCertificateBufSizeEPjPNS0_15CaCertificateIdEj", h_ssl_BiBufSize, uint32_t *o, void *ids, unsigned n) { (void)ids; (void)n; if (o) *o = 0; return RES_FAIL; }
SSF("_ZN2nn3ssl14BuiltInManager22GetBuiltInCertificatesEPPNS1_22BuiltInCertificateInfoEPhjPNS0_15CaCertificateIdEj", h_ssl_BiCerts, void **o, uint8_t *b, unsigned bs, void *ids, unsigned n) { (void)o; (void)b; (void)bs; (void)ids; (void)n; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection6CreateEPNS0_7ContextE", h_ssl_CnCreate, void *self, void *ctx) { (void)self; (void)ctx; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection7DestroyEv", h_ssl_CnDestroy, void *self) { (void)self; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection11DoHandshakeEv", h_ssl_CnHandshake, void *self) { (void)self; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection11SetHostNameEPKcj", h_ssl_CnHost, void *self, const char *h, unsigned n) { (void)self; (void)h; (void)n; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection9SetIoModeENS1_6IoModeE", h_ssl_CnIoMode, void *self, int m) { (void)self; (void)m; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection19SetSessionCacheModeENS1_16SessionCacheModeE", h_ssl_CnCache, void *self, int m) { (void)self; (void)m; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection19SetSocketDescriptorEi", h_ssl_CnSock, void *self, int s) { (void)self; (void)s; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection12GetLastErrorEPNS_6ResultE", h_ssl_CnLastErr, void *self, uint32_t *r) { (void)self; if (r) *r = RES_FAIL; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection18GetVerifyCertErrorEPNS_6ResultE", h_ssl_CnVerifyErr, void *self, uint32_t *r) { (void)self; if (r) *r = RES_FAIL; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection4PeekEPcPij", h_ssl_CnPeek, void *self, char *b, int *o, unsigned n) { (void)self; (void)b; (void)n; if (o) *o = 0; return RES_FAIL; }
SSF("_ZN2nn3ssl10Connection4PollEPNS1_9PollEventES3_j", h_ssl_CnPoll, void *self, void *o, void *i, unsigned t) { (void)self; (void)o; (void)i; (void)t; return RES_FAIL; }
HLE_FORCE("_ZN2nn3ssl10Connection4ReadEPcj", "ssl service (cut): read returns -1", int, h_ssl_CnRead, void *self, char *b, unsigned n) { (void)self; (void)b; (void)n; return -1; }
HLE_FORCE("_ZN2nn3ssl10Connection5WriteEPKcj", "ssl service (cut): write returns -1", int, h_ssl_CnWrite, void *self, const char *b, unsigned n) { (void)self; (void)b; (void)n; return -1; }
// C interface: all return nnResult
#define SSC(m, cname) HLE_FORCE(m, "ssl service (cut): fails", Result, cname, void) { return RES_FAIL; }
SSC("nnsslConnectionCreate", h_nssl_Create) SSC("nnsslConnectionDestroy", h_nssl_Destroy)
SSC("nnsslConnectionDoHandshakeWithCertBuffer", h_nssl_Handshake) SSC("nnsslConnectionGetConnectionId", h_nssl_GetId)
SSC("nnsslConnectionGetNextAlpnProto", h_nssl_GetAlpn) SSC("nnsslConnectionGetVerifyCertError", h_nssl_VerifyErr)
SSC("nnsslConnectionPeek", h_nssl_Peek) SSC("nnsslConnectionPending", h_nssl_Pending) SSC("nnsslConnectionRead", h_nssl_Read)
SSC("nnsslConnectionSetHostName", h_nssl_SetHost) SSC("nnsslConnectionSetIoMode", h_nssl_SetIo)
SSC("nnsslConnectionSetNextAlpnProto", h_nssl_SetAlpn) SSC("nnsslConnectionSetOption", h_nssl_SetOpt)
SSC("nnsslConnectionSetSessionCacheMode", h_nssl_SetCache) SSC("nnsslConnectionSetSocketDescriptor", h_nssl_SetSock)
SSC("nnsslConnectionSetVerifyOption", h_nssl_SetVerify) SSC("nnsslConnectionWrite", h_nssl_Write)
SSC("nnsslContextDestroy", h_nssl_CtxDestroy) SSC("nnsslContextGetContextId", h_nssl_CtxGetId)
