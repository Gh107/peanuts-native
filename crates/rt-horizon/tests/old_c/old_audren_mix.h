// SPDX-License-Identifier: GPL-3.0-only
// The mix of engine/host/hle_audren.c as it was before it moved to rt-horizon (audren_mix.rs), without its comments: the end of capture and up_3_2, with only the renderer's
// fields they use. A frame that is not made gives -1, one at a rate the SDK does not take -2 (0 for both in the old C, a log line for the second).
#include <math.h>
#include <stdint.h>
#include <string.h>
enum { FRAME_MAX = 1024 };
typedef struct { int32_t up_buf[2 * (15 + FRAME_MAX)]; uint32_t up_pos; } ar_t;
enum { RS_T = 16 };
static uint32_t up_3_2(ar_t *a, const int32_t *in, uint32_t n, int32_t *out) {
    static float h[3][RS_T]; int32_t *buf = a->up_buf; uint32_t pos = a->up_pos;
    if (!h[0][RS_T / 2 - 1]) {
        for (int p = 0; p < 3; p++) {
            double sum = 0, w[RS_T];
            for (int k = 0; k < RS_T; k++) {
                double x = p / 3.0 + RS_T / 2 - 1 - k, fc = 0.9, s = x == 0 ? fc : sin(M_PI * fc * x) / (M_PI * x);
                double t = (x + RS_T / 2) / RS_T, win = 0.42 - 0.5 * cos(2 * M_PI * t) + 0.08 * cos(4 * M_PI * t);
                w[k] = s * win; sum += w[k];
            }
            for (int k = 0; k < RS_T; k++) h[p][k] = (float)(w[k] / sum);
        }
    }
    memcpy(buf + 2 * (RS_T - 1), in, (size_t)n * 8);
    uint32_t m = 0;
    for (; pos < 3 * n; pos += 2, m++) {
        const int32_t *x = buf + 2 * (pos / 3); const float *c = h[pos % 3]; float l = 0, r = 0;
        for (int k = 0; k < RS_T; k++) { l += c[k] * (float)x[2 * k]; r += c[k] * (float)x[2 * k + 1]; }
        out[2 * m] = (int32_t)lrintf(l); out[2 * m + 1] = (int32_t)lrintf(r);
    }
    a->up_pos = pos - 3 * n;
    memmove(buf, buf + 2 * n, (RS_T - 1) * 8);
    return m;
}
static int32_t st[FRAME_MAX * 2];
static int old_mix(ar_t *a, uint32_t samples, uint32_t rate, uint32_t nin, const int32_t *mix, const int16_t *in, int16_t *dst, int *nonsilent) {
    if (!nin || samples > (rate == 48000 ? FRAME_MAX : FRAME_MAX * 2 / 3 - 1)) return -1;
    if (rate != 48000 && rate != 32000) return -2;
    const int32_t *ch[6]; uint32_t k = nin > 6 ? 6 : nin;
    for (uint32_t j = 0; j < k; j++) ch[j] = mix + (size_t)in[j] * samples;
    enum { CF = 32768, CC = 23167, CL = 8224, CB = 23167 };
    for (uint32_t s = 0; s < samples; s++) {
        int32_t l, r;
        if (k >= 6) { int64_t c = (int64_t)ch[2][s] * CC + (int64_t)ch[3][s] * CL;
                      l = (int32_t)(((int64_t)ch[0][s] * CF + c + (int64_t)ch[4][s] * CB) >> 15); r = (int32_t)(((int64_t)ch[1][s] * CF + c + (int64_t)ch[5][s] * CB) >> 15); }
        else { l = ch[0][s]; r = k > 1 ? ch[1][s] : l; }
        st[2 * s] = l; st[2 * s + 1] = r;
    }
    uint32_t nout = rate == 48000 ? samples : up_3_2(a, st, samples, st);
    uint64_t loud = 0;
    for (uint32_t s = 0; s < 2 * nout; s++) {
        int32_t v = st[s]; v = v > 32767 ? 32767 : v < -32768 ? -32768 : v;
        dst[s] = (int16_t)v; loud |= (uint64_t)v;
    }
    *nonsilent = loud != 0;
    return (int)nout;
}
