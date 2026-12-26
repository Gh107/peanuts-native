// the "Preparing graphics" notice's counters (crates/rt-vk-backend/src/warm_notice.rs): shown while draws are skipped for pipelines still being made, hidden when
// none waits or nothing on screen lacks one
#include "../../include/pn_vk_backend.h"
#include <stdio.h>
#include <stdlib.h>
#define CHECK(c, ...) do { if (!(c)) { fprintf(stderr, "FAIL %s:%d: ", __FILE__, __LINE__); fprintf(stderr, __VA_ARGS__); fputc('\n', stderr); exit(1); } } while (0)

int main(void) {
    PnVkbWarmNotice s = {0}; uint64_t f = 100, warm = 0;
    CHECK(!pn_vkb_warm_notice(&s, f, warm, 50), "the first frame only starts a window");
    for (int i = 1; i < 30; i++) { warm += 20; CHECK(!pn_vkb_warm_notice(&s, f + i, warm, 50), "not before the window ends (frame %d)", i); }
    CHECK(pn_vkb_warm_notice(&s, f + 30, warm, 50) && s.shown == 50, "shown: draws skipped, 50 waiting (%d)", s.shown);
    f += 30;
    for (int i = 1; i < 30; i++) CHECK(pn_vkb_warm_notice(&s, f + i, warm, 40), "stays shown within a window");
    CHECK(!pn_vkb_warm_notice(&s, f + 30, warm, 40), "hidden: pipelines still wait, but no draw lacked one in that window");
    f += 30; warm += 5;
    CHECK(!pn_vkb_warm_notice(&s, f + 30, warm, 0), "hidden: every pipeline made");
    f += 30; warm += 5;
    CHECK(pn_vkb_warm_notice(&s, f + 30, warm, -3) == 0 && s.shown == 0, "a negative count reads as none");
    PnVkbWarmNotice z = {0};
    CHECK(!pn_vkb_warm_notice(&z, 0, 0, 9) && z.f0 == 1, "frame 0 starts a window at 1");
    puts("Preparing graphics notice: shown while draws wait for background pipelines, hidden when none waits or none is missing");
    return 0;
}
