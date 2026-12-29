// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Checks of the conformance suite one after the other, each with a pool of its own (tests/test_conformance_pools.py puts vka_mem.c, the driver of
// crates/rt-vk-backend/tests/c_memory and the suite's own pools before this): the CPU has to read what the GPU wrote, also where the next pool gets the address of the last.
int main(void) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    if (syscall(SYS_mmap, GUEST, GUEST_SIZE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_FIXED_NOREPLACE, -1, 0) != (long)GUEST) return 3;
    cfg = pn_engine_config_default(), live = calloc(1, sizeof *live);
    atomic_store(&live->maps_cache, true);
    driver();
    V.bda = V.placed_range = V.unmap_reserve = 1;
    int wrong = 0, again = 0;
    uint8_t *last = NULL;
    for (uint64_t check = 1; check <= 6; check++) {
        conf_pool_t p;
        if (!conf_pool_create(&p, 16u << 20, "a check") || !p.placed) { printf("check %d: no placed pool\n", (int)check); return 3; }
        again += p.base == last, last = p.base;
        VkBuffer b; VkDeviceSize at;
        uint64_t *read = (uint64_t *)(p.base + (5u << 20)), value = check * 0x1111;
        if (!vka_addr((uintptr_t)read, 8, &b, &at, NULL) || pwrite(buffer_of(b)->bound->fd, &value, 8, (off_t)(buffer_of(b)->at + at)) != 8) return 3;
        if (*read != value) printf("check %d: the GPU wrote %#llx and the CPU reads %#llx\n", (int)check, (unsigned long long)value, (unsigned long long)*read), wrong++;
        // Cross a lookup slot in the same placed range, then reuse the pool's address on the next check.
        uintptr_t next = (uintptr_t)read + 65536;
        VkBuffer other;
        VkDeviceSize offset;
        if (!vka_addr(next, 8, &other, &offset, NULL) || other != b || offset != at + 65536)
            printf("check %d: adjacent block lost its buffer or offset\n", (int)check), wrong++;
        if (vka_addr(next, UINT64_MAX, NULL, NULL, NULL))
            printf("check %d: a wrapping range was accepted\n", (int)check), wrong++;
        conf_pool_destroy(&p);
    }
    printf("%d of 6 checks wrong, %d at the address of the one before\n", wrong, again);
    return wrong ? 1 : again ? 0 : 3;
}
