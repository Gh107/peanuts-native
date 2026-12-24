// SPDX-License-Identifier: GPL-3.0-only
// The skipped-work warning in Rust (src/skip_warn.rs) against the C it was (old_skipwarn.h): the same random runs on both, and the same answer and state after every frame.
// It also fails when a kind of run did not come. Built and run by tests/test_skipwarn_old_c.py.
#include "pn_vk_backend.h"
#include "old_skipwarn.h"
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) (rnd() % (n))
_Static_assert((int)PN_VKB_SKIP_CAUSES == VKS_N && PN_VKB_SKIP_MESH == VKS_MESH && PN_VKB_SKIP_SHADER == VKS_SHADER && PN_VKB_SKIP_PIPELINE == VKS_PIPELINE &&
               PN_VKB_SKIP_FEATURE == VKS_FEATURE && PN_VKB_SKIP_WINDOW == VKS_WINDOW && PN_VKB_SKIP_FIRST == VKS_FIRST && PN_VKB_SKIP_DEFAULT_PCT == VKS_DEFAULT_PCT, "the same numbers");
int main(void) {
    uint64_t steps = 0, fired = 0, broken = 0, first[VKS_N] = {0}, names[4] = {0};
    for (int run = 0; run < 200000; run++) {
        vkskip a = {0}; PnVkbSkipWarn b = {0};
        int huge = !R(10), th = R(20) ? (int)R(30) : (int)R(200) - 50, kinds = 1 + (int)R(15);   // huge: counters that pass the end of 64 bits
        uint64_t frame = R(3) ? R(1200) : 0, work = huge ? rnd() << 7 : R(1000), other = huge ? rnd() << 7 : 0, dev[VKS_N], size = R(2) ? 400 : 20000;
        for (int i = 0; i < VKS_N; i++) dev[i] = huge ? rnd() << 7 : 0;
        for (int s = 0; s < 14; s++, steps++) {
            int before = a.strikes, x = vkskip_step(&a, frame, work, dev, other, th), y = pn_vkb_skip_warn(&b, frame, work, dev, other, th);
            int mesh = x && !strncmp(a.causes, vks_name[VKS_MESH], strlen(vks_name[VKS_MESH]));   // what vka_exec.c asked for the largest cause
            if (x != y || a.f0 != b.f0 || a.work0 != b.work0 || a.other0 != b.other0 || memcmp(a.dev0, b.dev0, sizeof a.dev0) || a.strikes != b.strikes || a.fired != b.fired ||
                a.pct != b.pct || strcmp(a.causes, b.causes) || (x && mesh != (b.largest == PN_VKB_SKIP_MESH))) {
                printf("DIFF: run %d, step %d: %d %d, '%s' '%s'\n", run, s, x, y, a.causes, b.causes);
                return 1;
            }
            if (before && !a.strikes) broken++;
            if (x) { fired++; first[b.largest]++; int n = 1; for (const char *c = a.causes; *c; c++) n += *c == ','; names[n]++; }
            frame += R(4) ? VKS_WINDOW : R(2 * VKS_WINDOW);
            work += huge && !R(4) ? rnd() << 7 : R(size); other += R(3) ? 0 : R(size);
            for (int i = 0; i < VKS_N; i++) if (kinds >> i & 1) dev[i] += huge && !R(4) ? rnd() << 7 : R(3) ? R(size / 8) : size / 16;   // (equal counts, too)
        }
    }
    if (!broken || !first[0] || !first[1] || !first[2] || !first[3] || !names[1] || !names[2] || !names[3]) { printf("a kind of run never came\n"); return 1; }
    printf("PASS: old C and Rust agree on %llu frames, %llu warnings\n", (unsigned long long)steps, (unsigned long long)fired);
    return 0;
}
