// SPDX-License-Identifier: GPL-3.0-only
// The mixer and the update of engine/host/hle_audren_svc.c as they were in C, without their comments, lock and log. compare_audren_svc.c checks
// crates/rt-horizon/src/audren_svc.rs against them; HIT counts a state that was reached.
#pragma once
#include <math.h>
#include <stdint.h>
#include <string.h>
enum { WRAPS, CONTEXT, NOT_FINITE, LOOPS, OVER, HANDED_BACK, UNPLAYABLE, NO_MIX, SIX_INPUTS, INTO_ITSELF, DEEP, RESAMPLED, OLD_STATES };
static long hit[OLD_STATES];
#ifndef HIT
#define HIT(state) (hit[state]++)
#endif
typedef struct { uint64_t addr, size; } sf_buf;
enum { WB = 4, IN_POOL = 0x20, IN_VOICE = 0x170, IN_EFFECT = 0xc0, IN_SINK = 0x140, IN_VRES = 0x70, IN_MIX = 0x930, OUT_BEHAVIOR = 0xb0, OUT_PERF = 0x10,
       FRAME_MAX = 1024, MIXBUF = 24, MIX_MAX = 32, RES_MAX = 1024, OUT_RATE = 48000, DATA_MAX = 0x40000000 };
typedef struct { uint64_t addr, size, ctx, ctxsz; int32_t start, end; uint8_t loop, eos; } rwb;
typedef struct {
    uint8_t valid[WB]; rwb wb[WB]; unsigned idx; double pos, pf; uint64_t played; uint32_t consumed;
    uint8_t use, play, fmt; uint32_t rate, nch, resid[6]; int32_t dest; float pitch, vol;
    int16_t coef[16]; int bufinit; int64_t dnext; int16_t d0, d1, h1, h2;
    uint8_t warned;
    float bq[2][5];
    uint8_t bq_on[2]; float bqh[2][6][4];
} vstate;
typedef struct { uint8_t use; int32_t id, dest; uint32_t nbuf, off; float vol, m[MIXBUF][MIXBUF]; } rmix;
typedef struct {
    int32_t rate, samples; vstate *v; int nv; float (*res)[MIXBUF];
    rmix mix[MIX_MAX]; int nmix, sink_n; int8_t sink_in[6];
    float mb[MIXBUF][FRAME_MAX], tmp[6][FRAME_MAX];
} ren_t;
static int g_warned;
static float pcm16_at(const rwb *w, unsigned nch, unsigned c, int64_t i) {
    uint64_t o = (uint64_t)i * nch + c;
    if (i < 0 || (o + 1) * 2 > w->size) return 0;
    int16_t v; memcpy(&v, (const uint8_t *)(uintptr_t)w->addr + o * 2, 2);
    return (float)v * (1.0f / 32768.0f);
}
static int adpcm_step(vstate *s, const rwb *w) {
    int64_t f = s->dnext / 14; int k = (int)(s->dnext % 14);
    if (s->dnext < 0 || (uint64_t)(f + 1) * 8 > w->size) return 0;
    const uint8_t *fr = (const uint8_t *)(uintptr_t)w->addr + f * 8;
    int pred = (fr[0] >> 4) & 7, sc = fr[0] & 15, nib = fr[1 + k / 2]; nib = (k & 1) ? nib & 15 : nib >> 4; nib = (nib ^ 8) - 8;
    int64_t wide = (int64_t)nib * (1 << sc) * 2048 + 1024 + (int64_t)s->coef[2 * pred] * s->h1 + (int64_t)s->coef[2 * pred + 1] * s->h2; if (wide != (int32_t)wide) HIT(WRAPS);
    int x = nib * (1 << sc) * 2048 + 1024 + s->coef[2 * pred] * s->h1 + s->coef[2 * pred + 1] * s->h2; x >>= 11;
    int16_t o = (int16_t)(x > 32767 ? 32767 : x < -32768 ? -32768 : x);
    s->h2 = s->h1; s->h1 = o; s->d0 = s->d1; s->d1 = o; s->dnext++;
    return 1;
}
static float adpcm_at(const vstate *s, int64_t i) { return i == s->dnext - 1 ? s->d1 * (1.0f / 32768.0f) : i == s->dnext - 2 ? s->d0 * (1.0f / 32768.0f) : 0; }
static int64_t wb_len(const vstate *s, const rwb *w) {
    int64_t have = s->fmt == 6 ? (int64_t)(w->size / 8) * 14 : (int64_t)(w->size / (2 * (uint64_t)(s->nch ? s->nch : 1)));
    int64_t e = w->end < have ? w->end : have;
    return e > w->start ? e - w->start : 0;
}
static void wb_begin(vstate *s, const rwb *w, int restart) {
    s->bufinit = 1; s->pos = 0;
    if (s->fmt != 6) return;
    s->dnext = (int64_t)(w->start / 14) * 14; s->d0 = s->d1 = 0;
    if (w->ctxsz >= 6 && w->ctx && (restart || w->start > 0)) {
        HIT(CONTEXT); int16_t c[3]; memcpy(c, (const void *)(uintptr_t)w->ctx, 6); s->h1 = c[1]; s->h2 = c[2];
    }
}
static void voice_biquads(vstate *s, float (*x)[FRAME_MAX], unsigned nch, int n) {
    for (int f = 0; f < 2; f++) {
        if (!s->bq_on[f]) continue;
        const float *k = s->bq[f];
        for (unsigned c = 0; c < nch; c++) {
            float *h = s->bqh[f][c];
            for (int j = 0; j < n; j++) {
                float xn = x[c][j];
                float y = k[0] * xn + k[1] * h[0] + k[2] * h[1] + k[3] * h[2] + k[4] * h[3];
                if (!isfinite(y)) { HIT(NOT_FINITE); memset(h, 0, 4 * sizeof(float)); continue; }
                h[1] = h[0]; h[0] = xn; h[3] = h[2]; h[2] = y;
                x[c][j] = y;
            }
        }
    }
}
static void voice_render(ren_t *r, vstate *s, int n) {
    unsigned nch = s->nch > 6 ? 6 : s->nch ? s->nch : 1;
    for (unsigned c = 0; c < nch; c++) memset(r->tmp[c], 0, (size_t)n * sizeof(float));
    double step = (double)(s->rate ? s->rate : (uint32_t)r->rate) / r->rate * s->pitch;
    for (int j = 0; j < n; j++) {
        int64_t len = 0; const rwb *w = NULL;
        for (int guard = 0; guard < 2 * WB + 2; guard++) {
            if (!s->valid[s->idx]) {
                int k = 1; while (k < WB && !s->valid[(s->idx + k) % WB]) k++;
                if (k == WB) break;
                s->idx = (s->idx + k) % WB; s->bufinit = 0;
            }
            w = &s->wb[s->idx];
            if (!s->bufinit) wb_begin(s, w, 0);
            len = wb_len(s, w);
            if (s->pos < len) break;
            if (w->loop && len > 0) { HIT(LOOPS); wb_begin(s, w, 1); if (s->pos < len) break; }
            HIT(OVER); s->valid[s->idx] = 0; s->consumed++; s->idx = (s->idx + 1) % WB; s->bufinit = 0; w = NULL;
        }
        if (!w || !s->valid[s->idx] || s->pos >= len) break;
        int64_t i0 = (int64_t)s->pos, i1 = i0 + 1 < len ? i0 + 1 : i0; float fr = (float)(s->pos - (double)i0);
        if (s->fmt == 6) {
            while (s->dnext <= w->start + i1) if (!adpcm_step(s, w)) break;
            float a = adpcm_at(s, w->start + i0), b = adpcm_at(s, w->start + i1);
            r->tmp[0][j] = a + (b - a) * fr;
        } else for (unsigned c = 0; c < nch; c++) {
            float a = pcm16_at(w, s->nch, c, w->start + i0), b = pcm16_at(w, s->nch, c, w->start + i1);
            r->tmp[c][j] = a + (b - a) * fr;
        }
        s->pos += step; s->pf += step; s->played = (uint64_t)s->pf;
    }
    voice_biquads(s, r->tmp, nch, n);
}
static rmix *mix_by_id(ren_t *r, int32_t id) {
    for (int k = 0; k < r->nmix; k++) if (r->mix[k].use && r->mix[k].id == id) return &r->mix[k];
    return NULL;
}
static int mix_depth(ren_t *r, const rmix *m) {
    int d = 0; for (const rmix *x = m; x && d < MIX_MAX; d++) x = mix_by_id(r, x->dest);
    return d;
}
static int render_frame(ren_t *r, int16_t *out) {
    int n = r->samples > FRAME_MAX ? FRAME_MAX : r->samples > 0 ? r->samples : 240;
    for (int b = 0; b < MIXBUF; b++) memset(r->mb[b], 0, (size_t)n * sizeof(float));
    for (int i = 0; i < r->nv; i++) {
        vstate *s = &r->v[i];
        if (!s->use || s->play != 0 || (s->fmt != 2 && s->fmt != 6)) continue;
        voice_render(r, s, n);
        const rmix *d = mix_by_id(r, s->dest);
        unsigned nch = s->nch > 6 ? 6 : s->nch ? s->nch : 1; if (s->fmt == 6) nch = 1;
        if (!d) { HIT(NO_MIX); continue; }
        for (unsigned c = 0; c < nch; c++) {
            if (s->resid[c] >= RES_MAX) continue;
            const float *rv = r->res[s->resid[c]];
            for (uint32_t b = 0; b < d->nbuf && d->off + b < MIXBUF; b++) {
                float g = s->vol * rv[b]; if (g == 0) continue;
                float *dst = r->mb[d->off + b]; const float *src = r->tmp[c];
                for (int j = 0; j < n; j++) dst[j] += src[j] * g;
            }
        }
    }
    int dep[MIX_MAX], deepest = 0;
    for (int k = 0; k < r->nmix; k++) { dep[k] = mix_depth(r, &r->mix[k]); if (dep[k] > deepest) deepest = dep[k]; }
    for (int depth = deepest; depth >= 1; depth--)
        for (int k = 0; k < r->nmix; k++) {
            const rmix *m = &r->mix[k]; rmix *d;
            if (!m->use || dep[k] != depth || !(d = mix_by_id(r, m->dest))) continue;
            for (uint32_t s = 0; s < m->nbuf && m->off + s < MIXBUF; s++)
                for (uint32_t b = 0; b < d->nbuf && d->off + b < MIXBUF; b++) {
                    float g = m->vol * m->m[s][b]; if (g == 0) continue; if (m == d) HIT(INTO_ITSELF); if (depth > 1 && depth < MIX_MAX) HIT(DEEP);
                    float *dst = r->mb[d->off + b]; const float *src = r->mb[m->off + s];
                    for (int j = 0; j < n; j++) dst[j] += src[j] * g;
                }
        }
    const rmix *fin = mix_by_id(r, 0);
    float l[FRAME_MAX], rr[FRAME_MAX];
    memset(l, 0, (size_t)n * sizeof(float)); memset(rr, 0, (size_t)n * sizeof(float));
    if (fin && r->sink_n > 0) {
        float fv = fin->vol; const float *ch[6] = {0};
        for (int i = 0; i < r->sink_n && i < 6; i++) { int ix = r->sink_in[i]; if (ix >= 0 && (uint32_t)ix < fin->nbuf && fin->off + ix < MIXBUF) { ch[i] = r->mb[fin->off + ix]; } }
        for (int j = 0; j < n; j++) {
            float a = ch[0] ? ch[0][j] : 0, b = ch[1] ? ch[1][j] : (r->sink_n == 1 ? a : 0);
            if (r->sink_n >= 3) { float c = ch[2] ? ch[2][j] * 0.707f : 0; a += c; b += c; }
            if (r->sink_n >= 6) { if (!j) HIT(SIX_INPUTS); a += ch[4] ? ch[4][j] * 0.707f : 0; b += ch[5] ? ch[5][j] * 0.707f : 0; }
            l[j] = a * fv; rr[j] = b * fv;
        }
    }
    if (r->rate != OUT_RATE) HIT(RESAMPLED);
    int no = r->rate == OUT_RATE || r->rate <= 0 ? n : (int)((int64_t)n * OUT_RATE / r->rate); if (no > FRAME_MAX) no = FRAME_MAX;
    for (int j = 0; j < no; j++) {
        float a, b;
        if (no == n) { a = l[j]; b = rr[j]; }
        else { float p = (float)j * (float)r->rate / OUT_RATE; int i0 = (int)p; int i1 = i0 + 1 < n ? i0 + 1 : i0; float f = p - (float)i0; a = l[i0] + (l[i1] - l[i0]) * f; b = rr[i0] + (rr[i1] - rr[i0]) * f; }
        a *= 32768.0f; b *= 32768.0f;
        out[2 * j] = (int16_t)(a > 32767 ? 32767 : a < -32768 ? -32768 : a);
        out[2 * j + 1] = (int16_t)(b > 32767 ? 32767 : b < -32768 ? -32768 : b);
    }
    return no;
}
static void voice_update(ren_t *r, int i, const uint8_t *vin, uint8_t *out) {
    vstate *s = &r->v[i];
    if (vin[8] || !vin[9]) { memset(s, 0, sizeof *s); if (!vin[9]) { memset(out, 0, 16); return; } }
    s->use = vin[9]; s->play = vin[0xa]; s->fmt = vin[0xb];
    memcpy(&s->rate, vin + 0xc, 4); memcpy(&s->nch, vin + 0x18, 4); memcpy(&s->pitch, vin + 0x1c, 4); memcpy(&s->vol, vin + 0x20, 4);
    memcpy(&s->dest, vin + 0x58, 4); memcpy(s->resid, vin + 0x140, sizeof s->resid);
    if (!(s->pitch > 0 && s->pitch < 16)) s->pitch = 1;
    if (!(s->vol >= 0 && s->vol <= 16)) s->vol = 1;
    for (int f = 0; f < 2; f++) {
        const uint8_t *b = vin + 0x24 + 0xc * f; int16_t c[5]; memcpy(c, b + 2, sizeof c);
        uint8_t on = b[0] ? 1 : 0;
        if (on && !s->bq_on[f]) memset(s->bqh[f], 0, sizeof s->bqh[f]);
        s->bq_on[f] = on;
        for (int k = 0; k < 5; k++) s->bq[f][k] = c[k] * (1.0f / 16384.0f);
    }
    if (s->fmt == 6) {
        uint64_t ca, cs; memcpy(&ca, vin + 0x48, 8); memcpy(&cs, vin + 0x50, 8);
        if (ca && cs >= 0x20) memcpy(s->coef, (const void *)(uintptr_t)ca, 0x20);
    }
    if (s->fmt != 2 && s->fmt != 6 && !s->warned++) g_warned = i;
    for (int k = 0; k < WB; k++) {
        const uint8_t *wb = vin + 0x60 + 0x38 * k;
        if (wb[0x1a] || s->valid[k]) continue;
        rwb *w = &s->wb[k];
        memcpy(&w->addr, wb, 8); memcpy(&w->size, wb + 8, 8); memcpy(&w->start, wb + 0x10, 4); memcpy(&w->end, wb + 0x14, 4);
        memcpy(&w->ctx, wb + 0x20, 8); memcpy(&w->ctxsz, wb + 0x28, 8); w->loop = wb[0x18]; w->eos = wb[0x19];
        if (!w->addr && !w->size && w->end <= w->start) continue;
        if (w->addr && w->size && w->size <= DATA_MAX && w->start >= 0 && w->end > w->start && (s->fmt == 2 || s->fmt == 6)) { if (!s->valid[s->idx]) s->idx = (unsigned)k; s->valid[k] = 1; }
        else { HIT(UNPLAYABLE); s->consumed++; }
    }
    if (s->play == 1) {
        for (int k = 0; k < WB; k++) if (s->valid[k]) { HIT(HANDED_BACK); s->valid[k] = 0; s->consumed++; }
        s->played = 0; s->pf = 0; s->pos = 0; s->bufinit = 0;
    }
    memcpy(out, &s->played, 8); memcpy(out + 8, &s->consumed, 4); memset(out + 12, 0, 4);
}
static int request_update(ren_t *r, sf_buf in, sf_buf out) {
    const uint8_t *ib = (const uint8_t *)(uintptr_t)in.addr; uint8_t *ob = (uint8_t *)(uintptr_t)out.addr;
    uint32_t h[16]; memcpy(h, ib, sizeof h);
    uint32_t beh = h[1], pools = h[2], voices = h[3], vres = h[4], effects = h[5], mixes = h[6], sinks = h[7], perf = h[8], split = h[9];
    size_t o_pool = 0x40 + beh, o_vres = o_pool + pools, o_voice = o_vres + vres, o_mix = o_voice + voices + effects + split, o_sink = o_mix + mixes,
           o_end = o_sink + sinks + perf;
    if (o_end > in.size) return 1;
    unsigned np = pools / IN_POOL, nvo = voices / IN_VOICE, ne = effects / IN_EFFECT, ns = sinks / IN_SINK, nres = vres / IN_VRES, nmx = mixes / IN_MIX;
    size_t total = 0x40 + np * 0x10 + nvo * 0x10 + ne * 0x10 + ns * 0x20 + OUT_PERF + OUT_BEHAVIOR;
    if (total > out.size) return 2;
    memset(ob, 0, total);
    uint32_t oh[16] = {h[0], OUT_BEHAVIOR, np * 0x10, nvo * 0x10, 0, ne * 0x10, 0, ns * 0x20, OUT_PERF};
    oh[15] = (uint32_t)total; memcpy(ob, oh, sizeof oh);
    uint8_t *o = ob + 0x40;
    for (unsigned k = 0; k < np; k++, o += 0x10) {
        uint32_t st; memcpy(&st, ib + o_pool + k * IN_POOL + 0x10, 4);
        st = st == 4 ? 5 : st == 2 ? 3 : st;
        memcpy(o, &st, 4);
    }
    for (unsigned k = 0; k < nres; k++) {
        const uint8_t *e = ib + o_vres + k * IN_VRES; uint32_t id; memcpy(&id, e, 4);
        if (id >= RES_MAX) continue;
        if (e[0x64]) memcpy(r->res[id], e + 4, sizeof r->res[id]); else memset(r->res[id], 0, sizeof r->res[id]);
    }
    for (unsigned k = 0; k < nvo; k++, o += 0x10)
        if ((int)k < r->nv) voice_update(r, (int)k, ib + o_voice + k * IN_VOICE, o);
    r->nmix = nmx > MIX_MAX ? MIX_MAX : (int)nmx;
    uint32_t off = 0;
    for (int k = 0; k < r->nmix; k++) {
        const uint8_t *e = ib + o_mix + (size_t)k * IN_MIX; rmix *m = &r->mix[k];
        m->use = e[0xc]; memcpy(&m->vol, e, 4); memcpy(&m->nbuf, e + 8, 4); memcpy(&m->id, e + 0x10, 4); memcpy(&m->dest, e + 0x924, 4);
        for (int s = 0; s < MIXBUF; s++) memcpy(m->m[s], e + 0x24 + s * 0x60, 0x60);
        if (m->nbuf > MIXBUF) m->nbuf = MIXBUF;
        m->off = off; if (m->use) off += m->nbuf;
    }
    r->sink_n = 0;
    for (unsigned k = 0; k < ns; k++) {
        const uint8_t *e = ib + o_sink + k * IN_SINK; uint32_t cnt;
        if (e[0] != 1 || !e[1]) continue;
        memcpy(&cnt, e + 0x120, 4); r->sink_n = cnt > 6 ? 6 : (int)cnt; memcpy(r->sink_in, e + 0x124, 6);
        break;
    }
    return 0;
}
