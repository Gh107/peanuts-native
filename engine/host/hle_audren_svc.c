// the audio renderer service (audren:u) for an SDK with no renderer of its own, with its own CPU mixer.
// SDK 1.3.1 (LEGO CITY UNDERCOVER, sdk 9f841a65…) links only the renderer's IPC client: no AudioRendererManagerImpl, no ExecuteAudioRendererRendering, so the host cannot run the
// SDK's renderer on the CPU as it does for every later SDK (hle_audren.c). Its client connects to audren:u through sm, which the host answers here (hle_sf.c sf_serving), and keeps
// all of its own work: it builds each update's input and checks every byte count of the output. This service answers as Horizon's does and mixes the voices itself. What an update
// holds, what it changes and how a frame is mixed is Rust's (pn_hz_audren_svc_*, crates/rt-horizon/src/audren_svc.rs); here are the requests, the render thread and the log:
//   · IAudioRendererManager: 0 OpenAudioRenderer (the parameter, the work buffer as transfer memory) → an IAudioRenderer (a domain object or a session), 1 GetWorkBufferSize → u64,
//     2 GetAudioDeviceService → an object whose requests all succeed with nothing (the SDK's device calls are taken over at their API, hle_audren.c);
//   · IAudioRenderer: 0 GetSampleRate, 1 GetSampleCount, 2 GetMixBufferCount, 3 GetState (0 started, 1 stopped), 4 RequestUpdate, 5 Start, 6 Stop, 7 QuerySystemEvent (a copy of the
//     renderer event's read end), 8 / 9 Set / GetRenderingTimeLimit. A render thread (ren_tick) renders one frame (samples a frame, 240 at 48000 Hz = 5 ms) every 5 ms while the
//     renderer is started, queues it on the host's PCM output (dm_pcmout_*, as hle_audren.c's render_main) and signals the event.
#include "hle.h"
#include "../include/pn_horizon.h"
#include <pthread.h>
#include <stdatomic.h>
#include <time.h>

void *dm_pcmout_open(int ch);
void dm_pcmout_close(void *k);
void dm_pcmout_start(void *k);
int dm_pcmout_append(void *k, void *b);
void *dm_pcmout_released(void *k);
void dm_pcmout_wait(void *k, int ms);

enum { REN_MAX = 4, FRAME_NS = 5000000, NBUF = 8, OUT_RATE = 48000 };
typedef struct { void *ptr; uint64_t cap, size; } gbuf;   // same as hle_audren.c's
typedef struct {
    int used, slot, kind;                    // kind 1 renderer, 2 audio device object
    unsigned obj;
    int32_t rate, samples, mixbufs, voices;
    uint32_t ev_r, ev_w, limit;
    _Atomic int open, started;
    _Atomic uint64_t frames;
    pthread_t tick; int ticking;
    pthread_mutex_t mu;                      // the mixer: RequestUpdate writes it, the render thread reads it (never held across the output's wait)
    PnAudrenSvc *m;
    int logged;
    int16_t pcm[NBUF][PN_AUDREN_SVC_FRAME * 2]; gbuf bufs[NBUF];   // the blocks its output plays from (the output keeps the pointer until the block is released)
} ren_t;
static ren_t g_ren[REN_MAX * 2];
Result dm_audren_serve(sf_req *q);
static pthread_mutex_t g_ren_mu = PTHREAD_MUTEX_INITIALIZER;

int dm_audren_served(void) {   // the SDK has no renderer of its own (hle_audren.c runs the SDK's on the CPU otherwise)
    static int v = -1;
    if (v < 0) v = !guest_sym("_ZN2nn5audio6server24AudioRendererManagerImpl17AudioRendererImpl29ExecuteAudioRendererRenderingEv")
                && !guest_sym("_ZN2nn5audio6server17AudioRenderSystem29ExecuteAudioRendererRenderingEv");
    return v;
}

static ren_t *ren_find(int slot, unsigned obj) {
    for (int i = 0; i < REN_MAX * 2; i++) if (g_ren[i].used && g_ren[i].slot == slot && g_ren[i].obj == obj) return &g_ren[i];
    return NULL;
}
static ren_t *ren_new(int slot, unsigned obj, int kind) {
    for (int i = 0; i < REN_MAX * 2; i++) if (!g_ren[i].used) { memset(&g_ren[i], 0, sizeof g_ren[i]); g_ren[i].used = 1; g_ren[i].slot = slot; g_ren[i].obj = obj; g_ren[i].kind = kind; return &g_ren[i]; }
    return NULL;
}

// ---------- the render thread ----------
// One block per 5 ms by the clock (0.5 % fast, so the output's queue fills in the end and the output paces the thread), as hle_audren.c's render_main
static void *ren_tick(void *arg) {
    ren_t *r = arg;
    void *out = dm_pcmout_open(2);
    gbuf *free_list[NBUF]; int nfree = NBUF;
    for (int i = 0; i < NBUF; i++) { r->bufs[i] = (gbuf){r->pcm[i], sizeof r->pcm[i], 0}; free_list[i] = &r->bufs[i]; }
    dm_pcmout_start(out);
    uint64_t next = now_ns(); int was = 0, rate_logged = 0;
    while (atomic_load(&r->open)) {
        if (!atomic_load(&r->started)) { was = 0; struct timespec ts = {0, FRAME_NS}; nanosleep(&ts, NULL); continue; }
        if (!was) { next = now_ns(); was = 1; }
        int held = 0;
        while (!nfree) {   // wait for the output to hand a block back
            gbuf *b = dm_pcmout_released(out);
            if (b) { free_list[nfree++] = b; break; }
            held = 1; dm_pcmout_wait(out, 10);
            if (!atomic_load(&r->open)) break;
        }
        if (!nfree) break;
        uint64_t t = now_ns();
        if (t > next + (uint64_t)FRAME_NS * NBUF) next = t;
        else if (held && t > next) next = t;
        else if (next > t) { struct timespec ts = {(time_t)((next - t) / 1000000000ull), (long)((next - t) % 1000000000ull)}; nanosleep(&ts, NULL); }
        next += FRAME_NS - FRAME_NS / 200;
        gbuf *b = free_list[--nfree];
        pthread_mutex_lock(&r->mu);
        int n = pn_hz_audren_svc_render(r->m, (int16_t *)b->ptr);
        pthread_mutex_unlock(&r->mu);
        b->size = (uint64_t)n * 4;
        if (!dm_pcmout_append(out, b)) free_list[nfree++] = b;
        if (r->rate != OUT_RATE && !rate_logged++) LOG("[RED] audren: the renderer runs at %d Hz; its blocks are resampled linearly per block to %d Hz", r->rate, OUT_RATE);
        atomic_fetch_add(&r->frames, 1);
        if (r->ev_w) hle_signal_event_handle(r->ev_w);
    }
    dm_pcmout_close(out);
    return NULL;
}
static void ren_close(ren_t *r) {
    if (r->kind == 1) {
        atomic_store(&r->open, 0);
        if (r->ticking) pthread_join(r->tick, NULL);
        LOG("audren: renderer closed (%llu frames)", (unsigned long long)atomic_load(&r->frames));
    }
    free(r->m);
    r->m = NULL;
    r->used = 0;
}

static Result open_renderer(sf_req *q) {
    if (q->nin < 0x20) { LOG("[RED] audren: OpenAudioRenderer with %zu bytes of arguments", q->nin); return RES_FAIL; }
    const int32_t *p = (const int32_t *)q->in;
    pthread_mutex_lock(&g_ren_mu);
    unsigned obj = q->domain ? sf_new_object(q->slot) : 0;
    uint32_t sess = q->domain ? 0 : sf_new_session("audren:r", dm_audren_serve);
    ren_t *r = ren_new(q->domain ? q->slot : sf_session_slot(sess), obj, 1);
    if (!r) { pthread_mutex_unlock(&g_ren_mu); LOG("[RED] audren: more than %d renderers open", REN_MAX); return RES_FAIL; }
    r->rate = p[0] > 0 ? p[0] : 48000; r->samples = p[1] > 0 ? p[1] : 240; r->mixbufs = p[2]; r->voices = p[4]; r->limit = 100;
    r->m = calloc(1, sizeof *r->m);
    if (!r->m) die("audren: renderer state calloc");
    r->m->rate = r->rate;
    r->m->samples = r->samples;
    r->m->voices = r->voices > 0 && r->voices <= PN_AUDREN_SVC_VOICES ? (uint32_t)r->voices : PN_AUDREN_SVC_VOICES;
    pthread_mutex_init(&r->mu, NULL);
    r->ev_r = hle_new_event(&r->ev_w);
    atomic_store(&r->open, 1);
    r->ticking = !pthread_create(&r->tick, NULL, ren_tick, r);
    pthread_mutex_unlock(&g_ren_mu);
    if (q->domain) q->child = obj; else q->move = sess;
    char hx[3 * 0x40 + 1] = ""; for (size_t k = 0; k < 0x40 && k < q->nin; k++) snprintf(hx + 3 * k, 4, "%02x ", q->in[k]);
    LOG("audren: OpenAudioRenderer served by the host (the SDK has no renderer of its own): rate %d, %d samples a frame, %d mix buffers, %d voices, mixed on the CPU. Arguments: %s",
        r->rate, r->samples, r->mixbufs, r->voices, hx);
    return RES_OK;
}

// ---------- the update ----------
static Result request_update(ren_t *r, sf_req *q) {
    sf_buf in = q->na ? q->a[0] : q->x[0], out = q->nb ? q->b[0] : q->c[0];
    if (!in.addr || in.size < 0x40 || !out.addr || out.size < 0x40) { LOG("[RED] audren: RequestUpdate without its buffers (in %#llx+%#llx, out %#llx+%#llx; A %d B %d X %d C %d)",
        (unsigned long long)in.addr, (unsigned long long)in.size, (unsigned long long)out.addr, (unsigned long long)out.size, q->na, q->nb, q->nx, q->nc); return RES_FAIL; }
    pthread_mutex_lock(&r->mu);
    PnAudrenSvcUpdate u = pn_hz_audren_svc_update(r->m, (const uint8_t *)(uintptr_t)in.addr, in.size, (uint8_t *)(uintptr_t)out.addr, out.size);
    pthread_mutex_unlock(&r->mu);
    if (u.input > in.size) { LOG("[RED] audren: RequestUpdate input of %#llx bytes says %#zx", (unsigned long long)in.size, u.input); return RES_FAIL; }
    if (u.output > out.size) { LOG("[RED] audren: RequestUpdate output needs %#zx bytes, the client gave %#llx", u.output, (unsigned long long)out.size); return RES_FAIL; }
    if (u.unmixed >= 0) LOG("[RED] audren: voice %d has sample format %u, which is not mixed (2 PCM16 and 6 ADPCM are)", u.unmixed, u.format);
    const int8_t *si = r->m->sink_input;
    if (!r->logged++) LOG("audren: first RequestUpdate: revision %.4s, %u memory pools, %u voices, %u channel resources, %u effects, %u mixes, %u sinks (%u inputs: %d %d %d %d %d %d); output %#zx of %#llx bytes; %llu frames since the start",
        (const char *)(uintptr_t)in.addr, u.pools, u.voices, u.resources, u.effects, u.mixes, u.sinks, r->m->sink_inputs, si[0], si[1], si[2], si[3], si[4], si[5], u.output, (unsigned long long)out.size,
        (unsigned long long)atomic_load(&r->frames));
    return RES_OK;
}

static void put32(sf_req *q, uint32_t v) { memcpy(q->out, &v, 4); q->nout = 4; }
Result dm_audren_serve(sf_req *q) {
    pthread_mutex_lock(&g_ren_mu);
    ren_t *r = ren_find(q->slot, q->obj);
    if (q->cmd == SF_CLOSE) {   // an object, or a whole session with its objects
        for (int i = 0; i < REN_MAX * 2; i++)
            if (g_ren[i].used && g_ren[i].slot == q->slot && (q->obj == 0 || g_ren[i].obj == q->obj)) { ren_t *c = &g_ren[i]; pthread_mutex_unlock(&g_ren_mu); ren_close(c); pthread_mutex_lock(&g_ren_mu); }
        pthread_mutex_unlock(&g_ren_mu); return RES_OK;
    }
    pthread_mutex_unlock(&g_ren_mu);
    if (r && r->kind == 2) return RES_OK;   // the audio device object: every request succeeds with nothing
    if (!r) switch (q->cmd) {   // IAudioRendererManager
        case 0: return open_renderer(q);
        case 1: { uint64_t n = 0x100000; memcpy(q->out, &n, 8); q->nout = 8; return RES_OK; }   // the work buffer: the service uses none of it here
        case 2: {
            pthread_mutex_lock(&g_ren_mu);
            unsigned obj = q->domain ? sf_new_object(q->slot) : 0;
            uint32_t sess = q->domain ? 0 : sf_new_session("audren:d", dm_audren_serve);
            ren_new(q->domain ? q->slot : sf_session_slot(sess), obj, 2);
            pthread_mutex_unlock(&g_ren_mu);
            if (q->domain) q->child = obj; else q->move = sess;
            return RES_OK;
        }
        default: LOG("[RED] audren: manager command %u not served", q->cmd); return RES_OK;
    }
    switch (q->cmd) {   // IAudioRenderer
        case 0: put32(q, (uint32_t)r->rate); return RES_OK;
        case 1: put32(q, (uint32_t)r->samples); return RES_OK;
        case 2: put32(q, (uint32_t)r->mixbufs); return RES_OK;
        case 3: put32(q, atomic_load(&r->started) ? 0 : 1); return RES_OK;
        case 4: return request_update(r, q);
        case 5: atomic_store(&r->started, 1); return RES_OK;
        case 6: atomic_store(&r->started, 0); return RES_OK;
        case 7: q->copy = hle_dup_readable_handle(r->ev_r); return q->copy ? RES_OK : RES_FAIL;
        case 8: if (q->nin >= 4) memcpy(&r->limit, q->in, 4); return RES_OK;
        case 9: put32(q, r->limit); return RES_OK;
        default: LOG("[RED] audren: renderer command %u not served", q->cmd); return RES_OK;
    }
}
