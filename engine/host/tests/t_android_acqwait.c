// Swapchain acquires that time out one after another make a new swapchain after PN_HAL_ACQ_TIMEOUTS of them; an acquire that does not time out starts the count again
// (engine/include/pn_gpu_hal.h; vka_present.c present_one). Assassin's Creed Brotherhood stayed at 1 fps once every acquire timed out
#include <stdio.h>
#include "../../include/pn_gpu_hal.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    int n = 0, made = 0;
    for (int i = 0; i < 1000; i++) made += pn_hal_acq_timeout(&n, 0);
    CHECK(made == 0 && n == 0, "acquires that did not time out made %d swapchains", made);
    for (int i = 1; i < PN_HAL_ACQ_TIMEOUTS; i++) CHECK(!pn_hal_acq_timeout(&n, 1), "timeout %d of %d in a row made a new swapchain", i, PN_HAL_ACQ_TIMEOUTS);
    CHECK(pn_hal_acq_timeout(&n, 1), "%d timeouts in a row made no new swapchain (1 fps for the rest of the run)", PN_HAL_ACQ_TIMEOUTS);
    CHECK(n == 0, "the count did not start again after the new swapchain (%d)", n);
    // A stall that goes on: one new swapchain for every PN_HAL_ACQ_TIMEOUTS timeouts, not one for every timeout
    made = 0; for (int i = 0; i < 10 * PN_HAL_ACQ_TIMEOUTS; i++) made += pn_hal_acq_timeout(&n, 1);
    CHECK(made == 10, "%d timeouts in a row made %d swapchains, not 10", 10 * PN_HAL_ACQ_TIMEOUTS, made);
    // Timeouts with an acquire that worked between them: no new swapchain
    made = 0; for (int i = 0; i < 100; i++) made += pn_hal_acq_timeout(&n, i % PN_HAL_ACQ_TIMEOUTS != 0);
    CHECK(made == 0, "timeouts that an acquire which worked separated made %d swapchains", made);
    printf("%s: %s\n", __FILE__, fails ? "FAILED" : "ok");
    return fails != 0;
}
