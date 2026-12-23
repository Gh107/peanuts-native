// The pace line's parts (engine/include/pn_scheduler.h): a present period as an interval in 60 Hz vsyncs, the intervals' shares of a window, percentiles of the GPU times
#include <math.h>
#include <stdio.h>
#include <string.h>
#include "../../include/pn_scheduler.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    // intervals: 16.7 ms is 1, 33.3 ms 2, 50 ms 3; a period off the 60 Hz grid by a little rounds; none, too short or too long is 0
    CHECK(pn_sched_pace_interval(1 / 60.0) == 1 && pn_sched_pace_interval(2 / 60.0) == 2 && pn_sched_pace_interval(0.05) == 3, "1/2/3");
    CHECK(pn_sched_pace_interval(0.0172) == 1 && pn_sched_pace_interval(0.0345) == 2, "rounds to the nearest vsync");
    CHECK(pn_sched_pace_interval(0) == 0 && pn_sched_pace_interval(0.002) == 0 && pn_sched_pace_interval(0.2) == 0 && pn_sched_pace_interval(NAN) == 0, "none");
    CHECK(pn_sched_pace_interval(-0.05) == 0 && pn_sched_pace_interval(1e300) == 0 && pn_sched_pace_interval(INFINITY) == 0 && pn_sched_pace_interval(6.4 / 60) == 6 && pn_sched_pace_interval(6.6 / 60) == 0, "out of range");
    CHECK(pn_sched_pace_us(1e300) == 1000000000u && pn_sched_pace_us(INFINITY) == 1000000000u && pn_sched_pace_us(0.0004) == 0 && pn_sched_pace_us(16.6666) == 16667, "us clamp and rounding");

    // a window of 60 frames at 2 and 40 at 3 (DKB in the heavy area: the controller between 30 and 20 fps)
    static PnPace p; pn_sched_pace_reset(&p, 1, 100, 0, 0, 0);
    for (int i = 0; i < 60; i++) pn_sched_pace_frame(&p, 2 / 60.0);
    for (int i = 0; i < 40; i++) pn_sched_pace_frame(&p, 3 / 60.0);
    char b[96]; pn_sched_pace_intervals(&p, b, sizeof b);
    CHECK(!strcmp(b, "2 60 %, 3 40 %"), "intervals: '%s'", b);
    pn_sched_pace_frame(&p, 0.3); pn_sched_pace_intervals(&p, b, sizeof b);
    CHECK(strstr(b, "other 1 %") != NULL, "a period outside 1..6 counts as other: '%s'", b);
    char small[8]; pn_sched_pace_intervals(&p, small, sizeof small);
    CHECK(strlen(small) < sizeof small, "a short buffer stays terminated");
    pn_sched_pace_reset(&p, 2, 200, 0, 0, 0); pn_sched_pace_intervals(&p, b, sizeof b);
    CHECK(!strcmp(b, "none") && p.ng == 0 && p.t0 == 2 && p.f0 == 200, "reset: '%s'", b);

    // percentiles: GPU times 1..100 ms (in any order) give p50 51 and p90 91; a missing time (<= 0) is not counted; none gives -1
    for (int i = 100; i >= 1; i--) pn_sched_pace_gpu_sample(&p, i, i % 2 ? 0 : 2.0 * i);
    pn_sched_pace_gpu_sample(&p, -1, -1);
    CHECK(p.ng == 100 && p.ns == 50, "counted %d GPU times, %d spans", p.ng, p.ns);
    CHECK(fabs(pn_sched_pace_pct(p.gpu_us, p.ng, 50) - 51) < 1e-9 && fabs(pn_sched_pace_pct(p.gpu_us, p.ng, 90) - 91) < 1e-9, "p50 %.3f p90 %.3f", pn_sched_pace_pct(p.gpu_us, p.ng, 50), pn_sched_pace_pct(p.gpu_us, p.ng, 90));
    CHECK(fabs(pn_sched_pace_pct(p.gpu_us, p.ng, 100) - 100) < 1e-9, "p100 is the largest");
    CHECK(pn_sched_pace_pct(p.gpu_us, 0, 50) == -1, "none");
    // the threads' scheduling counters: schedstat's first two numbers, status's two switch counts (the voluntary line is not matched inside the nonvoluntary one)
    PnPaceThr a = {0}, z = {0};
    CHECK(pn_sched_pace_schedstat("123456789 2345678 901\n", &a) && a.run_ns == 123456789ull && a.wait_ns == 2345678ull, "schedstat %llu %llu", (unsigned long long)a.run_ns, (unsigned long long)a.wait_ns);
    CHECK(!pn_sched_pace_schedstat("", &z) && !pn_sched_pace_schedstat(NULL, &z) && !pn_sched_pace_schedstat("12", &z), "schedstat: not parsed");
    const char *st = "Name:\tvk-replay\nState:\tS (sleeping)\nvoluntary_ctxt_switches:\t4321\nnonvoluntary_ctxt_switches:\t87\n";
    CHECK(pn_sched_pace_status(st, &a) && a.vol == 4321 && a.invol == 87, "status %llu %llu", (unsigned long long)a.vol, (unsigned long long)a.invol);
    const char *rev = "Name:\tx\nnonvoluntary_ctxt_switches:\t5\nvoluntary_ctxt_switches:\t6\n";
    CHECK(pn_sched_pace_status(rev, &z) && z.vol == 6 && z.invol == 5, "status in another order %llu %llu", (unsigned long long)z.vol, (unsigned long long)z.invol);
    CHECK(!pn_sched_pace_status("Name:\tx\nnonvoluntary_ctxt_switches:\t5\n", &z) && !pn_sched_pace_status(NULL, &z), "status: not parsed");
    PnPaceThr b2 = {200, 50, 10, 3}, a2 = {100, 70, 4, 1}, d = pn_sched_pace_thr_delta(&a2, &b2);
    CHECK(d.run_ns == 100 && d.wait_ns == 0 && d.vol == 6 && d.invol == 2, "delta %llu %llu %llu %llu", (unsigned long long)d.run_ns, (unsigned long long)d.wait_ns, (unsigned long long)d.vol, (unsigned long long)d.invol);
    // the ring of times is bounded: more frames than PN_PACE_N in one window keep the first PN_PACE_N
    for (int i = 0; i < PN_PACE_N + 50; i++) pn_sched_pace_gpu_sample(&p, 10, 10);
    CHECK(p.ng == PN_PACE_N && p.ns == PN_PACE_N, "bounded: %d %d", p.ng, p.ns);

    if (fails) { printf("t_android_pace: %d failed\n", fails); return 1; }
    printf("t_android_pace: ok\n");
    return 0;
}
