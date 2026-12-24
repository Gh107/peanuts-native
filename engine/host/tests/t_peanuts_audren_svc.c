// the audio renderer service of an SDK with no renderer of its own (hle_audren_svc.c, with hle_sf.c), without a guest:
//   - a renderer opened on a plain session lives on the host session it moves to the client (sf_session_slot), answers there, and closes with it (its thread joined);
//   - an update there reaches the mixer, and one with too short an output is refused (the mixer's own tests: crates/rt-horizon/src/audren_svc.rs).
// make GAME=<id> peanuts-audren-svc (x86 Linux, built as if for Android arm64 like the other peanuts tests)
#include "../hle.h"
#undef HLE_FORCE
#define HLE_FORCE(mangled, why, ret, cname, ...) static ret cname(__VA_ARGS__)
#undef HLE_FORCE_BIG
#define HLE_FORCE_BIG HLE_FORCE
#include "../hle_sf.c"
#include "../hle_audren_svc.c"

static int checks, fails;
#define CHECK(c, msg) do { checks++; if (!(c)) { fails++; fprintf(stderr, "FAIL: %s (line %d)\n", msg, __LINE__); } } while (0)

// The host's side the service calls, as stand-ins
static int events;
uint32_t hle_new_event(uint32_t *write_end) { events++; if (write_end) *write_end = 0x2000 + events; return 0x1000 + events; }
int hle_signal_event_handle(uint32_t write_end) { (void)write_end; return 1; }
uint32_t hle_dup_readable_handle(uint32_t h) { return h; }
static int g_pcm_opened, g_pcm_closed;
void *dm_pcmout_open(int ch) { (void)ch; g_pcm_opened++; return &g_pcm_opened; }
void dm_pcmout_close(void *k) { (void)k; g_pcm_closed++; }
void dm_pcmout_start(void *k) { (void)k; }
int dm_pcmout_append(void *k, void *b) { (void)k; (void)b; return 0; }
void *dm_pcmout_released(void *k) { (void)k; return NULL; }
void dm_pcmout_wait(void *k, int ms) { (void)k; (void)ms; }
void *guest_sym(const char *name) { (void)name; return NULL; }   // no ExecuteAudioRendererRendering: the service serves
uint64_t now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + (uint64_t)t.tv_nsec; }

int main(void) {
    // ---- a renderer opened on a plain session: it lives on the session it moves to the client ----
    uint32_t mgr = 0;
    CHECK(h_sf_Connect(&mgr, "audren:u") == RES_OK && mgr, "audren:u is served by the host");
    int mslot = sf_session_slot(mgr);
    CHECK(mslot >= 0, "the manager's session has a slot");
    int32_t par[8] = {48000, 240, 24, 0, 16, 1, 0, 0};
    sf_req q; memset(&q, 0, sizeof q);
    q.name = "audren:u"; q.slot = mslot; q.cmd = 0; q.in = (const uint8_t *)par; q.nin = sizeof par;
    CHECK(dm_audren_serve(&q) == RES_OK && q.move, "OpenAudioRenderer moves a session to the client");
    int rslot = sf_session_slot(q.move);
    CHECK(rslot >= 0 && rslot != mslot, "the renderer's session is its own slot");
    sf_req g; memset(&g, 0, sizeof g); g.name = "audren:r"; g.slot = rslot; g.cmd = 0;
    uint32_t rate = 0;
    CHECK(dm_audren_serve(&g) == RES_OK && g.nout == 4, "GetSampleRate on the renderer's session");
    memcpy(&rate, g.out, 4);
    CHECK(rate == 48000, "the renderer found by its session answers its own rate");
    static uint32_t in[16 + 8] = {0x31564552, 0, 0x20}; static uint8_t out[0x200];   // one memory pool, asked to attach
    in[16 + 4] = 4;
    g.cmd = 4; g.na = g.nb = 1; g.a[0] = (sf_buf){(uintptr_t)in, sizeof in}; g.b[0] = (sf_buf){(uintptr_t)out, sizeof out};
    CHECK(dm_audren_serve(&g) == RES_OK && out[0x40] == 5, "RequestUpdate attaches the memory pool");
    g.b[0].size = 0x100;
    CHECK(dm_audren_serve(&g) == RES_FAIL, "RequestUpdate with too short an output fails");
    sf_req c; memset(&c, 0, sizeof c); c.name = "audren:r"; c.slot = rslot; c.cmd = SF_CLOSE;
    CHECK(dm_audren_serve(&c) == RES_OK, "the session's close");
    CHECK(ren_find(rslot, 0) == NULL, "the renderer closed with its session");
    CHECK(g_pcm_opened == 1 && g_pcm_closed == 1, "its render thread ran and ended (the output opened and closed once)");

    fprintf(stderr, "t_peanuts_audren_svc: %d checks, %d failed\n", checks, fails);
    return fails != 0;
}
