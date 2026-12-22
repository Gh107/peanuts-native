// which draws are not skipped while their pipeline is made in the background (crates/rt-pso pn_pso_sync_why; vka_draw.c draw_body): a draw
// into a small target (a layered one up to 128 a side), a draw that writes memory, the size limits' edges, and that every other draw stays skipped
#include <stdio.h>
#include <string.h>
#include "../../include/pn_pso.h"
typedef struct { int writes; uint32_t w, h, layers; } vkps_draw;
static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static vkps_draw draw(uint32_t w, uint32_t h, int writes) { vkps_draw d = {0}; d.w = w; d.h = h; d.writes = writes; return d; }
static vkps_draw layered(uint32_t w, uint32_t h, uint32_t layers) { vkps_draw d = draw(w, h, 0); d.layers = layers; return d; }   // a cube map or array

int main(void) {
    vkps_draw d;
    // Draws into larger targets that write no memory stay skipped: the scene, a full-screen pass, a shadow map, a cube face
    d = draw(1280, 720, 0); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "the scene's target");
    d = draw(1920, 1080, 0); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "1920x1080");
    d = draw(2048, 2048, 0); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "a shadow map");
    d = draw(128, 128, 0); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "a 128x128 target");
    // Small targets: both sides within the limit, and a size that is known
    d = draw(64, 64, 0); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == PN_PSO_SYNC_SMALL, "64x64");
    d = draw(1, 1, 0); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == PN_PSO_SYNC_SMALL, "1x1");
    d = draw(64, 1, 0); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == PN_PSO_SYNC_SMALL, "64x1");
    d = draw(256, 16, 0); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "256x16: one side over");
    d = draw(16, 256, 0); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "16x256: the other side over");
    d = draw(65, 64, 0); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "65x64");
    d = draw(64, 65, 0); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "64x65");
    d = draw(0, 0, 0); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "size not known");
    d = draw(0, 32, 0); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "one side not known");
    // small layered targets: a capture's cube map (Crisis Core Reunion's 128x128x6 RGBA16F cubes) or array, up to 128 a side with more than one layer
    d = layered(128, 128, 6); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == PN_PSO_SYNC_SMALL, "a 128x128 cube");
    d = layered(96, 96, 2); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == PN_PSO_SYNC_SMALL, "a small 2-layer array");
    d = layered(32, 32, 6); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == PN_PSO_SYNC_SMALL, "a 32x32 cube, small either way");
    d = layered(129, 128, 6); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "a cube just over the layered limit");
    d = layered(128, 129, 6); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "the other side just over");
    d = layered(256, 256, 6); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "a 256x256 cube");
    d = layered(1024, 1024, 4); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "shadow cascades in an array");
    d = layered(0, 0, 6); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "a layered target of unknown size");
    // One layer keeps the 2D limit, whether the layers are given as 1 or not at all
    d = layered(128, 128, 1); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "128x128, one layer");
    d = layered(65, 65, 1); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == 0, "65x65, one layer");
    d = layered(64, 64, 1); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == PN_PSO_SYNC_SMALL, "64x64, one layer");
    // Draws that write memory, whatever the target
    d = draw(1280, 720, 1); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == PN_PSO_SYNC_WRITES, "writes memory");
    d = draw(0, 0, 1); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == PN_PSO_SYNC_WRITES, "writes memory, no target (the rasterizer off)");
    d = draw(65, 64, 1); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == PN_PSO_SYNC_WRITES, "writes memory, just over the small size");
    d = layered(256, 256, 6); d.writes = 1; CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == PN_PSO_SYNC_WRITES, "writes memory, a large cube");
    d = draw(16, 16, 1); CHECK(pn_pso_sync_why(d.writes != 0, d.w, d.h, d.layers) == PN_PSO_SYNC_SMALL, "both apply: the small target is the reason");
    CHECK(PN_PSO_SYNC_SMALL != 0 && PN_PSO_SYNC_WRITES != 0 && PN_PSO_SYNC_SMALL != PN_PSO_SYNC_WRITES, "the reasons are apart and not 0");
    CHECK(strcmp(pn_pso_sync_reason_name(PN_PSO_SYNC_SMALL), pn_pso_sync_reason_name(PN_PSO_SYNC_WRITES)) && strcmp(pn_pso_sync_reason_name(0), pn_pso_sync_reason_name(PN_PSO_SYNC_SMALL)) && strcmp(pn_pso_sync_reason_name(0), pn_pso_sync_reason_name(PN_PSO_SYNC_WRITES)), "the reasons' names differ");
    // PEANUTS: the frame's budget (DM_VK_PSO_MISS_BUDGET_MS): off at 0, spent per frame, restarted on the next frame
    uint64_t bf = 0, bns = 0;
    CHECK(!pn_pso_sync_budget_take(5, &bf, &bns, 0), "budget 0: never");
    CHECK(pn_pso_sync_budget_take(5, &bf, &bns, 4) && bf == 5 && bns == 0, "first miss of a frame: taken");
    bns = 3999999; CHECK(pn_pso_sync_budget_take(5, &bf, &bns, 4), "under the budget: taken");
    bns = 4000000; CHECK(!pn_pso_sync_budget_take(5, &bf, &bns, 4), "budget spent: skipped");
    CHECK(pn_pso_sync_budget_take(6, &bf, &bns, 4) && bns == 0, "next frame: the budget again");
    CHECK(strcmp(pn_pso_sync_reason_name(PN_PSO_SYNC_BUDGET), pn_pso_sync_reason_name(0)) && PN_PSO_SYNC_BUDGET != PN_PSO_SYNC_SMALL && PN_PSO_SYNC_BUDGET != PN_PSO_SYNC_WRITES, "the budget reason is its own");
    printf(fails ? "t_android_psosync: %d FAILED\n" : "t_android_psosync: ok\n", fails);
    return fails != 0;
}
