// How a texture-to-texture copy is done on Vulkan (engine/include/pn_rendergraph.h): a plain copy when it can be one; a scaled or mirrored copy is a blit only into a format the
// driver reports as a blit destination. Vulkan does not require BLIT_DST for depth formats, and Adreno 830's system driver has none for D16, D32, D24S8 or D32S8. Mario Tennis
// Fever fills its 7168x7168 static shadow map's level 1 with a scaled depth copy from level 0; blitted there, the level stayed unwritten and far shadows were lost
#include <stdio.h>
#include "../../include/pn_rendergraph.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    enum { COLOR = 0, UINT = 1, DEPTH = 3, STENCIL = 4, DS = 5 };
    CHECK(pn_rg_t2t_path(true, DEPTH, DEPTH, false, false, false) == PN_RG_T2T_COPY, "a same-size depth copy was not a plain copy");
    CHECK(pn_rg_t2t_path(true, COLOR, COLOR, false, false, true) == PN_RG_T2T_COPY, "a same-size colour copy was not a plain copy");
    CHECK(pn_rg_t2t_path(false, COLOR, COLOR, false, false, true) == PN_RG_T2T_BLIT, "a scaled colour copy into a blit destination was not a blit");
    CHECK(pn_rg_t2t_path(false, DEPTH, DEPTH, false, false, true) == PN_RG_T2T_BLIT, "a scaled depth copy into a format that is a blit destination was not a blit");
    CHECK(pn_rg_t2t_path(false, DEPTH, DEPTH, false, false, false) == PN_RG_T2T_DEPTH_DRAW, "a scaled depth copy into a format that is no blit destination was not drawn (the shadow map's level 1 stays unwritten)");
    CHECK(pn_rg_t2t_path(false, DS, DS, false, false, false) == PN_RG_T2T_NONE, "a scaled depth-stencil copy into no blit destination was blitted (invalid; a draw cannot write stencil)");
    CHECK(pn_rg_t2t_path(false, STENCIL, STENCIL, false, false, false) == PN_RG_T2T_NONE, "a scaled stencil copy into no blit destination was blitted (invalid)");
    CHECK(pn_rg_t2t_path(false, COLOR, COLOR, false, false, false) == PN_RG_T2T_NONE, "a scaled colour copy into a format that is no blit destination was blitted (invalid)");
    CHECK(pn_rg_t2t_path(false, UINT, UINT, false, false, true) == PN_RG_T2T_NONE, "a scaled integer copy was blitted");
    CHECK(pn_rg_t2t_path(false, DS, DEPTH, false, false, true) == PN_RG_T2T_DEPTH_DRAW, "a depth-stencil copy into a depth format was not drawn (EA SPORTS FC 27's D32S8 into D32 was not done)");
    CHECK(pn_rg_t2t_path(false, COLOR, DEPTH, false, false, true) == PN_RG_T2T_NONE, "a copy between a colour and a depth format was blitted");
    CHECK(pn_rg_t2t_path(false, COLOR, COLOR, true, false, true) == PN_RG_T2T_NONE, "a scaled compressed copy was blitted");
    CHECK(pn_rg_t2t_path(false, DEPTH, DEPTH, false, true, false) == PN_RG_T2T_NONE, "a scaled multisampled depth copy was drawn");
    uint32_t cw = 0, ch = 0;
    CHECK(pn_rg_t2t_clamp_extent(0, 0, 0, 0, 1920, 1080, 960, 540, 960, 540, &cw, &ch) && cw == 960 && ch == 540,
          "oversized 1920x1080 copy into 960x540 did not clamp to 960x540 (got %ux%u)", cw, ch);
    CHECK(pn_rg_t2t_clamp_extent(0, 0, 0, 0, 1920, 1080, 1920, 1080, 480, 270, &cw, &ch) && cw == 480 && ch == 270,
          "oversized copy into smaller dst did not clamp to dst 480x270 (got %ux%u)", cw, ch);
    CHECK(pn_rg_t2t_clamp_extent(100, 50, 200, 100, 500, 400, 400, 300, 600, 400, &cw, &ch) && cw == 300 && ch == 250,
          "offset copy did not clamp to remaining src extent 300x250 (got %ux%u)", cw, ch);
    CHECK(!pn_rg_t2t_clamp_extent(960, 0, 0, 0, 100, 100, 960, 540, 960, 540, &cw, &ch),
          "out-of-bounds offset did not reject copy");
    CHECK(!pn_rg_t2t_clamp_extent(-1, 0, 0, 0, 100, 100, 960, 540, 960, 540, &cw, &ch),
          "negative offset did not reject copy");
    CHECK(!pn_rg_t2t_clamp_extent(0, 0, 0, 0, 0, 100, 960, 540, 960, 540, &cw, &ch),
          "zero width did not reject copy");
    printf("%s: %s\n", __FILE__, fails ? "FAILED" : "ok");
    return fails != 0;
}
