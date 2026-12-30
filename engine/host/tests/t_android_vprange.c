// The viewport range of SetViewports and SetViewportSwizzles records (engine/gfx/nvn/nvn_vprange.h; rt-nvn record/mod.rs, vka_dstate.c vka_state_op).
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include "../../gfx/nvn/nvn_obj.h"
#include "../../gfx/nvn/nvn_vprange.h"

// The replay's viewport state as vka_state_op keeps it
typedef struct { float vp[16][4]; uint8_t vp_sw[16][4]; int has_vp; } vstate;

static void apply_vp(vstate *d, const p_viewports *b) {
    if (nvn_vp_range_ok(b->first, b->n)) { for (int i = 0; i < b->n; i++) memcpy(d->vp[b->first + i], b->v[i], 16); d->has_vp = 1; }
}
static void apply_sw(vstate *d, const p_vp_swizzle *b) {
    if (nvn_vp_range_ok(b->first, b->n)) memcpy(d->vp_sw[b->first], b->sw, 4 * (size_t)b->n);
}

int main(void) {
    // Refused: a negative first, a count past the 16 viewports, first + n past INT_MAX, a negative count
    assert(!nvn_vp_range_ok(-1, 17));
    assert(!nvn_vp_range_ok(0x7ffffff0, 32));
    assert(!nvn_vp_range_ok(0, 17));
    assert(!nvn_vp_range_ok(-1, 1));
    assert(!nvn_vp_range_ok(17, 0));
    assert(!nvn_vp_range_ok(0, -1));
    assert(!nvn_vp_range_ok(8, 0x7fffffff));
    // Accepted: all 16, a run that ends at the last viewport, an empty run at the end
    assert(nvn_vp_range_ok(0, 16));
    assert(nvn_vp_range_ok(3, 13));
    assert(nvn_vp_range_ok(16, 0));
    assert(nvn_vp_range_ok(15, 1));

    // A refused record (overwritten after recording, or from a capture) leaves the replay's state untouched
    static p_viewports v; static p_vp_swizzle s; vstate d, before;
    memset(&d, 0x5a, sizeof d); d.has_vp = 0; before = d;
    memset(&v, 0x11, sizeof v); memset(&s, 0x3, sizeof s);
    int bad[][2] = {{-1, 17}, {0x7ffffff0, 32}, {0, 17}, {-1, 1}, {17, 0}, {0, -1}};
    for (unsigned k = 0; k < sizeof bad / sizeof *bad; k++) {
        v.first = s.first = bad[k][0]; v.n = s.n = bad[k][1];
        apply_vp(&d, &v); apply_sw(&d, &s);
        assert(!memcmp(&d, &before, sizeof d));
    }
    // An accepted one writes exactly its run
    v.first = s.first = 3; v.n = s.n = 13;
    apply_vp(&d, &v); apply_sw(&d, &s);
    assert(d.has_vp == 1 && !memcmp(d.vp[0], before.vp[0], 3 * sizeof d.vp[0]) && d.vp[3][0] == v.v[0][0] && d.vp[15][3] == v.v[12][3]);
    assert(!memcmp(d.vp_sw[0], before.vp_sw[0], 12) && d.vp_sw[3][0] == 3 && d.vp_sw[15][3] == 3);
    puts("t_android_vprange: ok");
    return 0;
}
