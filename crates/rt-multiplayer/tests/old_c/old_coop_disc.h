// SPDX-License-Identifier: GPL-3.0-only
// engine/peanuts/coop/coop_disc.c as it was in C (pokopia-native's, MIT: engine/peanuts/coop/LICENSE), for compare_coop_disc.c and talk_coop_auth.c.
// Not built into any host. Every name has old_ in front.
#pragma once
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define OLD_DISC_ADDRS 4
enum { OLD_CDISC_ADDR_PUBLIC, OLD_CDISC_ADDR_LOOPBACK, OLD_CDISC_ADDR_PRIVATE, OLD_CDISC_ADDR_LINKLOCAL, OLD_CDISC_ADDR_INVALID };
enum { OLD_CDISC_SCOPE_LAN = 1 };

typedef struct { uint32_t ip, mask; int is_public; } old_caddr;
typedef struct {
    int proto;
    char build[17];
    uint64_t mods;
    uint32_t txt_ip;
    uint32_t txt_x[OLD_DISC_ADDRS - 1];
    int txt_nx;
    int has_txt;
} old_cdisc_txt;

static int old_cdisc_addr4_class(uint32_t ip) {
    if (ip == 0 || ip == 0xFFFFFFFFu || (ip >> 28) == 0xE || (ip >> 24) == 0) return OLD_CDISC_ADDR_INVALID;
    if ((ip >> 24) == 127) return OLD_CDISC_ADDR_LOOPBACK;
    if ((ip >> 24) == 10 || (ip >> 20) == 0xAC1 || (ip >> 16) == 0xC0A8) return OLD_CDISC_ADDR_PRIVATE;
    if ((ip >> 16) == 0xA9FE) return OLD_CDISC_ADDR_LINKLOCAL;
    return OLD_CDISC_ADDR_PUBLIC;
}
static int old_cdisc_addr_allowed(int scope, int cls) {
    if (cls == OLD_CDISC_ADDR_LOOPBACK) return 1;
    return scope == OLD_CDISC_SCOPE_LAN && (cls == OLD_CDISC_ADDR_PRIVATE || cls == OLD_CDISC_ADDR_LINKLOCAL);
}

static int old_hexval(int ch) { return ch >= '0' && ch <= '9' ? ch - '0' : ch >= 'a' && ch <= 'f' ? ch - 'a' + 10 : ch >= 'A' && ch <= 'F' ? ch - 'A' + 10 : -1; }
static int old_hex16(const uint8_t *s, size_t n, uint64_t *v, char *text) {
    if (n != 16) return 0;
    uint64_t x = 0;
    for (size_t i = 0; i < 16; i++) {
        int h = old_hexval(s[i]);
        if (h < 0) return 0;
        x = x << 4 | (uint64_t)h;
        if (text) text[i] = "0123456789abcdef"[h];
    }
    if (text) text[16] = 0;
    if (v) *v = x;
    return 1;
}
static int old_dotted4(const uint8_t *s, size_t n, uint32_t *ip) {
    uint32_t v = 0;
    size_t i = 0;
    for (int part = 0; part < 4; part++) {
        unsigned b = 0, digits = 0;
        while (i < n && s[i] >= '0' && s[i] <= '9' && digits < 3) {
            b = b * 10 + (unsigned)(s[i++] - '0');
            digits++;
        }
        if (!digits || b > 255) return 0;
        v = v << 8 | b;
        if (part < 3) {
            if (i >= n || s[i] != '.') return 0;
            i++;
        }
    }
    if (i != n) return 0;
    *ip = v;
    return 1;
}
static int old_dotted_list(const uint8_t *s, size_t n, uint32_t *ip, int max) {
    int k = 0;
    for (size_t i = 0; i <= n;) {
        size_t j = i;
        while (j < n && s[j] != ',') j++;
        if (k == max || !old_dotted4(s + i, j - i, &ip[k])) return -1;
        k++;
        i = j + 1;
    }
    return k;
}
static int old_cdisc_txt_parse(const uint8_t *t, size_t len, old_cdisc_txt *e) {
    int have = 0;
    e->proto = 0; e->build[0] = 0; e->mods = 0; e->txt_ip = 0; e->txt_nx = 0; e->has_txt = 0;
    if (!t || len > 1300) return 0;
    for (size_t i = 0; i < len;) {
        size_t l = t[i++];
        if (l > len - i) return 0;
        const uint8_t *s = t + i; i += l;
        if (l < 2 || s[1] != '=') continue;
        const uint8_t *v = s + 2; size_t vl = l - 2;
        switch (s[0]) {
        case 'p': {
            unsigned p = 0;
            if (!vl || vl > 5) return 0;
            for (size_t k = 0; k < vl; k++) {
                if (v[k] < '0' || v[k] > '9') return 0;
                p = p * 10 + (unsigned)(v[k] - '0');
            }
            if (!p || p > 65535) return 0;
            e->proto = (int)p;
            have |= 1;
            break;
        }
        case 'b':
            if (vl == 1 && v[0] == '-') e->build[0] = 0;
            else if (!old_hex16(v, vl, NULL, e->build)) return 0;
            have |= 2;
            break;
        case 'm':
            if (!old_hex16(v, vl, &e->mods, NULL)) return 0;
            have |= 4;
            break;
        case 'a':
            if (!old_dotted4(v, vl, &e->txt_ip)) return 0;
            break;
        case 'x':
            if ((e->txt_nx = old_dotted_list(v, vl, e->txt_x, OLD_DISC_ADDRS - 1)) < 0) return 0;
            break;
        default:
            break;
        }
    }
    e->has_txt = have == 7;
    return e->has_txt;
}
static size_t old_txt_put(uint8_t *out, size_t cap, size_t at, const char *kv) {
    size_t l = strlen(kv);
    if (l > 255 || at + 1 + l > cap) return at;
    out[at] = (uint8_t)l; memcpy(out + at + 1, kv, l);
    return at + 1 + l;
}
static int old_addr_list(char *o, size_t cap, const uint32_t *ip, int n) {
    size_t at = 0;
    for (int i = 0; i < n && at < cap; i++)
        at += (size_t)snprintf(o + at, cap - at, "%s%u.%u.%u.%u", i ? "," : "", ip[i] >> 24, ip[i] >> 16 & 0xFF, ip[i] >> 8 & 0xFF, ip[i] & 0xFF);
    return (int)(at < cap ? at : cap - 1);
}
static size_t old_cdisc_txt_make(uint8_t *out, size_t cap, int proto, const char *build, uint64_t mods, const uint32_t *ip, int nip) {
    char kv[80];
    size_t at = 0;
    if (snprintf(kv, sizeof kv, "p=%d", proto) < 0) kv[0] = 0;
    at = old_txt_put(out, cap, at, kv);
    if (snprintf(kv, sizeof kv, "b=%s", build && build[0] ? build : "-") < 0) kv[0] = 0;
    at = old_txt_put(out, cap, at, kv);
    if (snprintf(kv, sizeof kv, "m=%016llx", (unsigned long long)mods) < 0) kv[0] = 0;
    at = old_txt_put(out, cap, at, kv);
    if (nip > OLD_DISC_ADDRS) nip = OLD_DISC_ADDRS;
    if (nip > 0) {
        memcpy(kv, "a=", 2);
        old_addr_list(kv + 2, sizeof kv - 2, ip, 1);
        at = old_txt_put(out, cap, at, kv);
    }
    if (nip > 1) {
        memcpy(kv, "x=", 2);
        old_addr_list(kv + 2, sizeof kv - 2, ip + 1, nip - 1);
        at = old_txt_put(out, cap, at, kv);
    }
    return at;
}
static int old_cdisc_host_addrs(const old_caddr *mine, int n, uint32_t route, uint32_t *out, int max) {
    int rank[64], idx[64], k = 0;
    for (int i = 0; i < n && k < 64; i++) {
        int cls = old_cdisc_addr4_class(mine[i].ip), dup = 0;
        if (cls != OLD_CDISC_ADDR_PRIVATE && cls != OLD_CDISC_ADDR_LINKLOCAL) continue;
        for (int j = 0; j < k; j++) dup |= mine[idx[j]].ip == mine[i].ip;
        if (dup) continue;
        rank[k] = (mine[i].is_public ? 4 : 0) + (cls == OLD_CDISC_ADDR_LINKLOCAL ? 2 : 0) + (mine[i].ip != route);
        idx[k++] = i;
    }
    for (int i = 1; i < k; i++)
        for (int j = i; j > 0 && rank[j] < rank[j - 1]; j--) { int t = rank[j]; rank[j] = rank[j - 1]; rank[j - 1] = t; t = idx[j]; idx[j] = idx[j - 1]; idx[j - 1] = t; }
    int m = k < max ? k : max;
    for (int i = 0; i < m; i++) out[i] = mine[idx[i]].ip;
    return m;
}
static int old_cdisc_pick(const uint32_t *cand, int n, const old_caddr *mine, int nm) {
    for (int i = 0; i < n; i++)
        for (int j = 0; j < nm; j++)
            if (mine[j].mask && mine[j].ip != cand[i] && (mine[j].ip & mine[j].mask) == (cand[i] & mine[j].mask)) return i;
    return 0;
}
static int old_cdisc_cand_addrs(uint32_t ip, const old_cdisc_txt *txt, const old_caddr *mine, int nm, uint32_t *out, int max) {
    uint32_t cand[OLD_DISC_ADDRS] = {0}, all[2 + OLD_DISC_ADDRS - 1] = {ip, txt ? txt->txt_ip : 0}; int nc = 0;
    int limit = max < OLD_DISC_ADDRS ? max : OLD_DISC_ADDRS;
    int nx = txt ? txt->txt_nx : 0;
    if (txt) memcpy(all + 2, txt->txt_x, sizeof txt->txt_x);
    for (int i = 0; i < (txt ? 2 + nx : 1) && nc < limit; i++) {
        int dup = 0;
        for (int j = 0; j < nc; j++) dup |= cand[j] == all[i];
        if (!dup && all[i] && old_cdisc_addr_allowed(OLD_CDISC_SCOPE_LAN, old_cdisc_addr4_class(all[i]))) cand[nc++] = all[i];
    }
    if (nc > 1) {
        int k = old_cdisc_pick(cand, nc, mine, nm > 0 ? nm : 0);
        uint32_t t = cand[k]; memmove(cand + 1, cand, (size_t)k * sizeof cand[0]); cand[0] = t;
    }
    for (int i = 0; i < nc; i++) out[i] = cand[i];
    return nc;
}
static int old_cdisc_name_ok(const char *s, size_t max) {
    size_t k = 0;
    for (; k < max && s[k]; k++)
        if ((unsigned char)s[k] < 0x20 || s[k] == 0x7F) return 0;
    return k > 0 && k < max;
}
