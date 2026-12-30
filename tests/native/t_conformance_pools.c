// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Checks of the conformance suite one after the other, each with a pool of its own (tests/test_conformance_pools.py puts vka_mem.c and the driver of
// crates/rt-vk-backend/tests/c_memory before this; the pools are the suite's, rt-vk-backend diag/host/conformance/scene.rs): the CPU has to read what the GPU wrote, also where the next pool gets the address of the last.
// --without-a-word: the pools of a suite that unmaps its memory and does not tell the replay (vka_mem_release), which this has to notice
typedef struct { uint8_t *base; size_t size; bool placed; } conf_pool;
conf_pool *pn_test_conf_pool(size_t size, int *placed);
void pn_test_conf_pool_gone(conf_pool *p);
static conf_pool *quiet_pool(size_t size, int *placed) {
    static conf_pool p;
    p = (conf_pool){mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0), size};
    gpb_pool_add(p.base, size);
    gpb_pool_need(p.base, size, "a check");
    *placed = vka_addr((uintptr_t)p.base, size, NULL, NULL, NULL);
    return &p;
}
static void quiet_pool_gone(conf_pool *p) { gpb_pool_del(p->base, p->size); munmap(p->base, p->size); }
int main(int argc, char **argv) {
    bool quiet = argc > 1;
    setvbuf(stdout, NULL, _IOLBF, 0);
    if (syscall(SYS_mmap, GUEST, GUEST_SIZE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_FIXED_NOREPLACE, -1, 0) != (long)GUEST) return 3;
    cfg = pn_engine_config_default(), live = calloc(1, sizeof *live);
    atomic_store(&live->maps_cache, true);
    driver();
    V.bda = V.placed_range = V.unmap_reserve = 1;
    int wrong = 0, again = 0;
    uint8_t *last = NULL;
    for (uint64_t check = 1; check <= 6; check++) {
        int placed = 0;
        conf_pool *pool = (quiet ? quiet_pool : pn_test_conf_pool)(16u << 20, &placed), p = pool ? *pool : (conf_pool){0};
        if (!placed) { printf("check %d: no placed pool\n", (int)check); return 3; }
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
        (quiet ? quiet_pool_gone : pn_test_conf_pool_gone)(pool);
    }
    printf("%d of 6 checks wrong, %d at the address of the one before\n", wrong, again);
    return wrong ? 1 : again ? 0 : 3;
}
