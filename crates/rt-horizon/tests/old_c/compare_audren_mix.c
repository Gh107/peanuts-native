// SPDX-License-Identifier: GPL-3.0-only
// rt-horizon's audio renderer mix against the C it was (old_audren_mix.h): renderers that render the same random frames with both, of changing sizes, input counts and loudness,
// and after each frame the same samples, "not silent" and upsampler state. An input index below 0, which the old C read from before the mix buffers, is silence now: the old C
// gets a silent buffer for it. It also fails when a state was never reached. Built and run by tests/test_audren_old_c.py.
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "old_audren_mix.h"
#include "pn_horizon.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
static long failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)
enum { AT_48, AT_32, ONE, TWO_TO_FIVE, SIX, MORE, MIX_CUT, MIX_CLAMPED, UP_CLAMPED, UP_CUT, QUIET, SOUND, TAIL, EMPTY, FULL, POS_1, REFUSED, BAD_RATE, BELOW_0, STATES };
static const char *const names[] = {"48 kHz", "32 kHz", "one input", "two to five inputs", "six inputs", "more inputs", "a downmix beyond 32 bits", "a clamped 48 kHz sample",
    "a clamped upsampled sample", "a filter sum beyond 32 bits", "a silent frame", "a frame with sound", "sound from the frame before alone", "an empty frame", "the longest frame",
    "a frame from position 1", "a refused frame", "a bad rate", "an index below 0"};
static uint64_t reached[STATES];

enum { BUFFERS = 9 };   // the last one stays silent
static int32_t mix[BUFFERS * FRAME_MAX];
static void fill(int32_t *b, uint32_t n) {
    static const int32_t top[] = {2, 40, 3000, 32768, 200000};
    int kind = (int)R(8); int32_t v = R(2) ? INT32_MAX : INT32_MIN;
    for (uint32_t s = 0; s < n; s++) switch (kind) {
        case 0: b[s] = 0; break;
        case 1: b[s] = v; break;                                    // full scale of 32 bits, held
        case 2: b[s] = (int32_t)(uint32_t)rnd(); break;
        default: b[s] = (int32_t)R(2 * (unsigned)top[kind - 3] + 1) - top[kind - 3];
    }
}
static int clamped(const int16_t *s, int n) {
    for (int i = 0; i < 2 * n; i++) if (s[i] == INT16_MAX || s[i] == INT16_MIN) return 1;
    return 0;
}
// Whether the old C's downmix cut a sum to 32 bits
static int cut(const int16_t *in, uint32_t n) {
    const int32_t *c[6];
    for (int j = 0; j < 6; j++) c[j] = mix + (size_t)in[j] * n;
    for (uint32_t s = 0; s < n; s++) {
        int64_t l = ((int64_t)c[0][s] * 32768 + (int64_t)c[2][s] * 23167 + (int64_t)c[3][s] * 8224 + (int64_t)c[4][s] * 23167) >> 15;
        if (l != (int32_t)l) return 1;
    }
    return 0;
}
// Whether a constant of 32-bit full scale came out with the other sign somewhere
static int turned(const ar_t *a, const int16_t *s, int n) {
    int32_t v = a->up_buf[0];
    if (v != INT32_MAX && v != INT32_MIN) return 0;
    for (int i = 1; i < 15; i++) if (a->up_buf[2 * i] != v) return 0;
    return n > 2 && (s[2 * n - 2] < 0) != (v < 0);
}

int main(void) {
    static ar_t a; static PnAudrenMixer b; static int16_t x[2 * FRAME_MAX], y[2 * FRAME_MAX];
    for (int run = 0; run < 400; run++) {
        memset(&a, 0, sizeof a);
        memset(&b, 0, sizeof b);
        uint32_t rate = R(3) ? 32000 : 48000, most = rate == 48000 ? 1024 : 681, usual = rate / 200, inputs = R(3) ? R(2) ? 2 : 6 : 1 + R(8);
        for (int k = 0; k < 60; k++) {
            uint32_t n = R(3) ? usual : R(4) ? R(most + 1) : R(2) ? R(20) : most - 1 + R(3), nin = R(40) ? inputs : R(9), hz = R(100) ? rate : 44100;
            PnAudrenFrame f = {.samples = n, .rate = hz, .inputs = nin, .mix = mix};
            int16_t in[6];
            memset(mix, 0, sizeof mix);
            if (n <= FRAME_MAX && R(6)) for (int j = 0; j < BUFFERS - 1; j++) fill(mix + (size_t)j * n, n);
            int below = 0;
            for (uint32_t j = 0; j < 6; j++) {
                f.input[j] = in[j] = (int16_t)R(BUFFERS);
                if (!R(60)) { f.input[j] = (int16_t)(-1 - (int)R(32768)); in[j] = BUFFERS - 1; below |= j < nin && (j < 2 || nin > 5); }
            }
            memset(x, 0x55, sizeof x);
            memset(y, 0x55, sizeof y);
            int loud = 0; bool any = false; uint32_t from = a.up_pos;
            int made = old_mix(&a, n, hz, nin, mix, in, x, &loud), got = pn_hz_audren_mix(&b, &f, y, &any);
            SAME(made == got, "%d and %d samples (%u at %u, %u inputs)", made, got, n, hz, nin);
            SAME(loud == any, "loud %d %d", loud, any);
            SAME(!memcmp(x, y, sizeof x), "samples (run %d frame %d: %u at %u, %u inputs)", run, k, n, hz, nin);
            SAME(a.up_pos == b.pos && !memcmp(a.up_buf, b.samples, 15 * 8), "upsampler state (run %d frame %d)", run, k);
            if (made < 0) { reached[made == -1 ? REFUSED : BAD_RATE]++; continue; }
            int up = hz == 32000, silent_in = 1;
            for (uint32_t s = 0; s < BUFFERS * n && silent_in; s++) silent_in = !mix[s];
            reached[up ? AT_32 : AT_48]++; reached[nin == 1 ? ONE : nin < 6 ? TWO_TO_FIVE : nin == 6 ? SIX : MORE]++;
            reached[MIX_CUT] += nin > 5 && cut(in, n); reached[up ? UP_CLAMPED : MIX_CLAMPED] += clamped(x, made); reached[UP_CUT] += up && turned(&a, x, made);
            reached[loud ? SOUND : QUIET]++; reached[TAIL] += loud && silent_in; reached[EMPTY] += !n; reached[FULL] += n == most; reached[POS_1] += up && from == 1; reached[BELOW_0] += below;
        }
    }
    for (int i = 0; i < STATES; i++) if (!reached[i]) { printf("never reached: %s\n", names[i]); failed++; }
    if (getenv("COUNTS")) for (int i = 0; i < STATES; i++) printf("%s: %llu\n", names[i], (unsigned long long)reached[i]);
    if (failed) { printf("audio renderer mix: %ld FAILED\n", failed); return 1; }
    puts("audio renderer mix: as the old C");
    return 0;
}
