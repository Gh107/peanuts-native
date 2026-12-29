// SPDX-License-Identifier: GPL-3.0-only
// engine/peanuts/coop/coop_ldn.c pure helpers as they were in C (pokopia-native's, MIT: engine/peanuts/coop/LICENSE),
// for compare_coop_ldn.c and talk_coop_auth.c. Not built into any host. Every name has old_ in front.
#pragma once
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

enum { OLD_COOP_ROLE_NONE, OLD_COOP_ROLE_HOST, OLD_COOP_ROLE_JOIN, OLD_COOP_ROLE_AUTO };
enum { OLD_COOP_SCOPE_LOOPBACK, OLD_COOP_SCOPE_LAN, OLD_COOP_SCOPE_INTERNET };
enum { OLD_COOP_ADDR_PUBLIC, OLD_COOP_ADDR_LOOPBACK, OLD_COOP_ADDR_PRIVATE, OLD_COOP_ADDR_LINKLOCAL, OLD_COOP_ADDR_INVALID };

#define OLD_COOP_PORT_DEFAULT 47600
#define OLD_COOP_RELAY_PORT_DEFAULT 47610
#define OLD_LDN_NETINFO 0x480
#define OLD_LDN_NODES 8
#define OLD_LDN_ADV_MAX 0x180
#define OLD_VIP_PREFIX 0xA9FE0000u

typedef struct {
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
} old_coop_cfg_parsed;

typedef struct {
    int node;
    uint8_t platform;
    uint16_t lcv;
    uint8_t uid[16];
    uint8_t user[0x30];
} old_coop_ldn_node;

typedef struct {
    const uint8_t *netcfg;
    const uint8_t *session;
    const uint8_t *server_random;
    const uint8_t *adv;
    uint16_t advn;
    uint16_t sec_mode;
    int policy;
    uint32_t subnet;
    uint64_t challenge;
    const old_coop_ldn_node *nodes;
    size_t node_count;
} old_coop_ldn_host_input;

static inline void old_ldn_put16(uint8_t *p, uint32_t v) { p[0] = (uint8_t)v; p[1] = (uint8_t)(v >> 8); }
static inline void old_ldn_put32(uint8_t *p, uint32_t v) { old_ldn_put16(p, v); old_ldn_put16(p + 2, v >> 16); }
static inline void old_ldn_put64(uint8_t *p, uint64_t v) { old_ldn_put32(p, (uint32_t)v); old_ldn_put32(p + 4, (uint32_t)(v >> 32)); }
static inline uint16_t old_ldn_get16(const uint8_t *p) { return (uint16_t)(p[0] | p[1] << 8); }
static inline uint32_t old_ldn_get32(const uint8_t *p) { return old_ldn_get16(p) | (uint32_t)old_ldn_get16(p + 2) << 16; }
static inline uint64_t old_ldn_get64(const uint8_t *p) { return old_ldn_get32(p) | (uint64_t)old_ldn_get32(p + 4) << 32; }

static inline uint64_t old_fnv64(const void *p, size_t n) {
    const uint8_t *b = (const uint8_t *)p;
    uint64_t h = 0xcbf29ce484222325ull;
    for (size_t i = 0; i < n; i++) { h ^= b[i]; h *= 0x100000001b3ull; }
    return h;
}

static inline uint64_t old_sec_config_hash(const void *sec) {
    const uint8_t *s = (const uint8_t *)sec;
    uint8_t b[0x44];
    size_t len = old_ldn_get16(s + 2);
    if (len > 0x40) len = 0x40;
    memset(b, 0, sizeof b);
    memcpy(b, s, 4 + len);
    return old_fnv64(b, sizeof b);
}

static inline void old_cldn_name(char *out, const uint8_t *p, size_t n) {
    size_t k = 0;
    for (; k < n && p[k]; k++) out[k] = p[k] < 0x20 || p[k] == 0x7F ? '?' : (char)p[k];
    out[k] = 0;
}

static inline int old_coop_addr4_class(uint32_t ip) {
    if (ip == 0 || ip == 0xFFFFFFFFu || (ip >> 28) == 0xE || (ip >> 24) == 0) return OLD_COOP_ADDR_INVALID;
    if ((ip >> 24) == 127) return OLD_COOP_ADDR_LOOPBACK;
    if ((ip >> 24) == 10 || (ip >> 20) == 0xAC1 || (ip >> 16) == 0xC0A8) return OLD_COOP_ADDR_PRIVATE;
    if ((ip >> 16) == 0xA9FE) return OLD_COOP_ADDR_LINKLOCAL;
    return OLD_COOP_ADDR_PUBLIC;
}

static inline const char *old_coop_addr4_vpn(uint32_t ip) {
    if ((ip >> 24) == 26) return " (Radmin VPN's range)";
    if ((ip >> 24) == 25) return " (Hamachi's range)";
    if ((ip >> 22) == 0x191) return " (carrier NAT, or Tailscale's range)";
    return "";
}

static inline int old_coop_addr6_class(const uint8_t *a) {
    static const uint8_t lo[16] = {0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1}, zero[16] = {0};
    static const uint8_t v4map[12] = {0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF};
    if (!a) return OLD_COOP_ADDR_INVALID;
    if (!memcmp(a, lo, 16)) return OLD_COOP_ADDR_LOOPBACK;
    if (!memcmp(a, zero, 16) || a[0] == 0xFF) return OLD_COOP_ADDR_INVALID;
    if (!memcmp(a, v4map, 12)) return old_coop_addr4_class((uint32_t)a[12] << 24 | (uint32_t)a[13] << 16 | (uint32_t)a[14] << 8 | a[15]);
    if ((a[0] & 0xFE) == 0xFC) return OLD_COOP_ADDR_PRIVATE;
    if (a[0] == 0xFE && (a[1] & 0xC0) == 0x80) return OLD_COOP_ADDR_LINKLOCAL;
    return OLD_COOP_ADDR_PUBLIC;
}

static inline int old_coop_addr_allowed(int scope, int cls) {
    if (cls == OLD_COOP_ADDR_LOOPBACK) return 1;
    if (scope == OLD_COOP_SCOPE_INTERNET) return cls != OLD_COOP_ADDR_INVALID;
    return scope == OLD_COOP_SCOPE_LAN && (cls == OLD_COOP_ADDR_PRIVATE || cls == OLD_COOP_ADDR_LINKLOCAL);
}

static inline int old_parse_u(const char *s, const char *end, unsigned long max, unsigned long *out) {
    unsigned long v = 0;
    if (s == end) return -1;
    for (; s < end; s++) {
        if (*s < '0' || *s > '9') return -1;
        v = v * 10 + (unsigned long)(*s - '0');
        if (v > max) return -1;
    }
    *out = v;
    return 0;
}

static inline int old_parse_ip(const char *s, const char *end, uint32_t *ip) {
    if ((size_t)(end - s) == 9 && !memcmp(s, "localhost", 9)) { *ip = 0x7F000001u; return 0; }
    uint32_t v = 0;
    for (int i = 0; i < 4; i++) {
        const char *d = s;
        while (d < end && *d != '.') d++;
        unsigned long b;
        if (d - s > 3 || old_parse_u(s, d, 255, &b)) return -1;
        v = v << 8 | (uint32_t)b;
        if (i < 3) {
            if (d == end) return -1;
            s = d + 1;
        } else if (d != end) {
            return -1;
        }
    }
    *ip = v;
    return 0;
}

static inline int old_hexv(char c) {
    return c >= '0' && c <= '9' ? c - '0' : c >= 'a' && c <= 'f' ? c - 'a' + 10 : c >= 'A' && c <= 'F' ? c - 'A' + 10 : -1;
}

static inline int old_parse_uid(const char *s, uint8_t out[16]) {
    if (!s || !out || strlen(s) != 32) return -1;
    uint64_t w[2] = {0, 0};
    for (int i = 0; i < 32; i++) {
        int h = old_hexv(s[i]);
        if (h < 0) return -1;
        w[i / 16] = w[i / 16] << 4 | (uint64_t)h;
    }
    if (!w[0] && !w[1]) return -1;
    old_ldn_put64(out, w[0]);
    old_ldn_put64(out + 8, w[1]);
    return 0;
}

static inline int old_ldn_room_normalize(const char *in, char out[17]) {
    static const char b32[] = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    int k = 0;
    if (!in) return 0;
    for (; *in; in++) {
        char ch = *in;
        if (ch == '-' || ch == ' ') continue;
        if (ch >= 'a' && ch <= 'z') ch = (char)(ch - 'a' + 'A');
        if (ch == 'O') ch = '0';
        else if (ch == 'I' || ch == 'L') ch = '1';
        if (!strchr(b32, ch) || !ch || k == 16) return 0;
        out[k++] = ch;
    }
    out[k] = 0;
    return k == 16;
}

static inline void old_ldn_room_new(char out[17], void (*random)(void *, size_t)) {
    static const char b32[] = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    uint8_t r[16];
    random(r, sizeof r);
    for (int i = 0; i < 16; i++) out[i] = b32[r[i] & 31];
    out[16] = 0;
}

static inline int old_coop_cfg_parse_ex(
    old_coop_cfg_parsed *c,
    const char *coop,
    const char *uid,
    const char *internet,
    const char *room,
    const char *relay,
    void (*random)(void *, size_t),
    char *err,
    size_t errn
) {
    static const uint64_t k_uid_default[2] = {0x78626c0000000001ull, 0x53574e4154495645ull};
    memset(c, 0, sizeof *c);
    c->platform = 1;
    c->discovery = 1;
    old_ldn_put64(c->uid, k_uid_default[0]);
    old_ldn_put64(c->uid + 8, k_uid_default[1]);
    if (!coop || !*coop || !strcmp(coop, "off") || !strcmp(coop, "0")) return 0;
    const char *end = coop + strlen(coop);
    unsigned long port;
    int inet = 0;
#define OLD_ERR(...) do { if (err && errn && snprintf(err, errn, __VA_ARGS__) < 0) { err[0] = 0; } return -1; } while (0)
    if (internet && *internet && strcmp(internet, "0") && strcmp(internet, "off")) {
        if (strcmp(internet, "1") && strcmp(internet, "on")) OLD_ERR("DM_COOP_INTERNET=%s: 1 (internet play) or 0 wanted", internet);
        inet = 1;
    }
    if (!strcmp(coop, "auto") || !strncmp(coop, "auto:", 5)) {
        port = OLD_COOP_PORT_DEFAULT;
        if (coop[4] == ':' && (old_parse_u(coop + 5, end, 65535, &port) || !port)) OLD_ERR("DM_COOP=%s: auto:<port 1-65535> wanted", coop);
        c->role = OLD_COOP_ROLE_AUTO; c->scope = OLD_COOP_SCOPE_LAN; c->port = (uint16_t)port;
    } else if (!strncmp(coop, "host:", 5)) {
        if (old_parse_u(coop + 5, end, 65535, &port)) OLD_ERR("DM_COOP=%s: host:<port> wants a port 0-65535", coop);
        c->role = OLD_COOP_ROLE_HOST; c->scope = OLD_COOP_SCOPE_LOOPBACK; c->addr = 0x7F000001u; c->port = (uint16_t)port;
    } else if (!strncmp(coop, "join:", 5)) {
        const char *colon = (const char *)memchr(coop + 5, ':', (size_t)(end - coop - 5)), *ie = colon ? colon : end;
        port = OLD_COOP_PORT_DEFAULT;
        if (old_parse_ip(coop + 5, ie, &c->addr) || (colon && (old_parse_u(colon + 1, end, 65535, &port) || !port))) {
            OLD_ERR("DM_COOP=%s: join:<IPv4>[:<port>] wanted", coop);
        }
        int cls = old_coop_addr4_class(c->addr);
        if (!old_coop_addr_allowed(inet ? OLD_COOP_SCOPE_INTERNET : OLD_COOP_SCOPE_LAN, cls)) {
            if (inet) {
                OLD_ERR("DM_COOP=%s: %u.%u.%u.%u is not an address a host can have", coop, c->addr >> 24, (c->addr >> 16) & 0xFF, (c->addr >> 8) & 0xFF, c->addr & 0xFF);
            } else {
                OLD_ERR("DM_COOP=%s: %u.%u.%u.%u%s is not a loopback, private or link-local address; through a VPN or the internet, every player "
                        "turns on internet play (DM_COOP_INTERNET=1, the host's room code)", coop, c->addr >> 24, (c->addr >> 16) & 0xFF, (c->addr >> 8) & 0xFF, c->addr & 0xFF,
                        old_coop_addr4_vpn(c->addr));
            }
        }
        c->role = OLD_COOP_ROLE_JOIN;
        c->scope = cls == OLD_COOP_ADDR_LOOPBACK ? OLD_COOP_SCOPE_LOOPBACK : inet ? OLD_COOP_SCOPE_INTERNET : OLD_COOP_SCOPE_LAN;
        c->port = (uint16_t)port;
    } else {
        OLD_ERR("DM_COOP=%s: auto, auto:<port>, join:<IPv4>[:<port>], host:<port> or off wanted", coop);
    }
    if (uid && *uid && old_parse_uid(uid, c->uid)) OLD_ERR("DM_UID=%s: 32 hex digits, not all zero, wanted", uid);
    if (!inet) return 1;
    c->auth = 1;
    if (c->role == OLD_COOP_ROLE_AUTO) c->scope = OLD_COOP_SCOPE_INTERNET;
    if (room && *room) {
        if (!old_ldn_room_normalize(room, c->room)) OLD_ERR("DM_COOP_ROOM: a room code is 16 letters and digits, XXXX-XXXX-XXXX-XXXX as the host's log shows it");
    } else if (c->role == OLD_COOP_ROLE_JOIN) {
        OLD_ERR("DM_COOP_INTERNET=1: joining needs the host's room code (DM_COOP_ROOM=XXXX-XXXX-XXXX-XXXX)");
    } else {
        if (!random) OLD_ERR("DM_COOP_ROOM: no random source available");
        old_ldn_room_new(c->room, random);
        c->room_new = 1;
    }
    if (relay && *relay) {
        const char *re = relay + strlen(relay), *colon = (const char *)memchr(relay, ':', (size_t)(re - relay)), *ie = colon ? colon : re;
        port = OLD_COOP_RELAY_PORT_DEFAULT;
        if (old_parse_ip(relay, ie, &c->relay_ip) || (colon && (old_parse_u(colon + 1, re, 65535, &port) || !port)) || old_coop_addr4_class(c->relay_ip) == OLD_COOP_ADDR_INVALID) {
            OLD_ERR("DM_COOP_RELAY=%s: <IPv4>[:<port>] wanted", relay);
        }
        if (c->role != OLD_COOP_ROLE_AUTO) OLD_ERR("DM_COOP_RELAY needs DM_COOP=auto: it hosts through the relay while the game hosts and joins its room while the game scans");
        c->relay_port = (uint16_t)port;
        c->discovery = 0;
    }
#undef OLD_ERR
    return 1;
}

static inline void old_node_mac(uint32_t subnet, const uint8_t *uid, int node, uint8_t *mac) {
    uint64_t h = old_fnv64(uid, 16);
    mac[0] = 0x02; mac[1] = (uint8_t)h; mac[2] = (uint8_t)(h >> 8); mac[3] = (uint8_t)(h >> 16);
    mac[4] = (uint8_t)(subnet >> 8); mac[5] = (uint8_t)(node + 1);
}

static inline void old_node_info(uint32_t subnet, uint8_t *nd, int node, const uint8_t *uid, const uint8_t *user, uint16_t lcv, uint8_t platform) {
    old_ldn_put32(nd, subnet | (uint32_t)(node + 1));
    old_node_mac(subnet, uid, node, nd + 4);
    nd[0xA] = (uint8_t)node; nd[0xB] = 1;
    memcpy(nd + 0xC, user, 0x20); nd[0x2C] = 0;
    nd[0x2D] = platform;
    old_ldn_put16(nd + 0x2E, lcv);
}

static inline void old_cldn_host_rebuild(const old_coop_ldn_host_input *in, uint8_t *p) {
    uint8_t *l = p + 0x50;
    memset(p, 0, OLD_LDN_NETINFO);
    memcpy(p, in->netcfg, 0x10);
    memcpy(p + 0x10, in->session, 16);
    static const char hx[] = "0123456789abcdef";
    p[0x26] = 32;
    for (int i = 0; i < 16; i++) {
        p[0x27 + 2 * i] = (uint8_t)hx[in->session[i] >> 4];
        p[0x28 + 2 * i] = (uint8_t)hx[in->session[i] & 15];
    }
    uint16_t ch = old_ldn_get16(in->netcfg + 0x10);
    old_ldn_put16(p + 0x48, ch ? ch : 1);
    p[0x4A] = 3; p[0x4B] = 2;
    memcpy(l, in->server_random, 16);
    old_ldn_put16(l + 0x10, in->sec_mode);
    l[0x12] = (uint8_t)in->policy;
    l[0x16] = in->netcfg[0x12];
    int count = 0;
    uint8_t seen[OLD_LDN_NODES] = {0};
    for (size_t i = 0; i < in->node_count; i++) {
        const old_coop_ldn_node *nd = &in->nodes[i];
        if (nd->node < 0 || nd->node >= OLD_LDN_NODES) continue;
        if (nd->node == 0) old_node_mac(in->subnet, nd->uid, 0, p + 0x20);
        old_node_info(in->subnet, l + 0x18 + 0x40 * nd->node, nd->node, nd->uid, nd->user, nd->lcv, nd->platform);
        if (!seen[nd->node]) { seen[nd->node] = 1; count++; }
    }
    l[0x17] = (uint8_t)count;
    uint16_t advn = !in->adv ? 0 : in->advn > OLD_LDN_ADV_MAX ? OLD_LDN_ADV_MAX : in->advn;
    old_ldn_put16(l + 0x21A, advn);
    if (advn) memcpy(l + 0x21C, in->adv, advn);
    old_ldn_put64(l + 0x428, in->challenge);
}

static inline int old_cldn_info_sane(uint8_t *p, char *why, size_t wn) {
    uint8_t *l = p + 0x50;
#define OLD_INSANE(...) do { if (why && wn && snprintf(why, wn, __VA_ARGS__) < 0) { why[0] = 0; } return 0; } while (0)
    if (p[0x26] > 32) OLD_INSANE("an Ssid of %u bytes", p[0x26]);
    if (p[0x4B] != 2) OLD_INSANE("NetworkType %u", p[0x4B]);
    unsigned maxn = l[0x16], cnt = l[0x17], adv = old_ldn_get16(l + 0x21A);
    if (!maxn || maxn > OLD_LDN_NODES) OLD_INSANE("NodeCountMax %u", maxn);
    if (!cnt || cnt > maxn) OLD_INSANE("NodeCount %u of %u", cnt, maxn);
    if (adv > OLD_LDN_ADV_MAX) OLD_INSANE("AdvertiseDataSize %u", adv);
    uint32_t ip0 = old_ldn_get32(l + 0x18), sub = ip0 & 0xFFFFFF00u, s = (sub >> 8) & 0xFF;
    if ((ip0 & 0xFFFF0000u) != OLD_VIP_PREFIX || !s || s == 255 || (ip0 & 0xFF) != 1) OLD_INSANE("host address %u.%u.%u.%u", ip0 >> 24, (ip0 >> 16) & 0xFF, s, ip0 & 0xFF);
    unsigned listed = 0;
    for (int k = 0; k < OLD_LDN_NODES; k++) {
        uint8_t *nd = l + 0x18 + 0x40 * k;
        if (!nd[0xB]) { memset(nd, 0, 0x40); continue; }
        if (nd[0xB] != 1 || nd[0xA] != k || old_ldn_get32(nd) != (sub | (uint32_t)(k + 1))) OLD_INSANE("node %d's id or address", k);
        if (!memchr(nd + 0xC, 0, 33)) OLD_INSANE("node %d's name is not terminated", k);
        listed++;
    }
    if (listed != cnt || !l[0x18 + 0xB]) OLD_INSANE("%u nodes listed, NodeCount %u", listed, cnt);
    memset(l + 0x21C + adv, 0, OLD_LDN_ADV_MAX - adv);
#undef OLD_INSANE
    return 1;
}

static inline int old_filter_match(const uint8_t *info, const uint8_t *f, uint64_t lcid) {
    uint32_t fl = old_ldn_get32(f + 0x5C);
    uint64_t want = old_ldn_get64(f);
    if (lcid && want == ~0ull) want = lcid;
    if ((fl & 0x01) && old_ldn_get64(info) != want) return 0;
    if ((fl & 0x02) && memcmp(info + 0x10, f + 0x10, 16)) return 0;
    if ((fl & 0x04) && !(old_ldn_get32(f + 0x20) & info[0x4B])) return 0;
    if ((fl & 0x08) && memcmp(info + 0x20, f + 0x24, 6)) return 0;
    if ((fl & 0x10) && (info[0x26] != f[0x2A] || memcmp(info + 0x27, f + 0x2B, info[0x26] < 33 ? info[0x26] : 33))) return 0;
    if ((fl & 0x20) && old_ldn_get16(info + 0xA) != old_ldn_get16(f + 0xA)) return 0;
    return 1;
}
