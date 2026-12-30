// SPDX-License-Identifier: GPL-3.0-only
// The rules of rt-multiplayer's local/ by the C names the archived co-op module calls. The crate has these names with the feature old-c only.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#define PN_LOCAL_NETINFO_LEN 1152
#define PN_LOCAL_NODES 8
#define PN_LOCAL_LDN_INVALID_STATE 16587
#define PN_LOCAL_LDN_DEVICE_DISABLED 11467
#define PN_LOCAL_LDN_INVALID_ARGUMENT 49355

#define CAUTH_TAG 16

#define CAUTH_NONCE 16

#define PN_VNET_FD_BASE 256

#define PN_VNET_FD_MAX 32

#define PN_VNET_DGRAM_MAX 4096

#define PN_VNET_QUEUE_MAX 256

#define PN_VNET_WAIT -1001

typedef struct PnCoopVnet PnCoopVnet;

typedef struct PnCoopHmac {
    uint64_t state[28];
} PnCoopHmac;

typedef struct PnCoopLink {
    struct PnCoopHmac tcp_tx;
    struct PnCoopHmac tcp_rx;
    struct PnCoopHmac udp_tx;
    struct PnCoopHmac udp_rx;
        int keyed;
        uint64_t seq_tx;
    uint64_t seq_rx;
        uint64_t useq_tx;
    uint64_t useq_max;
    uint64_t uwin;
} PnCoopLink;

typedef struct PnCoopDiscTxt {
    int proto;
    char build[17];
    uint64_t mods;
    uint32_t txt_ip;
    uint32_t txt_x[3];
    int txt_nx;
    int has_txt;
} PnCoopDiscTxt;

typedef struct PnCoopAddr {
    uint32_t ip;
    uint32_t mask;
    int is_public;
} PnCoopAddr;

typedef struct PnCoopCfgParsed {
    int role;
    int scope;
    uint32_t addr;
    uint16_t port;
    int discovery;
    uint8_t uid[16];
    uint8_t platform;
    int auth;
    char room[17];
    int room_new;
    uint32_t relay_ip;
    uint16_t relay_port;
} PnCoopCfgParsed;

typedef struct PnCoopLdnNode {
    int node;
    uint8_t platform;
    uint16_t lcv;
    uint8_t uid[16];
    uint8_t user[48];
} PnCoopLdnNode;

typedef struct PnCoopLdnHostInput {
    const uint8_t *netcfg;
    const uint8_t *session;
    const uint8_t *server_random;
    const uint8_t *adv;
    uint16_t advn;
    uint16_t sec_mode;
    int policy;
    uint32_t subnet;
    uint64_t challenge;
    const struct PnCoopLdnNode *nodes;
    size_t node_count;
} PnCoopLdnHostInput;

typedef struct PnCoopBucket {
    int64_t milli;
    int64_t last;
} PnCoopBucket;

typedef struct PnCoopFailIp {
    uint32_t ip;
    struct PnCoopBucket b;
} PnCoopFailIp;

typedef struct PnLocalRoomSnap {
        int ls;
        int reason;
        int self_node;
        int have;
        int browse;
        int role;
        uint16_t port;
        uint8_t info[PN_LOCAL_NETINFO_LEN];
} PnLocalRoomSnap;

typedef void (*PnCoopLog)(void *user, const char *line);

PnCoopVnet *pn_hz_vnet_new(PnCoopLog log_cb, void *log_user);

typedef struct PnCoopSendTarget {
    uint16_t src_port;
    uint16_t dst_port;
    uint32_t dst_ip;
} PnCoopSendTarget;

typedef struct PnCoopPollFd {
    int32_t fd;
    int16_t events;
    int16_t revents;
} PnCoopPollFd;

int cct_eq(const void *a,
           const void *b,
           size_t n);

void cwipe(void *p, size_t n);

int coop_room_normalize(const char *text,
                        char *out);

void coop_room_new(char *out, void (*random)(void *p, size_t n));

void coop_room_format(const char *norm, char *out);

void croom_keys(const char *norm, uint8_t *k_auth, uint8_t *room_id);

void cauth_proof(const uint8_t *k_auth,
                 int host,
                 const uint8_t *ns,
                 const uint8_t *nh,
                 const uint8_t *hello,
                 size_t hello_size,
                 uint8_t *out);

void cauth_link_keys(struct PnCoopLink *link,
                     const uint8_t *k_auth,
                     const uint8_t *ns,
                     const uint8_t *nh,
                     int host);

void cauth_frame_tag(const struct PnCoopHmac *k,
                     uint64_t seq,
                     const uint8_t *head,
                     const uint8_t *body,
                     size_t n,
                     uint8_t *tag);

void cauth_udp_tag(const struct PnCoopHmac *k,
                   const uint8_t *packet,
                   size_t n,
                   uint8_t *tag);

int cauth_replay_ok(uint64_t *max,
                    uint64_t *window,
                    uint64_t seq);

int pn_coop_disc_txt_parse(const uint8_t *txt,
                           size_t len,
                           struct PnCoopDiscTxt *out);

size_t pn_coop_disc_txt_put(uint8_t *out,
                            size_t cap,
                            size_t at,
                            const char *kv);

size_t pn_coop_disc_txt_make(uint8_t *out,
                             size_t cap,
                             int proto,
                             const char *build,
                             uint64_t mods,
                             const uint32_t *ip,
                             int nip);

int pn_coop_disc_host_addrs(const struct PnCoopAddr *mine,
                            int n,
                            uint32_t route,
                            uint32_t *out,
                            int max);

int pn_coop_disc_cand_addrs(uint32_t resp_ip,
                            const struct PnCoopDiscTxt *txt,
                            const struct PnCoopAddr *mine,
                            int nm,
                            uint32_t *out,
                            int max);

int pn_coop_disc_name_ok(const char *s, size_t max);

int pn_coop_disc_addr_list(char *out,
                           size_t cap,
                           const uint32_t *ip,
                           int n);

int pn_coop_ldn_addr4_class(uint32_t ip);

const char *pn_coop_ldn_addr4_vpn(uint32_t ip);

int pn_coop_ldn_addr6_class(const uint8_t *a);

int pn_coop_ldn_addr_allowed(int scope, int cls);

uint64_t pn_coop_ldn_sec_config_hash(const uint8_t *sec);

void pn_coop_ldn_node_mac(uint32_t subnet, const uint8_t *uid, int node, uint8_t *out_mac);

void pn_coop_ldn_name(char *out,
                      const uint8_t *p,
                      size_t n);

int pn_coop_ldn_parse_uid(const char *s, uint8_t *out);

int pn_coop_ldn_cfg_parse(struct PnCoopCfgParsed *out,
                          const char *coop,
                          const char *uid,
                          const char *internet,
                          const char *room,
                          const char *relay,
                          void (*random)(void*, size_t),
                          char *err,
                          size_t errn);

void pn_coop_ldn_host_rebuild(const struct PnCoopLdnHostInput *input,
                              uint8_t *out_info);

int pn_coop_ldn_info_sane(uint8_t *info,
                          char *why,
                          size_t wn);

int pn_coop_ldn_filter_match(const uint8_t *info,
                             const uint8_t *filter,
                             uint64_t lcid);

int pn_coop_mp_bucket_take(int64_t *milli,
                           int64_t *last,
                           int64_t now,
                           int64_t rate,
                           int64_t burst,
                           int64_t n);

int pn_coop_mp_fail_left(int64_t *milli,
                         int64_t *last,
                         int64_t now,
                         int64_t per_min);

size_t pn_coop_mp_fail_ip_slot(struct PnCoopFailIp *slots,
                               size_t count,
                               uint32_t ip);

void pn_coop_mp_ident_put(const char *build,
                          uint64_t mods,
                          uint8_t *out);

int pn_coop_mp_ident_get(const uint8_t *buf,
                         char *build_out,
                         uint64_t *mods_out);

int pn_coop_mp_udp_fits(int auth,
                        size_t blen,
                        int relay);

size_t pn_coop_mp_dg_build(uint32_t sip,
                           uint16_t sport,
                           uint32_t dip,
                           uint16_t dport,
                           const uint8_t *payload,
                           size_t len,
                           uint8_t *out,
                           size_t cap);

int pn_coop_mp_dg_parse(const uint8_t *buf,
                        size_t len,
                        uint32_t *src_ip,
                        uint32_t *dst_ip,
                        uint16_t *src_port,
                        uint16_t *dst_port);

size_t pn_coop_mp_frame_encode(struct PnCoopLink *link,
                               uint8_t msg_type,
                               const uint8_t *body,
                               size_t len,
                               uint8_t *out,
                               size_t cap);

int pn_coop_mp_frame_decode(struct PnCoopLink *link,
                            const uint8_t *rx,
                            size_t rx_len,
                            uint8_t *msg_type_out,
                            size_t *body_off_out,
                            size_t *body_len_out,
                            size_t *frame_len_out);

size_t pn_coop_mp_udp_encode(int auth,
                             struct PnCoopLink *link,
                             uint8_t msg_type,
                             uint64_t token,
                             uint8_t *buf,
                             size_t blen,
                             size_t cap);

int pn_coop_mp_udp_parse_v2(const uint8_t *buf,
                            size_t len,
                            uint8_t *msg_type_out,
                            uint64_t *token_out,
                            size_t *body_off_out,
                            size_t *body_len_out);

int pn_coop_mp_udp_parse_v3_hdr(const uint8_t *buf,
                                size_t len,
                                uint8_t *msg_type_out,
                                uint64_t *token_out,
                                uint64_t *seq_out,
                                size_t *body_off_out,
                                size_t *body_len_out);

int pn_coop_mp_udp_verify_v3(struct PnCoopLink *link, const uint8_t *buf, size_t len, uint64_t seq);

void pn_coop_mp_relay_hello(uint8_t kind,
                            const uint8_t *room,
                            uint32_t id,
                            uint32_t cookie,
                            int want_udp,
                            uint8_t *out);

void pn_coop_mp_relay_ping(uint8_t *out);

int pn_coop_mp_relay_parse_msg(const uint8_t *buf,
                               size_t len,
                               uint8_t *msg_type_out,
                               uint8_t *code_out,
                               uint32_t *arg_out,
                               uint32_t *cookie_out);

const char *pn_coop_mp_relay_err(int code);

void pn_coop_mp_x_bind_encode(uint64_t rtok, uint8_t *out);

size_t pn_coop_mp_x_data_encode(struct PnCoopLink *link,
                                uint64_t rtok,
                                uint64_t token,
                                uint8_t *dg_buf,
                                size_t blen,
                                uint8_t *out,
                                size_t cap);

int pn_coop_mp_x_parse(const uint8_t *buf,
                       size_t len,
                       uint8_t *msg_type_out,
                       uint8_t *flags_out,
                       uint64_t *rtok_out,
                       size_t *inner_off_out,
                       size_t *inner_len_out);

int64_t pn_coop_mp_x_next_bind_ms(int64_t now,
                                  int x_on,
                                  int64_t x_fast);

size_t pn_coop_mp_hello_encode(uint16_t proto,
                               uint8_t platform,
                               const uint8_t *uid,
                               int auth,
                               const uint8_t *nonce,
                               uint8_t *out);

void pn_coop_mp_welcome_encode(uint16_t proto,
                               uint16_t udp_port,
                               int full,
                               const char *build,
                               uint64_t mods,
                               uint8_t *out);

void pn_coop_mp_chal_encode(const uint8_t *nh, uint8_t *out);

int pn_coop_mp_info_lists(const uint8_t *info,
                          int node);

uint32_t pn_coop_mp_refuse_code(uint32_t r);

int pn_coop_mp_kick_reason(const uint8_t *buf,
                           size_t len);

int pn_coop_mp_peer_compat(const char *local_build,
                           uint64_t local_mods,
                           const char *peer_build,
                           uint64_t peer_mods);

int pn_coop_mp_accept_slot(const int *states,
                           const int *nodes,
                           const uint32_t *peer_ips,
                           const int *relays,
                           const int64_t *opened,
                           size_t count,
                           uint32_t incoming_ip,
                           int can_evict,
                           int *pending_out,
                           int *evict_out);

int64_t pn_coop_mp_dial_backoff_ms(int fails, int is_cfg);

void pn_coop_mp_ipstr(uint32_t ip,
                      char *out);

void pn_coop_mp_peer_tag(uint32_t ip,
                         uint16_t port,
                         const char *name,
                         char *out,
                         size_t cap);

struct PnCoopVnet *pn_hz_vnet_new(PnCoopLog log_cb, void *log_user);

void pn_hz_vnet_free(struct PnCoopVnet *v);

int32_t pn_hz_vnet_is(const struct PnCoopVnet *v, int32_t fd);

int32_t pn_hz_vnet_socket(struct PnCoopVnet *v,
                          bool ldn_active,
                          int32_t family,
                          int32_t sock_type,
                          int32_t proto);

int32_t pn_hz_vnet_bind(struct PnCoopVnet *v,
                        int32_t fd,
                        const void *sa,
                        uint32_t len,
                        uint32_t subnet,
                        uint32_t own_ip);

int32_t pn_hz_vnet_close(struct PnCoopVnet *v, int32_t fd);

int32_t pn_hz_vnet_setsockopt(struct PnCoopVnet *v,
                              int32_t fd,
                              int32_t level,
                              int32_t opt,
                              const void *val,
                              uint32_t len);

int32_t pn_hz_vnet_getsockopt(const struct PnCoopVnet *v,
                              int32_t fd,
                              int32_t level,
                              int32_t opt,
                              void *val,
                              uint32_t *len);

int32_t pn_hz_vnet_getsockname(const struct PnCoopVnet *v, int32_t fd, void *sa, uint32_t *len);

int32_t pn_hz_vnet_fcntl(struct PnCoopVnet *v,
                         int32_t fd,
                         int32_t cmd,
                         int32_t val);

int32_t pn_hz_vnet_connect(struct PnCoopVnet *v, int32_t fd, const void *sa, uint32_t len);

int32_t pn_hz_vnet_getpeername(const struct PnCoopVnet *v, int32_t fd, void *sa, uint32_t *len);

int32_t pn_hz_vnet_ioctl(struct PnCoopVnet *v, int32_t fd, uint32_t request, void *data);

int64_t pn_hz_vnet_sendto_prep(struct PnCoopVnet *v,
                               int32_t fd,
                               bool ldn_ready,
                               uint32_t subnet,
                               const void *buf,
                               uint64_t len,
                               const void *sa,
                               uint32_t salen,
                               struct PnCoopSendTarget *out_target);

int64_t pn_hz_vnet_recvfrom_try(struct PnCoopVnet *v,
                                int32_t fd,
                                bool io_on,
                                void *buf,
                                uint64_t len,
                                int32_t flags,
                                void *sa,
                                uint32_t *salen,
                                int64_t *out_rcvtimeo_ms);

int32_t pn_hz_vnet_poll_once(const struct PnCoopVnet *v,
                             struct PnCoopPollFd *fds,
                             uint64_t nfds);

int32_t pn_hz_vnet_select_once(const struct PnCoopVnet *v,
                               int32_t nfds,
                               const uint64_t *rd_in,
                               const uint64_t *wr_in,
                               const uint64_t *ex_in,
                               uint64_t *rd_out,
                               uint64_t *wr_out,
                               uint64_t *ex_out);

void pn_hz_vnet_deliver(struct PnCoopVnet *v,
                        uint32_t src_ip,
                        uint16_t src_port,
                        uint32_t dst_ip,
                        uint16_t dst_port,
                        const uint8_t *data,
                        size_t len);
