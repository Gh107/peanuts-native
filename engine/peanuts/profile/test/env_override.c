// profile_rt_env_overrides (rt-config): DM_<KEY>=0 / 1 replaces a loaded profile's switch for one run, anything else leaves it, and the message
// names what changed. Built and run once by scripts/check-runtime-profile.sh against any title's profile.bin
#include "profile_rt.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "../../../include/pn_engine_config.h"
static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL: "); printf(__VA_ARGS__); printf("\n"); } } while (0)

static void one(const char *env, uint32_t *field) {
    char msg[256], want[64];
    unsetenv(env); uint32_t was = *field; pn_rt_env_refresh(); profile_rt_env_overrides(msg, sizeof msg);
    CHECK(*field == was, "%s unset: the profile's %u kept, got %u", env, was, *field);
    for (int v = 0; v < 2; v++) {
        setenv(env, v ? "1" : "0", 1); pn_rt_env_refresh(); profile_rt_env_overrides(msg, sizeof msg);
        snprintf(want, sizeof want, "%s=%d", env, v);
        CHECK(*field == (uint32_t)v, "%s=%d: field %u", env, v, *field);
        CHECK(strstr(msg, want) != NULL, "%s=%d: the message names it: '%s'", env, v, msg);
    }
    setenv(env, "yes", 1); *field = was; pn_rt_env_refresh(); profile_rt_env_overrides(msg, sizeof msg);
    CHECK(*field == was, "%s=yes: ignored, got %u", env, *field);
    CHECK(strstr(msg, env) == NULL, "%s=yes: not in the message '%s'", env, msg);
    unsetenv(env);
}
int main(int argc, char **argv) {
    if (argc != 2) { fprintf(stderr, "usage: env_override <profile.bin>\n"); return 2; }
    const char *err = profile_rt_load(argv[1]);
    if (err) { fprintf(stderr, "profile_rt_load: %s\n", err); return 2; }
    one("DM_AVC_LOW_LATENCY", &g_profile.avc_low_latency);
    one("DM_RENDER_COND", &g_profile.render_cond);
    one("DM_TAIL_DECLARED_SIZES", &g_profile.tail_declared_sizes);
    char msg[8]; setenv("DM_AVC_LOW_LATENCY", "0", 1); pn_rt_env_refresh(); profile_rt_env_overrides(msg, sizeof msg);   // a short buffer stays terminated
    CHECK(memchr(msg, 0, sizeof msg) != NULL, "a short message buffer is terminated");
    printf("env_override: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
