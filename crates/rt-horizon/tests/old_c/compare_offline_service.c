// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/offline.rs and net.rs with their parts and coop.rs against the C they were ported from (services.h): every hook many times with random arguments, over a
// stand-in for the co-op module that traces each call with its arguments, without a co-op node and with one, and with the game's own UDP sockets. Descriptors do not block here;
// engine/host/tests/t_net_eventfd.c and t_net_udp_local.c have the waits, t_net_coop.c the real module. Built and run by tests/test_services_old_c.py.
#define OWN_COOP
#include "services.h"
#define NX_COOP_VENDOR 1
#include <pthread.h>
#include <stdatomic.h>
#include "../include/pn_multiplayer.h"
// Both sides call the co-op module by the same names; the names of hle_coop.c and hle_net.c are the old C's own here
#define dm_sk_geterr old_dm_sk_geterr
#define dm_sk_seterr old_dm_sk_seterr
#define dm_sk_ret old_dm_sk_ret
#define dm_sk_poll old_dm_sk_poll
#define dm_sk_select old_dm_sk_select
#define dm_sk_udp_open old_dm_sk_udp_open
#define dm_sk_udp_send old_dm_sk_udp_send
#define dm_sk_udp_recv old_dm_sk_udp_recv
#define dm_nifm_local_mode old_dm_nifm_local_mode
void dm_sk_seterr(int e);
#define dm_coop_set_event old_dm_coop_set_event
#define dm_coop_node old_dm_coop_node
#define dm_coop_node_made old_dm_coop_node_made
#define dm_coop_room_snap old_dm_coop_room_snap
#define dm_coop_room_reject old_dm_coop_room_reject
#define dm_coop_room_disc_set old_dm_coop_room_disc_set
#define dm_coop_has_node old_dm_coop_has_node
#define dm_coop_active_play old_dm_coop_active_play
#define dm_coop_vfd old_dm_coop_vfd
#define dm_coop_ret old_dm_coop_ret
#define dm_coop_trace old_dm_coop_trace
#define __asm__(...)   // Send's take-over is arm64 code
#define naked used
#include "../../../../archive/c-reference/engine/host/hle_coop.c"
#include "../../../../archive/c-reference/engine/host/hle_offline.c"
// (names both files have)
#define h_sk_Bind net_h_sk_Bind
#include "../../../../archive/c-reference/engine/host/hle_net.c"
#undef __asm__
#undef naked
#undef dm_coop_set_event
#undef dm_coop_node
#undef dm_coop_node_made
#undef dm_coop_room_snap
#undef dm_coop_room_reject
#undef dm_coop_room_disc_set
#undef dm_coop_has_node
#undef dm_coop_active_play
#undef dm_coop_vfd
#undef dm_coop_ret
#undef dm_coop_trace
void dm_coop_set_event(void *); coop_node *dm_coop_node(void), *dm_coop_node_made(void); int dm_coop_room_snap(PnLocalRoomSnap *); uint32_t dm_coop_room_reject(uint32_t);
int dm_coop_room_disc_set(const char *const *, const uint32_t *, const uint16_t *, int), dm_coop_has_node(void), dm_coop_active_play(void), dm_coop_vfd(int), dm_coop_ret(int64_t); void dm_coop_trace(const char *, int64_t);
extern const hle_force_ent pn_hle_offline_force[127], pn_hle_net_force[101];

// ---------- The rest of the host ----------
static uint8_t memory[8][0x200];   // what the pointers of a call point to
static void arg(const void *p) { uintptr_t d = (uintptr_t)p - (uintptr_t)memory; if (d < sizeof memory) TRACE(" m%d+%d", (int)(d / 0x200), (int)(d % 0x200)); else TRACE(" %llx", (unsigned long long)(uintptr_t)p); }
static coop_hooks hooks; static coop_node *the_node; static int next_answer;
static uint32_t answer(void) { static const uint32_t some[] = {0, 0, 0, 0x2CCB, 0x40CB, 0x82CB}; next_answer++; return PICK(some); }
#define P(x) (const void *)(uintptr_t)(x)
#define ON(name, ...) do { const void *a_[] = {__VA_ARGS__}; TRACE("<" name); for (size_t i_ = 0; i_ < sizeof a_ / sizeof *a_; i_++) arg(a_[i_]); TRACE(">"); } while (0)
coop_node *coop_env_node(const coop_hooks *h) { TRACE("<node>"); hooks = *h; the_node = strcmp(getenv("DM_COOP"), "nonsense") ? (coop_node *)0x40 : NULL; return the_node; }
static int role, state;
int coop_role(const coop_node *n) { ON("role", n); return role; }
int coop_ldn_state(const coop_node *n) { ON("state", n); return state; }
void coop_room_snap(const coop_node *n, PnLocalRoomSnap *s) { ON("snap", n, s); }
int coop_disc_set(const coop_node *n, const char *const *names, const uint32_t *ips, const uint16_t *ports, int count) { ON("discover", n, names, ips, ports, P(count)); return count; }
#define LDN0(name) uint32_t coop_ldn_##name(const coop_node *n) { ON(#name, n); return answer(); }
LDN0(initialize) LDN0(open_ap) LDN0(close_ap) LDN0(destroy_network) LDN0(open_station) LDN0(close_station) LDN0(disconnect)
void coop_ldn_finalize(const coop_node *n) { ON("finalize", n); }
uint32_t coop_ldn_create_network(const coop_node *n, const void *a, const void *b, const void *c) { ON("create", n, a, b, c); return answer(); }
uint32_t coop_ldn_create_network_private(const coop_node *n, const void *a, const void *b, const void *c, const void *d, int k, const void *e) { ON("create private", n, a, b, c, d, P(k), e); return answer(); }
uint32_t coop_ldn_set_advertise(const coop_node *n, const void *d, uint64_t k) { ON("advertise", n, d, P(k)); return answer(); }
uint32_t coop_ldn_scan(const coop_node *n, void *o, int *k, int max, const void *f, int ch) { ON("scan", n, o, k, P(max), f, P(ch)); return answer(); }
uint32_t coop_ldn_connect(const coop_node *n, const void *a, const void *b, const void *c, int v, int o) { ON("connect", n, a, b, c, P(v), P(o)); return answer(); }
uint32_t coop_ldn_connect_private(const coop_node *n, const void *a, const void *b, const void *c, const void *d, int v, int o) { ON("connect private", n, a, b, c, d, P(v), P(o)); return answer(); }
uint32_t coop_ldn_network_info(const coop_node *n, void *o) { ON("info", n, o); return answer(); }
uint32_t coop_ldn_ipv4(const coop_node *n, uint32_t *a, uint32_t *m) { ON("ipv4", n, a, m); return answer(); }
uint32_t coop_ldn_network_config(const coop_node *n, void *o) { ON("config", n, o); return answer(); }
uint32_t coop_ldn_security_parameter(const coop_node *n, void *o) { ON("parameter", n, o); return answer(); }
int coop_ldn_disconnect_reason(const coop_node *n) { ON("reason", n); return R(3) - 1; }
uint32_t coop_ldn_set_accept_policy(const coop_node *n, int p) { ON("policy", n, P(p)); return answer(); }
uint32_t coop_ldn_reject(const coop_node *n, uint32_t ip) { ON("reject", n, P(ip)); return answer(); }
uint32_t coop_ldn_add_accept_filter(const coop_node *n, const uint8_t *mac) { ON("filter", n); dump("", mac, 6); return answer(); }
static int sk(void) { static const int some[] = {0, 3, 0x100, -9, -35, -39, -48, -50, -65, -22, -66}; return PICK(some); }
int coop_vnet_is(const coop_node *n, int fd) { ON("is", n, P(fd)); return fd & 1; }
int coop_vnet_socket(const coop_node *n, int a, int b, int c) { ON("socket", n, P(a), P(b), P(c)); return sk(); }
int coop_vnet_bind(const coop_node *n, int fd, const void *a, uint32_t l) { ON("bind", n, P(fd), a, P(l)); return sk(); }
int coop_vnet_connect(const coop_node *n, int fd, const void *a, uint32_t l) { ON("vconnect", n, P(fd), a, P(l)); return sk(); }
int coop_vnet_setsockopt(const coop_node *n, int fd, int l, int o, const void *v, uint32_t k) { ON("setsockopt", n, P(fd), P(l), P(o), v, P(k)); return sk(); }
int coop_vnet_getsockopt(const coop_node *n, int fd, int l, int o, void *v, uint32_t *k) { ON("getsockopt", n, P(fd), P(l), P(o), v, k); return sk(); }
int coop_vnet_getsockname(const coop_node *n, int fd, void *a, uint32_t *k) { ON("name", n, P(fd), a, k); return sk(); }
int coop_vnet_ioctl(const coop_node *n, int fd, uint32_t r, void *d) { ON("ioctl", n, P(fd), P(r), d); return sk(); }
int coop_vnet_fcntl(const coop_node *n, int fd, int c, int v) { ON("fcntl", n, P(fd), P(c), P(v)); return sk(); }
int64_t coop_vnet_sendto(const coop_node *n, int fd, const void *b, uint64_t k, int f, const void *a, uint32_t l) { ON("sendto", n, P(fd), b, P(k), P(f), a, P(l)); return sk(); }
int64_t coop_vnet_recvfrom(const coop_node *n, int fd, void *b, uint64_t k, int f, void *a, uint32_t *l) { ON("recvfrom", n, P(fd), b, P(k), P(f), a, l); return sk(); }
int coop_vnet_close(const coop_node *n, int fd) { ON("close", n, P(fd)); return sk(); }
int coop_vnet_getpeername(const coop_node *n, int fd, void *a, uint32_t *k) { ON("peer", n, P(fd), a, k); return sk(); }
int coop_vnet_poll(const coop_node *n, coop_pollfd *f, uint64_t k, int ms) {   // some ready, never an endless wait
    TRACE("<poll %d", ms); for (uint64_t i = 0; i < k; i++) { TRACE(" %d:%x", f[i].fd, f[i].events); f[i].revents = f[i].fd < 0 ? 0x77 : R(3) ? 0 : R(9) ? f[i].events & 5 : 0x20; } TRACE(">"); return R(20) ? 0 : -sk();
}
static __thread int game_errno;   // the C library's errno of the game
static int *errno_location(void) { return &game_errno; }
void dm_thread_native_wait(int entering) { TRACE("<native %d>", entering); }
void hle_bind_system_event(void *ev, int autoclear) { ON("bind event", ev, P(autoclear)); }
uint64_t hle_system_event_binding(void *ev) { ON("binding", ev); return 7; }
int hle_signal_system_event_binding(uint64_t b) { TRACE("<signal %d>", (int)b); return 1; }
void dm_guest_sleep_ns(int64_t ns) { TRACE("<sleep %lld>", (long long)ns); }
void dm_applet_enter(const char *name) { TRACE("<%s opens>", name); }
void dm_applet_leave(void) { TRACE("<closes>"); }
static module_t main_module = {.name = "main", .build_id = "0123456789ABCDEF0123456789ABCDEF"};
module_t *g_mod = &main_module; int g_nmod = 1;
const char *dm_main_build_id(void) { return main_module.build_id; }
static int no_context;
static void async_context(void *out, Result r) { ON("context", out, P(r)); }
void *guest_sym(const char *name) { TRACE("<sym %s>", name); return !strcmp(name, "__errno_location") ? (R(3) ? (void *)errno_location : NULL) : no_context ? NULL : (void *)async_context; }

// ---------- The scripts ----------
typedef struct { const char *coop, *loopback, *says; } setup;
static void begin(int rust, const setup *s) { is_rust = rust; env("DM_COOP", s->coop); env("DM_NET_LOOPBACK", s->loopback); }
static const char send_name[] = "_ZN2nn5prepo10PlayReport4SendERKNS_7account3UidE";
static int a_descriptor(void) { return R(5) == 0 ? R(0x100) - 1 : (R(3) == 0 ? 0x100 : R(2) ? PN_EFD_BASE : PN_EFD_BASE + PN_EFD_MAX) + R(6); }
static void socket_arguments(const char *name, uint64_t x[8]) {   // what makes a socket call do something, and none that waits for ever
    if (!strstr(name, "socket") && strcmp(name, "poll")) return;
    if (strstr(name, "6SocketE") || !strcmp(name, "nnsocketSocket")) { x[0] = R(4) ? 2 : (uint64_t)R(12); x[1] = (R(4) ? 2 : (uint64_t)R(12)) | 0x20000000; x[2] = R(3) ? 0 : (uint64_t)R(20); }
    if (strstr(name, "7EventFdE")) { x[0] = R(9) ? (uint64_t)R(3) : UINT64_MAX - (uint64_t)R(3); x[1] = PN_EFD_NONBLOCK | (uint64_t)R(4); }
    if (strstr(name, "12EventFdWrite")) x[1] = R(9) ? (uint64_t)R(3) : UINT64_MAX - (uint64_t)R(3);
    if (strstr(name, "Fcntl") && x[1] == 4) x[2] |= 0x804;
    if (strstr(name, "Bind") || strstr(name, "Connect") || strstr(name, "SendTo")) {
        uint8_t to[16] = {16, R(9) ? 2 : (uint8_t)R(3), 0x17, (uint8_t)R(4), 127, 0, 0, R(9) ? 1 : 7}; int at = strstr(name, "SendTo") ? 4 : 1;
        memcpy(memory[at], to, 16); x[at + 1] = R(9) ? 16 : (uint64_t)R(20);
    }
    if (strstr(name, "Poll") || !strcmp(name, "poll")) {
        PnPollFd p[16]; for (int i = 0; i < 16; i++) p[i] = (PnPollFd){a_descriptor(), (int16_t)(R(3) ? 1 + 4 * R(2) : (int)rnd()), 0x55};
        memcpy(memory[0] + 4, p, sizeof p); x[0] = (uint64_t)(uintptr_t)memory[0] + 4; x[2] = R(12) ? (uint64_t)R(3) : (uint64_t)-1;
    }
    if (strstr(name, "Select")) {
        for (int i = 1; i < 4; i++) { uint64_t set[16] = {0}; if (!R(9)) set[R(16)] = rnd(); for (int k = R(4); k; k--) { int fd = R(5) ? PN_EFD_BASE + (R(2) ? PN_EFD_MAX : 0) + R(6) : 0x101 + 2 * R(3); set[fd / 64] |= 1ull << (fd % 64); } memcpy(memory[i], set, sizeof set); }
        int64_t tv[2] = {0, R(3000)}; memcpy(memory[4], tv, sizeof tv); x[0] = R(9) ? 1024 : (uint64_t)R(1100); if (R(12)) x[4] = (uint64_t)(uintptr_t)memory[4];
    }
}
static void every_hook(int rust, const void *a) {
    begin(rust, a);
    for (int step = 0; step < 20000; step++) {
        int k = R(old_count); const char *name = old_hooks[k].name; if (!strcmp(name, send_name)) continue;
        for (size_t i = 0; i < sizeof memory; i += 8) { uint64_t v = R(3) ? 0x5a5a5a5a5a5a5a5aull : (uint64_t)R(400); memcpy((uint8_t *)memory + i, &v, 8); }
        uint64_t x[8]; int here = !strncmp(name, "_ZN2nn3ldn", 10) || !strncmp(name, "_ZN2nn6socket", 13) || !strncmp(name, "nnsocket", 8);
        // every argument a place in the memory, null or a small number: as pointers where the name says so
        const char *sig = strrchr(name, 'E'); (void)sig;
        for (int i = 0; i < 8; i++) x[i] = !R(6) ? 0 : (uint64_t)(uintptr_t)memory[i];
        int numbers = 0;   // which arguments are numbers, by what the hook is
#define NUMBERS(prefix, mask) if (!strncmp(name, prefix, strlen(prefix))) numbers = mask
        NUMBERS("_ZN2nn6socket", 1); NUMBERS("_ZN2nn6socket6SocketEiii", 7); NUMBERS("_ZN2nn6socket4Bind", 5); NUMBERS("_ZN2nn6socket7Connect", 5); NUMBERS("_ZN2nn6socket6SendTo", 1 | 4 | 8 | 32); NUMBERS("_ZN2nn6socket8RecvFrom", 1 | 4 | 8);
        NUMBERS("_ZN2nn6socket4Recv", 1 | 4 | 8); NUMBERS("_ZN2nn6socket4Send", 1 | 4 | 8); NUMBERS("_ZN2nn6socket10GetSockOpt", 7); NUMBERS("_ZN2nn6socket10SetSockOpt", 7 | 16); NUMBERS("_ZN2nn6socket5Fcntl", 7); NUMBERS("_ZN2nn6socket5Ioctl", 3 | 8);
        NUMBERS("_ZN2nn6socket4Poll", 2 | 4); NUMBERS("_ZN2nn6socket8Shutdown", 3); NUMBERS("nnsocketShutdown", 3); NUMBERS("_ZN2nn6socket11GetAddrInfo", 0); NUMBERS("_ZN2nn6socket6SendToEiPKvmi", 1 | 4 | 8 | 32);
        NUMBERS("_ZN2nn3ldn4Scan", 4 | 16); NUMBERS("_ZN2nn3ldn11ScanPrivate", 4 | 16); NUMBERS("_ZN2nn3ldn20CreateNetworkPrivate", 16); NUMBERS("_ZN2nn3ldn7Connect", 8 | 16); NUMBERS("_ZN2nn3ldn14ConnectPrivate", 16 | 32);
        NUMBERS("_ZN2nn3ldn16SetAdvertise", 2); NUMBERS("_ZN2nn3ldn20AddAccept", 1); NUMBERS("_ZN2nn3ldn22SetStation", 1); NUMBERS("_ZN2nn3ldn6Reject", 1); NUMBERS("_ZN2nn3err9ShowErrorENS0_9ErrorCodeE", 1); NUMBERS("_ZN2nn3err23", 1);
        NUMBERS("_ZN2nn4nifm19SetLocal", 1); NUMBERS("_ZN2nn5album21GetShare", 2); NUMBERS("_ZN2nn3ngc15ProfanityFilter19", 4 | 16); NUMBERS("_ZN2nn3pdm30QueryApplicationPlayStatisticsEPNS0_25ApplicationPlayStatisticsERK", 8);
        NUMBERS("_ZN2nn3pdm30QueryApplicationPlayStatisticsEPNS0_25ApplicationPlayStatisticsEPK", 4);
        NUMBERS("_ZN2nn6socket6SocketENS0_", 7); NUMBERS("_ZN2nn6socket7EventFd", 3); NUMBERS("_ZN2nn6socket11EventFdRead", 1); NUMBERS("_ZN2nn6socket12EventFdWrite", 3); NUMBERS("_ZN2nn6socket6Listen", 3); NUMBERS("_ZN2nn6socket4Read", 5);
        NUMBERS("_ZN2nn6socket5Write", 5); NUMBERS("_ZN2nn6socket17Resolver", 0); NUMBERS("poll", 6); NUMBERS("nnsocketSocket", 7); NUMBERS("nnsocketBind", 5); NUMBERS("nnsocketConnect", 5); NUMBERS("nnsocketClose", 1); NUMBERS("nnsocketGetPeerName", 1);
        NUMBERS("nnsocketGetSockName", 1); NUMBERS("nnsocketGetSockOpt", 7); NUMBERS("nnsocketSetSockOpt", 7 | 16); NUMBERS("nnsocketFcntl", 7); NUMBERS("nnsocketPoll", 6); NUMBERS("nnsocketRecv", 1 | 4 | 8); NUMBERS("nnsocketSend", 1 | 4 | 8); NUMBERS("nnsocketSetLast", 1);
        for (int i = 0; i < 8; i++) if (numbers >> i & 1) x[i] = !strncmp(name, "_ZN2nn3err", 10) ? rnd() : i == 0 && here ? (uint64_t)a_descriptor() : (uint64_t)R(12);
        socket_arguments(name, x);
        // what a game passes and the old C trusts
        if (strstr(name, "GetIrCameraHandle") || strstr(name, "HasDone") || strstr(name, "GetEnvironmentIdentifier") || strstr(name, "CheckFriendListAvailability")) { x[0] = (uint64_t)(uintptr_t)memory[0]; x[1] = (uint64_t)(uintptr_t)memory[1]; }
        if (strstr(name, "GetSharePostedLastUrl") && !R(3)) x[1] = 0;
        TRACE("%s:", name); for (int i = 0; i < 6; i++) arg((void *)(uintptr_t)x[i]);
        int64_t r = ((int64_t (*)(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t))hook(name))(x[0], x[1], x[2], x[3], x[4], x[5], x[6], x[7]);
        if (strstr(name, "StrErr")) TRACE(" = %s\n", (const char *)(uintptr_t)r);
        else if (!old_hooks[k].nothing) TRACE(" = %x\n", (unsigned)r);
        TRACE("errno %d:", game_errno);
        for (int i = 0; i < 6; i++) { uint64_t h = 14695981039346656037ull; for (int j = 0; j < 0x200; j++) h = (h ^ memory[i][j]) * 1099511628211ull; TRACE(" %llx", (unsigned long long)h); }
        TRACE("\n");
    }
}
static void send(void *storage) {   // Send gives its answer in the caller's storage, whose address is in x8 on arm64; elsewhere the hook has it as its first argument
    void *entry = hook(send_name);
#ifdef __aarch64__
    register void *x8 __asm__("x8") = storage; register void *x9 __asm__("x9") = entry;
    __asm__ volatile("mov x0, xzr\n blr x9" : "+r"(x8), "+r"(x9) : : "x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x10", "x11", "x12", "x13", "x14", "x15", "x16", "x17", "x30",
                     "v0", "v1", "v2", "v3", "v4", "v5", "v6", "v7", "v16", "v17", "v18", "v19", "v20", "v21", "v22", "v23", "v24", "v25", "v26", "v27", "v28", "v29", "v30", "v31", "cc", "memory");
#else
    ((void (*)(void *))entry)(storage);
#endif
}
static void send_a_report(int rust, const void *a) {
    begin(rust, a);
    if (rust) send(memory[1]); else prepo_complete_send(memory[1]);
    no_context = 1; if (rust) send(memory[1]); else prepo_complete_send(memory[1]);
}
static void the_node_s(int rust, const void *a) {   // hle_coop.c's own functions, for the C and the launcher that ask
    begin(rust, a);
#define F(name) (rust ? name : old_##name)
    PnLocalRoomSnap s; char what[64] = "x"; const char *names[2] = {"a", "b"}; uint32_t ips[2] = {1, 2}; uint16_t ports[2] = {3, 4};
    for (int made = 0; made < 2; made++) {   // before and after something made the node
        TRACE("%d %d %x %d %d\n", F(dm_coop_node_made)() != NULL, F(dm_coop_room_snap)(NULL) + F(dm_coop_room_snap)((void *)memory), F(dm_coop_room_reject)(5), F(dm_coop_room_disc_set)((void *)memory, (void *)memory[1], (void *)memory[2], 2), F(dm_coop_active_play)());
        if (!made) TRACE("%d %d\n", F(dm_coop_has_node)(), F(dm_coop_node)() == the_node);
    }
    (void)s; (void)names; (void)ips; (void)ports;
    for (role = 0; role < 4; role++) for (state = 0; state < 7; state++) TRACE("%d ", F(dm_coop_active_play)());
    for (int e = 0; e < 80; e++) TRACE("%d ", F(dm_coop_ret)(-e));
    TRACE("%d %d %d %d\n", F(dm_coop_ret)(77), F(dm_coop_vfd)(0x101), F(dm_coop_vfd)(0xff), F(dm_coop_vfd)(0x102));
    static char calls[70][8]; for (int i = 0; i < 70; i++) snprintf(calls[i], 8, "call%d", i);
    for (int i = 0; i < 3000; i++) F(dm_coop_trace)(calls[R(70)], R(3) - 1);
    if (!the_node) return;
    F(dm_coop_set_event)(memory); hooks.on_state(hooks.user, 1); F(dm_coop_set_event)(NULL); hooks.on_state(hooks.user, 2); hooks.sleep_ns(hooks.user, 12345); TRACE("%s\n", hooks.build(hooks.user));
    static const char *const lines[] = {"mp: joining 192.168.1.20:47600", "[RED] host link up: 10.0.0.2:47600; relay 203.0.113.5", "node 1 joins as 169.254.61.2; on 127.0.0.1:47600 and 0.0.0.0", "build 4.0.1, 1.2.3.4.5, v1.2.3.4, 256.1.1.1, 1.2.3.4567", "said 172.16.0.1.", ""};
    for (size_t i = 0; i < sizeof lines / sizeof *lines; i++) hooks.log(hooks.user, lines[i]);
    for (int i = 0; i < 400; i++) { char line[48]; int n = R(47); for (int j = 0; j < n; j++) line[j] = "0123456789..... a"[R(17)]; line[n] = 0; hooks.log(hooks.user, line); }
    static const char *const mods[] = {NULL, "", "00f1e2d3c4b5a697", "0000000000000000", "f1e2d3c4b5a697", "00f1e2d3c4b5a6970", "00f1e2d3c4b5a69g", " 0f1e2d3c4b5a697", "0x f1e2d3c4b5a69", "FFFFFFFFFFFFFFFF"};
    for (size_t i = 0; i < sizeof mods / sizeof *mods; i++) { env("DM_COOP_MODS", mods[i]); for (size_t n = 0; n < 16; n += 5) { memset(what, 'x', sizeof what); uint64_t v = hooks.mods(hooks.user, what, n); TRACE("%llx %.20s ", (unsigned long long)v, what); } }
    env("DM_COOP_MODS", "00f1e2d3c4b5a697"); CHECK(hooks.mods(NULL, what, sizeof what) == 0x00f1e2d3c4b5a697ull && !strcmp(what, "DM_COOP_MODS"), "16 hex digits: the fingerprint");
}

int main(void) {
    static hle_force_ent both[127 + 101]; memcpy(both, pn_hle_offline_force, sizeof pn_hle_offline_force); memcpy(both + 127, pn_hle_net_force, sizeof pn_hle_net_force);
    same_table(both, sizeof both);
    static const setup ways[] = {{.says = "album::SaveScreenshot (no album)"}, {.coop = "off"}, {.coop = "0"}, {.coop = ""}, {.coop = "nonsense", .says = "[RED] coop: DM_COOP is set but not valid"}, {.coop = "auto", .says = "main build 0123456789ABCDEF\n"}, {.coop = "join:127.0.0.1", .says = "coop: h_nifm_Available -> 0x1\n"}, {.loopback = "1", .says = "socket: local UDP served inside the process"}, {.loopback = "1", .says = "eventfd: served by the host"}};
    for (size_t i = 0; i < sizeof ways / sizeof *ways; i++) {
        rng = 88172645463325252ull + i * 977; same_trace(ways[i].coop ? ways[i].coop : "unset", every_hook, &ways[i], ways[i].says ? ways[i].says : "", 0);
        same_trace("the node", the_node_s, &ways[i], ways[i].coop && !strcmp(ways[i].coop, "auto") ? "[dm] [RED] coop: host link up: <lan>:47600; relay <lan>\n" : "", 0);
    }
    same_trace("a report", send_a_report, &ways[0], "[dm] FATAL prepo: missing AsyncContext(Result) constructor", 1);
    return done("offline");
}
