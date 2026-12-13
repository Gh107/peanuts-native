// PEANUTS: the preparing step guard (vka_psoguard.h)
// The preparing step's guard (engine/gfx/vk_android/vka_psoguard.h): programs a killed run was in, and the MemAvailable floor
#include <stdio.h>
#include "../../gfx/vk_android/vka_psoguard.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    uint64_t list[VKPG_SKIP_MAX]; size_t n = 0, added = 9; vkpg_inflight f; memset(&f, 0, sizeof f);
    // a clean file (magic, every slot clear) leaves nothing out
    f.magic = VKPG_MAGIC;
    n = vkpg_absorb(&f, list, n, &added); CHECK(n == 0 && added == 0, "clean file: %zu/%zu", n, added);
    // a killed run: two threads were inside programs
    f.slot[0] = 0x5641; f.slot[3] = 0xabc;
    n = vkpg_absorb(&f, list, n, &added); CHECK(n == 2 && added == 2, "two in flight: %zu/%zu", n, added);
    CHECK(vkpg_has(list, n, 0x5641) && vkpg_has(list, n, 0xabc) && !vkpg_has(list, n, 1), "membership");
    // the same program again (killed twice in it) is not added twice
    n = vkpg_absorb(&f, list, n, &added); CHECK(n == 2 && added == 0, "no duplicates: %zu/%zu", n, added);
    // a file of another kind (or short, zeroed) holds nothing
    f.magic = 0; n = vkpg_absorb(&f, list, 0, &added); CHECK(n == 0 && added == 0, "wrong magic ignored");
    n = vkpg_absorb(NULL, list, 0, &added); CHECK(n == 0 && added == 0, "no file");
    // the list is capped
    size_t m = 0; f.magic = VKPG_MAGIC;
    for (uint64_t k = 1; k < 100; k++) { for (int i = 0; i < VKPG_SLOTS; i++) f.slot[i] = k * 100 + i; m = vkpg_absorb(&f, list, m, &added); }
    CHECK(m == VKPG_SKIP_MAX, "capped at %d, got %zu", VKPG_SKIP_MAX, m);
    // the floor: stops under it; no check at 0; unknown MemAvailable never stops
    CHECK(vkpg_low_mem(500, VKPG_MIN_AVAIL_MB), "500 MiB is under 1024");
    CHECK(!vkpg_low_mem(1024, VKPG_MIN_AVAIL_MB) && !vkpg_low_mem(6000, VKPG_MIN_AVAIL_MB), "enough memory goes on (the reports start at 6-8 GB)");
    CHECK(!vkpg_low_mem(100, 0), "floor 0 = off");
    CHECK(!vkpg_low_mem(0, VKPG_MIN_AVAIL_MB), "not known = goes on");
    printf("t_android_psoguard: %s\n", fails ? "FAILED" : "all passed");
    return fails != 0;
}
