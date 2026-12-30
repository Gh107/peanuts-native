// SPDX-License-Identifier: GPL-3.0-only
// The pure helpers from engine/peanuts/import/nx_nca.c before they moved to crates/rt-host/src/nx_nca.rs,
// renamed with the `old_nca_` prefix for differential comparison in compare_nx_nca.c.
#ifndef OLD_NX_NCA_H
#define OLD_NX_NCA_H

#include <ctype.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include "nx_internal.h"

static uint16_t old_nca_u16(const uint8_t *p) { return (uint16_t)(p[0] | (p[1] << 8)); }
static uint32_t old_nca_u32(const uint8_t *p) { uint32_t v; memcpy(&v, p, 4); return v; }
static uint64_t old_nca_u64(const uint8_t *p) { uint64_t v; memcpy(&v, p, 8); return v; }

static int old_nca_hex(const char *s, uint8_t *out, size_t n) {
    for (size_t i = 0; i < n; i++) {
        int v = 0;
        for (int k = 0; k < 2; k++) {
            char c = s[2 * i + k];
            int d;
            if (c >= '0' && c <= '9') {
                d = c - '0';
            } else if (c >= 'a' && c <= 'f') {
                d = c - 'a' + 10;
            } else if (c >= 'A' && c <= 'F') {
                d = c - 'A' + 10;
            } else {
                return -1;
            }
            v = (v << 4) | d;
        }
        out[i] = (uint8_t)v;
    }
    return s[2 * n] == 0 ? 0 : -1;
}

static int old_nca_hex_prefix(const char *s, uint8_t out[16]) {
    char h[33];
    if (strlen(s) < 32) {
        return -1;
    }
    memcpy(h, s, 32);
    h[32] = 0;
    return old_nca_hex(h, out, 16);
}

static void old_nca_trim(char *s) {
    size_t n = strlen(s);
    while (n && isspace((unsigned char)s[n - 1])) {
        s[--n] = 0;
    }
    while (*s && isspace((unsigned char)*s)) {
        memmove(s, s + 1, strlen(s));
    }
}

static int old_nca_parse_title_key_line(const char *line_in, NxTitleKey *out) {
    char line[512];
    if (strlen(line_in) >= sizeof line) {
        return 0;
    }
    memcpy(line, line_in, strlen(line_in) + 1);
    char *eq = strchr(line, '=');
    if (!eq) {
        return 0;
    }
    *eq = 0;
    char *k = line;
    char *v = eq + 1;
    old_nca_trim(k);
    old_nca_trim(v);
    NxTitleKey t;
    if (old_nca_hex(k, t.rights, 16) || old_nca_hex(v, t.key, 16)) {
        return 0;
    }
    *out = t;
    return 1;
}

static int old_nca_keys_same(const NxKeys *a, const NxKeys *b) {
    return a->loaded == b->loaded
        && a->has_header_key == b->has_header_key
        && !memcmp(a->header_key, b->header_key, sizeof a->header_key)
        && !memcmp(a->kaek, b->kaek, sizeof a->kaek)
        && !memcmp(a->has_kaek, b->has_kaek, sizeof a->has_kaek)
        && !memcmp(a->titlekek, b->titlekek, sizeof a->titlekek)
        && !memcmp(a->has_titlekek, b->has_titlekek, sizeof a->has_titlekek)
        && a->ntk == b->ntk
        && (!a->ntk || !memcmp(a->tk, b->tk, sizeof *a->tk * (size_t)a->ntk));
}

static const char *const old_nca_src_name[6] = {
    "key_area_key_application_source",
    "key_area_key_ocean_source",
    "key_area_key_system_source",
    "aes_kek_generation_source",
    "aes_key_generation_source",
    "titlekek_source",
};

static void old_nca_parse_prod_key_line(
    const char *line_in,
    NxKeys *nk,
    uint8_t mk[32][16],
    uint8_t has_mk[32],
    uint8_t src[6][16],
    uint8_t has_src[6]
) {
    char line[1024];
    if (strlen(line_in) >= sizeof line) {
        return;
    }
    memcpy(line, line_in, strlen(line_in) + 1);
    char *eq = strchr(line, '=');
    if (!eq) {
        return;
    }
    *eq = 0;
    char *k = line;
    char *v = eq + 1;
    old_nca_trim(k);
    old_nca_trim(v);
    if (!strcmp(k, "header_key")) {
        uint8_t tmp[32];
        if (!old_nca_hex(v, tmp, 32)) {
            memcpy(nk->header_key, tmp, 32);
            nk->has_header_key = 1;
        }
        return;
    }
    const char *pre[3] = {
        "key_area_key_application_",
        "key_area_key_ocean_",
        "key_area_key_system_",
    };
    for (int i = 0; i < 3; i++) {
        size_t pl = strlen(pre[i]);
        if (!strncmp(k, pre[i], pl) && strlen(k) == pl + 2) {
            int g = (int)strtol(k + pl, NULL, 16);
            uint8_t tmp[16];
            if (g >= 0 && g < 32 && !old_nca_hex(v, tmp, 16)) {
                memcpy(nk->kaek[i][g], tmp, 16);
                nk->has_kaek[i][g] = 1;
            }
        }
    }
    if (!strncmp(k, "titlekek_", 9) && strlen(k) == 11) {
        int g = (int)strtol(k + 9, NULL, 16);
        uint8_t tmp[16];
        if (g >= 0 && g < 32 && !old_nca_hex(v, tmp, 16)) {
            memcpy(nk->titlekek[g], tmp, 16);
            nk->has_titlekek[g] = 1;
        }
    }
    if (!strncmp(k, "master_key_", 11) && strlen(k) == 13) {
        int g = (int)strtol(k + 11, NULL, 16);
        uint8_t tmp[16];
        if (g >= 0 && g < 32 && !old_nca_hex(v, tmp, 16)) {
            memcpy(mk[g], tmp, 16);
            has_mk[g] = 1;
        }
    }
    for (int i = 0; i < 6; i++) {
        uint8_t tmp[16];
        if (!strcmp(k, old_nca_src_name[i]) && !old_nca_hex(v, tmp, 16)) {
            memcpy(src[i], tmp, 16);
            has_src[i] = 1;
        }
    }
}

static void old_nca_derive_keys(
    NxKeys *nk,
    uint8_t mk[32][16],
    const uint8_t has_mk[32],
    uint8_t src[6][16],
    const uint8_t has_src[6]
) {
    for (int g = 0; g < 32; g++) {
        if (!has_mk[g]) {
            continue;
        }
        NxAes m;
        nx_aes_init(&m, mk[g]);
        if (!nk->has_titlekek[g] && has_src[5]) {
            nx_aes_decrypt_block(&m, src[5], nk->titlekek[g]);
            nk->has_titlekek[g] = 1;
        }
        if (!has_src[3] || !has_src[4]) {
            continue;
        }
        uint8_t kek[16];
        nx_aes_decrypt_block(&m, src[3], kek);
        NxAes ka;
        nx_aes_init(&ka, kek);
        for (int i = 0; i < 3; i++) {
            if (nk->has_kaek[i][g] || !has_src[i]) {
                continue;
            }
            uint8_t sk[16];
            nx_aes_decrypt_block(&ka, src[i], sk);
            NxAes ks;
            nx_aes_init(&ks, sk);
            nx_aes_decrypt_block(&ks, src[4], nk->kaek[i][g]);
            nk->has_kaek[i][g] = 1;
        }
    }
}

static int old_nca_parse_ticket(const uint8_t *t, size_t len, NxTitleKey *out) {
    if (len < 4) {
        return 0;
    }
    uint32_t sig = old_nca_u32(t);
    size_t body = sig == 0x10000 ? 0x240
        : sig == 0x10004 ? 0x140
        : sig == 0x10005 ? 0x80
        : sig == 0x10001 ? 0x140
        : sig == 0x10002 ? 0x80
        : sig == 0x10003 ? 0x60
        : 0x140;
    if (body + 0x170 <= len && t[body + 0x141] == 0) {
        memcpy(out->key, t + body + 0x40, 16);
        memcpy(out->rights, t + body + 0x160, 16);
        return 1;
    }
    if (body + 0x170 <= len) {
        return 2;
    }
    return 0;
}

static int old_nca_xci_find_secure(const NxEntry *e, int n) {
    int secure = -1;
    for (int i = 0; i < n; i++) {
        if (!strcmp(e[i].name, "secure")) {
            secure = i;
        }
    }
    return secure;
}

static const NxEntry *old_nca_container_find(const NxContainer *c, const char *name) {
    for (int i = 0; i < c->n; i++) {
        if (!strcasecmp(c->e[i].name, name)) {
            return &c->e[i];
        }
    }
    return NULL;
}

static void old_nca_ctr_for(uint8_t ctr[16], const uint8_t tmpl[16], uint64_t abs_off) {
    uint8_t tmp[8];
    memcpy(tmp, tmpl, 8);
    memcpy(ctr, tmp, 8);
    uint64_t o = abs_off >> 4;
    for (int j = 0; j < 8; j++) {
        ctr[15 - j] = (uint8_t)o;
        o >>= 8;
    }
}

static const char *old_nca_leaf_name(const char *path) {
    const char *s = strrchr(path, '/');
    const char *b = strrchr(path, '\\');
    if (b && (!s || b > s)) {
        s = b;
    }
    return s ? s + 1 : path;
}

static int old_nca_decrypt_header(uint8_t hdr[0xC00], const uint8_t hk[32]) {
    NxAes a1, a2;
    nx_aes_init(&a1, hk);
    nx_aes_init(&a2, hk + 16);
    nx_aes_xts_decrypt(&a1, &a2, 0, 0x200, hdr, hdr, 0x400);
    if (!memcmp(hdr + 0x200, "NCA3", 4)) {
        nx_aes_xts_decrypt(&a1, &a2, 2, 0x200, hdr + 0x400, hdr + 0x400, 0x800);
        return 3;
    }
    if (!memcmp(hdr + 0x200, "NCA2", 4)) {
        for (int i = 0; i < 4; i++) {
            nx_aes_xts_decrypt(&a1, &a2, 0, 0x200, hdr + 0x400 + 0x200 * i, hdr + 0x400 + 0x200 * i, 0x200);
        }
        return 2;
    }
    return -1;
}

static int old_nca_resolve_key(
    const uint8_t hdr[0xC00],
    const NxKeys *keys,
    int has_tk,
    const uint8_t tk_in[16],
    int personal,
    uint8_t key_raw[16],
    char key_why[160]
) {
    memset(key_why, 0, 160);
    int kg = hdr[0x206];
    if (hdr[0x220] > kg) {
        kg = hdr[0x220];
    }
    if (kg) {
        kg--;
    }
    int kaek = hdr[0x207];
    static const uint8_t zeros[16];
    int has_rights = memcmp(hdr + 0x230, zeros, 16) != 0;
    if (kg >= 32 || kaek > 2) {
        if (snprintf(key_why, 160, "key generation %d / key area index %d out of range", kg, kaek) < 0) {
            key_why[0] = 0;
        }
        return 0;
    }
    if (has_rights) {
        if (!has_tk) {
            if (snprintf(
                key_why,
                160,
                "%s",
                personal
                    ? "no ticket it can be read with: the file's is personalized (its title key is wrapped for one console)"
                    : "no ticket for its rights id (not in the file, nor in title.keys)"
            ) < 0) {
                key_why[0] = 0;
            }
            return 0;
        }
        if (!keys->has_titlekek[kg]) {
            if (snprintf(key_why, 160, "prod.keys has no titlekek_%02x", kg) < 0) {
                key_why[0] = 0;
            }
            return 0;
        }
        NxAes k;
        uint8_t tk[16];
        memcpy(tk, tk_in, 16);
        nx_aes_init(&k, keys->titlekek[kg]);
        nx_aes_decrypt_block(&k, tk, tk);
        memcpy(key_raw, tk, 16);
        return 1;
    }
    if (!keys->has_kaek[kaek][kg]) {
        if (snprintf(
            key_why,
            160,
            "prod.keys has no key_area_key_%s_%02x",
            kaek == 0 ? "application" : kaek == 1 ? "ocean" : "system",
            kg
        ) < 0) {
            key_why[0] = 0;
        }
        return 0;
    }
    NxAes k;
    uint8_t area[0x40];
    nx_aes_init(&k, keys->kaek[kaek][kg]);
    nx_aes_ecb_decrypt(&k, hdr + 0x300, area, 0x40);
    memcpy(key_raw, area + 0x20, 16);
    return 1;
}

static int old_nca_name_cmp(const char *a, const char *b) {
    size_t la = strlen(a);
    size_t lb = strlen(b);
    int c = memcmp(a, b, la < lb ? la : lb);
    return c ? c : (la < lb ? -1 : la > lb);
}

static int old_nca_node_insert_pos(const NxNode *d, const char *name) {
    int lo = 0;
    int hi = d->nkids;
    while (lo < hi) {
        int m = (lo + hi) / 2;
        int c = old_nca_name_cmp(d->kids[m]->name, name);
        if (!c) {
            return -1;
        }
        if (c < 0) {
            lo = m + 1;
        } else {
            hi = m;
        }
    }
    return lo;
}

static NxNode *old_nca_node_find(NxNode *root, const char *path) {
    NxNode *n = root;
    while (*path && n) {
        if (*path == '/') {
            path++;
            continue;
        }
        const char *e = strchr(path, '/');
        size_t l = e ? (size_t)(e - path) : strlen(path);
        NxNode *f = NULL;
        for (int i = 0; i < n->nkids; i++) {
            if (strlen(n->kids[i]->name) == l && !memcmp(n->kids[i]->name, path, l)) {
                f = n->kids[i];
                break;
            }
        }
        n = f;
        path += l;
    }
    return n;
}

static void old_nca_hexid(char out[33], const uint8_t *id) {
    for (int i = 0; i < 16; i++) {
        if (snprintf(out + 2 * i, 3, "%02x", (unsigned)id[i]) < 0) {
            out[2 * i] = 0;
        }
    }
}

static int old_nca_parse_cnmt(
    const uint8_t *b,
    size_t len,
    int want_program,
    int *program_max,
    NxTitle *t
) {
    if (len < 0x20) {
        return -1;
    }
    memset(t, 0, sizeof *t);
    t->title_id = old_nca_u64(b);
    t->version = old_nca_u32(b + 8);
    int type = b[0xC];
    uint16_t ext = old_nca_u16(b + 0xE);
    uint16_t cc = old_nca_u16(b + 0x10);
    t->kind = type == 0x80 ? 0 : type == 0x81 ? 1 : type == 0x82 ? 2 : -1;
    t->app_id = t->kind == 0 ? t->title_id : (ext >= 8 && len >= 0x28 ? old_nca_u64(b + 0x20) : 0);
    for (uint32_t k = 0; k < cc; k++) {
        size_t ro = 0x20 + ext + 0x38 * k;
        if (ro + 0x38 > len) {
            break;
        }
        const uint8_t *r = b + ro;
        int ct = r[0x36];
        uint64_t sz = 0;
        for (int q = 5; q >= 0; q--) {
            sz = (sz << 8) | r[0x30 + q];
        }
        if (t->kind != 2) {
            if (ct == 1 && r[0x37] < 32) {
                t->programs |= 1u << r[0x37];
            }
            if (r[0x37] > *program_max && r[0x37] < 16) {
                *program_max = r[0x37];
            }
            if (r[0x37] != want_program) {
                continue;
            }
        }
        if (ct == 1 && !t->program[0]) {
            old_nca_hexid(t->program, r + 0x20);
            memcpy(t->program_sha, r, 32);
            t->program_size = sz;
        } else if (ct == 3 && !t->control[0]) {
            old_nca_hexid(t->control, r + 0x20);
            memcpy(t->control_sha, r, 32);
            t->control_size = sz;
        } else if (ct == 2 && !t->data[0]) {
            old_nca_hexid(t->data, r + 0x20);
            memcpy(t->data_sha, r, 32);
            t->data_size = sz;
        }
    }
    return 0;
}

static int old_nca_nacp_first_title(
    const uint8_t *tb,
    size_t tb_len,
    char name[256],
    char publisher[256]
) {
    size_t nt = tb_len / 0x300;
    for (size_t i = 0; i < nt; i++) {
        const uint8_t *e = tb + 0x300 * i;
        if (e[0]) {
            if (snprintf(name, 256, "%.255s", (const char *)e) < 0) {
                name[0] = 0;
            }
            if (snprintf(publisher, 256, "%.255s", (const char *)e + 0x200) < 0) {
                publisher[0] = 0;
            }
            return 1;
        }
    }
    return 0;
}

#endif
