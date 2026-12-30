// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-scheduler/src/audio_follow.rs against the C it was ported from (old_audio_follow.h): the same frames, sound, clock and resyncs to both, and the same
// samples and log lines from each. The switch is read once in a process, so every setting has a process of its own. It also fails when a case was never reached.
#include <stdarg.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>
#include "old_audio_follow.h"
#include "../../../../archive/c-reference/engine/peanuts/peanuts_audiosync.h"

#ifndef SECONDS
#define SECONDS 20   // of sound; the library of the tests is not optimized
#endif
enum { CAP = 1024, LOG = 1 << 20 };

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static int upto(int lo, int hi) { return lo + (int)(rnd() % (uint64_t)(hi - lo + 1)); }
static char lines[LOG], theirs[LOG]; static size_t nlines;
static void old_log(const char *fmt, ...) {
    va_list ap; va_start(ap, fmt);
    nlines += (size_t)snprintf(lines + nlines, LOG - nlines, "[dm] ");
    nlines += (size_t)vsnprintf(lines + nlines, LOG - nlines, fmt, ap);
    nlines += (size_t)snprintf(lines + nlines, LOG - nlines, "\n");
    va_end(ap);
}
static long nf;
#define CHECK(c, ...) do { if (!(c) && nf++ < 10) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
enum { ST_PASSED, ST_RESAMPLED, ST_STRETCHED, ST_FASTER, ST_HELD, ST_EXACT, ST_SHORT, ST_FULL, ST_BIG, ST_LEAD, ST_TOLD, ST_N };
static const char *const st_name[ST_N] = {"passed untouched", "resampled", "stretched", "a tempo above 1", "nothing to play yet", "a tempo of 1 while stretching", "a block shorter than the taps",
    "a full output", "a block past the resampler", "a lead of more than 5 %", "two resyncs told"};
static long seen[ST_N];

// a block: silence, noise, tones or the loudest square, by renderer
static void sound(int16_t *b, int n, int r) {
    static int kind[AS_R]; static double ph[AS_R], step[AS_R];
    if (!upto(0, 300)) { kind[r] = upto(0, 5); step[r] = upto(20, 9000) * 6.283185307179586 / RATE; }
    for (int i = 0; i < n; i++) {
        double s = sin(ph[r]); ph[r] += step[r];
        int v = kind[r] == 0 ? 0 : kind[r] == 1 ? upto(-32768, 32767) : kind[r] == 2 ? (s < 0 ? -32768 : 32767) : (int)(s * 30000);
        b[2 * i] = (int16_t)v; b[2 * i + 1] = (int16_t)(kind[r] == 3 ? -v : v / 2);
    }
}
static void block(int r, int n, int cap) {
    static int16_t a[RBUF * 2], b[RBUF * 2];
    for (int i = 0; i < RBUF * 2; i++) a[i] = 0x5a5a;
    if (n > 0) sound(a, n, r < 0 || r >= AS_R ? 0 : r);
    memcpy(b, a, sizeof a);
    int x = old_audio_follow(r, a, n, cap), y = pn_audio_follow(r, b, n, cap, test_now);
    CHECK(x == y && !memcmp(a, b, sizeof a), "renderer %d, %d frames, room for %d: C %d, Rust %d", r, n, cap, x, y);
    if (r < 0 || r >= AS_R || !g_st[r]) return;
    const as_t *s = g_st[r]; double p = clampd(g_t, P_LO, 1.0);
    seen[ST_PASSED] += !s->active; seen[ST_RESAMPLED] += s->active && !s->ws_on; seen[ST_STRETCHED] += s->ws_on; seen[ST_FASTER] += g_t > 1; seen[ST_HELD] += !x && n;
    seen[ST_EXACT] += s->ws_on && g_t == p; seen[ST_SHORT] += n < TAPS; seen[ST_FULL] += x == cap; seen[ST_BIG] += n > RBUF - TAPS * 2; seen[ST_LEAD] += fabs(g_e) > 1e8;
}
static void run(void) {
    // scenes of a few seconds: a frame rate against the game's, other renderers, how the frames are counted
    uint64_t shown = test_now = 5000000000ull; double pace = 1; int fps = 60, elapsed = 0, others = 0, odd = 0, quiet = 0; long scene = 0;
    for (long f = 0; f < SECONDS * 200L; f++) {
        if (scene-- <= 0) {
            scene = upto(20, 600); pace = !upto(0, 3) ? 1 : upto(35, 112) / 100.0; fps = upto(0, 2) ? 60 : 30; elapsed = !upto(0, 4); others = !upto(0, 2); odd = !upto(0, 2);
            quiet = !upto(0, 5);   // the game shows nothing: a pause
            if (!upto(0, 7)) test_now += (uint64_t)upto(1, 3000) * 1000000;   // a load
        }
        double every = 1e9 / fps / pace;
        while ((double)(test_now - shown) >= every) {
            shown += (uint64_t)every;
            if (quiet) continue;
            if (elapsed) { old_as_frame_ns(test_now, (uint64_t)every); pn_as_frame_ns(test_now, (uint64_t)every); }
            else { int say = fps == 60 && !upto(0, 3) ? upto(-1, 0) : fps; old_as_frame(test_now, say); pn_as_frame(test_now, say); }   // 0: 60
        }
        block(0, odd ? upto(0, 2 * 240) : 240, odd && upto(0, 1) ? upto(TAPS, 2 * 240) : CAP);
        for (int r = 1; others && r < AS_R; r++) if (!upto(0, r)) block(r, 240, CAP);
        if (!upto(0, 600)) { uint64_t t = test_now + (uint64_t)upto(0, 1000); old_as_resync(t); pn_as_resync(t); }
        test_now += (uint64_t)upto(4000000, 6000000);
    }
    block(-1, 240, CAP); block(AS_R, 240, CAP); block(0, -1, CAP);
    seen[ST_TOLD] = atomic_load(&g_told);
}
static int one(const char *mode) {
    if (mode) setenv("PN_AUDIO_FOLLOW", mode, 1); else unsetenv("PN_AUDIO_FOLLOW");
    FILE *t = tmpfile(); if (!t) { perror("tmpfile"); return 1; }
    fflush(stderr); int err = dup(2); dup2(fileno(t), 2);
    if (mode && *mode == '1') { static int16_t a[RBUF * 2]; test_now = 1; int x = old_audio_follow(3, a, RBUF, RBUF), y = pn_audio_follow(3, a, RBUF, RBUF, 1); CHECK(x == y, "a big block"); seen[ST_BIG]++; }
    run();
    dup2(err, 2); rewind(t); size_t n = fread(theirs, 1, LOG - 1, t);
    size_t k = 0; while (k < n && k < nlines && lines[k] == theirs[k]) k++;
    CHECK(n == nlines && k == n, "the log differs at byte %zu:\n%.200s\n%.200s", k, lines + k, theirs + k);
    CHECK(nlines, "no log line");
    int on = g_on;
    printf("PN_AUDIO_FOLLOW %s: %d\n", mode ? mode : "not set", on);
    for (int i = 0; on && i < ST_N; i++) {
        printf("  %-32s %ld\n", st_name[i], seen[i]);
        int full = i == ST_STRETCHED || i == ST_FASTER || i == ST_HELD || i == ST_EXACT, automatic = i == ST_RESAMPLED || i == ST_FULL || i == ST_TOLD;
        if (i == ST_BIG ? mode && *mode == '1' : full ? on == 2 : automatic ? on == 1 : 1) CHECK(seen[i], "never reached: %s", st_name[i]);
    }
    printf(nf ? "%ld FAILED\n" : "all the same\n", nf);
    fflush(stdout);
    return nf != 0;
}
int main(void) {
    const char *const modes[] = {NULL, "0", "1", "2", "2 ", "7", "x"};
    enum { N = sizeof modes / sizeof *modes };
    int bad = 0;
    for (int i = 0; i < N; i++) if (!fork()) { rs += (uint64_t)i * 7919; _exit(one(modes[i])); }
    for (int i = 0; i < N; i++) { int st; if (wait(&st) < 0 || st) bad = 1; }
    puts(bad ? "FAILED" : "all passed");
    return bad;
}
