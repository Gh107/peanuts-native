// SPDX-License-Identifier: GPL-3.0-only
// The rules of engine/host/hle_account.c as they were before crates/rt-horizon/src/account.rs, for compare_account.c: copied as they stood, only pn_env_get, LOG and the front
// end's picker are the test's, and the user selector is a function of its own.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static char g_log[8192]; static size_t g_nlog;
#define LOG(fmt, ...) ((void)(g_nlog += (size_t)snprintf(g_log + g_nlog, sizeof g_log - g_nlog, fmt "\n", ##__VA_ARGS__)))
static const char *g_env_users, *g_env_user;
static const char *pn_env_get(const char *name) { return strcmp(name, "DM_USERS") ? g_env_user : g_env_users; }
static int front_user_select(const char *const *names, const int *offered, int n, int def);
typedef int Result;
#define RES_OK 0
typedef struct { uint64_t v[2]; } Uid;                 // nn::account::Uid, 16 bytes
static const Uid k_uid = {{0x78626c0000000001ull, 0x53574e4154495645ull}};   // Non-zero means valid
#define USERS_MAX 8                                                           // the console's limit
#define RES_ACC_CANCELLED ((Result)(124 | (1 << 9)))                          // account module 124, description 1: the user selector was cancelled (2124-0001)

typedef struct { Uid uid; char name[33]; } user_t;
static user_t g_users[USERS_MAX]; static int g_nusers, g_def;
static int uid_eq(const Uid *a, const Uid *b) { return a->v[0] == b->v[0] && a->v[1] == b->v[1]; }
static int hexv(char c) { return c >= '0' && c <= '9' ? c - '0' : c >= 'a' && c <= 'f' ? c - 'a' + 10 : c >= 'A' && c <= 'F' ? c - 'A' + 10 : -1; }
static int uid_parse(const char *s, Uid *out) {   // 32 hex digits → the Uid (v[0] first); 1 when valid and not zero
    uint64_t w[2] = {0, 0};
    for (int i = 0; i < 32; i++) { int h = hexv(s[i]); if (h < 0) return 0; w[i / 16] = w[i / 16] << 4 | (uint64_t)h; }
    out->v[0] = w[0]; out->v[1] = w[1];
    return (w[0] | w[1]) != 0;
}
static void uid_hex(const Uid *u, char out[33]) { snprintf(out, 33, "%016llx%016llx", (unsigned long long)u->v[0], (unsigned long long)u->v[1]); }
static void users_load(void) {
    const char *e = pn_env_get("DM_USERS");
    for (const char *p = e; p && *p && g_nusers < USERS_MAX; ) {
        const char *end = strchr(p, ','); size_t len = end ? (size_t)(end - p) : strlen(p);
        user_t u; memset(&u, 0, sizeof u);
        if (len > 33 && p[32] == ':' && uid_parse(p, &u.uid)) {
            size_t o = 0;
            for (size_t i = 33; i < len && o < 32; i++) {   // the name, percent-decoded (so a comma or a colon in it cannot end the entry)
                if (p[i] == '%' && i + 2 < len && hexv(p[i + 1]) >= 0 && hexv(p[i + 2]) >= 0) { u.name[o++] = (char)(hexv(p[i + 1]) << 4 | hexv(p[i + 2])); i += 2; }
                else u.name[o++] = p[i];
            }
            int dup = 0; for (int k = 0; k < g_nusers; k++) dup |= uid_eq(&g_users[k].uid, &u.uid);
            if (!dup) g_users[g_nusers++] = u; else LOG("[RED] account: DM_USERS names user %.32s twice: the second is left out", p);
        } else LOG("[RED] account: DM_USERS entry \"%.*s\" is not <32 hex digits>:<name>: left out", (int)(len > 60 ? 60 : len), p);
        p = end ? end + 1 : p + len;
    }
    if (!g_nusers) {   // one local user, as before
        g_users[0].uid = k_uid; strncpy(g_users[0].name, "Player", 32); g_nusers = 1;
    }
    for (int k = 0; k < g_nusers; k++) if (!g_users[k].name[0]) snprintf(g_users[k].name, sizeof g_users[k].name, "Player %d", k + 1);
    const char *d = pn_env_get("DM_USER"); Uid du;
    if (d && *d && uid_parse(d, &du)) {
        for (int k = 0; k < g_nusers; k++) if (uid_eq(&g_users[k].uid, &du)) g_def = k;
        if (!uid_eq(&g_users[g_def].uid, &du)) LOG("[RED] account: DM_USER %s is none of the %d users: the first starts", d, g_nusers);
    }
    if (g_nusers > 1 || e) {
        char h[33]; uid_hex(&g_users[g_def].uid, h);
        LOG("account: %d user(s), the game starts with %s (%s)", g_nusers, g_users[g_def].name, h);
    }
}
static void users(void) {}   // the test loads them
static int user_index(const Uid *u) { users(); if (!u) return -1; for (int k = 0; k < g_nusers; k++) if (uid_eq(&g_users[k].uid, u)) return k; return -1; }
int dm_account_save_dir(const void *uid, const char *base, char *out, size_t cap) {
    const Uid *u = uid;
    if (!u || uid_eq(u, &k_uid) || !(u->v[0] | u->v[1])) { snprintf(out, cap, "%s", base); return 1; }
    char h[33]; uid_hex(u, h);
    snprintf(out, cap, "%s_user_%s", base, h);
    return 0;
}
static Result old_select(Uid *out, const void *settings) {
    users();
    const Uid *inv = settings; const uint8_t *s = settings;
    int offered[USERS_MAX], nof = 0, last = -1;
    for (int k = 0; k < g_nusers; k++) {
        offered[k] = 1;
        for (int j = 0; settings && j < 8; j++) if ((inv[j].v[0] | inv[j].v[1]) && uid_eq(&inv[j], &g_users[k].uid)) offered[k] = 0;
        if (offered[k]) { nof++; last = k; }
    }
    if (!nof) { LOG("account: user selector: every user is on the game's list of users not to offer: cancelled"); return RES_ACC_CANCELLED; }
    int pick;
    if (g_nusers == 1 || (nof == 1 && settings && s[0x80])) pick = last;   // one user (as before), or one to offer with skipping allowed
    else {
        const char *names[USERS_MAX]; for (int k = 0; k < g_nusers; k++) names[k] = g_users[k].name;
        pick = front_user_select(names, offered, g_nusers, g_def);
        if (pick == -2) pick = offered[g_def] ? g_def : last;   // no picker: the preselected user, else one the game offers
        if (pick < 0 || pick >= g_nusers || !offered[pick]) { LOG("account: user selector cancelled"); return RES_ACC_CANCELLED; }
    }
    LOG("account: user selector: %s (%d of %d offered)", g_users[pick].name, nof, g_nusers);
    *out = g_users[pick].uid; return RES_OK;
}
static const char *user_image_why(const uint8_t *b, size_t n) {
    for (size_t i = 2; i + 4 <= n;) {
        if (b[i] != 0xff) return "not a readable JPEG";
        uint8_t m = b[i + 1];
        if (m == 0xff) { i++; continue; }                                   // fill byte
        if (m == 0xd8 || m == 0x01 || (m >= 0xd0 && m <= 0xd7)) { i += 2; continue; }   // markers without a length
        if (m == 0xd9 || m == 0xda) return "a JPEG with no frame header";  // EOI or SOS before any SOF
        size_t len = ((size_t)b[i + 2] << 8) | b[i + 3];
        if (len < 2 || i + 2 + len > n) return "not a readable JPEG";
        if (m >= 0xc0 && m <= 0xcf && m != 0xc4 && m != 0xc8 && m != 0xcc) {   // a frame header (SOFn)
            if (m != 0xc0) return m == 0xc2 ? "a progressive JPEG" : "a JPEG that is not baseline";
            if (len < 8) return "not a readable JPEG";
            const uint8_t *f = b + i + 4;
            unsigned bits = f[0], h = (unsigned)(f[1] << 8 | f[2]), w = (unsigned)(f[3] << 8 | f[4]), comps = f[5];
            if (bits != 8) return "a JPEG of more than 8 bits";
            if (w != 256 || h != 256) return "a JPEG that is not 256 x 256";
            if (comps != 1 && comps != 3) return "a JPEG with neither one nor three components";
            return NULL;
        }
        i += 2 + len;
    }
    return "a JPEG with no frame header";
}
