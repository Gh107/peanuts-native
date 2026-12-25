// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The guest's stack region (engine/host/hle_svc.c mem_init_once, crates/rt-memory app_pool.rs pn_mem_stack_region): as large as the Switch's behind an unmoved heap region, and an
// ended thread's stack goes back to the system. engine/host/tests/t_svc_memory.c brings the host around it. Built by tests/test_stack_region.py
#define main t_svc_memory_main
#include "engine/host/tests/t_svc_memory.c"
#undef main
#define GB(n) ((uint64_t)(n) << 30)

static size_t resident(uintptr_t a, size_t n) {
    static unsigned char in[4096]; size_t pg = (size_t)getpagesize(), r = 0;
    assert(n / pg <= sizeof in && !mincore((void *)a, n, in));
    for (size_t i = 0; i < n / pg; i++) r += in[i] & 1;
    return r * pg;
}
static int mappings(void) { int n = 0; FILE *f = fopen("/proc/self/maps", "r"); for (int c; (c = getc(f)) != EOF;) n += c == '\n'; fclose(f); return n; }
int main(void) {
    mem_init();
    alias = info(I_AliasAddr), stack = info(I_StackAddr), heap = info(I_HeapAddr);
    uintptr_t as = info(I_AslrAddr);
    assert(info(I_StackSize) == GB(2) && stack == as + DM_GAME_MEM_RESERVE && info(I_AslrSize) == DM_GAME_MEM_RESERVE + GB(2));
    assert(alias == as + 0x10000000 && heap == alias + DM_GAME_MEM_ALIAS + DM_GAME_MEM_STACK && info(I_HeapSize) == as + DM_GAME_MEM_RESERVE - heap);   // where they were
    assert(dm_guest_as_contains(stack + GB(2) - 1) && !dm_guest_as_contains(stack + GB(2)));
    assert(!resize(0x800000));
    // free up to its end, as the SDK asks before it puts a stack somewhere; the place the profile's stack region had is free too
    expect(stack, heap + 0x800000, stack + GB(2) - heap - 0x800000, 0, 0, 0);
    expect(heap - P, as, heap - as, 0, 0, 0);
    assert(map(heap - 4 * P, heap, P) == 0xdc01);
    enum { STACK = 0x200000 };
    int before = mappings();
    for (int i = 0; i < 64; i++) {   // threads that come and go, each stack at a place of its own
        uintptr_t at = stack + GB(2) - STACK - (uint64_t)i * 0x1f00000 - (i & 3) * P;
        memset((void *)heap, i + 1, STACK);
        assert(!map(at, heap, STACK) && *(uint8_t *)(at + STACK - 1) == i + 1);
        expect(at + P, at, STACK, 0xb, 0, 3);
        *(uint8_t *)at = 0x77;
        assert(!unmap(at, heap, STACK) && *(uint8_t *)heap == 0x77 && *(uint8_t *)(heap + 1) == i + 1);
        assert(!resident(at, STACK) && "an ended thread's stack is given back");
    }
    assert(mappings() <= before + 1 && "nor does each leave a mapping behind");
    // a hook module's view of code may lie before the alias region, where the profile's stack region was, or in the stack region
    assert(view_place(as, P) && view_place(heap - 2 * P, 2 * P) && view_place(alias + DM_GAME_MEM_ALIAS, P) && view_place(stack + GB(2) - P, P));
    assert(!view_place(alias, P) && !view_place(heap - P, 2 * P) && !view_place(heap + 0x800000, P) && !view_place(stack + GB(2) - P, 2 * P));
    // two stacks side by side, in one host page where that has 16 KiB (TEST_PAGE_16K): the one that stays keeps its bytes
    for (int first = 0; first < 2; first++) {   // the lower one ends first, then the upper one
        uintptr_t gone = first * 2 * P, stays = 2 * P - gone;
        memset((void *)heap, 5 + first, 4 * P);
        assert(!map(stack, heap, 2 * P) && !map(stack + 2 * P, heap + 2 * P, 2 * P) && !unmap(stack + gone, heap + gone, 2 * P));
        for (int i = 0; i < 2 * P; i++) assert(*(uint8_t *)(stack + stays + i) == 5 + first);
        assert(!unmap(stack + stays, heap + stays, 2 * P));
    }
    assert(!resize(0) && !g_nmap);
    puts("stack region: passed");
    return 0;
}
