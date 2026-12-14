// StandardAllocator blocks of 64 KB and more aligned to 64 KB for every game (sa_align.h, hle_os.c h_mem_SAAllocate): the switch, the threshold and the counters
#include "../sa_align.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    const char *why;
    // On for every game; the profile key forces what is now the default; DM_ALLOC_BIG_ALIGN decides one run either way
    assert(sa_align_mode(NULL, 0, &why) == 1 && strstr(why, "default for every game"));
    assert(sa_align_mode(NULL, 1, &why) == 1 && strstr(why, "alloc_big_align"));
    assert(sa_align_mode("", 0, &why) == 1);
    assert(sa_align_mode("0", 1, &why) == 0 && !strcmp(why, "DM_ALLOC_BIG_ALIGN"));
    assert(sa_align_mode("0", 0, &why) == 0);
    assert(sa_align_mode("1", 0, &why) == 1 && !strcmp(why, "DM_ALLOC_BIG_ALIGN"));

    // 64 KB and more: the GPU's big page; smaller blocks keep the SDK's own Allocate(size)
    assert(sa_align_for(0xffff, 1) == 0);
    assert(sa_align_for(0x10000, 1) == 0x10000);
    assert(sa_align_for(0x1000000, 1) == 0x10000);
    assert(sa_align_for(0x10000, 0) == 0);
    assert(sa_align_for(0, 1) == 0);

    // Counters: requests, bytes, pool-shaped sizes (whole 4 KB pages), fallbacks, failures; logged at powers of two and at the first 8 fallbacks / failures
    sa_stats s; memset(&s, 0, sizeof s);
    assert(sa_note(&s, 0x10000, 1) == 1);          // 1st
    assert(sa_note(&s, 0x10001, 1) == 1);          // 2nd
    assert(sa_note(&s, 0x20000, 1) == 0);          // 3rd: quiet
    assert(sa_note(&s, 0x30000, 1) == 1);          // 4th
    assert(s.n == 4 && s.bytes == 0x10000 + 0x10001 + 0x20000 + 0x30000 && s.pool_shape == 3 && !s.fallback && !s.failed);
    assert(sa_note(&s, 0x40000, 2) == 1 && s.fallback == 1);   // a fallback is always logged among the first 8
    assert(sa_note(&s, 0x40000, 0) == 1 && s.failed == 1);
    for (int i = 0; i < 7; i++) sa_note(&s, 0x40000, 2);
    assert(s.fallback == 8);
    assert(s.n == 13 && sa_note(&s, 0x40000, 2) == 0);   // the 9th fallback, 14th request: quiet (logged again only on a power of two)
    // The bound: 60 KB (15 pages) per aligned block counted
    memset(&s, 0, sizeof s);
    for (int i = 0; i < 1000; i++) sa_note(&s, 0x100000, 1);
    assert(sa_pad_bound(&s) == 1000ull * 0xf000);
    printf("t_sa_align: ok\n");
    return 0;
}
