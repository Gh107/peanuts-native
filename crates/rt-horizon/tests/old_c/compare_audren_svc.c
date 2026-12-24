// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/audren_svc.rs against the C mixer it was ported from (old_audren_svc.h): the same random updates and frames to both, and after each one the same answer,
// the same PCM16 and the same state, every float to the bit. All that the game names (samples, coefficients, contexts, the request and its answer) ends at a page that
// cannot be read. It also fails when a state was never reached. Built and run by tests/test_audren_old_c.py, with -fwrapv: the old ADPCM sum passes 32 bits.
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>
#include "old_audren_svc.h"
#include "pn_horizon.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
#define PICK(list) (list)[R(sizeof(list) / sizeof *(list))]
static long failed;
static int run, step;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d, run %d step %d: ", __LINE__, run, step); printf(__VA_ARGS__); puts(""); } } while (0)

enum { ANSWERED, CUT_IN, CUT_OUT, WRAPPED_HEADER, UNMIXED, PCM_SOUND, ADPCM_SOUND, CLIPPED, NAN_MIX, MANY_MIXES, STATES };
static const char *const old_names[] = {"an ADPCM sum past 32 bits", "an ADPCM context", "a filter reset", "a loop", "a buffer over", "buffers of a stopped voice", "an unplayable buffer",
    "a voice without a mix", "six inputs", "a mix into itself", "a submix of a submix", "another renderer rate"};
static const char *const names[] = {"an update", "an input too short", "an output too short", "a behavior size that wrapped", "a format not mixed", "PCM16 sound", "ADPCM sound",
    "a clipped sample", "a mix that is not a number", "more than 32 mixes"};
static long seen[STATES];

static uint8_t *before_wall(size_t size) {   // `size` bytes that end where memory ends
    size_t page = (size_t)sysconf(_SC_PAGESIZE), room = (size + page - 1) / page * page;
    uint8_t *m = mmap(NULL, room + page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (m == MAP_FAILED || mprotect(m + room, page, PROT_NONE)) { perror("mmap"); exit(2); }
    return m + room - size;
}

enum { WAVES_N = 24, IN_ROOM = 0x40000, OUT_ROOM = 0x8000, NV = 8 };
static struct { uint8_t *at; size_t size; } wave[WAVES_N];
static uint8_t *coef[4], *context[4], *in_end, *out_old, *out_new;
static void memory(void) {
    for (int i = 0; i < WAVES_N; i++) {
        size_t n = wave[i].size = 1 + R(i & 1 ? 200 : 3000); wave[i].at = before_wall(n);
        for (size_t k = 0; k < n; k++) wave[i].at[k] = (uint8_t)(i % 4 == 3 ? (k % 8 ? 0x77 : 0x0c) : rnd());   // the last kind: full scale one way
    }
    for (int i = 0; i < 4; i++) {
        coef[i] = before_wall(0x20); context[i] = before_wall(6);
        for (int k = 0; k < 16; k++) { int16_t c = (int16_t)(i == 3 ? -32768 : i == 2 ? (int)R(65536) : (int)R(4096) - 2048); memcpy(coef[i] + 2 * k, &c, 2); }
        for (int k = 0; k < 3; k++) { int16_t c = (int16_t)(i == 3 ? -32768 : (int)R(65536)); memcpy(context[i] + 2 * k, &c, 2); }
    }
    in_end = before_wall(IN_ROOM) + IN_ROOM; out_old = before_wall(OUT_ROOM); out_new = before_wall(OUT_ROOM);
}

static uint8_t req[IN_ROOM];
#define PUT(at, type, value) do { type v_ = (type)(value); memcpy(at, &v_, sizeof v_); } while (0)
static float volume(void) { static const float v[] = {0, 0, 1, 1, 0.5f, 0.707f, -1, 3, 16, 16.5f}; return R(3) ? PICK(v) : (float)R(1000) / 777.0f; }

static void put_voice(uint8_t *v, int only_mixed) {
    static const uint32_t rates[] = {48000, 48000, 32000, 44100, 22050, 8000, 0, 192000, 0xffffffffu}, counts[] = {1, 1, 2, 2, 6, 0, 7, 0x80000000u};
    static const float pitches[] = {1, 1, 1, 0.5f, 1.3f, 2.7f, 0, -1, 16, 15.9f, NAN};
    v[8] = !R(12); v[9] = R(15) != 0; v[0xa] = (uint8_t)(R(8) ? 0 : R(3)); v[0xb] = R(2) ? 2 : 6;
    if (!only_mixed && !R(6)) v[0xb] = 4;
    PUT(v + 0xc, uint32_t, PICK(rates)); PUT(v + 0x18, uint32_t, PICK(counts)); PUT(v + 0x1c, float, PICK(pitches)); PUT(v + 0x20, float, R(20) ? volume() : NAN);
    for (int f = 0; f < 2; f++) {
        uint8_t *b = v + 0x24 + 0xc * f; b[0] = (uint8_t)R(3); int wild = !R(6);   // wild coefficients grow without end
        for (int k = 0; k < 5; k++) PUT(b + 2 + 2 * k, int16_t, wild ? (int)R(65536) : (int)R(12000) - 6000);
    }
    PUT(v + 0x48, uint64_t, R(12) ? (uintptr_t)PICK(coef) : 0); PUT(v + 0x50, uint64_t, R(12) ? 0x20 : 0x1f);
    PUT(v + 0x58, int32_t, (int)R(6) - 1);
    for (int k = 0; k < 4; k++) {
        uint8_t *w = v + 0x60 + 0x38 * k; int i = (int)R(WAVES_N); size_t size = wave[i].size, samples = v[0xb] == 6 ? size / 8 * 14 : size / 2;
        w[0x1a] = R(3) != 0; if (!R(8)) continue;   // an empty slot
        PUT(w, uint64_t, R(30) ? (uintptr_t)wave[i].at : 0); PUT(w + 8, uint64_t, R(30) ? size - (R(4) ? 0 : R((unsigned)size)) : R(2) ? 0 : 0x40000001);
        PUT(w + 0x10, int32_t, R(3) ? 0 : (int)R((unsigned)samples + 3) - 1); PUT(w + 0x14, int32_t, R(3) ? (int)samples : (int)R((unsigned)samples + 40) - 1);
        w[0x18] = !R(4); w[0x19] = (uint8_t)R(2); PUT(w + 0x20, uint64_t, R(4) ? (uintptr_t)PICK(context) : 0); PUT(w + 0x28, uint64_t, R(8) ? 6 : 5);
    }
    for (int k = 0; k < 6; k++) PUT(v + 0x140 + 4 * k, uint32_t, R(20) ? R(10) : 1022 + R(4));
}

static size_t build(void) {   // a request in req; its size
    static const uint32_t behaviors[] = {0, 4, 0xb0};
    uint32_t h[16] = {0x31564552}, n[] = {R(4), 1 + R(NV + 1), R(8), R(3), R(40) ? R(6) : 30 + R(5), R(4)};
    h[1] = PICK(behaviors); h[2] = n[0] * IN_POOL; h[3] = n[1] * IN_VOICE; h[4] = n[2] * IN_VRES; h[5] = n[3] * IN_EFFECT; h[6] = n[4] * IN_MIX; h[7] = n[5] * IN_SINK;
    h[8] = R(2) * 0x10; h[9] = R(2) * 0x20;
    size_t at = 0x40, size = 0x40; for (int i = 1; i < 10; i++) size += h[i];
    memset(req, 0, size); at += h[1];
    for (unsigned k = 0; k < n[0]; k++, at += IN_POOL) PUT(req + at + 0x10, uint32_t, R(7));
    for (unsigned k = 0; k < n[2]; k++, at += IN_VRES) {
        PUT(req + at, uint32_t, R(12) ? R(10) : 1022 + R(4)); req[at + 0x64] = R(8) != 0;
        for (int b = 0; b < 24; b++) if (!R(3)) PUT(req + at + 4 + 4 * b, float, volume());
    }
    for (unsigned k = 0; k < n[1]; k++, at += IN_VOICE) put_voice(req + at, k != 0);   // one voice at most has a format that is not mixed: an update reports one
    at += h[5] + h[9];
    for (unsigned k = 0; k < n[4]; k++, at += IN_MIX) {
        uint8_t *m = req + at; PUT(m, float, R(300) ? volume() : NAN); PUT(m + 8, uint32_t, R(12) ? 1 + R(6) : R(40)); m[0xc] = R(10) != 0;
        PUT(m + 0x10, int32_t, R(10) ? k : R(6)); PUT(m + 0x924, int32_t, R(6) ? (int)k - 1 : (int)R(8) - 1);
        for (int b = 0; b < 24 * 24; b++) if (!R(6)) PUT(m + 0x24 + 4 * b, float, volume());
    }
    for (unsigned k = 0; k < n[5]; k++, at += IN_SINK) {
        static const uint32_t counts[] = {1, 2, 2, 3, 4, 5, 6, 6, 0, 9};
        uint8_t *s = req + at; s[0] = (uint8_t)(1 + !R(4)); s[1] = R(6) != 0; PUT(s + 0x120, uint32_t, PICK(counts));
        for (int i = 0; i < 6; i++) s[0x124 + i] = (uint8_t)(R(8) ? R(6) : R(256));
    }
    if (!R(40)) h[2 + R(8)] += 1 + R(0x1000);   // more than there is
    if (!R(100)) h[1] = 0u - 0x40 + h[1] % 0x40;   // 0x40 more than 32 bits hold
    memcpy(req, h, sizeof h);
    return size;
}

static int same_float(float a, float b) { return !memcmp(&a, &b, 4) || (isnan(a) && isnan(b)); }   // which NaN is the compiler's choice
static int same_floats(const float *a, const float *b, int n) {
    if (!memcmp(a, b, (size_t)n * 4)) return 1;
    for (int i = 0; i < n; i++) if (!same_float(a[i], b[i])) return 0;
    return 1;
}
#define EQ(a, b) SAME((a) == (b), "voice %d: " #a " %.17g, " #b " %.17g", i, (double)(a), (double)(b))
static void same_state(const ren_t *r, const PnAudrenSvc *m) {
    for (int i = 0; i < r->nv; i++) {
        const vstate *s = &r->v[i]; const PnAudrenSvcVoice *v = &m->voice[i];
        for (int k = 0; k < WB; k++) {
            const rwb *w = &s->wb[k]; const PnAudrenSvcWave *x = &v->wave[k];
            EQ(s->valid[k], v->queued[k]);
            SAME(w->addr == x->address && w->size == x->size && w->ctx == x->context && w->ctxsz == x->context_size && w->start == x->start && w->end == x->end && !!w->loop == x->loops,
                 "voice %d: wave buffer %d", i, k);
        }
        EQ(s->idx, v->at); EQ(s->bufinit, v->begun); EQ(s->pos, v->pos); EQ(s->pf, v->total); EQ(s->played, v->played); EQ(s->consumed, v->consumed); EQ(!!s->use, v->used);
        EQ(s->play, v->play); EQ(s->fmt, v->format); EQ(!!s->warned, v->warned); EQ(s->rate, v->rate); EQ(s->nch, v->channels); EQ(s->dest, v->mix); EQ(s->pitch, v->pitch);
        EQ(s->vol, v->volume); EQ(s->dnext, v->next); EQ(s->d0, v->decoded[0]); EQ(s->d1, v->decoded[1]); EQ(s->h2, v->history[0]); EQ(s->h1, v->history[1]);
        SAME(!memcmp(s->resid, v->resource, sizeof s->resid) && !memcmp(s->coef, v->coef, sizeof s->coef), "voice %d: resources or coefficients", i);
        EQ(s->bq_on[0], v->biquad_on[0]); EQ(s->bq_on[1], v->biquad_on[1]);
        SAME(same_floats(s->bq[0], v->biquad[0], 10) && same_floats(s->bqh[0][0], v->biquad_history[0][0], 48), "voice %d: biquads", i);
    }
    int i = -1; EQ(r->nmix, (int)m->mixes); EQ(r->sink_n, (int)m->sink_inputs);
    SAME(!memcmp(r->sink_in, m->sink_input, 6), "sink inputs"); SAME(same_floats(r->res[0], m->resource[0], RES_MAX * MIXBUF), "resources");
    for (int k = 0; k < r->nmix; k++) {
        const rmix *x = &r->mix[k]; const PnAudrenSvcMix *y = &m->mix[k];
        SAME(!!x->use == y->used && x->id == y->id && x->dest == y->dest && x->nbuf == y->buffers && x->off == y->first && same_float(x->vol, y->volume) && same_floats(x->m[0], y->matrix[0], 576),
             "mix %d", k);
    }
}

static void update(ren_t *r, PnAudrenSvc *m) {
    size_t size = build(), out = 0x40 + 0xc0 + R(2) * 0x10 + 0x400; uint32_t behavior; memcpy(&behavior, req + 4, 4);
    if (!R(30)) out = 0x40 + R(0x180);
    uint8_t *in = in_end - size; memcpy(in, req, size);
    memset(out_old, 0xa5, OUT_ROOM); memset(out_new, 0xa5, OUT_ROOM);
    PnAudrenSvcUpdate u = pn_hz_audren_svc_update(m, in, size, out_new, out);
    if (behavior >= 0xffffffc0u) { SAME(u.input > size, "a behavior size of %#x taken", behavior); seen[WRAPPED_HEADER]++; return; }   // the old sum wrapped at 32 bits and took it
    g_warned = -1;
    int no = request_update(r, (sf_buf){(uintptr_t)in, size}, (sf_buf){(uintptr_t)out_old, out});
    SAME(no == (u.input > size ? 1 : u.output > out ? 2 : 0), "answered %d, input %#zx of %#zx, output %#zx of %#zx", no, u.input, size, u.output, out);
    SAME(!memcmp(out_old, out_new, OUT_ROOM), "the output"); SAME(g_warned == u.unmixed, "unmixed voice %d %d", g_warned, u.unmixed);
    seen[no == 1 ? CUT_IN : no ? CUT_OUT : ANSWERED]++; seen[UNMIXED] += u.unmixed >= 0; seen[MANY_MIXES] += u.mixes > 32;
    same_state(r, m);
}

static void frame(ren_t *r, PnAudrenSvc *m) {
    static int16_t a[FRAME_MAX * 2 + 2], b[FRAME_MAX * 2 + 2];
    memset(a, 0x5a, sizeof a); memset(b, 0x5a, sizeof b);
    int n = render_frame(r, a), k = pn_hz_audren_svc_render(m, b);
    SAME(n == k, "%d frames, %d", n, k); SAME(!memcmp(a, b, sizeof a), "the PCM16");
    int len = r->samples > FRAME_MAX ? FRAME_MAX : r->samples > 0 ? r->samples : 240;
    for (int i = 0; i < MIXBUF; i++) { SAME(same_floats(r->mb[i], m->buffer[i], len), "mix buffer %d", i); seen[NAN_MIX] += isnan(r->mb[i][0]); }
    for (int i = 0; i < 6; i++) SAME(same_floats(r->tmp[i], m->channel[i], len), "channel %d", i);
    for (int i = 0; i < 2 * n; i++) seen[CLIPPED] += a[i] == 32767 || a[i] == -32768;
    for (int i = 0; i < r->nv; i++) if (r->v[i].use && !r->v[i].play && r->v[i].pf > 0) seen[r->v[i].fmt == 6 ? ADPCM_SOUND : PCM_SOUND]++;
    same_state(r, m);
}

int main(int argc, char **argv) {
    static const int32_t rates[] = {48000, 48000, 48000, 32000, 44100, 24000, 96000, 48001, 1, 0x7fffffff}, sizes[] = {240, 240, 240, 160, 1, 480, 1024, 3000, 0};
    static ren_t r; PnAudrenSvc *m = malloc(sizeof *m);
    int runs = argc > 1 ? atoi(argv[1]) : 80;
    memory();
    for (run = 0; run < runs; run++) {
        memset(&r, 0, sizeof r); memset(m, 0, sizeof *m);
        r.rate = m->rate = PICK(rates); r.samples = m->samples = PICK(sizes); r.nv = 1 + (int)R(NV); m->voices = (uint32_t)r.nv;
        r.v = calloc((size_t)r.nv, sizeof *r.v); r.res = calloc(RES_MAX, sizeof *r.res);
        for (step = 0; step < 20; step++) { update(&r, m); for (unsigned k = R(4); k; k--) frame(&r, m); }
        free(r.v); free(r.res);
    }
    for (int i = 0; i < OLD_STATES; i++) { printf("%s %ld, ", old_names[i], hit[i]); if (!hit[i]) { printf("FAIL never reached, "); failed++; } }
    for (int i = 0; i < STATES; i++) { printf("%s %ld, ", names[i], seen[i]); if (!seen[i]) { printf("FAIL never reached, "); failed++; } }
    printf("\n%s\n", failed ? "FAILED" : "ok");
    free(m);
    return failed != 0;
}
