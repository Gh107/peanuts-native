// Server TLS verification (Mbed TLS, always required): PN_ONLINE_CA_FILE or legacy Nextendo CA, plus hex/base64 SPKI pins.
#include "pn_trust.h"
#include "pn_nextendo_ca.h"
#include "../../include/pn_rt_env.h"
#include <mbedtls/base64.h>
#include <mbedtls/pk.h>
#include <mbedtls/sha256.h>
#include <mbedtls/x509_crt.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
static const struct { const char *host, *key; } g_default_pins[] = {
    {"g2b309e01-lp1.s.n.srv.nintendo.net", "770551f13152f3d55370de6c039d3859cff0d39882f27c6c9fc6cfdb327d74b8"},
    {"api.hac.lp1.acbaa.srv.nintendo.net", "02baa0f93c8d4f9ccf2791b4cac820e04ae7ca2fd461d73b81619e34ff95b925"},
};
static const char *const g_android_dirs[] = {"/apex/com.android.conscrypt/cacerts", "/system/etc/security/cacerts", NULL};
static const char *const *g_dirs = g_android_dirs;
static mbedtls_x509_crt g_system, g_provider;
static int g_nsystem, g_has_provider_ca;
static struct { char host[128]; uint8_t key[32]; } g_pins[16]; static unsigned g_npins;
static pthread_once_t g_once = PTHREAD_ONCE_INIT;

static int hexval(char c) { return c >= '0' && c <= '9' ? c - '0' : c >= 'a' && c <= 'f' ? c - 'a' + 10 : c >= 'A' && c <= 'F' ? c - 'A' + 10 : -1; }
static int decode_pin(const char *s, size_t n, uint8_t out[32]) {
    while (n && *s == ' ') s++, n--; while (n && s[n - 1] == ' ') n--;
    if (n > 7 && !strncasecmp(s, "sha256/", 7)) { s += 7; n -= 7; }
    if (n == 64) {
        for (int i = 0; i < 32; i++) { int a = hexval(s[2 * i]), b = hexval(s[2 * i + 1]); if (a < 0 || b < 0) return 0; out[i] = (uint8_t)(a << 4 | b); }
        return 1;
    }
    if (n >= 43 && n <= 44) {
        unsigned char tmp[48]; size_t k = 0; char b64[48]; memcpy(b64, s, n); if (n == 43) b64[n++] = '='; b64[n] = 0;
        for (size_t i = 0; i < n; i++) { if (b64[i] == '-') b64[i] = '+'; else if (b64[i] == '_') b64[i] = '/'; }
        if (!mbedtls_base64_decode(tmp, sizeof tmp, &k, (const unsigned char *)b64, n) && k == 32) { memcpy(out, tmp, 32); return 1; }
    }
    return 0;
}
static void add_pin(const char *host, size_t hn, const char *s, size_t n) {
    while (hn && *host == ' ') host++, hn--;
    while (hn && host[hn - 1] == ' ') hn--;
    if (!hn || hn >= sizeof g_pins[0].host || g_npins >= sizeof g_pins / sizeof *g_pins) return;
    uint8_t p[32];
    if (!decode_pin(s, n, p)) return;
    memcpy(g_pins[g_npins].host, host, hn); g_pins[g_npins].host[hn] = 0; memcpy(g_pins[g_npins].key, p, 32); g_npins++;
}
static void add_pins_env(const char *e) {
    for (const char *p = e; p && *p;) {
        const char *q = strchr(p, ','), *eq = strchr(p, '='); size_t n = q ? (size_t)(q - p) : strlen(p);
        if (eq && eq < p + n) add_pin(p, (size_t)(eq - p), eq + 1, (size_t)(p + n - eq - 1));
        p = q ? q + 1 : NULL;
    }
}
static void init(void) {
    mbedtls_x509_crt_init(&g_system); mbedtls_x509_crt_init(&g_provider);
    for (unsigned i = 0; g_dirs[i] && !g_nsystem; i++) {
        mbedtls_x509_crt_parse_path(&g_system, g_dirs[i]);
        for (const mbedtls_x509_crt *c = &g_system; c && c->raw.len; c = c->next) g_nsystem++;
    }
    const char *ca_file = pn_env_get("PN_ONLINE_CA_FILE"), *prov = pn_env_get("PN_ONLINE_PROVIDER");
    int legacy = !prov || !*prov || !strcasecmp(prov, "nextendo");
    if (ca_file && *ca_file) g_has_provider_ca = !mbedtls_x509_crt_parse_file(&g_provider, ca_file);
    else if (legacy) {
        g_has_provider_ca = !mbedtls_x509_crt_parse(&g_provider, (const unsigned char *)pn_nextendo_ca_pem, sizeof pn_nextendo_ca_pem);
        for (unsigned i = 0; i < sizeof g_default_pins / sizeof *g_default_pins; i++)
            add_pin(g_default_pins[i].host, strlen(g_default_pins[i].host), g_default_pins[i].key, strlen(g_default_pins[i].key));
    }
    add_pins_env(pn_env_get("PN_ONLINE_PIN"));
    add_pins_env(pn_env_get("PN_NEXTENDO_PIN"));
}
static int key_pinned(const mbedtls_x509_crt *crt, const char *host) {
    unsigned char der[2048], h[32];
    if (!host || !*host) return 0;
    int n = mbedtls_pk_write_pubkey_der((mbedtls_pk_context *)&crt->pk, der, sizeof der);
    if (n <= 0 || mbedtls_sha256(der + sizeof der - n, (size_t)n, h, 0)) return 0;
    for (unsigned i = 0; i < g_npins; i++) if ((!strcmp(g_pins[i].host, "*") || !strcasecmp(g_pins[i].host, host)) && !memcmp(h, g_pins[i].key, 32)) return 1;
    return 0;
}
#define PIN_FORGIVES (MBEDTLS_X509_BADCERT_NOT_TRUSTED | MBEDTLS_X509_BADCERT_CN_MISMATCH)
static int verify_redirected(void *p, mbedtls_x509_crt *crt, int depth, uint32_t *flags) {
    pn_trust_t *t = p;
    if (depth == 0 && *flags && !(*flags & ~(uint32_t)PIN_FORGIVES) && crt->next == NULL && key_pinned(crt, t->host)) { *flags = 0; t->pinned = 1; }
    return 0;
}
void pn_trust_conf(mbedtls_ssl_config *conf, pn_trust_t *t) {
    pthread_once(&g_once, init);
    t->pinned = 0;
    mbedtls_ssl_conf_authmode(conf, MBEDTLS_SSL_VERIFY_REQUIRED);
    if (t->redirected) {
        mbedtls_ssl_conf_ca_chain(conf, g_has_provider_ca ? &g_provider : &g_system, NULL);
        mbedtls_ssl_conf_verify(conf, verify_redirected, t);
    } else mbedtls_ssl_conf_ca_chain(conf, &g_system, NULL);
}
uint32_t pn_trust_verify(pn_trust_t *t, mbedtls_x509_crt *chain) {
    pthread_once(&g_once, init);
    uint32_t flags = 0; t->pinned = 0;
    if (t->redirected) mbedtls_x509_crt_verify(chain, g_has_provider_ca ? &g_provider : &g_system, NULL, t->host[0] ? t->host : NULL, &flags, verify_redirected, t);
    else mbedtls_x509_crt_verify(chain, &g_system, NULL, t->host[0] ? t->host : NULL, &flags, NULL, NULL);
    return flags;
}
const char *pn_trust_how(const pn_trust_t *t) { return t->pinned ? "its pinned key" : t->redirected && g_has_provider_ca ? "the provider's CA" : "the system's CAs"; }
int pn_trust_system_count(void) { pthread_once(&g_once, init); return g_nsystem; }
void pn_trust_set_system_dirs(const char *const *dirs) { g_dirs = dirs; }
