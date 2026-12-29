// Server TLS verification (Mbed TLS, always required): PN_ONLINE_CA_FILE or legacy Nextendo CA, plus hex/base64 SPKI pins.
#include "pn_trust.h"
#include "pn_nextendo_ca.h"
#include "../../include/pn_multiplayer.h"
#include "../../include/pn_rt_env.h"
#include <mbedtls/pk.h>
#include <mbedtls/sha256.h>
#include <mbedtls/x509_crt.h>
#include <pthread.h>
#include <stdint.h>

static const char *const g_android_dirs[] = {"/apex/com.android.conscrypt/cacerts", "/system/etc/security/cacerts", NULL};
static const char *const *g_dirs = g_android_dirs;
static mbedtls_x509_crt g_system, g_provider;
static int g_nsystem, g_has_provider_ca;
static PnTrustPins g_pins;
static pthread_once_t g_once = PTHREAD_ONCE_INIT;

static void init(void) {
    mbedtls_x509_crt_init(&g_system); mbedtls_x509_crt_init(&g_provider);
    for (unsigned i = 0; g_dirs[i] && !g_nsystem; i++) {
        mbedtls_x509_crt_parse_path(&g_system, g_dirs[i]);
        for (const mbedtls_x509_crt *c = &g_system; c && c->raw.len; c = c->next) g_nsystem++;
    }
    const char *ca_file = pn_env_get("PN_ONLINE_CA_FILE"), *prov = pn_env_get("PN_ONLINE_PROVIDER");
    if (ca_file && *ca_file) g_has_provider_ca = !mbedtls_x509_crt_parse_file(&g_provider, ca_file);
    else if (pn_mp_trust_is_legacy_provider(prov)) {
        g_has_provider_ca = !mbedtls_x509_crt_parse(&g_provider, (const unsigned char *)pn_nextendo_ca_pem, sizeof pn_nextendo_ca_pem);
        pn_mp_trust_add_legacy_defaults(&g_pins);
    }
    pn_mp_trust_add_pins_env(&g_pins, pn_env_get("PN_ONLINE_PIN"));
    pn_mp_trust_add_pins_env(&g_pins, pn_env_get("PN_NEXTENDO_PIN"));
}
#define PIN_FORGIVES (MBEDTLS_X509_BADCERT_NOT_TRUSTED | MBEDTLS_X509_BADCERT_CN_MISMATCH)
static int verify_redirected(void *p, mbedtls_x509_crt *crt, int depth, uint32_t *flags) {
    pn_trust_t *t = p;
    if (!t->host[0] || !pn_mp_trust_can_forgive(depth, crt->next != NULL, *flags, PIN_FORGIVES)) return 0;
    unsigned char der[2048], h[32];
    int n = mbedtls_pk_write_pubkey_der((mbedtls_pk_context *)&crt->pk, der, sizeof der);
    if (n <= 0 || mbedtls_sha256(der + sizeof der - n, (size_t)n, h, 0)) return 0;
    if (pn_mp_trust_verify_redirected(&g_pins, t->host, h, depth, crt->next != NULL, flags, PIN_FORGIVES)) t->pinned = 1;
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
const char *pn_trust_how(const pn_trust_t *t) {
    return pn_mp_trust_how(t->pinned != 0, t->redirected != 0, g_has_provider_ca != 0);
}
int pn_trust_system_count(void) { pthread_once(&g_once, init); return g_nsystem; }
void pn_trust_set_system_dirs(const char *const *dirs) { g_dirs = dirs; }
