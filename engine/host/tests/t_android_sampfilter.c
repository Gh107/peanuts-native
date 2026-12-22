// Yoshi's registered 1x1 RGBA8_UINT volume and filterable material images share a sampler.
#include <assert.h>
#include <stdio.h>
#include "../../gfx/nvn/nvn_obj.h"
#include "pn_texture.h"

static unsigned required(const samp_par *p, int minmax) {
    return pn_tex_filter_feature(p->minf, p->magf, p->aniso, p->reduction, p->cmp_mode, minmax);
}

int main(void) {
    samp_par guest = {.minf = NVN_MIN_FILTER_LINEAR_MIPMAP_NEAREST, .magf = NVN_MAG_FILTER_LINEAR,
        .ws = NVN_WRAP_MODE_REPEAT, .wt = NVN_WRAP_MODE_REPEAT, .wr = NVN_WRAP_MODE_REPEAT,
        .aniso = 1, .lod_max = 9, .lod_bias = -0.5f, .border = {0, 1, 0, 1}};
    // Weighted linear sampling requires FILTER_LINEAR, even on a one-level image. Only the incompatible pairing is changed.
    assert(required(&guest, 1) == 0x1000);
    assert(pn_tex_nearest_min(guest.minf) == NVN_MIN_FILTER_NEAREST_MIPMAP_NEAREST);
    assert(!pn_tex_filter_feature(NVN_MIN_FILTER_NEAREST_MIPMAP_NEAREST, NVN_MAG_FILTER_NEAREST, 1, 0, 0, 1));

    // MipmapMode alone is enough; hardware with MINMAX but no LINEAR can still use min/max filtering and vice versa.
    guest.magf = NVN_MAG_FILTER_NEAREST; guest.minf = NVN_MIN_FILTER_NEAREST_MIPMAP_LINEAR;
    assert(required(&guest, 1) == 0x1000);
    guest.reduction = NVN_SAMPLER_REDUCTION_MIN; assert(required(&guest, 1) == 0x10000);
    guest.reduction = NVN_SAMPLER_REDUCTION_MAX; assert(required(&guest, 1) == 0x10000);
    assert(required(&guest, 0) == 0x1000);   // sampler_of uses weighted average without the device feature
    guest.reduction = NVN_SAMPLER_REDUCTION_AVERAGE; guest.cmp_mode = NVN_COMPARE_MODE_COMPARE_R_TO_TEXTURE;
    assert(!required(&guest, 1));   // depth comparison filtering has its own capabilities

    assert(pn_tex_nearest_min(NVN_MIN_FILTER_LINEAR) == NVN_MIN_FILTER_NEAREST);
    assert(pn_tex_filter_feature(NVN_MIN_FILTER_NEAREST, NVN_MAG_FILTER_NEAREST, 8, 0, 0, 1) == 0x1000);
    puts("t_android_sampfilter: ok");
    return 0;
}
