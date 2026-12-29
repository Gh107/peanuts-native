// SPDX-License-Identifier: GPL-3.0-only
// Pure wire framing, validation, rate-limiting, and slot/backoff helpers from engine/peanuts/coop/coop_mpnet.c
// (pokopia-native, MIT: engine/peanuts/coop/LICENSE), snapshotted for compare_coop_mpnet.c and talk_coop_auth.c.
// Not built into any host. Every symbol has old_coop_mp_ in front.
#pragma once
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "old_coop_auth.h"

#define OLD_COOP_DGRAM_MAX 4096u
#define OLD_LDN_NODES 8
#define OLD_MP_MAGIC 0x31504350u
#define OLD_MP_UMAGIC 0x31554350u
#define OLD_MP_UMAGIC3 0x33554350u
#define OLD_MP_PROTO_INET 3u
#define OLD_MP_FRAME_MAX 0x4000u
#define OLD_MP_UDP_HDR 16u
#define OLD_MP_UDP_HDR3 24u
#define OLD_MP_DG_HDR 12u
#define OLD_MP_HELLO_LEN 23u
#define OLD_MP_HELLO3_LEN 39u
#define OLD_MP_WELCOME_LEN 32u
#define OLD_MP_CHAL_LEN 22u
#define OLD_MP_UDP_SAFE_MAX 1200u
#define OLD_MP_U_DGRAM 3u
#define OLD_MP_TAG 16u
#define OLD_MP_NONCE 16u

#define OLD_RLY_MAGIC 0x31524B50u
#define OLD_RLY_HELLO_LEN 32u
#define OLD_RLY_MSG_LEN 16u
#define OLD_RLY_PING 6u
#define OLD_RLY_E_NOROOM 1
#define OLD_RLY_E_TAKEN 2
#define OLD_RLY_E_FULL 3
#define OLD_RLY_E_LIMIT 4
#define OLD_RLY_E_TIMEOUT 5
#define OLD_RLY_E_EXPIRED 7

#define OLD_RLY_X_UDP 0xC5u
#define OLD_RLY_X_UMAGIC 0x31555250u
#define OLD_RLY_X_HDR 16u
#define OLD_RLY_XU_BIND 1u
#define OLD_RLY_XU_DATA 3u

#define OLD_CONN_FREE 0
#define OLD_CONN_HELLO 3
#define OLD_CONN_AUTH 4
#define OLD_CONN_READY 5

#define OLD_DIAL_RETRY_MS 500
#define OLD_DIAL_BACKOFF_MS 5000

#define OLD_LDN_INVALID_STATE 0x40CBu
#define OLD_LDN_CONNECT_NOT_FOUND 0x82CBu
#define OLD_LDN_CONNECT_REJECTED 0x86CBu
#define OLD_LDN_VERSION_TOO_LOW 0xE2CBu
#define OLD_LDN_VERSION_TOO_HIGH 0xE4CBu
#define OLD_LDN_TOO_MANY_PLAYERS 0x120CBu

#define OLD_DR_BY_USER 1
#define OLD_DR_DESTROYED_BY_USER 3
#define OLD_DR_SIGNAL_LOST 6

typedef struct {
    int64_t milli;
    int64_t last;
} old_mp_bucket;

typedef struct {
    uint32_t ip;
    old_mp_bucket b;
} old_mp_fail_ip;

static inline void old_mp_put16(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)v;
    p[1] = (uint8_t)(v >> 8);
}

static inline void old_mp_put32(uint8_t *p, uint32_t v) {
    old_mp_put16(p, v);
    old_mp_put16(p + 2, v >> 16);
}

static inline void old_mp_put64(uint8_t *p, uint64_t v) {
    old_mp_put32(p, (uint32_t)v);
    old_mp_put32(p + 4, (uint32_t)(v >> 32));
}

static inline uint16_t old_mp_get16(const uint8_t *p) {
    return (uint16_t)((uint32_t)p[0] | ((uint32_t)p[1] << 8));
}

static inline uint32_t old_mp_get32(const uint8_t *p) {
    return (uint32_t)old_mp_get16(p) | ((uint32_t)old_mp_get16(p + 2) << 16);
}

static inline uint64_t old_mp_get64(const uint8_t *p) {
    return (uint64_t)old_mp_get32(p) | ((uint64_t)old_mp_get32(p + 4) << 32);
}

static int old_coop_mp_bucket_take(int64_t *milli, int64_t *last, int64_t now, int64_t rate, int64_t burst, int64_t n) {
    if (!milli || !last) {
        return 0;
    }
    if (!*last) {
        *last = now;
        *milli = burst * 1000;
    }
    *milli += (now - *last) * rate;
    *last = now;
    if (*milli > burst * 1000) {
        *milli = burst * 1000;
    }
    if (*milli < n * 1000) {
        return 0;
    }
    *milli -= n * 1000;
    return 1;
}

static int old_coop_mp_fail_left(int64_t *milli, int64_t *last, int64_t now, int64_t per_min) {
    if (!milli || !last) {
        return 0;
    }
    if (!*last) {
        *last = now;
        *milli = per_min * 1000;
    }
    int64_t add = (now - *last) * per_min / 60;
    if (add > 0) {
        *milli += add;
        *last = now;
        if (*milli > per_min * 1000) {
            *milli = per_min * 1000;
        }
    }
    return *milli >= 1000;
}

static size_t old_coop_mp_fail_ip_slot(old_mp_fail_ip *slots, size_t count, uint32_t ip) {
    if (!slots || !count) {
        return 0;
    }
    size_t k = 0;
    for (size_t i = 0; i < count; i++) {
        if (slots[i].ip == ip) {
            return i;
        }
        if (slots[i].b.last < slots[k].b.last) {
            k = i;
        }
    }
    slots[k].ip = ip;
    memset(&slots[k].b, 0, sizeof slots[k].b);
    return k;
}

static void old_coop_mp_ident_put(const char *build, uint64_t mods, uint8_t *out) {
    if (!out) {
        return;
    }
    memset(out, 0, 16);
    if (build) {
        size_t n = strlen(build);
        if (n > 16) {
            n = 16;
        }
        memcpy(out, build, n);
    }
    old_mp_put64(out + 16, mods);
}

static int old_coop_mp_ident_get(const uint8_t *buf, char *build_out, uint64_t *mods_out) {
    if (!buf || !build_out || !mods_out) {
        return 0;
    }
    int zero = 1;
    for (int i = 0; i < 16; i++) {
        zero &= (buf[i] == 0);
    }
    if (zero) {
        build_out[0] = 0;
    } else {
        for (int i = 0; i < 16; i++) {
            if (!((buf[i] >= '0' && buf[i] <= '9') || (buf[i] >= 'a' && buf[i] <= 'f'))) {
                return 0;
            }
        }
        memcpy(build_out, buf, 16);
        build_out[16] = 0;
    }
    *mods_out = old_mp_get64(buf + 16);
    return 1;
}

static int old_coop_mp_udp_fits(int auth, size_t blen, int relay) {
    size_t hdr = relay ? (OLD_RLY_X_HDR + OLD_MP_UDP_HDR3 + OLD_MP_TAG)
                       : (auth ? (OLD_MP_UDP_HDR3 + OLD_MP_TAG) : OLD_MP_UDP_HDR);
    return blen <= OLD_MP_UDP_SAFE_MAX && hdr + blen <= OLD_MP_UDP_SAFE_MAX;
}

static size_t old_coop_mp_dg_build(uint32_t sip, uint16_t sport, uint32_t dip, uint16_t dport,
                                   const uint8_t *payload, size_t len, uint8_t *out, size_t cap) {
    if (!out || (len && !payload) || len > cap || OLD_MP_DG_HDR > cap - len) {
        return 0;
    }
    old_mp_put32(out, sip);
    old_mp_put32(out + 4, dip);
    old_mp_put16(out + 8, sport);
    old_mp_put16(out + 10, dport);
    if (len) {
        memcpy(out + OLD_MP_DG_HDR, payload, len);
    }
    return OLD_MP_DG_HDR + len;
}

static int old_coop_mp_dg_parse(const uint8_t *buf, size_t len, uint32_t *src_ip, uint32_t *dst_ip,
                                uint16_t *src_port, uint16_t *dst_port) {
    if (!buf || len < OLD_MP_DG_HDR || len - OLD_MP_DG_HDR > OLD_COOP_DGRAM_MAX) {
        return 0;
    }
    if (src_ip) {
        *src_ip = old_mp_get32(buf);
    }
    if (dst_ip) {
        *dst_ip = old_mp_get32(buf + 4);
    }
    if (src_port) {
        *src_port = old_mp_get16(buf + 8);
    }
    if (dst_port) {
        *dst_port = old_mp_get16(buf + 10);
    }
    return 1;
}

static size_t old_coop_mp_frame_encode(old_link *link, uint8_t msg_type, const uint8_t *body,
                                       size_t len, uint8_t *out, size_t cap) {
    if (!out || (len && !body)) {
        return 0;
    }
    int keyed = link && link->keyed;
    size_t tl = keyed ? OLD_MP_TAG : 0;
    if (len > OLD_MP_FRAME_MAX || len + 1 + tl > OLD_MP_FRAME_MAX || len + 5 + tl > cap) {
        return 0;
    }
    old_mp_put32(out, (uint32_t)(len + 1 + tl));
    out[4] = msg_type;
    if (len) {
        memcpy(out + 5, body, len);
    }
    if (keyed) {
        old_cauth_frame_tag(&link->ktx, link->seq_tx++, out, out + 5, len, out + 5 + len);
    }
    return len + 5 + tl;
}

static int old_coop_mp_frame_decode(old_link *link, const uint8_t *rx, size_t rx_len,
                                    uint8_t *msg_type_out, size_t *body_off_out,
                                    size_t *body_len_out, size_t *frame_len_out) {
    if (rx_len < 5) {
        return 0;
    }
    if (!rx) {
        return -1;
    }
    int keyed = link && link->keyed;
    size_t tl = keyed ? OLD_MP_TAG : 0;
    uint32_t fl = old_mp_get32(rx);
    if (fl < 1 + tl || fl > OLD_MP_FRAME_MAX) {
        return -1;
    }
    if (rx_len < 4 + (size_t)fl) {
        return 0;
    }
    const uint8_t *b = rx + 5;
    size_t bl = (size_t)fl - 1 - tl;
    if (keyed) {
        uint8_t t[OLD_MP_TAG];
        old_cauth_frame_tag(&link->krx, link->seq_rx, rx, b, bl, t);
        if (!old_cct_eq(t, b + bl, OLD_MP_TAG)) {
            return -2;
        }
        link->seq_rx++;
    }
    if (msg_type_out) {
        *msg_type_out = rx[4];
    }
    if (body_off_out) {
        *body_off_out = 5;
    }
    if (body_len_out) {
        *body_len_out = bl;
    }
    if (frame_len_out) {
        *frame_len_out = 4 + (size_t)fl;
    }
    return 1;
}

static size_t old_coop_mp_udp_encode(int auth, old_link *link, uint8_t msg_type, uint64_t token,
                                     uint8_t *buf, size_t blen, size_t cap) {
    if (!buf) {
        return 0;
    }
    if (auth) {
        if (!link || !link->keyed) {
            return 0;
        }
        if (blen > cap || OLD_MP_UDP_HDR3 + OLD_MP_TAG > cap - blen) {
            return 0;
        }
        old_mp_put32(buf, OLD_MP_UMAGIC3);
        buf[4] = msg_type;
        buf[5] = 0;
        buf[6] = 0;
        buf[7] = 0;
        old_mp_put64(buf + 8, token);
        old_mp_put64(buf + 16, ++link->useq_tx);
        old_cauth_udp_tag(&link->kutx, buf, OLD_MP_UDP_HDR3 + blen, buf + OLD_MP_UDP_HDR3 + blen);
        return OLD_MP_UDP_HDR3 + blen + OLD_MP_TAG;
    }
    if (blen > cap || OLD_MP_UDP_HDR > cap - blen) {
        return 0;
    }
    old_mp_put32(buf, OLD_MP_UMAGIC);
    buf[4] = msg_type;
    buf[5] = 0;
    buf[6] = 0;
    buf[7] = 0;
    old_mp_put64(buf + 8, token);
    return OLD_MP_UDP_HDR + blen;
}

static int old_coop_mp_udp_parse_v2(const uint8_t *buf, size_t len, uint8_t *msg_type_out,
                                    uint64_t *token_out, size_t *body_off_out, size_t *body_len_out) {
    if (!buf || len < OLD_MP_UDP_HDR || old_mp_get32(buf) != OLD_MP_UMAGIC) {
        return 0;
    }
    if (msg_type_out) {
        *msg_type_out = buf[4];
    }
    if (token_out) {
        *token_out = old_mp_get64(buf + 8);
    }
    if (body_off_out) {
        *body_off_out = OLD_MP_UDP_HDR;
    }
    if (body_len_out) {
        *body_len_out = len - OLD_MP_UDP_HDR;
    }
    return 1;
}

static int old_coop_mp_udp_parse_v3_hdr(const uint8_t *buf, size_t len, uint8_t *msg_type_out,
                                        uint64_t *token_out, uint64_t *seq_out,
                                        size_t *body_off_out, size_t *body_len_out) {
    if (!buf || len < OLD_MP_UDP_HDR3 + OLD_MP_TAG || old_mp_get32(buf) != OLD_MP_UMAGIC3) {
        return 0;
    }
    if (msg_type_out) {
        *msg_type_out = buf[4];
    }
    if (token_out) {
        *token_out = old_mp_get64(buf + 8);
    }
    if (seq_out) {
        *seq_out = old_mp_get64(buf + 16);
    }
    if (body_off_out) {
        *body_off_out = OLD_MP_UDP_HDR3;
    }
    if (body_len_out) {
        *body_len_out = len - OLD_MP_UDP_HDR3 - OLD_MP_TAG;
    }
    return 1;
}

static int old_coop_mp_udp_verify_v3(old_link *link, const uint8_t *buf, size_t len, uint64_t seq) {
    if (!link || !buf || len < OLD_MP_UDP_HDR3 + OLD_MP_TAG || !link->keyed) {
        return -1;
    }
    uint8_t t[OLD_MP_TAG];
    old_cauth_udp_tag(&link->kurx, buf, len - OLD_MP_TAG, t);
    if (!old_cct_eq(t, buf + len - OLD_MP_TAG, OLD_MP_TAG)) {
        return -1;
    }
    if (!old_cauth_replay_ok(&link->useq_max, &link->uwin, seq)) {
        return -2;
    }
    return 1;
}

static void old_coop_mp_relay_hello(uint8_t kind, const uint8_t *room, uint32_t id,
                                    uint32_t cookie, int want_udp, uint8_t *out) {
    if (!out) {
        return;
    }
    memset(out, 0, OLD_RLY_HELLO_LEN);
    old_mp_put32(out, OLD_RLY_MAGIC);
    out[4] = kind;
    out[5] = 1;
    if (want_udp) {
        out[6] = OLD_RLY_X_UDP;
    }
    if (room) {
        memcpy(out + 8, room, 16);
    }
    old_mp_put32(out + 24, id);
    old_mp_put32(out + 28, cookie);
}

static void old_coop_mp_relay_ping(uint8_t *out) {
    if (!out) {
        return;
    }
    memset(out, 0, OLD_RLY_MSG_LEN);
    old_mp_put32(out, OLD_RLY_MAGIC);
    out[4] = OLD_RLY_PING;
}

static int old_coop_mp_relay_parse_msg(const uint8_t *buf, size_t len, uint8_t *msg_type_out,
                                       uint8_t *code_out, uint32_t *arg_out, uint32_t *cookie_out) {
    if (!buf || len < OLD_RLY_MSG_LEN || old_mp_get32(buf) != OLD_RLY_MAGIC) {
        return 0;
    }
    if (msg_type_out) {
        *msg_type_out = buf[4];
    }
    if (code_out) {
        *code_out = buf[5];
    }
    if (arg_out) {
        *arg_out = old_mp_get32(buf + 8);
    }
    if (cookie_out) {
        *cookie_out = old_mp_get32(buf + 12);
    }
    return 1;
}

static const char *old_coop_mp_relay_err(int code) {
    switch (code) {
    case OLD_RLY_E_NOROOM:
        return "no room with this code is open there (is the host hosting yet?)";
    case OLD_RLY_E_TAKEN:
        return "a host already holds this room";
    case OLD_RLY_E_FULL:
        return "the room is full";
    case OLD_RLY_E_LIMIT:
        return "the relay is at one of its limits";
    case OLD_RLY_E_TIMEOUT:
        return "the host did not answer through the relay in time";
    case OLD_RLY_E_EXPIRED:
        return "the room reached the relay's age or byte limit";
    default:
        return "it refused the request";
    }
}

static void old_coop_mp_x_bind_encode(uint64_t rtok, uint8_t *out) {
    if (!out) {
        return;
    }
    memset(out, 0, OLD_RLY_X_HDR);
    old_mp_put32(out, OLD_RLY_X_UMAGIC);
    out[4] = OLD_RLY_XU_BIND;
    old_mp_put64(out + 8, rtok);
}

static size_t old_coop_mp_x_data_encode(old_link *link, uint64_t rtok, uint64_t token,
                                        uint8_t *dg_buf, size_t blen, uint8_t *out, size_t cap) {
    if (!link || !link->keyed || !dg_buf || !out) {
        return 0;
    }
    size_t extra = OLD_RLY_X_HDR + OLD_MP_UDP_HDR3 + OLD_MP_TAG;
    if (blen > cap || extra > cap - blen) {
        return 0;
    }
    size_t inner = old_coop_mp_udp_encode(1, link, OLD_MP_U_DGRAM, token, dg_buf, blen,
                                          OLD_MP_UDP_HDR3 + blen + OLD_MP_TAG);
    if (!inner) {
        return 0;
    }
    memset(out, 0, OLD_RLY_X_HDR);
    old_mp_put32(out, OLD_RLY_X_UMAGIC);
    out[4] = OLD_RLY_XU_DATA;
    old_mp_put64(out + 8, rtok);
    memcpy(out + OLD_RLY_X_HDR, dg_buf, inner);
    return OLD_RLY_X_HDR + inner;
}

static int old_coop_mp_x_parse(const uint8_t *buf, size_t len, uint8_t *msg_type_out,
                               uint8_t *flags_out, uint64_t *rtok_out,
                               size_t *inner_off_out, size_t *inner_len_out) {
    if (!buf || len < OLD_RLY_X_HDR || old_mp_get32(buf) != OLD_RLY_X_UMAGIC) {
        return 0;
    }
    if (msg_type_out) {
        *msg_type_out = buf[4];
    }
    if (flags_out) {
        *flags_out = buf[5];
    }
    if (rtok_out) {
        *rtok_out = old_mp_get64(buf + 8);
    }
    if (inner_off_out) {
        *inner_off_out = OLD_RLY_X_HDR;
    }
    if (inner_len_out) {
        *inner_len_out = len - OLD_RLY_X_HDR;
    }
    return 1;
}

static int64_t old_coop_mp_x_next_bind_ms(int64_t now, int x_on, int64_t x_fast) {
    return now + (x_on ? 5000 : (now < x_fast ? 100 : 1000));
}

static size_t old_coop_mp_hello_encode(uint16_t proto, uint8_t platform, const uint8_t *uid,
                                       int auth, const uint8_t *nonce, uint8_t *out) {
    if (!out || !uid || (auth && !nonce)) {
        return 0;
    }
    old_mp_put32(out, OLD_MP_MAGIC);
    old_mp_put16(out + 4, proto);
    out[6] = platform;
    memcpy(out + 7, uid, 16);
    if (auth) {
        memcpy(out + OLD_MP_HELLO_LEN, nonce, OLD_MP_NONCE);
        return OLD_MP_HELLO3_LEN;
    }
    return OLD_MP_HELLO_LEN;
}

static void old_coop_mp_welcome_encode(uint16_t proto, uint16_t udp_port, int full,
                                       const char *build, uint64_t mods, uint8_t *out) {
    if (!out) {
        return;
    }
    memset(out, 0, OLD_MP_WELCOME_LEN);
    old_mp_put32(out, OLD_MP_MAGIC);
    old_mp_put16(out + 4, proto);
    if (full) {
        old_mp_put16(out + 6, udp_port);
        old_coop_mp_ident_put(build, mods, out + 8);
    }
}

static void old_coop_mp_chal_encode(const uint8_t *nh, uint8_t *out) {
    if (!out || !nh) {
        return;
    }
    old_mp_put32(out, OLD_MP_MAGIC);
    old_mp_put16(out + 4, OLD_MP_PROTO_INET);
    memcpy(out + 6, nh, OLD_MP_NONCE);
}

static int old_coop_mp_info_lists(const uint8_t *info, int node) {
    if (!info || node <= 0 || node >= OLD_LDN_NODES) {
        return 0;
    }
    const uint8_t *nd = info + 0x50 + 0x18 + 0x40 * node;
    return nd[0xB] && nd[0xA] == node &&
           old_mp_get32(nd) == ((old_mp_get32(info + 0x68) & 0xFFFFFF00u) | (uint32_t)(node + 1));
}

static uint32_t old_coop_mp_refuse_code(uint32_t r) {
    switch (r) {
    case OLD_LDN_CONNECT_NOT_FOUND:
    case OLD_LDN_CONNECT_REJECTED:
    case OLD_LDN_VERSION_TOO_LOW:
    case OLD_LDN_VERSION_TOO_HIGH:
    case OLD_LDN_TOO_MANY_PLAYERS:
    case OLD_LDN_INVALID_STATE:
        return r;
    default:
        return OLD_LDN_CONNECT_REJECTED;
    }
}

static int old_coop_mp_kick_reason(const uint8_t *buf, size_t len) {
    int r = (len && buf) ? buf[0] : OLD_DR_DESTROYED_BY_USER;
    return (r >= OLD_DR_BY_USER && r <= OLD_DR_SIGNAL_LOST) ? r : OLD_DR_SIGNAL_LOST;
}

static int old_coop_mp_peer_compat(const char *local_build, uint64_t local_mods,
                                   const char *peer_build, uint64_t peer_mods) {
    if (local_build && local_build[0] && peer_build && peer_build[0] &&
        strncmp(local_build, peer_build, 16) != 0) {
        return 1;
    }
    if (peer_mods != local_mods) {
        return 2;
    }
    return 0;
}

static int old_coop_mp_accept_slot(const int *states, const int *nodes, const uint32_t *peer_ips,
                                   const int *relays, const int64_t *opened, size_t count,
                                   uint32_t incoming_ip, int can_evict,
                                   int *pending_out, int *evict_out) {
    int slot = -1;
    int pending = 0;
    int evict = -1;
    if (count > 0 && states && nodes && peer_ips && relays && opened) {
        for (size_t j = 0; j < count; j++) {
            if (states[j] == OLD_CONN_FREE) {
                if (slot < 0) {
                    slot = (int)j;
                }
                continue;
            }
            if (nodes[j] > 0) {
                continue;
            }
            if (peer_ips[j] == incoming_ip) {
                pending++;
            }
        }
        if (slot < 0 && can_evict) {
            int best_uj = 0;
            for (size_t j = 0; j < count; j++) {
                if (states[j] == OLD_CONN_FREE || nodes[j] > 0 || relays[j] ||
                    !(states[j] == OLD_CONN_HELLO || states[j] == OLD_CONN_AUTH || states[j] == OLD_CONN_READY)) {
                    continue;
                }
                int uj = 0;
                for (size_t k = 0; k < count; k++) {
                    if (states[k] != OLD_CONN_FREE && nodes[k] <= 0 && peer_ips[k] == peer_ips[j]) {
                        uj++;
                    }
                }
                if (evict < 0 || uj > best_uj || (uj == best_uj && opened[j] < opened[evict])) {
                    evict = (int)j;
                    best_uj = uj;
                }
            }
        }
    }
    if (pending_out) {
        *pending_out = pending;
    }
    if (evict_out) {
        *evict_out = evict;
    }
    return slot;
}

static int64_t old_coop_mp_dial_backoff_ms(int fails, int is_cfg) {
    int64_t f = fails > 0 ? (int64_t)fails : 0;
    int64_t back = (int64_t)OLD_DIAL_RETRY_MS * f;
    int64_t cap = is_cfg ? 1000 : OLD_DIAL_BACKOFF_MS;
    return back > cap ? cap : back;
}

static void old_coop_mp_ipstr(uint32_t ip, char *out) {
    if (!out) {
        return;
    }
    if (snprintf(out, 16, "%u.%u.%u.%u", (unsigned)(ip >> 24), (unsigned)((ip >> 16) & 0xFFu),
                 (unsigned)((ip >> 8) & 0xFFu), (unsigned)(ip & 0xFFu)) < 0) {
        out[0] = 0;
    }
}

static void old_coop_mp_peer_tag(uint32_t ip, uint16_t port, const char *name, char *out, size_t cap) {
    if (!out || !cap) {
        return;
    }
    char a[16];
    old_coop_mp_ipstr(ip, a);
    int r;
    if (name && name[0]) {
        r = snprintf(out, cap, "%s:%u (%s)", a, (unsigned)port, name);
    } else {
        r = snprintf(out, cap, "%s:%u", a, (unsigned)port);
    }
    if (r < 0) {
        out[0] = 0;
    }
}
