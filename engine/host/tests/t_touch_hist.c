// touch history unit test (host_os/touch.rs touch_history, the host's GetTouchScreenStates). A fake read numbers its reads; the test checks, by layout, that every entry
// asked for is written (at most 16), newest first, that entries older than the kept reads carry a lower sampling number and no touch point, that the count returned is the
// count written, and that nothing past the entries asked for is touched. Brotato reads all 16 entries whatever the count returned (host_os/touch.rs).
#include <stdio.h>
#include <string.h>
#include <stdint.h>
int touch_history(void *s, int N, int n, void (*read)(void *, int));
static int fails, cases, reads;
static void fake_read(void *s, int N) {   // read k: sampling number k, k % 3 touch points, each point's finger_id = k
    uint8_t *p = s; int64_t samp = ++reads; int32_t cnt = reads % 3;
    memset(p, 0, 0x10 + 0x28 * (size_t)N); memcpy(p, &samp, 8); memcpy(p + 8, &cnt, 4);
    for (int i = 0; i < cnt && i < N; i++) memcpy(p + 0x10 + 0x28 * i + 0xc, &reads, 4);
}
static void check(const char *what, int ok) { cases++; if (!ok) fails++; printf("%s %s\n", ok ? "✓" : "✗", what); }
static int64_t samp(const uint8_t *e) { int64_t v; memcpy(&v, e, 8); return v; }
static int32_t count(const uint8_t *e) { int32_t v; memcpy(&v, e + 8, 4); return v; }
static int32_t fid0(const uint8_t *e) { int32_t v; memcpy(&v, e + 0x10 + 0xc, 4); return v; }
enum { N = 16, SZ = 0x10 + 0x28 * N };
int main(void) {
    static uint8_t out[17][SZ];
    // The first read: entry 0 is read 1 (1 touch point), entries 1..15 have sampling number 0 and no touch point
    memset(out, 0xee, sizeof out);
    check("the first call returns the 16 entries asked for", touch_history(out, N, 16, fake_read) == 16);
    check("entry 0 is the read just made (sampling 1, 1 point, finger 1)", samp(out[0]) == 1 && count(out[0]) == 1 && fid0(out[0]) == 1);
    int older = 1;
    for (int i = 1; i < 16; i++) older &= samp(out[i]) == 0 && count(out[i]) == 0;
    check("entries before the first read: sampling 0, no touch point (not the caller's stale bytes)", older);
    check("nothing past entry 15 is written", out[16][0] == 0xee && out[16][SZ - 1] == 0xee);
    // 19 more reads, then 16 entries: reads 21..6, newest first, each with its own touch points
    for (int k = 0; k < 19; k++) touch_history(out, N, 1, fake_read);
    check("after 20 reads, 16 entries are returned", touch_history(out, N, 16, fake_read) == 16);
    int order = 1;
    for (int i = 0; i < 16; i++) order &= samp(out[i]) == 21 - i && count(out[i]) == (21 - i) % 3 && (count(out[i]) == 0 || fid0(out[i]) == 21 - i);
    check("entry i is the read i reads ago (21 down to 6), with its touch points", order);
    // The count asked for is capped at 16 and taken as given below it
    memset(out, 0xee, sizeof out);
    check("4 asked for: 4 returned", touch_history(out, N, 4, fake_read) == 4 && samp(out[0]) == 22 && samp(out[3]) == 19 && out[4][0] == 0xee);
    check("0 asked for: 0 returned, no read", touch_history(out, N, 0, fake_read) == 0 && reads == 22);
    check("40 asked for: 16 returned", touch_history(out, N, 40, fake_read) == 16 && out[16][0] == 0xee);
    // A smaller TouchScreenState<1>: entries are 0x38 bytes apart
    static uint8_t one[3][0x38]; memset(one, 0xee, sizeof one);
    check("TouchScreenState<1>: 2 entries 0x38 bytes apart", touch_history(one, 1, 2, fake_read) == 2 && samp(one[0]) == 24 && samp(one[1]) == 23 && one[2][0] == 0xee);
    printf("%d/%d passed\n", cases - fails, cases);
    return fails != 0;
}
