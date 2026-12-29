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
#include "old_coop_mpnet.h"
_Static_assert(sizeof(PnCoopHmac) == sizeof(old_chmac) && sizeof(PnCoopLink) == sizeof(old_link) && offsetof(PnCoopLink, uwin) == offsetof(old_link, uwin), "an old link lies in a new one's place");
_Static_assert(sizeof(PnCoopBucket) == sizeof(old_mp_bucket) && sizeof(PnCoopFailIp) == sizeof(old_mp_fail_ip) && offsetof(PnCoopFailIp, b) == offsetof(old_mp_fail_ip, b), "an old fail_ip lies in a new one's place");
#include "old_coop_disc.h"
_Static_assert(sizeof(PnCoopAddr) == sizeof(old_caddr) && offsetof(PnCoopAddr, ip) == offsetof(old_caddr, ip) &&
               offsetof(PnCoopAddr, mask) == offsetof(old_caddr, mask) && offsetof(PnCoopAddr, is_public) == offsetof(old_caddr, is_public),
               "PnCoopAddr layout matches old_caddr");
_Static_assert(sizeof(PnCoopDiscTxt) == sizeof(old_cdisc_txt) && offsetof(PnCoopDiscTxt, proto) == offsetof(old_cdisc_txt, proto) &&
               offsetof(PnCoopDiscTxt, build) == offsetof(old_cdisc_txt, build) && offsetof(PnCoopDiscTxt, mods) == offsetof(old_cdisc_txt, mods) &&
               offsetof(PnCoopDiscTxt, txt_ip) == offsetof(old_cdisc_txt, txt_ip) && offsetof(PnCoopDiscTxt, txt_x) == offsetof(old_cdisc_txt, txt_x) &&
               offsetof(PnCoopDiscTxt, txt_nx) == offsetof(old_cdisc_txt, txt_nx) && offsetof(PnCoopDiscTxt, has_txt) == offsetof(old_cdisc_txt, has_txt),
               "PnCoopDiscTxt layout matches old_cdisc_txt");
#include "old_coop_ldn.h"
_Static_assert(sizeof(PnCoopCfgParsed) == sizeof(old_coop_cfg_parsed) && offsetof(PnCoopCfgParsed, relay_port) == offsetof(old_coop_cfg_parsed, relay_port), "old_coop_cfg_parsed layout");
_Static_assert(sizeof(PnCoopLdnNode) == sizeof(old_coop_ldn_node) && offsetof(PnCoopLdnNode, user) == offsetof(old_coop_ldn_node, user), "old_coop_ldn_node layout");
_Static_assert(sizeof(PnCoopLdnHostInput) == sizeof(old_coop_ldn_host_input) && offsetof(PnCoopLdnHostInput, node_count) == offsetof(old_coop_ldn_host_input, node_count), "old_coop_ldn_host_input layout");
#include "old_coop_vnet.h"
_Static_assert(sizeof(PnCoopPollFd) == sizeof(old_vnet_pollfd) &&
               offsetof(PnCoopPollFd, fd) == offsetof(old_vnet_pollfd, fd) &&
               offsetof(PnCoopPollFd, events) == offsetof(old_vnet_pollfd, events) &&
               offsetof(PnCoopPollFd, revents) == offsetof(old_vnet_pollfd, revents),
               "PnCoopPollFd layout matches old_vnet_pollfd");
_Static_assert(sizeof(PnCoopSendTarget) == sizeof(old_vnet_send_target) &&
               offsetof(PnCoopSendTarget, src_port) == offsetof(old_vnet_send_target, src_port) &&
               offsetof(PnCoopSendTarget, dst_port) == offsetof(old_vnet_send_target, dst_port) &&
               offsetof(PnCoopSendTarget, dst_ip) == offsetof(old_vnet_send_target, dst_ip),
               "PnCoopSendTarget layout matches old_vnet_send_target");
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
int pn_coop_mp_bucket_take(int64_t *milli, int64_t *last, int64_t now, int64_t rate, int64_t burst, int64_t n) { return old_coop_mp_bucket_take(milli, last, now, rate, burst, n); }
int pn_coop_mp_fail_left(int64_t *milli, int64_t *last, int64_t now, int64_t per_min) { return old_coop_mp_fail_left(milli, last, now, per_min); }
size_t pn_coop_mp_fail_ip_slot(struct PnCoopFailIp *slots, size_t count, uint32_t ip) { return old_coop_mp_fail_ip_slot((old_mp_fail_ip *)slots, count, ip); }
void pn_coop_mp_ident_put(const char *build, uint64_t mods, uint8_t *out) { old_coop_mp_ident_put(build, mods, out); }
int pn_coop_mp_ident_get(const uint8_t *buf, char *build_out, uint64_t *mods_out) { return old_coop_mp_ident_get(buf, build_out, mods_out); }
int pn_coop_mp_udp_fits(int auth, size_t blen, int relay) { return old_coop_mp_udp_fits(auth, blen, relay); }
size_t pn_coop_mp_dg_build(uint32_t sip, uint16_t sport, uint32_t dip, uint16_t dport, const uint8_t *payload, size_t len, uint8_t *out, size_t cap) { return old_coop_mp_dg_build(sip, sport, dip, dport, payload, len, out, cap); }
int pn_coop_mp_dg_parse(const uint8_t *buf, size_t len, uint32_t *src_ip, uint32_t *dst_ip, uint16_t *src_port, uint16_t *dst_port) { return old_coop_mp_dg_parse(buf, len, src_ip, dst_ip, src_port, dst_port); }
size_t pn_coop_mp_frame_encode(struct PnCoopLink *link, uint8_t msg_type, const uint8_t *body, size_t len, uint8_t *out, size_t cap) { return old_coop_mp_frame_encode((old_link *)link, msg_type, body, len, out, cap); }
int pn_coop_mp_frame_decode(struct PnCoopLink *link, const uint8_t *rx, size_t rx_len, uint8_t *msg_type_out, size_t *body_off_out, size_t *body_len_out, size_t *frame_len_out) { return old_coop_mp_frame_decode((old_link *)link, rx, rx_len, msg_type_out, body_off_out, body_len_out, frame_len_out); }
size_t pn_coop_mp_udp_encode(int auth, struct PnCoopLink *link, uint8_t msg_type, uint64_t token, uint8_t *buf, size_t blen, size_t cap) { return old_coop_mp_udp_encode(auth, (old_link *)link, msg_type, token, buf, blen, cap); }
int pn_coop_mp_udp_parse_v2(const uint8_t *buf, size_t len, uint8_t *msg_type_out, uint64_t *token_out, size_t *body_off_out, size_t *body_len_out) { return old_coop_mp_udp_parse_v2(buf, len, msg_type_out, token_out, body_off_out, body_len_out); }
int pn_coop_mp_udp_parse_v3_hdr(const uint8_t *buf, size_t len, uint8_t *msg_type_out, uint64_t *token_out, uint64_t *seq_out, size_t *body_off_out, size_t *body_len_out) { return old_coop_mp_udp_parse_v3_hdr(buf, len, msg_type_out, token_out, seq_out, body_off_out, body_len_out); }
int pn_coop_mp_udp_verify_v3(struct PnCoopLink *link, const uint8_t *buf, size_t len, uint64_t seq) { return old_coop_mp_udp_verify_v3((old_link *)link, buf, len, seq); }
void pn_coop_mp_relay_hello(uint8_t kind, const uint8_t *room, uint32_t id, uint32_t cookie, int want_udp, uint8_t *out) { old_coop_mp_relay_hello(kind, room, id, cookie, want_udp, out); }
void pn_coop_mp_relay_ping(uint8_t *out) { old_coop_mp_relay_ping(out); }
int pn_coop_mp_relay_parse_msg(const uint8_t *buf, size_t len, uint8_t *msg_type_out, uint8_t *code_out, uint32_t *arg_out, uint32_t *cookie_out) { return old_coop_mp_relay_parse_msg(buf, len, msg_type_out, code_out, arg_out, cookie_out); }
const char *pn_coop_mp_relay_err(int code) { return old_coop_mp_relay_err(code); }
void pn_coop_mp_x_bind_encode(uint64_t rtok, uint8_t *out) { old_coop_mp_x_bind_encode(rtok, out); }
size_t pn_coop_mp_x_data_encode(struct PnCoopLink *link, uint64_t rtok, uint64_t token, uint8_t *dg_buf, size_t blen, uint8_t *out, size_t cap) { return old_coop_mp_x_data_encode((old_link *)link, rtok, token, dg_buf, blen, out, cap); }
int pn_coop_mp_x_parse(const uint8_t *buf, size_t len, uint8_t *msg_type_out, uint8_t *flags_out, uint64_t *rtok_out, size_t *inner_off_out, size_t *inner_len_out) { return old_coop_mp_x_parse(buf, len, msg_type_out, flags_out, rtok_out, inner_off_out, inner_len_out); }
int64_t pn_coop_mp_x_next_bind_ms(int64_t now, int x_on, int64_t x_fast) { return old_coop_mp_x_next_bind_ms(now, x_on, x_fast); }
size_t pn_coop_mp_hello_encode(uint16_t proto, uint8_t platform, const uint8_t *uid, int auth, const uint8_t *nonce, uint8_t *out) { return old_coop_mp_hello_encode(proto, platform, uid, auth, nonce, out); }
void pn_coop_mp_welcome_encode(uint16_t proto, uint16_t udp_port, int full, const char *build, uint64_t mods, uint8_t *out) { old_coop_mp_welcome_encode(proto, udp_port, full, build, mods, out); }
void pn_coop_mp_chal_encode(const uint8_t *nh, uint8_t *out) { old_coop_mp_chal_encode(nh, out); }
int pn_coop_mp_info_lists(const uint8_t *info, int node) { return old_coop_mp_info_lists(info, node); }
uint32_t pn_coop_mp_refuse_code(uint32_t r) { return old_coop_mp_refuse_code(r); }
int pn_coop_mp_kick_reason(const uint8_t *buf, size_t len) { return old_coop_mp_kick_reason(buf, len); }
int pn_coop_mp_peer_compat(const char *local_build, uint64_t local_mods, const char *peer_build, uint64_t peer_mods) { return old_coop_mp_peer_compat(local_build, local_mods, peer_build, peer_mods); }
int pn_coop_mp_accept_slot(const int *states, const int *nodes, const uint32_t *peer_ips, const int *relays, const int64_t *opened, size_t count, uint32_t incoming_ip, int can_evict, int *pending_out, int *evict_out) { return old_coop_mp_accept_slot(states, nodes, peer_ips, relays, opened, count, incoming_ip, can_evict, pending_out, evict_out); }
int64_t pn_coop_mp_dial_backoff_ms(int fails, int is_cfg) { return old_coop_mp_dial_backoff_ms(fails, is_cfg); }
void pn_coop_mp_ipstr(uint32_t ip, char *out) { old_coop_mp_ipstr(ip, out); }
void pn_coop_mp_peer_tag(uint32_t ip, uint16_t port, const char *name, char *out, size_t cap) { old_coop_mp_peer_tag(ip, port, name, out, cap); }
int pn_coop_disc_txt_parse(const uint8_t *txt, size_t len, PnCoopDiscTxt *out) { return old_cdisc_txt_parse(txt, len, (old_cdisc_txt *)out); }
size_t pn_coop_disc_txt_put(uint8_t *out, size_t cap, size_t at, const char *kv) { return old_txt_put(out, cap, at, kv); }
size_t pn_coop_disc_txt_make(uint8_t *out, size_t cap, int proto, const char *build, uint64_t mods, const uint32_t *ip, int nip) { return old_cdisc_txt_make(out, cap, proto, build, mods, ip, nip); }
int pn_coop_disc_host_addrs(const PnCoopAddr *mine, int n, uint32_t route, uint32_t *out, int max) { return old_cdisc_host_addrs((const old_caddr *)mine, n, route, out, max); }
int pn_coop_disc_cand_addrs(uint32_t resp_ip, const PnCoopDiscTxt *txt, const PnCoopAddr *mine, int nm, uint32_t *out, int max) { return old_cdisc_cand_addrs(resp_ip, (const old_cdisc_txt *)txt, (const old_caddr *)mine, nm, out, max); }
int pn_coop_disc_name_ok(const char *s, size_t max) { return old_cdisc_name_ok(s, max); }
int pn_coop_disc_addr_list(char *out, size_t cap, const uint32_t *ip, int n) { return old_addr_list(out, cap, ip, n); }
int pn_coop_ldn_addr4_class(uint32_t ip) { return old_coop_addr4_class(ip); }
const char *pn_coop_ldn_addr4_vpn(uint32_t ip) { return old_coop_addr4_vpn(ip); }
int pn_coop_ldn_addr6_class(const uint8_t *a) { return old_coop_addr6_class(a); }
int pn_coop_ldn_addr_allowed(int scope, int cls) { return old_coop_addr_allowed(scope, cls); }
uint64_t pn_coop_ldn_sec_config_hash(const uint8_t *sec) { return old_sec_config_hash(sec); }
void pn_coop_ldn_node_mac(uint32_t subnet, const uint8_t *uid, int node, uint8_t *out_mac) { old_node_mac(subnet, uid, node, out_mac); }
void pn_coop_ldn_name(char *out, const uint8_t *p, size_t n) { old_cldn_name(out, p, n); }
int pn_coop_ldn_parse_uid(const char *s, uint8_t *out) { return old_parse_uid(s, out); }
int pn_coop_ldn_cfg_parse(PnCoopCfgParsed *out, const char *coop, const char *uid, const char *internet, const char *room, const char *relay, void (*random)(void *, size_t), char *err, size_t errn) {
    return old_coop_cfg_parse_ex((old_coop_cfg_parsed *)out, coop, uid, internet, room, relay, random, err, errn);
}
void pn_coop_ldn_host_rebuild(const PnCoopLdnHostInput *input, uint8_t *out_info) {
    old_cldn_host_rebuild((const old_coop_ldn_host_input *)input, out_info);
}
int pn_coop_ldn_info_sane(uint8_t *info, char *why, size_t wn) { return old_cldn_info_sane(info, why, wn); }
int pn_coop_ldn_filter_match(const uint8_t *info, const uint8_t *filter, uint64_t lcid) { return old_filter_match(info, filter, lcid); }
struct PnCoopVnet *pn_hz_vnet_new(PnCoopLog log_cb, void *log_user) { return (struct PnCoopVnet *)old_vnet_new(log_cb, log_user); }
void pn_hz_vnet_free(struct PnCoopVnet *v) { old_vnet_free((old_vnet *)v); }
int32_t pn_hz_vnet_is(const struct PnCoopVnet *v, int32_t fd) { return old_vnet_is((const old_vnet *)v, fd); }
int32_t pn_hz_vnet_socket(struct PnCoopVnet *v, bool ldn_active, int32_t family, int32_t sock_type, int32_t proto) { return old_vnet_socket((old_vnet *)v, ldn_active, family, sock_type, proto); }
int32_t pn_hz_vnet_bind(struct PnCoopVnet *v, int32_t fd, const void *sa, uint32_t len, uint32_t subnet, uint32_t own_ip) { return old_vnet_bind((old_vnet *)v, fd, sa, len, subnet, own_ip); }
int32_t pn_hz_vnet_close(struct PnCoopVnet *v, int32_t fd) { return old_vnet_close((old_vnet *)v, fd); }
int32_t pn_hz_vnet_setsockopt(struct PnCoopVnet *v, int32_t fd, int32_t level, int32_t opt, const void *val, uint32_t len) { return old_vnet_setsockopt((old_vnet *)v, fd, level, opt, val, len); }
int32_t pn_hz_vnet_getsockopt(const struct PnCoopVnet *v, int32_t fd, int32_t level, int32_t opt, void *val, uint32_t *len) { return old_vnet_getsockopt((const old_vnet *)v, fd, level, opt, val, len); }
int32_t pn_hz_vnet_getsockname(const struct PnCoopVnet *v, int32_t fd, void *sa, uint32_t *len) { return old_vnet_getsockname((const old_vnet *)v, fd, sa, len); }
int32_t pn_hz_vnet_fcntl(struct PnCoopVnet *v, int32_t fd, int32_t cmd, int32_t val) { return old_vnet_fcntl((old_vnet *)v, fd, cmd, val); }
int32_t pn_hz_vnet_connect(struct PnCoopVnet *v, int32_t fd, const void *sa, uint32_t len) { return old_vnet_connect((old_vnet *)v, fd, sa, len); }
int32_t pn_hz_vnet_getpeername(const struct PnCoopVnet *v, int32_t fd, void *sa, uint32_t *len) { return old_vnet_getpeername((const old_vnet *)v, fd, sa, len); }
int32_t pn_hz_vnet_ioctl(struct PnCoopVnet *v, int32_t fd, uint32_t request, void *data) { return old_vnet_ioctl((old_vnet *)v, fd, request, data); }
int64_t pn_hz_vnet_sendto_prep(struct PnCoopVnet *v, int32_t fd, bool ldn_ready, uint32_t subnet, const void *buf, uint64_t len, const void *sa, uint32_t salen, struct PnCoopSendTarget *out_target) {
    return old_vnet_sendto_prep((old_vnet *)v, fd, ldn_ready, subnet, buf, len, sa, salen, (old_vnet_send_target *)out_target);
}
int64_t pn_hz_vnet_recvfrom_try(struct PnCoopVnet *v, int32_t fd, bool io_on, void *buf, uint64_t len, int32_t flags, void *sa, uint32_t *salen, int64_t *out_rcvtimeo_ms) {
    return old_vnet_recvfrom_try((old_vnet *)v, fd, io_on, buf, len, flags, sa, salen, out_rcvtimeo_ms);
}
int32_t pn_hz_vnet_poll_once(const struct PnCoopVnet *v, struct PnCoopPollFd *fds, uint64_t nfds) {
    return old_vnet_poll_once((const old_vnet *)v, (old_vnet_pollfd *)fds, nfds);
}
int32_t pn_hz_vnet_select_once(const struct PnCoopVnet *v, int32_t nfds, const uint64_t *rd_in, const uint64_t *wr_in, const uint64_t *ex_in, uint64_t *rd_out, uint64_t *wr_out, uint64_t *ex_out) {
    return old_vnet_select_once((const old_vnet *)v, nfds, rd_in, wr_in, ex_in, rd_out, wr_out, ex_out);
}
void pn_hz_vnet_deliver(struct PnCoopVnet *v, uint32_t src_ip, uint16_t src_port, uint32_t dst_ip, uint16_t dst_port, const uint8_t *data, size_t len) {
    old_vnet_deliver((old_vnet *)v, src_ip, src_port, dst_ip, dst_port, data, len);
}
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
