// Frame generation backend choice (engine/gfx/vk_android/vka_fg_backend.h, used by vka_framegen.c load): DM_FG_BACKEND read as lsfg, zerofg or auto, the backends
// tried in order for each build, a backend asked for by name never replaced by another, and the in-game panel's live switch.
#include <stdio.h>
#include <string.h>
#include "../../gfx/vk_android/vka_fg_backend.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

// the order as a string ("lsfg,zerofg"), for readable checks
static const char *order_of(const char *env, int lsfg_built, int zerofg_built) {
    static char s[64];
    int built[VKA_FG_NBACKENDS] = {[VKA_FG_LSFG] = lsfg_built, [VKA_FG_ZEROFG] = zerofg_built, [VKA_FG_LSFG4] = lsfg_built}, order[VKA_FG_NBACKENDS];
    int n = pn_fg_backend_order(pn_fg_backend_ask(env), built, order);
    s[0] = 0;
    for (int i = 0; i < n; i++) { if (i) strcat(s, ","); strcat(s, pn_fg_backend_name(order[i])); }
    return s;
}

static void ask(void) {
    CHECK(pn_fg_backend_ask(NULL) == VKA_FG_ASK_AUTO, "unset is auto");
    CHECK(pn_fg_backend_ask("lsfg") == VKA_FG_ASK_LSFG, "lsfg");
    CHECK(pn_fg_backend_ask("zerofg") == VKA_FG_ASK_ZEROFG, "zerofg");
    CHECK(pn_fg_backend_ask("lsfg4") == VKA_FG_ASK_LSFG4, "lsfg4");
    CHECK(pn_fg_backend_ask("ZeroFG") == VKA_FG_ASK_UNKNOWN, "names are lower case");
}

static void order(void) {
    // a build with LSFG only (today's): every value but zerofg tries LSFG, so nothing changes for it
    CHECK(!strcmp(order_of(NULL, 1, 0), "lsfg"), "%s", order_of(NULL, 1, 0));
    CHECK(!strcmp(order_of("auto", 1, 0), "lsfg"), "%s", order_of("auto", 1, 0));
    CHECK(!strcmp(order_of("lsfg", 1, 0), "lsfg"), "%s", order_of("lsfg", 1, 0));
    CHECK(!strcmp(order_of("bogus", 1, 0), "lsfg"), "an unknown value is auto");
    CHECK(!strcmp(order_of("zerofg", 1, 0), ""), "zerofg asked for in a build without it: nothing");
    // both: auto is LSFG when its Lossless.dll loads, else ZeroFG; a name is only that one
    CHECK(!strcmp(order_of(NULL, 1, 1), "lsfg,zerofg"), "%s", order_of(NULL, 1, 1));
    CHECK(!strcmp(order_of("auto", 1, 1), "lsfg,zerofg"), "%s", order_of("auto", 1, 1));
    CHECK(!strcmp(order_of("lsfg", 1, 1), "lsfg"), "lsfg asked for: never ZeroFG instead");
    CHECK(!strcmp(order_of("zerofg", 1, 1), "zerofg"), "zerofg asked for: never LSFG, no Lossless.dll read");
    CHECK(!strcmp(order_of("lsfg4", 1, 1), "lsfg4"), "lsfg4 asked for: never LSFG 3.1 or ZeroFG instead");
    // ZeroFG only
    CHECK(!strcmp(order_of(NULL, 0, 1), "zerofg"), "%s", order_of(NULL, 0, 1));
    CHECK(!strcmp(order_of("lsfg", 0, 1), ""), "lsfg asked for in a build without it: nothing");
    // neither (NX_LSFG off: vka_framegen.c reports "not in this build" before it asks)
    CHECK(!strcmp(order_of(NULL, 0, 0), ""), "%s", order_of(NULL, 0, 0));
}

// A generator picked in the in-game panel while the game runs: the running one is dropped and the choice made again, only when it differs
static void live_switch(void) {
    CHECK(!pn_fg_backend_switch(-1, VKA_FG_ASK_LSFG), "nothing set live: keep the start's");
    CHECK(!pn_fg_backend_switch(VKA_FG_ASK_ZEROFG, -1), "nothing picked yet: the next load takes the live ask");
    CHECK(!pn_fg_backend_switch(VKA_FG_ASK_ZEROFG, VKA_FG_ASK_ZEROFG), "the same generator: no rebuild");
    CHECK(pn_fg_backend_switch(VKA_FG_ASK_ZEROFG, VKA_FG_ASK_LSFG), "LSFG to ZeroFG");
    CHECK(pn_fg_backend_switch(VKA_FG_ASK_LSFG, VKA_FG_ASK_ZEROFG), "ZeroFG to LSFG");
    CHECK(pn_fg_backend_switch(VKA_FG_ASK_LSFG, VKA_FG_ASK_AUTO), "auto at the start, LSFG asked for by name");
    CHECK(pn_fg_backend_switch(VKA_FG_ASK_LSFG4, VKA_FG_ASK_LSFG), "LSFG 3.1 to LSFG 4");
    CHECK(!pn_fg_backend_switch(VKA_FG_ASK_UNKNOWN, VKA_FG_ASK_LSFG), "an unknown value never switches");
    // LSFG failed (no Lossless.dll), then Off: the failure is forgotten (state 0: off, and the next on loads again); a ready backend stays loaded
    CHECK(pn_fg_backend_state_when_off(-1) == 0, "fail -> off: not tried again yet");
    CHECK(pn_fg_backend_state_when_off(0) == 0, "never tried stays so");
    CHECK(pn_fg_backend_state_when_off(1) == 1, "a loaded backend stays loaded while off");
    CHECK(!strcmp(pn_fg_backend_ask_name(pn_fg_backend_ask("zerofg")), "zerofg") && !strcmp(pn_fg_backend_ask_name(pn_fg_backend_ask("lsfg")), "lsfg")
          && !strcmp(pn_fg_backend_ask_name(pn_fg_backend_ask(NULL)), "auto"), "ask names round-trip");
}

// ZeroFG's rules (third_party/zerofg/INTEGRATION.md) as crates/rt-vk-backend/src/framegen/zerofg.rs follows them
static void zerofg(void) {
    CHECK(VKA_FG_ZFG_CONTEXTS <= VKA_FG_ZFG_MAX_CONTEXTS, "%d contexts", VKA_FG_ZFG_CONTEXTS);
    // ZeroFG 1.3 rotates its descriptor-set copies per record: the count covers every record in flight (both slots, all their generated frames)
    CHECK(VKA_FG_ZFG_CONTEXTS >= VKA_FG_ZFG_SLOTS * VKA_FG_ZFG_GENS, "%d contexts for %d records in flight", VKA_FG_ZFG_CONTEXTS, VKA_FG_ZFG_SLOTS * VKA_FG_ZFG_GENS);
    for (unsigned ng = 1; ng <= 3; ng++) {   // x2, x3, x4
        int seen[VKA_FG_ZFG_MAX_CONTEXTS] = {0};
        for (unsigned k = 0; k < VKA_FG_ZFG_SLOTS; k++)
            for (size_t g = 0; g < ng; g++) {
                uint32_t c = pn_fg_backend_zfg_context(k, g);
                CHECK(c < VKA_FG_ZFG_MAX_CONTEXTS, "x%u slot %u gen %zu: context %u", ng + 1, k, g, c);
                if (c < VKA_FG_ZFG_MAX_CONTEXTS) { CHECK(!seen[c], "x%u: context %u used twice while both slots are in flight", ng + 1, c); seen[c] = 1; }
            }
        float last = 0;
        for (size_t g = 0; g < ng; g++) {
            float p = pn_fg_backend_zfg_phase(g, ng);
            CHECK(p > last && p < 1.0f, "x%u gen %zu: phase %f", ng + 1, g, p);
            last = p;
        }
    }
    CHECK(pn_fg_backend_zfg_phase(0, 1) == 0.5f, "x2: 0.5");
    CHECK(pn_fg_backend_zfg_phase(0, 3) == 0.25f && pn_fg_backend_zfg_phase(1, 3) == 0.5f && pn_fg_backend_zfg_phase(2, 3) == 0.75f, "x4: quarters");
    for (uint64_t c = 1; c < 10; c++) {
        CHECK(pn_fg_backend_zfg_ring(c) != pn_fg_backend_zfg_ring(c - 1), "frame %llu and the one before share a ring image", (unsigned long long)c);
        CHECK(pn_fg_backend_zfg_ring(c + 1) == pn_fg_backend_zfg_ring(c - 1), "the previous frame's ring image is (count + 1) & 1");
        CHECK(pn_fg_backend_zfg_sequence(c) > pn_fg_backend_zfg_sequence(c - 1) && pn_fg_backend_zfg_sequence(c), "sequences strictly increase and are never 0");
    }
    const uint32_t v12 = (1u << 22) | (2u << 12), v13 = (1u << 22) | (3u << 12), v14 = (1u << 22) | (4u << 12), v14p = v14 | 350;
    CHECK(pn_fg_backend_effective_api(v14p, v13 | 280) == (v13 | 280), "a 1.3 device on a 1.4 loader: the device's");
    CHECK(pn_fg_backend_effective_api(v13 | 200, v14p) == v13, "a 1.4 device on a 1.3 loader: the instance asks 1.3");
    CHECK(pn_fg_backend_effective_api(v14p, v14p) == v14, "both 1.4: the instance asks 1.4");
    CHECK(pn_fg_backend_effective_api(v14p, v12) == v12, "a 1.2 device stays under ZeroFG's floor");
}

int main(void) {
    ask();
    order();
    live_switch();
    zerofg();
    if (fails) { printf("t_android_fgbackend: %d failed\n", fails); return 1; }
    printf("t_android_fgbackend: ok\n");
    return 0;
}
