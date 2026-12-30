// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/sf.rs against the C it was ported from (services.h): random connects, control requests, closes and messages (whole, cut short, of other types, for
// domains and plain sessions) on the sessions of every kind of service, with and without DM_SF_TRACE. Built and run by tests/test_services_old_c.py.
#include "services.h"
// what hle.h had for this file
#define SF_CLOSE PN_SF_CLOSE
typedef PnSfBuffer sf_buf; typedef PnSfRequest sf_req; typedef PnSfServe sf_serve;
#define sf_new_session old_sf_new_session
#define sf_new_object old_sf_new_object
#define sf_session_slot old_sf_session_slot
#define dm_audren_served old_dm_audren_served
void *dm_pcmout_open(int ch); void dm_pcmout_close(void *k); void dm_pcmout_start(void *k); int dm_pcmout_append(void *k, void *b); void *dm_pcmout_released(void *k); void dm_pcmout_wait(void *k, int ms);
int hle_signal_event_handle(uint32_t write_end);
unsigned sf_new_object(int slot); uint32_t sf_new_session(const char *name, sf_serve serve); int sf_session_slot(uint32_t h);
#include "../../../../archive/c-reference/engine/host/hle_sf.c"
#undef sf_session_slot
#undef dm_audren_served
int sf_session_slot(uint32_t h); int dm_audren_served(void);
extern const hle_force_ent pn_hle_sf_force[13];

static int events, renderer;
uint32_t hle_new_event(uint32_t *write_end) { TRACE("<event%s>", write_end ? "" : " never signalled"); if (write_end) *write_end = 0x2000 + (unsigned)events; return 0x1000 + (unsigned)++events; }
void *guest_sym(const char *name) { TRACE("<sym %s>", name); return renderer ? (void *)&events : NULL; }   // whether the SDK has a renderer of its own

static struct {
    Result (*end)(void), (*begin)(void), (*stop)(void), (*init)(void), (*camera)(uint32_t *), (*connect)(uint32_t *, const char *), (*buffer)(uint16_t *, uint32_t), (*domain)(uint32_t *, uint32_t), (*dup)(uint32_t *, uint32_t),
        (*dup_ex)(uint32_t *, uint32_t, unsigned), (*send)(uint32_t, void *, uint64_t); void (*fini)(void), (*close)(uint32_t);
} t;
#define TAKE(to, name) (to) = (__typeof__(to))hook(name)
#define HIPC "_ZN2nn2sf4hipc"
static void begin(int rust, const void *arg) {
    is_rust = rust; renderer = *(const int *)arg & 1; env("DM_SF_TRACE", (const char *[]){NULL, "0", "1"}[*(const int *)arg >> 1]);
    TAKE(t.end, "_ZN2nn6camera3sdk20DestroyCameraContextEv"); TAKE(t.begin, "_ZN2nn6applet24BeginUsingCameraResourceEv"); TAKE(t.stop, "_ZN2nn6applet22EndUsingCameraResourceEv");
    TAKE(t.camera, "_ZN2nn6camera3sdk19CreateCameraContextEPNS_5gsdrv18UniqueNativeHandleE"); TAKE(t.init, HIPC "31InitializeHipcServiceResolutionEv"); TAKE(t.fini, HIPC "29FinalizeHipcServiceResolutionEv");
    TAKE(t.connect, HIPC "20ConnectToHipcServiceEPNS_3svc6HandleEPKc"); TAKE(t.close, HIPC "24CloseClientSessionHandleENS_3svc6HandleE"); TAKE(t.buffer, HIPC "6client22QueryPointerBufferSizeEPtNS_3svc6HandleE");
    TAKE(t.domain, HIPC "6client22ConvertSessionToDomainEPNS0_4cmif18CmifDomainObjectIdENS_3svc6HandleE"); TAKE(t.dup, HIPC "6client16DuplicateSessionEPNS_3svc6HandleES4_");
    TAKE(t.dup_ex, HIPC "6client18DuplicateSessionExEPNS_3svc6HandleES4_j"); TAKE(t.send, HIPC "15SendSyncRequestENS_3svc6HandleEPvm");
}
static uint32_t held[80]; static int nheld, is_domain[80], audren[80];
static void hold(uint32_t h, int domain, int renderers) { for (int i = 0; i < nheld; i++) if (held[i] == h) { is_domain[i] = domain; audren[i] = renderers; return; } held[nheld] = h; is_domain[nheld] = domain; audren[nheld++] = renderers; }
// A message as a client writes it, mostly right: the HIPC header, with some a special header and descriptors, the data words with a domain header for a domain, "SFCI" and the arguments
static uint64_t message(uint32_t *m, int domain, int renderers) {
    for (int i = 0; i < 0x40; i++) m[i] = (uint32_t)rnd();
    if (!R(12)) return (uint64_t)(R(4) ? 0x100 : R(0x120));   // garbage
    static const unsigned types[] = {4, 4, 4, 4, 4, 4, 4, 4, 6, 6, 2, 5, 7}; unsigned x = R(3) ? 0 : R(3), a = R(3) ? 0 : R(3), b = R(3) ? 0 : R(3), special = !R(5), words = 8 + (unsigned)R(12);
    m[0] = PICK(types) | x << 16 | a << 20 | b << 24; m[1] = words | (R(6) ? 0 : 3u << 10) | special << 31;
    unsigned at = 2; if (special) { unsigned pid = R(2), copies = R(4), moves = R(3); m[at++] = pid | copies << 1 | moves << 5; at += (pid ? 2 : 0) + copies + moves; }
    at += x * 2 + (a + b) * 3; at = (at + 3) & ~3u; if (at > 0x30) at = 0x30;
    if (domain && R(12)) { ((uint8_t *)&m[at])[0] = R(8) ? 1 : 2; ((uint8_t *)&m[at])[1] = (uint8_t)R(3); m[at + 1] = R(6) ? 1 + R(3) : R(20); at += 4; }
    if (R(15)) m[at] = 0x49434653;
    // (never command 0 of audren:u: a renderer has a thread of its own, which engine/host/tests/t_peanuts_audren_svc.c has)
    static const uint32_t cmds[] = {0, 1, 2, 3, 4, 5, 7, 9, 10, 17, 20, 21, 26, 29, 33, 38, 200, 0x10003}; do m[at + 2] = PICK(cmds); while (renderers && !(m[at + 2] & 0xffff));
    if (renderers) for (int i = 0; i < 8; i++) m[at + 4 + i] = (uint32_t[]){48000, 240, 24, 0, 16, 1, 0, 0}[i];
    return 0x100;
}
static void random_calls(int rust, const void *arg) {
    begin(rust, arg); int (*slot)(uint32_t) = rust ? sf_session_slot : old_sf_session_slot; static _Alignas(16) uint32_t m[0x48];
    TRACE("%x %x %x %x\n", t.init(), t.begin(), t.stop(), t.end()); t.fini(); TRACE("%d\n", (rust ? dm_audren_served : old_dm_audren_served)());
    static const char *const services[] = {"olsc:u", "caps:su", "caps:u", "caps:a", "caps:c", "caps:sc", "caps:ss", "bt", "btm:u", "btm:u", "audren:u", "audren:u", "npns:u", "", "olsc:uuu", "olsc", "a longer name"};
    for (int step = 0; step < 5000; step++) {
        int i = nheld ? R(nheld) : 0; uint32_t h = nheld && R(40) ? held[i] : (uint32_t)(0xd0000 + R(70)), out = 0x77; uint16_t size = 0x55;
        switch (R(16)) {
            case 0: case 1: if (nheld < 50) { const char *name = PICK(services); Result r = t.connect(&out, name); TRACE("connect %x %x\n", r, out); if (!r) hold(out, 0, !strcmp(name, "audren:u")); } break;
            case 2: if (nheld < 50) { Result r = t.camera(&out); TRACE("camera %x %x\n", r, out); hold(out, 0, 0); } break;
            case 3: { Result r = t.buffer(&size, h); TRACE("buffer %x %x\n", r, size); } break;
            case 4: { Result r = t.domain(&out, h); TRACE("domain %x %x\n", r, out); if (!r) for (int k = 0; k < nheld; k++) if (held[k] == h) is_domain[k] = 1; } break;
            case 5: if (nheld < 50) { Result r = R(2) ? t.dup(&out, h) : t.dup_ex(&out, h, 3); TRACE("duplicate %x %x\n", r, out); if (!r) { int k = 0; while (k < nheld && held[k] != h) k++; hold(out, k < nheld ? is_domain[k] : 0, k < nheld ? audren[k] : 1); } } break;
            case 6: t.close(h); TRACE("close %x: %d\n", h, slot(h)); for (int k = 0; k < nheld; k++) if (held[k] == h) { held[k] = held[--nheld]; is_domain[k] = is_domain[nheld]; audren[k] = audren[nheld]; } break;
            default: {
                int k = 0; while (k < nheld && held[k] != h) k++;
                uint64_t n = message(m, k < nheld ? is_domain[k] : 0, k < nheld ? audren[k] : 1);
                if (k < nheld && audren[k] && n != 0x100) continue;   // (garbage could be that command 0)
                Result r = t.send(h, m, n); TRACE("send %x %x", h, r); dump("", m, sizeof m);
                // a session moved to the client: kept a while, or closed at once
                for (int w = 3; w < 6 && !r; w++) if (m[w] - 0xd0000 < 64 && slot(m[w]) >= 0) { int q = 0; while (q < nheld && held[q] != m[w]) q++; if (q == nheld) { if (nheld < 50 && R(2)) hold(m[w], 0, 0); else t.close(m[w]); } } }
        }
    }
}
static void the_camera(int rust, const void *arg) {   // what Star Fox reads as "no camera device", and a served service's success
    begin(rust, arg); static _Alignas(16) uint32_t m[0x40]; uint32_t h = 0;
#define ASK(cmd) (memset(m, 0xcc, sizeof m), m[0] = 4, m[1] = 8, m[4] = 0x49434653, m[5] = 0, m[6] = (cmd), m[7] = 0, t.send(h, m, 0x100))
    CHECK(t.connect(&h, "olsc:u") == 0 && ASK(0) == 0 && !(m[1] >> 31) && m[4] == 0x4f434653 && m[6] == 0, "olsc:u: success, no special header, SFCO at +0x10");
    CHECK(t.camera(&h) == 0 && ASK(3) == 0 && m[4] == 0x4f434653 && m[6] == 0 && ASK(29) == 0 && m[6] == 0x7c4 && ASK(5) == 0 && m[6] == 0x7c4 && ASK(4) == 0 && m[6] == 0 && !events, "the camera's commands");
    CHECK(ASK(21) == 0 && m[1] >> 31 && (m[2] >> 1 & 15) == 1 && !(m[2] & 1) && !(m[2] >> 5 & 15) && m[3] == 0x1001 && events == 1 && m[4] == 0x4f434653 && m[6] == 0 && (m[1] & 0x3ff) == (0x100 - 0x10) / 4, "its event: one copied handle");
    TRACE("done\n");
}
static void too_many(int rust, const void *arg) { begin(rust, arg); uint32_t h; for (int i = 0; i < 65; i++) t.camera(&h); }

int main(void) {
    same_table(pn_hle_sf_force, sizeof pn_hle_sf_force);
    for (int way = 0; way < 6; way++) for (int k = 0; k < 2; k++) { rng = 88172645463325252ull + (uint64_t)k * 977; same_trace("random calls", random_calls, &way, way >> 1 == 2 ? " request: " : "HIPC message type", 0); }
    int way = 0; same_trace("the camera", the_camera, &way, "sf: camera command 5 answered 0x7c4 (no camera device)", 0);
    same_trace("too many", too_many, &way, "[dm] FATAL sf: more than 64 host service sessions", 1);
    return done("sf");
}
