// Online account (PN_ONLINE=1): prefers provider id_token (PN_ONLINE_ID_TOKEN), else local RS256 token with game token.
#include "pn_net.h"
#include "../../include/pn_rt_env.h"
#include <inttypes.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <time.h>
#include <mbedtls/base64.h>
#include <mbedtls/md.h>
#include <mbedtls/pk.h>
#include <mbedtls/rsa.h>

#define WHY "online (engine/peanuts/net)"
#define UP(type, name) ((type)pn_upstream(name))
static void code_of(Result r, unsigned *a, unsigned *b) { *a = 2000 + (r & 0x1ff); *b = (r >> 9) & 0x1fff; }

// ---------- error applet ----------
PN_FORCE_BIG("_ZN2nn3err9ShowErrorENS_6ResultE", WHY ": error applet, logged on the host stack", void, pn_err_ShowRes, Result r) {
    unsigned a, b; code_of(r, &a, &b); DM_APPLET("error"); LOG("online: game asks to show error %04u-%04u (Result %#x)", a, b, r);
}
PN_FORCE_BIG("_ZN2nn3err9ShowErrorENS0_9ErrorCodeE", WHY ": error applet, logged on the host stack", void, pn_err_ShowCode, uint64_t c) {
    DM_APPLET("error"); LOG("online: game asks to show error %04u-%04u", (unsigned)(c & 0xffffffff), (unsigned)(c >> 32));
}
PN_FORCE_BIG("_ZN2nn3err9ShowErrorERKNS0_18ErrorResultVariantE", WHY ": error applet, logged on the host stack", void, pn_err_ShowVar, const uint8_t *v) {
    DM_APPLET("error");
    if (!v) { LOG("online: game asks to show an error (no variant)"); return; }
    uint32_t w[4]; memcpy(w, v, sizeof w);
    if (v[0] == 1) { unsigned a, b; code_of(w[1], &a, &b); LOG("online: game asks to show error %04u-%04u (Result %#x)", a, b, w[1]); }
    else if (v[0] == 2) LOG("online: game asks to show error %04u-%04u", w[1], w[2]);
    else LOG("online: game asks to show an error (variant %08x %08x %08x %08x)", w[0], w[1], w[2], w[3]);
}

// ---------- online identity ----------
static uint64_t g_pid = 0xcafe; static char g_nex[2048]; static char g_id_tok[4096];
static pthread_mutex_t g_nex_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_once_t g_id_once = PTHREAD_ONCE_INIT;
static int token_ok(const char *t) {
    size_t n = t ? strlen(t) : 0;
    if (!n || n >= sizeof g_nex) return 0;
    for (const char *c = t; *c; c++) if ((unsigned char)*c < 0x21 || *c == 0x7f || *c == '"' || *c == '\\') return 0;
    return 1;
}
static int id_token_ok(const char *t) {
    size_t n = t ? strlen(t) : 0; int dots = 0;
    if (n < 16 || n >= sizeof g_id_tok) return 0;
    for (const char *c = t; *c; c++) {
        unsigned char u = (unsigned char)*c;
        if (u == '.') dots++;
        else if (!((u >= 'A' && u <= 'Z') || (u >= 'a' && u <= 'z') || (u >= '0' && u <= '9') || u == '-' || u == '_')) return 0;
    }
    return dots == 2;
}
static int g_renewed, g_id_renewed;
static void id_init(void) {
    const char *p = pn_rt_online_env("PN_ONLINE_PID", "PN_NEXTENDO_PID"), *t = pn_rt_online_env("PN_ONLINE_TOKEN", "PN_NEXTENDO_TOKEN"), *it = pn_env_get("PN_ONLINE_ID_TOKEN");
    if (p && *p) g_pid = strtoull(p, NULL, 10);
    pthread_mutex_lock(&g_nex_mu);
    if (!g_renewed && token_ok(t)) snprintf(g_nex, sizeof g_nex, "%s", t);
    else if (!g_renewed && t && *t) LOG("[RED] online: account: invalid game token: left out");
    if (!g_id_renewed && id_token_ok(it)) snprintf(g_id_tok, sizeof g_id_tok, "%s", it);
    else if (!g_id_renewed && it && *it) LOG("[RED] online: account: invalid id_token: left out");
    int have = g_nex[0] != 0, have_id = g_id_tok[0] != 0;
    pthread_mutex_unlock(&g_nex_mu);
    LOG("online: account: %s, %s, direct id_token %s", g_pid != 0xcafe ? "PID set" : "no PID", have ? "game token set" : "no game token", have_id ? "yes" : "no");
}
__attribute__((visibility("default"))) void nxhost_nextendo_token(const char *t) {
    if (!token_ok(t)) { LOG("[RED] online: account: a renewed game token that is not one: old one stays"); return; }
    pthread_mutex_lock(&g_nex_mu); snprintf(g_nex, sizeof g_nex, "%s", t); g_renewed = 1; pthread_mutex_unlock(&g_nex_mu);
    LOG("online: account: a renewed game token");
}
__attribute__((visibility("default"))) void nxhost_online_id_token(const char *t) {
    if (!id_token_ok(t)) { LOG("[RED] online: account: a renewed id_token is invalid: old one stays"); return; }
    pthread_mutex_lock(&g_nex_mu); snprintf(g_id_tok, sizeof g_id_tok, "%s", t); g_id_renewed = 1; pthread_mutex_unlock(&g_nex_mu);
    LOG("online: account: a renewed direct id_token");
}
static size_t b64url(const unsigned char *in, size_t n, char *out, size_t cap) {
    size_t k = 0;
    if (mbedtls_base64_encode((unsigned char *)out, cap, &k, in, n)) return 0;
    while (k && out[k - 1] == '=') k--;
    for (size_t i = 0; i < k; i++) out[i] = out[i] == '+' ? '-' : out[i] == '/' ? '_' : out[i];
    out[k] = 0; return k;
}
static void hex(char *out, size_t bytes) { unsigned char b[32]; pn_random(NULL, b, bytes); for (size_t i = 0; i < bytes; i++) sprintf(out + 2 * i, "%02x", b[i]); }

static mbedtls_pk_context g_key; static int g_key_ok;
static pthread_once_t g_key_once = PTHREAD_ONCE_INIT;
static void key_init(void) {
    struct timespec a, b; clock_gettime(CLOCK_MONOTONIC, &a);
    mbedtls_pk_init(&g_key);
    g_key_ok = !mbedtls_pk_setup(&g_key, mbedtls_pk_info_from_type(MBEDTLS_PK_RSA)) && !mbedtls_rsa_gen_key(mbedtls_pk_rsa(g_key), pn_random, NULL, 2048, 65537);
    clock_gettime(CLOCK_MONOTONIC, &b);
    LOG("online: account: id_token signing key %s (%lld ms)", g_key_ok ? "made" : "[RED] could not be made", (long long)((b.tv_sec - a.tv_sec) * 1000 + (b.tv_nsec - a.tv_nsec) / 1000000));
}

static const char *installed_version(void) {
    const char *v = NULL, *bid = dm_main_build();
#ifdef DM_RUNTIME_PROFILE
    for (unsigned j = 0; j < g_profile.ndisplay_versions; j++) if (!strcasecmp(bid, g_profile.display_versions[j].build)) v = g_profile.display_versions[j].ver;
#elif defined(DM_GAME_DISPLAY_VERSIONS)
    static const struct { const char *build, *ver; } k[] = {DM_GAME_DISPLAY_VERSIONS};
    for (unsigned j = 0; j < sizeof k / sizeof *k; j++) if (!strcasecmp(bid, k[j].build)) v = k[j].ver;
#endif
    if (!v || !*v || strlen(v) > 15) return NULL;
    for (const char *c = v; *c; c++) if (!((*c >= '0' && *c <= '9') || *c == '.')) return NULL;
    return v;
}

static int make_token(char *out, size_t cap) {
    pthread_once(&g_id_once, id_init);
    pthread_mutex_lock(&g_nex_mu);
    size_t dlen = strlen(g_id_tok);
    if (dlen && dlen < cap) { memcpy(out, g_id_tok, dlen + 1); pthread_mutex_unlock(&g_nex_mu); return (int)dlen; }
    char nex[sizeof g_nex]; memcpy(nex, g_nex, sizeof nex);
    pthread_mutex_unlock(&g_nex_mu);
    pthread_once(&g_key_once, key_init);
    if (!g_key_ok) return -1;
    static const char *iss = "https://e0d67c509fb203858ebcb2fe3f88c2aa.baas.nintendo.com", *jku = "https://e0d67c509fb203858ebcb2fe3f88c2aa.baas.nintendo.com/1.0.0/certificates";
    long long now = (long long)time(NULL);
    char sub[33], di[33], bsdid[33], jti[37], r[33];
    hex(sub, 16); hex(di, 16); hex(bsdid, 16); hex(r, 16);
    snprintf(jti, sizeof jti, "%.8s-%.4s-4%.3s-a%.3s-%.12s", r, r + 8, r + 12, r + 15, r + 18);
    const char *tv = installed_version();
    static _Atomic int tv_logged;
    if (!atomic_exchange(&tv_logged, 1)) LOG("online: account: id_token's installed version (tv) %s", tv ? tv : "[RED] not known for this build: left out");
    char head[256], *body = malloc(4096); if (!body) return -1;
    const char *prov = pn_env_get("PN_ONLINE_PROVIDER");
    const char *kid = pn_rt_online_token_kid(prov);
    const char *claim = pn_rt_online_token_claim(prov);
    snprintf(head, sizeof head, "{\"alg\":\"RS256\",\"kid\":\"%s\",\"typ\":\"id_token\",\"jku\":\"%s\"}", kid, jku);
    snprintf(body, 4096, "{\"sub\":\"%s\",\"aud\":\"ed9e2f05d286f7b8\",\"iss\":\"%s\",\"typ\":\"id_token\",\"iat\":%lld,\"exp\":%lld,\"jku\":\"%s\",\"jti\":\"%s\","
             "\"di\":\"%s\",\"sn\":\"XAW10000000000\",\"bs:did\":\"%s\",\"hm\":true,"
             "\"nintendo\":{\"dt\":\"NX Prod 1\",\"pc\":\"HAC\",\"di\":\"%s\",\"sn\":\"XAW10000000000\",\"ist\":false},%s%s%s\"%s\":\"%s\"}",
             sub, iss, now, now + 3 * 60 * 60, jku, jti, di, bsdid, di, tv ? "\"tv\":\"" : "", tv ? tv : "", tv ? "\"," : "", claim, nex);
    size_t k = b64url((const unsigned char *)head, strlen(head), out, cap);
    if (!k || k + 2 >= cap) { free(body); return -1; }
    out[k++] = '.';
    size_t m = b64url((const unsigned char *)body, strlen(body), out + k, cap - k); free(body);
    if (!m || k + m + 2 >= cap) return -1;
    k += m;
    unsigned char hash[32], sig[512]; size_t sl = 0;
    if (mbedtls_md(mbedtls_md_info_from_type(MBEDTLS_MD_SHA256), (const unsigned char *)out, k, hash) ||
        mbedtls_pk_sign(&g_key, MBEDTLS_MD_SHA256, hash, sizeof hash, sig, sizeof sig, &sl, pn_random, NULL)) return -1;
    out[k++] = '.';
    m = b64url(sig, sl, out + k, cap - k);
    return m ? (int)(k + m) : -1;
}

// ---------- network service account ----------
PN_FORCE_BIG("_ZN2nn7account32IsNetworkServiceAccountAvailableEPbRKNS0_10UserHandleE", WHY ": the online account", Result, pn_acc_IsNsa, uint8_t *out, const void *u) {
    (void)u; if (out) *out = 1; return RES_OK;
}
PN_FORCE_BIG("_ZN2nn7account36EnsureNetworkServiceAccountAvailableERKNS0_10UserHandleE", WHY ": the online account", Result, pn_acc_EnsureNsa, const void *u) { (void)u; return RES_OK; }
PN_FORCE_BIG("_ZN2nn7account26GetNetworkServiceAccountIdEPNS0_23NetworkServiceAccountIdERKNS0_10UserHandleE", WHY ": the online PID", Result, pn_acc_NsaId, uint64_t *id, const void *u) {
    (void)u; pthread_once(&g_id_once, id_init); if (id) *id = g_pid; return RES_OK;
}
PN_FORCE_BIG("_ZN2nn7account44EnsureNetworkServiceAccountIdTokenCacheAsyncEPNS0_12AsyncContextERKNS0_10UserHandleE", WHY ": succeeds", Result, pn_acc_EnsureToken, void *ctx, const void *u) {
    (void)ctx; (void)u; pthread_once(&g_id_once, id_init);
    pthread_mutex_lock(&g_nex_mu); int direct = g_id_tok[0] != 0; pthread_mutex_unlock(&g_nex_mu);
    if (!direct) pthread_once(&g_key_once, key_init);
    return RES_OK;
}
PN_FORCE_BIG("_ZN2nn7account12AsyncContext9GetResultEv", WHY ": the account's requests succeed", Result, pn_acc_AsyncResult, void *self) { (void)self; return RES_OK; }
PN_FORCE_BIG("_ZN2nn7account37LoadNetworkServiceAccountIdTokenCacheEPmPcmRKNS0_10UserHandleE", WHY ": the online id_token", Result, pn_acc_LoadToken, uint64_t *n, char *b, uint64_t cap, const void *u) {
    (void)u;
    char *t = malloc(8192); int k = t ? make_token(t, 8192) : -1;
    if (k < 0 || !b || (uint64_t)k >= cap) { LOG("online: account: id_token %s (buffer %" PRIu64 ")", k < 0 ? "[RED] not made" : "does not fit", cap); free(t); if (n) *n = 0; return RES_FAIL; }
    memcpy(b, t, (size_t)k + 1); free(t);
    if (n) *n = (uint64_t)k;
    LOG("online: account: id_token handed out (%d bytes)", k);
    return RES_OK;
}
PN_FORCE_BIG("_ZN2nn7account29LoadCachedNintendoAccountInfoEPNS0_25CachedNintendoAccountInfoERKNS0_10UserHandleEPvm", WHY ": the account's country", Result, pn_acc_NaInfo, void *info, const void *u, void *buf, uint64_t n) {
    const char *cc = pn_rt_online_env("PN_ONLINE_COUNTRY", "PN_NEXTENDO_COUNTRY");
    int ok = cc && strlen(cc) == 2 && cc[0] >= 'A' && cc[0] <= 'Z' && cc[1] >= 'A' && cc[1] <= 'Z';
    static _Atomic int once;
    if (ok && info) {
        memset(info, 0, 0x24); memcpy((char *)info + 0x20, cc, 2);
        if (!atomic_exchange(&once, 1)) LOG("online: account LoadCachedNintendoAccountInfo: country set (not logged)");
        return RES_OK;
    }
    Result r = UP(Result (*)(void *, const void *, void *, uint64_t), "_ZN2nn7account29LoadCachedNintendoAccountInfoEPNS0_25CachedNintendoAccountInfoERKNS0_10UserHandleEPvm")(info, u, buf, n);
    if (!atomic_exchange(&once, 1)) { unsigned a, c; code_of(r, &a, &c); LOG("online: account LoadCachedNintendoAccountInfo -> %04u-%04u (no country)", a, c); }
    return r;
}
