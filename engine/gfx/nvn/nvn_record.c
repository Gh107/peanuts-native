// NVN commands and state objects: crates/rt-nvn/src/record/ and state_objects.rs. Here are the commands that keep or log the address of the game's call (the thunk is a
// tail jump, so it is this function's return address), and what recording asks the host
#include "nvn_internal.h"
#define CALLER ((uint64_t)__builtin_return_address(0))
#define VIEW(v) ((const uint16_t (*)[8])(v))
#define REGION(r) ((const int32_t (*)[6])(r))

NVN(nvnCommandBufferSetRenderTargets, void, NVNcommandBuffer *c, int n, const NVNtexture *const *ct, const NVNtextureView *const *cv, const NVNtexture *dt, const NVNtextureView *dv) {
    pn_nvn_rec_targets(CB(c), n, (const tex_t *const *)ct, (const uint16_t (*const *)[8])cv, CTX(dt), VIEW(dv), CALLER);
}
NVN(nvnCommandBufferClearTexture, void, NVNcommandBuffer *c, const NVNtexture *t, const NVNtextureView *v, const NVNcopyRegion *r, const float *rgba, int mask) {
    pn_nvn_rec_clear_texture(CB(c), CTX(t), VIEW(v), REGION(r), (const uint32_t (*)[4])rgba, false, mask, CALLER);
}
NVN(nvnCommandBufferClearTextureui, void, NVNcommandBuffer *c, const NVNtexture *t, const NVNtextureView *v, const NVNcopyRegion *r, const uint32_t *rgba, int mask) {
    pn_nvn_rec_clear_texture(CB(c), CTX(t), VIEW(v), REGION(r), (const uint32_t (*)[4])rgba, true, mask, CALLER);
}
NVN(nvnCommandBufferCopyBufferToTexture, void, NVNcommandBuffer *c, NVNbufferAddress src, const NVNtexture *t, const NVNtextureView *v, const NVNcopyRegion *r, int flags) {
    pn_nvn_rec_copy_buffer(CB(c), true, src, CTX(t), VIEW(v), REGION(r), flags, CALLER);
}
NVN(nvnCommandBufferCopyTextureToBuffer, void, NVNcommandBuffer *c, const NVNtexture *t, const NVNtextureView *v, const NVNcopyRegion *r, NVNbufferAddress dst, int flags) {
    pn_nvn_rec_copy_buffer(CB(c), false, dst, CTX(t), VIEW(v), REGION(r), flags, CALLER);
}
NVN(nvnCommandBufferCopyTextureToTexture, void, NVNcommandBuffer *c, const NVNtexture *s, const NVNtextureView *sv, const NVNcopyRegion *sr, const NVNtexture *d, const NVNtextureView *dv,
    const NVNcopyRegion *dr, int flags) {
    pn_nvn_rec_copy_texture(CB(c), CTX(s), VIEW(sv), REGION(sr), CTX(d), VIEW(dv), REGION(dr), flags, CALLER);
}
NVN(nvnCommandBufferDownsample, void, NVNcommandBuffer *c, const NVNtexture *s, const NVNtexture *d) { pn_nvn_rec_downsample(CB(c), CTX(s), NULL, CTX(d), NULL, CALLER); }
NVN(nvnCommandBufferDownsampleTextureView, void, NVNcommandBuffer *c, const NVNtexture *s, const NVNtextureView *sv, const NVNtexture *d, const NVNtextureView *dv) {
    pn_nvn_rec_downsample(CB(c), CTX(s), VIEW(sv), CTX(d), VIEW(dv), CALLER);
}
NVN(nvnCommandBufferDispatchCompute, void, NVNcommandBuffer *c, int x, int y, int z) { pn_nvn_rec_dispatch(CB(c), x, y, z, 0, CALLER); }
NVN(nvnCommandBufferDispatchComputeIndirect, void, NVNcommandBuffer *c, NVNbufferAddress ind) { pn_nvn_rec_dispatch(CB(c), 0, 0, 0, ind, CALLER); }
NVN_NOPROTO(nvnCommandBufferEvaluateDlss, void, NVNcommandBuffer *c, const void *network, const void *parameters) { pn_nvn_rec_dlss(CB(c), network, parameters, CALLER); }

static void call_site(uint64_t at, char *to, size_t size) {
    module_t *m = module_of((void *)at);
    snprintf(to, size, "%s+%#llx", m ? m->name : "?", (unsigned long long)(m ? at - (uint64_t)m->base : at));
}
static int rec_switch(PnNvnRecSwitch which) {
    const char *e;
    switch (which) {
    case PnNvnRecSwitch_Counted: return cs_on();
    case PnNvnRecSwitch_ReportTime: return pn_sched_report_value_ts(pn_env_get("DM_NVN_REPORT_VALUE_TS"));
    case PnNvnRecSwitch_MirrorCopies: e = pn_env_get("DM_VK_B2T_MIRROR"); return e && *e ? atoi(e) != 0 : 1;
    case PnNvnRecSwitch_RenderCondition: return DM_GAME_RENDER_COND;
    }
    return 0;
}
void rec_setup(void (*implement)(const char *name, void *fn)) {   // each implementation of the crate goes to implement
    static const PnNvnRecHost host = {.room = cmd_room, .named = shp_bind_slow, .place = gpb_pool_need, .call_site = call_site, .unmapped = dm_guest_unmapped, .switch_ = rec_switch};
    pn_nvn_rec_setup(&host);
    size_t n;
    const PnNvnImpl *of;
    for (size_t part = 0; (of = pn_nvn_implementations(part, &n)); part++)
        for (size_t i = 0; i < n; i++) implement(of[i].name, (void *)of[i].call);
}
