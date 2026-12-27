// StandardAllocator blocks of 64 KB and more aligned to 64 KB for every game (rt-memory sa_align.rs; its hook.rs is the takeover): the switch and the counters
#include "pn_memory.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    const char *why;
    // On for every game; the profile key forces what is now the default; DM_ALLOC_BIG_ALIGN decides one run either way
    assert(pn_mem_sa_align_on(NULL, false, &why) && strstr(why, "default for every game"));
    assert(pn_mem_sa_align_on(NULL, true, &why) && strstr(why, "alloc_big_align"));
    assert(pn_mem_sa_align_on("", false, &why) && strstr(why, "default for every game"));
    assert(!pn_mem_sa_align_on("0", true, &why) && !strcmp(why, "DM_ALLOC_BIG_ALIGN"));
    assert(!pn_mem_sa_align_on("0", false, &why));
    assert(pn_mem_sa_align_on("1", false, &why) && !strcmp(why, "DM_ALLOC_BIG_ALIGN"));
    assert(pn_mem_sa_align_on(" -10x", false, &why));   // as atoi reads them
    assert(!pn_mem_sa_align_on("off", false, &why));

    // Counters: requests, bytes, pool-shaped sizes (whole 4 KB pages), fallbacks, failures; logged at powers of two and at the first 8 fallbacks / failures
    PnSaCounts c;
    assert(pn_mem_sa_note(0x10000, PnSaResult_Aligned, &c) && c.n == 1);          // 1st
    assert(pn_mem_sa_note(0x10001, PnSaResult_Aligned, &c) && c.n == 2);          // 2nd
    assert(!pn_mem_sa_note(0x20000, PnSaResult_Aligned, &c) && c.n == 2);         // 3rd: quiet, the counts left alone
    assert(pn_mem_sa_note(0x30000, PnSaResult_Aligned, &c));                      // 4th
    assert(c.n == 4 && c.bytes == 0x10000 + 0x10001 + 0x20000 + 0x30000 && c.pool_shape == 3 && !c.fallback && !c.refused);
    assert(pn_mem_sa_note(0x40000, PnSaResult_Fallback, &c) && c.fallback == 1);   // a fallback is always logged among the first 8
    assert(pn_mem_sa_note(0x40000, PnSaResult_Refused, &c) && c.refused == 1);
    for (int i = 0; i < 7; i++) pn_mem_sa_note(0x40000, PnSaResult_Fallback, &c);
    assert(c.n == 13 && c.fallback == 8);
    assert(!pn_mem_sa_note(0x40000, PnSaResult_Fallback, &c));   // the 9th fallback, 14th request: quiet (logged again only on a power of two)
    for (int i = 0; i < 2; i++) pn_mem_sa_note(0x100000, PnSaResult_Aligned, &c);   // the 16th is logged and fills the counts
    assert(c.n == 16 && c.fallback == 9 && c.unused_max == 16 * 0xf000);   // 60 KB for each block
    printf("t_sa_align: ok\n");
    return 0;
}
