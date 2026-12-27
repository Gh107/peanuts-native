// SPDX-License-Identifier: GPL-3.0-only
// Two builds of the co-op module in a whole internet play session on 127.0.0.1 (tests/test_coop_auth_old_c.py): one process hosts, the other joins with the
// room code, and game datagrams go to the host and back over UDP and over the control link. With -DOLD_COOP_AUTH this side has the old C's room code and
// authentication (old_coop_auth.h) in place of rt-horizon's.
//   talk host <room>          hosts on a free port, prints the port, sends every datagram back; ends after "bye"
//   talk join <port> <room>   exit code 0 when the session worked, 3 when the host was not found (a wrong code)
#include <assert.h>
#include <stdio.h>
#include "coop_int.h"

#ifdef OLD_COOP_AUTH
#include "old_coop_auth.h"
_Static_assert(sizeof(PnCoopHmac) == sizeof(old_chmac) && sizeof(PnCoopLink) == sizeof(old_link) && offsetof(PnCoopLink, uwin) == offsetof(old_link, uwin), "an old link lies in a new one's place");
int32_t cct_eq(const void *a, const void *b, size_t n) { return old_cct_eq(a, b, n); }
void cwipe(void *p, size_t n) { old_cwipe(p, n); }
int32_t coop_room_normalize(const char *text, char *out) { return old_coop_room_normalize(text, out); }
void coop_room_new(char *out, void (*random)(void *p, size_t n)) { old_coop_room_new(out, random); }
void coop_room_format(const char *norm, char *out) { old_coop_room_format(norm, out); }
void croom_keys(const char *norm, uint8_t *k_auth, uint8_t *room_id) { old_croom_keys(norm, k_auth, room_id); }
void cauth_proof(const uint8_t *k, int32_t host, const uint8_t *ns, const uint8_t *nh, const uint8_t *hello, size_t hn, uint8_t *out) { old_cauth_proof(k, host, ns, nh, hello, hn, out); }
void cauth_link_keys(PnCoopLink *link, const uint8_t *k, const uint8_t *ns, const uint8_t *nh, int32_t host) { old_cauth_link_keys((old_link *)link, k, ns, nh, host); }
void cauth_frame_tag(const PnCoopHmac *k, uint64_t seq, const uint8_t *head, const uint8_t *body, size_t n, uint8_t *tag) { old_cauth_frame_tag((const old_chmac *)k, seq, head, body, n, tag); }
void cauth_udp_tag(const PnCoopHmac *k, const uint8_t *packet, size_t n, uint8_t *tag) { old_cauth_udp_tag((const old_chmac *)k, packet, n, tag); }
int32_t cauth_replay_ok(uint64_t *max, uint64_t *window, uint64_t seq) { return old_cauth_replay_ok(max, window, seq); }
#endif

const char *pn_env_get(const char *name) { (void)name; return NULL; }   // the environment's own node is not made here
static void say(void *user, const char *line) { fprintf(stderr, "  %s: %s\n", (const char *)user, line); }
static void nap(void) { cplat_sleep_ns(5000000); }
static coop_node *node(const char *mode, const char *room) {
    char err[320] = ""; coop_cfg c;
    if (coop_cfg_parse_ex(&c, mode, mode[0] == 'h' ? "11111111111111112222222222222222" : "33333333333333334444444444444444", "1", room, NULL, err, sizeof err) != 1) { fprintf(stderr, "%s\n", err); exit(2); }
    c.discovery = 0; c.hooks.log = say; c.hooks.user = mode[0] == 'h' ? "host" : "station";
    coop_node *n = coop_create(&c);
    assert(n && coop_ldn_initialize(n) == 0);
    return n;
}
static int64_t get(coop_node *n, int s, void *b, size_t max, uint8_t *from) {   // a datagram, waited for up to 10 s
    int64_t r = -COOP_EAGAIN, end = cplat_now_ms() + 10000;
    while (r == -COOP_EAGAIN && cplat_now_ms() < end) { uint32_t fl = 16; r = coop_vnet_recvfrom(n, s, b, max, 0, from, &fl); if (r == -COOP_EAGAIN) nap(); }
    return r;
}
static uint8_t netcfg[0x20] = {[0x10] = 1, [0x12] = 8, [0x14] = 1}, sec[0x44] = {1, 0, 3, 0, 'k', 'e', 'y'}, user[0x30] = "player", b[2000], got[2000];

static int host(const char *room) {
    coop_node *n = node("host:0", room);
    assert(coop_ldn_open_ap(n) == 0 && coop_ldn_create_network(n, netcfg, sec, user) == 0);
    int s = coop_vnet_socket(n, 2, 2, 17); uint8_t at[16] = {16, 2, 0x13, 0x88}, from[16];
    assert(coop_vnet_bind(n, s, at, 16) == 0 && coop_vnet_fcntl(n, s, 4, 0x800) == 0);
    printf("%u\n", coop_port(n)); fflush(stdout);
    int64_t r;
    while ((r = get(n, s, b, sizeof b, from)) > 0 && !(r == 3 && !memcmp(b, "bye", 3))) assert(coop_vnet_sendto(n, s, b, (size_t)r, 0, from, 16) == r);
    fprintf(stderr, "  host: %llu links proven, %llu failed, %llu bad tags, %llu replays\n", (unsigned long long)n->auth_ok, (unsigned long long)n->auth_fail,
            (unsigned long long)n->bad_tag, (unsigned long long)n->replays);
    int ok = r == 3 && n->auth_ok == 1 && n->auth_fail >= 1 && !n->bad_tag && !n->replays && n->st_udp_rx && n->st_tcp_rx;
    coop_destroy(n);
    return !ok;
}
static int join(const char *port, const char *room) {
    char mode[40]; snprintf(mode, sizeof mode, "join:127.0.0.1:%s", port);
    coop_node *n = node(mode, room);
    static uint8_t info[0x480]; uint8_t filter[0x60] = {0}; int found = 0;
    assert(coop_ldn_open_station(n) == 0);
    for (int i = 0; i < 3 && !found && !n->auth_fail; i++) coop_ldn_scan(n, info, &found, 1, filter, 0);
    if (!found) { coop_destroy(n); return 3; }
    assert(coop_ldn_connect(n, info, sec, user, 1, 0) == 0);
    uint32_t ip = 0, mask = 0; coop_ldn_ipv4(n, &ip, &mask); ip = (ip & mask) | 1;   // the host is .1
    for (int i = 0; i < 1000 && !n->udp_ok; i++) nap();
    int s = coop_vnet_socket(n, 2, 2, 17), ok = n->udp_ok; uint8_t to[16] = {16, 2, 0x13, 0x88, (uint8_t)(ip >> 24), (uint8_t)(ip >> 16), (uint8_t)(ip >> 8), (uint8_t)ip};
    coop_vnet_fcntl(n, s, 4, 0x800);
    for (int i = 0; i < 200 && ok; i++) {   // every tenth is too big for UDP and takes the control link
        size_t k = i % 10 == 9 ? 1460 : 1 + (size_t)i * 5;
        for (size_t j = 0; j < k; j++) b[j] = (uint8_t)(i + j * 7);
        ok = coop_vnet_sendto(n, s, b, k, 0, to, 16) == (int64_t)k && get(n, s, got, sizeof got, NULL) == (int64_t)k && !memcmp(b, got, k);
        if (!ok) fprintf(stderr, "  station: datagram %d of %zu bytes did not come back\n", i, k);
    }
    fprintf(stderr, "  station: %llu over UDP, %llu over the link, %llu bad tags, %llu replays\n", (unsigned long long)n->st_udp_tx, (unsigned long long)n->st_tcp_tx,
            (unsigned long long)n->bad_tag, (unsigned long long)n->replays);
    ok = ok && n->auth_ok == 1 && !n->bad_tag && !n->replays && n->st_udp_tx >= 180 && n->st_tcp_tx >= 20;
    coop_vnet_sendto(n, s, "bye", 3, 0, to, 16);
    for (int i = 0; i < 40; i++) nap();
    coop_ldn_disconnect(n); coop_destroy(n);
    return !ok;
}
int main(int argc, char **argv) {
    if (argc == 3 && !strcmp(argv[1], "host")) return host(argv[2]);
    if (argc == 4 && !strcmp(argv[1], "join")) return join(argv[2], argv[3]);
    return 2;
}
