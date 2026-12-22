// PEANUTS: the preparing step guard (crates/rt-pso pso_gate.rs)
// The preparing step's MemAvailable floor (pn_pso_prep_low_mem). The programs a killed run was in: crates/rt-gpu-hal tests/prep_guard_tests.rs
#include <stdio.h>
#include "../../include/pn_pso.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    // the floor: stops under it; no check at 0; unknown MemAvailable never stops
    CHECK(pn_pso_prep_low_mem(500, PN_PSO_PREP_MIN_AVAIL_MB), "500 MiB is under 1024");
    CHECK(!pn_pso_prep_low_mem(1024, PN_PSO_PREP_MIN_AVAIL_MB) && !pn_pso_prep_low_mem(6000, PN_PSO_PREP_MIN_AVAIL_MB), "enough memory goes on (the reports start at 6-8 GB)");
    CHECK(!pn_pso_prep_low_mem(100, 0), "floor 0 = off");
    CHECK(!pn_pso_prep_low_mem(0, PN_PSO_PREP_MIN_AVAIL_MB), "not known = goes on");
    printf("t_android_psoguard: %s\n", fails ? "FAILED" : "all passed");
    return fails != 0;
}
