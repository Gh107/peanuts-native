// The game: every command of nvn_record.c and nvn_cmdmem.c's lists, and the state objects, called by their names with random arguments in a random order that is the same in
// every run. The lists' records are read back byte for byte. The arguments: a seed, the steps, whether there are shader-code pools, the profile's render_cond, the switches
enum { LISTS = 64, TEXTURES = 12, STATES = 8 };
static uint64_t random_state;
static uint64_t below(uint64_t n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (random_state >> 11) % n;
}
#ifndef NEW
extern const nvn_impl __start_swnvn[], __stop_swnvn[];
#endif
static struct { const char *name; void *fn; int used; } all[400];
static int count;
static void implement(const char *name, void *fn) { all[count].name = name; all[count++].fn = fn; }
// the Rust functions other sets compare
// Newer NVN2 additions tested directly by crates/rt-nvn/tests/nvn2.rs (outside the frozen 239-function old-C parity baseline).
static int newer_nvn2(const char *name) {
    static const char *const added[] = {
        "nvnCommandBufferDrawMeshTasks3D", "nvnCommandBufferDrawMeshTasks3DIndirect",
        "nvnCommandBufferMultiDrawMeshTasksIndirect", "nvnCommandBufferMultiDrawMeshTasksIndirectCount",
        "nvnCommandBufferMultiDrawMeshTasks3DIndirect", "nvnCommandBufferMultiDrawMeshTasks3DIndirectCount",
        "nvnCommandBufferPushGraphicsConstantsDeferred", "nvnCommandBufferPushComputeConstantsDeferred",
        "nvnDlssNetworkBuilderGetDevice", "nvnDlssNetworkBuilderGetFlags", "nvnDlssNetworkBuilderGetMaxEvaluationEntries",
        "nvnDlssNetworkBuilderGetMemory", "nvnDlssNetworkBuilderGetMemorySize", "nvnDlssNetworkBuilderGetMethod",
        "nvnDlssNetworkBuilderGetOutputResolution", "nvnDlssNetworkBuilderGetPreset", "nvnDlssNetworkBuilderGetTextureIDs",
        "nvnDlssNetworkBuilderGetTexturePool",
        "nvnDlssParametersGetBiasCurrentColorSubrectangleBase", "nvnDlssParametersGetDepthSubrectangleBase",
        "nvnDlssParametersGetEvaluationIndex", "nvnDlssParametersGetHistoryReset",
        "nvnDlssParametersGetInputColorSubrectangleBase", "nvnDlssParametersGetInputSubrectangleSize",
        "nvnDlssParametersGetJitterOffset", "nvnDlssParametersGetMotionVectorScale",
        "nvnDlssParametersGetMotionVectorSubrectangleBase", "nvnDlssParametersGetOutputSubrectangleBase",
        "nvnDlssParametersGetPreExposure",
        "nvnDlssParametersSetOverlayDebugLayer", "nvnDlssParametersSetOverlayFullScreen",
        "nvnDlssParametersSetOverlayJitterDebug", "nvnDlssParametersSetOverlayShowNans",
        "nvnWindowBuilderSetAcquireTimeout", "nvnWindowBuilderGetAcquireTimeout",
        "nvnWindowSetAcquireTimeout", "nvnWindowGetAcquireTimeout",
        "nvnCommandBufferSetConservativeRasterDilate", "nvnCommandBufferSetSubpixelPrecisionBias",
    };
    for (size_t i = 0; i < sizeof added / sizeof added[0]; i++) if (!strcmp(name, added[i])) return 1;
    return 0;
}
static int elsewhere(const char *name) {
    // What the other sets have, or the crate's own tests.
    static const char *const sets[] = {"nvnTexture", "nvnSampler", "nvnSync", "nvnEvent", "nvnQueue", "nvnDevice", "nvnMemoryPool", "nvnBuffer", "nvnProgram", "nvnWindow", "nvnNative", "nvnSetExternalDebugger"};
    for (size_t i = 0; i < sizeof sets / sizeof sets[0]; i++) if (!strncmp(name, sets[i], strlen(sets[i]))) return 1;
    return newer_nvn2(name);
}
static void *find(const char *name) {
    for (int i = 0; i < count; i++) if (!strcmp(all[i].name, name)) { all[i].used = 1; return all[i].fn; }
    printf("%s ", name); die("is not there");
}
static int by_name(const void *a, const void *b) { return strcmp(*(const char *const *)a, *(const char *const *)b); }
// a call, with the signature of nvn_protos.h or, where that has none, a given one
#define TYPED(name, type, ...) ({ static void *fn_; if (!fn_) fn_ = find(#name); mix(#name, sizeof #name); ((type)fn_)(__VA_ARGS__); })
#define DO(name, ...) TYPED(nvnCommandBuffer##name, NVNT_nvnCommandBuffer##name, __VA_ARGS__)
#define ST(name, ...) TYPED(nvn##name, NVNT_nvn##name, __VA_ARGS__)
#define RAW(name, params, ...) TYPED(nvn##name, void (*) params, __VA_ARGS__)

static struct {
    NVNmemoryPool pool; NVNcommandBuffer c; tex_t tex[TEXTURES]; pool_t of[3]; view_t view[8]; NVNevent event[4]; uint32_t words[4]; NVNsync sync[4]; NVNtexturePool tp[POOLS]; NVNsamplerPool sp[POOLS];
    prog_t prog; uint64_t blend[STATES], depth[STATES]; uint32_t color[STATES], mask[STATES], poly[STATES], attrib[STATES][16]; uint8_t multi[STATES][16]; uint64_t stream[STATES][16];
    uint32_t dlss[2][8]; uint64_t params[2][32]; uint64_t data[1200];
    // Full Switch 2 DLSS builder backing storage (0x108 bytes each), placed after data so existing addresses stay unchanged.
    uint64_t dlss_buf[2][0x108 / 8];
} *g;
#ifndef NEW
static int dpool_base(PnDescPools *t, const void *pool) { int k = t->texture ? (int)((const NVNtexturePool *)pool - g->tp) : (int)((const NVNsamplerPool *)pool - g->sp); return base_of(k, t->texture); }
#endif
static uint64_t ring, lists[LISTS], ended, seen[4]; static int shader_pools;
static ptrdiff_t guest(size_t n) { if (ring + n > GUEST_SIZE) ring = 0; uint64_t off = ring; ring += (n + 63) & ~(size_t)63; memset((void *)(GUEST + off), 0xaa, n); return (ptrdiff_t)off; }
static void out_of_memory(NVNcommandBuffer *c, NVNcommandBufferMemoryEvent event, size_t need, void *data) {
    num(3); num((uint64_t)event); num(need); at(data); seen[0]++;
    if (below(5)) { size_t n = need + 64 + below(4096); DO(AddCommandMemory, c, &g->pool, guest(n), n); }
}
static void read_list(uint64_t handle) {
    const uint8_t *s = (const uint8_t *)(uintptr_t)handle;
    for (int n = 0; n < 100000; n++) {
        op_hdr h; memcpy(&h, s, sizeof h); num(h.op); num(h.size); seen[1]++;
        if (h.op == OP_END) return;
        if (h.op == OP_JUMP) { memcpy(&s, s + 8, 8); at(s); continue; }
        if (h.op >= OP_COUNT_ || h.size < 8 || h.size & 7) die("no record");
        static uint64_t p[1200]; size_t whole = h.size - 8; if (whole > sizeof p) die("too long"); memcpy(p, s + 8, whole);
        // what the old C left unwritten, in command memory or on its stack: the padding after a draw's base instance, and what rounds an update up to 8 bytes
        if (h.op == OP_DRAW) p[2] = (uint32_t)p[2];
        if (h.op == OP_UPDATE_UB) memset((uint8_t *)p + 16 + p[1], 0, whole - 16 - p[1]);
        if (h.op == OP_DISPATCH) { if (!p[2]) die("no caller"); p[2] = 1; }
        // A record's textures are its own: the old C left a copied record (CopyCommands) with the source's. Where they are is held by record/lists.rs, here only that there are some
        if (h.op == OP_SET_RT || h.op == OP_COPY_B2T || h.op == OP_COPY_T2B || h.op == OP_COPY_T2T || h.op == OP_CLEAR_TEX || h.op == OP_DLSS)
            for (size_t i = 0; i < whole / 8; i++) if (p[i] - GUEST < GUEST_SIZE || p[i] - LENT < 2ull << 30) p[i] = 1;
        if (h.op == OP_DLSS && (p[6] == (uint64_t)g->dlss_buf[0] || p[6] == (uint64_t)g->dlss_buf[1]))
            p[6] = (uint64_t)g->dlss[p[6] == (uint64_t)g->dlss_buf[1]];
        mix(p, whole);
        s += h.size;
    }
    die("no end");
}
static int small(void) { return below(12) ? (int)below(9) : below(2) ? -(int)below(5) : (int)below(70); }
static uint64_t address(void) { return below(8) ? 0x7000000000ull + 256 * below(1 << 20) : 0; }
static uint64_t size(void) { return below(20) ? below(0x20000) : below(2) ? 0 : 0x100000000ull + below(1 << 20); }
static float real(void) { static const float some[] = {0, 1, -1, 0.5f, 1920, 1080, 1e-7f, 3.4e38f}; return below(3) ? some[below(8)] : (float)below(1 << 20) / 77; }
static uint32_t boolean(void) { return (uint32_t)below(3) * 0x81u | (uint32_t)below(2) << 8; }   // the game does not extend it
static const NVNtexture *texture(int none) { return none && below(6) == 0 ? NULL : (const NVNtexture *)&g->tex[below(TEXTURES)]; }
static const NVNtextureView *view(void) { return below(2) ? NULL : (const NVNtextureView *)&g->view[below(8)]; }
static const NVNcopyRegion *region(void) { static NVNcopyRegion r; int *v = &r.xoffset; for (int i = 0; i < 6; i++) v[i] = below(20) ? (int)below(600) : -(int)below(3); return &r; }
static const float *reals(void) { static float v[64]; for (int i = 0; i < 64; i++) v[i] = real(); return v; }
static const int *ints(void) { static int v[64]; for (int i = 0; i < 64; i++) v[i] = below(4) ? (int)below(4096) : (int)random_state; return v; }
static const NVNbufferRange *ranges(void) { static NVNbufferRange r[80]; for (int i = 0; i < 80; i++) r[i] = (NVNbufferRange){address(), size()}; if (below(9) == 0) r[0] = (NVNbufferRange){0, 0}; return r; }
static const void *handles(void) { static uint64_t h[80]; for (int i = 0; i < 80; i++) h[i] = below(4) ? below(1ull << 32) : random_state; return h; }

static void bind(NVNcommandBuffer *c) {
    int st = small(), i = small(), n = small(), many = n < 0 || n > 32 ? 32 : n, slot = i < 0 ? 0 : i;   // many, slot: the old C left out a bind of more than 32 handles and recorded one past the replay's table; record/binds.rs holds what is done now
    switch (below(26)) {
        case 0: *(uint32_t *)&g->prog = (uint32_t)below(3); DO(BindProgram, c, below(3) ? (const NVNprogram *)&g->prog : NULL, st); break;
        case 1: DO(BindBlendState, c, (const NVNblendState *)&g->blend[below(STATES)]); break;
        case 2: DO(BindColorState, c, (const NVNcolorState *)&g->color[below(STATES)]); break;
        case 3: DO(BindChannelMaskState, c, (const NVNchannelMaskState *)&g->mask[below(STATES)]); break;
        case 4: DO(BindMultisampleState, c, (const NVNmultisampleState *)g->multi[below(STATES)]); break;
        case 5: DO(BindPolygonState, c, (const NVNpolygonState *)&g->poly[below(STATES)]); break;
        case 6: DO(BindDepthStencilState, c, (const NVNdepthStencilState *)&g->depth[below(STATES)]); break;
        case 7: DO(BindVertexAttribState, c, n + (int)below(12), (const NVNvertexAttribState *)g->attrib[below(STATES)]); break;
        case 8: DO(BindVertexStreamState, c, n + (int)below(12), (const NVNvertexStreamState *)g->stream[below(STATES)]); break;
        case 9: DO(BindVertexBuffer, c, i, address(), size()); break;
        case 10: DO(BindVertexBuffers, c, i, below(3) ? 1 : n, ranges()); break;
        case 11: DO(BindUniformBuffer, c, st, i, address(), size()); break;
        case 12: DO(BindUniformBuffers, c, st, i, n, ranges()); break;
        case 13: DO(BindStorageBuffer, c, st, i, address(), size()); break;
        case 14: DO(BindStorageBuffers, c, st, i, n, ranges()); break;
        case 15: DO(BindTexture, c, st, i, below(1ull << 40)); break;
        case 16: DO(BindTextures, c, st, slot, many, handles()); break;
        case 17: { const uint64_t *h = &g->data[below(100)]; RAW(CommandBufferBindTexturesDeferred, (NVNcommandBuffer *, NVNshaderStage, int, int, const uint64_t *), c, st, slot, many, h); break; }
        case 18: { NVNseparateTextureHandle h; memcpy(&h, handles(), 8); DO(BindSeparateTexture, c, st, slot, h); break; }
        case 19: DO(BindSeparateTextures, c, st, slot, many, handles()); break;
        case 20: { NVNseparateSamplerHandle h; memcpy(&h, handles(), 8); DO(BindSeparateSampler, c, st, slot, h); break; }
        case 21: DO(BindSeparateSamplers, c, st, slot, many, handles()); break;
        case 22: DO(BindImage, c, st, slot % 32, below(1ull << 40)); break;
        case 23: DO(BindImages, c, st, slot % 8, many % 25, handles()); break;
        case 24: DO(BindTransformFeedbackBuffer, c, i, address(), size()); break;
        case 25: DO(BindTransformFeedbackBuffers, c, i, n, ranges()); break;
    }
}
static void draw(NVNcommandBuffer *c) {
    int p = small(), t = (int)below(4), n = below(9) ? (int)below(100000) : -(int)below(3), a = small(), b = small(), k = small(); ptrdiff_t stride = below(6) ? 20 : (ptrdiff_t)below(200000) - 1000;
    int most = below(40) ? (int)below(6) : 1020 + (int)below(9);
    switch (below(24)) {
        case 0: DO(DrawArrays, c, p, a, n); break;
        case 1: DO(DrawArraysInstanced, c, p, a, n, b, k); break;
        case 2: DO(DrawArraysIndirect, c, p, address()); break;
        case 3: DO(DrawElements, c, p, t, n, address()); break;
        case 4: DO(DrawElementsBaseVertex, c, p, t, n, address(), a); break;
        case 5: DO(DrawElementsInstanced, c, p, t, n, address(), a, b, k); break;
        case 6: DO(DrawElementsIndirect, c, p, t, address(), address()); break;
        case 7: DO(MultiDrawArraysIndirectCount, c, p, address(), address(), most, stride); break;
        case 8: DO(MultiDrawElementsIndirectCount, c, p, t, address(), address(), address(), most, stride); break;
        case 9: RAW(CommandBufferDrawMeshTasks, (NVNcommandBuffer *, int, int), c, a, n); break;
        case 10: RAW(CommandBufferDrawMeshTasksIndirect, (NVNcommandBuffer *, NVNbufferAddress), c, address()); break;
        case 11: DO(DispatchCompute, c, a, b, k); break;
        case 12: DO(DispatchComputeIndirect, c, address()); break;
        case 13: DO(BeginTransformFeedback, c, address()); break;
        case 14: DO(EndTransformFeedback, c, address()); break;
        case 15: DO(PauseTransformFeedback, c, address()); break;
        case 16: DO(ResumeTransformFeedback, c, address()); break;
        case 17: DO(DrawTransformFeedback, c, p, address()); break;
        case 18: { NVNdrawTextureRegion r[2]; memcpy(r, reals(), sizeof r); DO(DrawTexture, c, below(1ull << 40), &r[0], &r[1]); break; }
        case 19: { uint64_t w = below(9) ? 0 : 5, off = 4 * below(40), size = below(9) ? 4 * below(30) : 4 * below(80); RAW(CommandBufferPushGraphicsConstants, (NVNcommandBuffer *, uint64_t, uint64_t, uint64_t, const void *), c, w, off, size, below(20) ? g->data : NULL); break; }
        case 20: RAW(CommandBufferPushComputeConstants, (NVNcommandBuffer *, uint64_t, uint64_t, uint64_t, const void *), c, 0, below(200), below(80), g->data + below(9)); break;
        case 21: RAW(CommandBufferEvaluateDlss, (NVNcommandBuffer *, const void *, const void *), c, g->dlss_buf[below(2)], g->params[below(2)]); break;
        case 22: { uint64_t bytes = below(9) ? below(300) : below(9000); DO(UpdateUniformBuffer, c, address(), size(), (ptrdiff_t)below(4096) - 64, bytes, (const uint8_t *)g->data + below(64)); break; }
        case 23: DO(Barrier, c, (int)below(256)); break;
    }
}
static void target(NVNcommandBuffer *c) {
    int n = small(), m = (int)below(16), f = (int)below(4);
    switch (below(20)) {
        case 0: { const NVNtexture *t[8]; const NVNtextureView *v[8]; for (int i = 0; i < 8; i++) { t[i] = texture(1); v[i] = view(); } if (n > 0 && below(3)) n = 1 + (int)below(2);
            DO(SetRenderTargets, c, n, below(9) ? t : NULL, below(2) ? v : NULL, texture(1), view()); break; }
        case 1: DO(ClearColor, c, n, reals(), m); break;
        case 2: DO(ClearColori, c, n, ints(), m); break;
        case 3: DO(ClearColorui, c, n, (const uint32_t *)ints(), m); break;
        case 4: DO(ClearDepthStencil, c, real(), boolean(), n, m); break;
        case 5: DO(ClearBuffer, c, address(), size(), (uint32_t)random_state); break;
        case 6: DO(ClearTexture, c, texture(1), view(), region(), reals(), m); break;
        case 7: DO(ClearTextureui, c, texture(1), view(), region(), (const uint32_t *)ints(), m); break;
        case 8: case 9: DO(CopyBufferToTexture, c, address(), texture(1), view(), region(), f); break;
        case 10: DO(CopyTextureToBuffer, c, texture(1), view(), region(), address(), f); break;
        case 11: { NVNcopyRegion r = *region(); DO(CopyTextureToTexture, c, texture(1), view(), &r, texture(1), view(), region(), f); break; }
        case 12: DO(CopyBufferToBuffer, c, address(), address(), size(), f); break;
        case 13: DO(Downsample, c, texture(1), texture(1)); break;
        case 14: DO(DownsampleTextureView, c, texture(1), view(), texture(1), view()); break;
        case 15: DO(SetCopyRowStride, c, below(2) ? 0 : (ptrdiff_t)below(8192)); break;
        case 16: DO(SetCopyImageStride, c, below(2) ? 0 : (ptrdiff_t)below(1 << 20)); break;
        case 17: DO(DiscardColor, c, n); break;
        case 18: DO(DiscardDepthStencil, c); break;
        case 19: DO(SetTiledCacheAction, c, f); break;
    }
}
static void setting(NVNcommandBuffer *c) {
    int n = small(), i = small(), a = small(), b = small();
    switch (below(44)) {
        case 0: DO(SetViewport, c, n, i, a * 100, b * 100); break;
        case 1: DO(SetViewports, c, i, below(3) ? 1 : n, reals()); break;
        case 2: DO(SetViewportSwizzles, c, i, below(3) ? 1 : n, (const NVNviewportSwizzle *)ints()); break;
        case 3: DO(SetScissor, c, n, i, a * 100, b * 100); break;
        case 4: DO(SetScissors, c, below(2) ? 0 : i, n, ints()); break;
        case 5: DO(SetDepthRange, c, real(), real()); break;
        case 6: DO(SetDepthRanges, c, below(2) ? 0 : i, n, reals()); break;
        case 7: DO(SetStencilValueMask, c, (NVNface)below(4), i); break;
        case 8: DO(SetStencilMask, c, (NVNface)below(4), i); break;
        case 9: DO(SetStencilRef, c, (NVNface)below(4), i); break;
        case 10: DO(SetPolygonOffsetClamp, c, real(), real(), real()); break;
        case 11: DO(SetBlendColor, c, reals()); break;
        case 12: DO(SetAlphaRef, c, real()); break;
        case 13: DO(SetDepthClamp, c, boolean()); break;
        case 14: DO(SetRasterizerDiscard, c, boolean()); break;
        case 15: DO(SetPrimitiveRestart, c, boolean(), i); break;
        case 16: DO(SetPatchSize, c, i); break;
        case 17: DO(SetTiledCacheTileSize, c, a, b); break;
        case 18: DO(SetTexturePool, c, &g->tp[below(POOLS)]); break;
        case 19: DO(SetSamplerPool, c, &g->sp[below(POOLS)]); break;
        case 20: DO(SetRenderEnable, c, boolean()); break;
        case 21: DO(SetRenderEnableConditional, c, (NVNconditionalRenderMode)below(4), address()); break;
        case 22: DO(SetLineWidth, c, below(2) ? 1 : 2.5f); break;
        case 23: DO(SetPointSize, c, real()); break;
        case 24: DO(SetSampleMask, c, below(2) ? 0xffff : (int)below(3)); break;
        case 25: DO(SetConservativeRasterEnable, c, boolean()); break;
        case 26: DO(ResolveDepthBuffer, c); break;
        case 27: DO(SaveZCullData, c, address(), 64); break;
        case 28: DO(RestoreZCullData, c, address(), 64); break;
        case 29: RAW(CommandBufferSetStencilCullCriteria, (NVNcommandBuffer *, int, int), c, a, b); break;
        case 30: RAW(CommandBufferSetZCullZF32CompressionEnable, (NVNcommandBuffer *, uint32_t), c, boolean()); break;
        case 31: RAW(CommandBufferSetColorReductionEnable, (NVNcommandBuffer *, uint32_t), c, boolean()); break;
        case 32: RAW(CommandBufferSetColorReductionThresholds, (NVNcommandBuffer *, int, const int *), c, a, ints()); break;
        case 33: RAW(CommandBufferSetRecordingMode, (NVNcommandBuffer *, int), c, a); break;
        case 34: RAW(CommandBufferSetGeometryProcessingMode, (NVNcommandBuffer *, int), c, a); break;
        case 35: RAW(CommandBufferSetComputeOverlapMode, (NVNcommandBuffer *, int), c, a); break;
        case 36: DO(SignalEvent, c, &g->event[below(4)], (NVNeventSignalMode)below(2), (NVNeventSignalLocation)below(2), i, (uint32_t)random_state); break;
        case 37: DO(WaitEvent, c, &g->event[below(4)], (NVNeventWaitMode)below(2), (uint32_t)random_state); break;
        case 38: DO(WaitSync, c, &g->sync[below(4)]); break;
        case 39: DO(FenceSync, c, &g->sync[below(4)], (NVNsyncCondition)below(2), i); break;
        case 40: DO(ResetCounter, c, (NVNcounterType)below(20)); break;
        case 41: DO(ReportCounter, c, (NVNcounterType)below(20), address()); break;
        default: DO(ReportValue, c, (uint32_t)random_state, address()); break;
    }
    num((uint64_t)WAITS()); num((uint64_t)MESHES());
}
#define GET(name, s) num((uint64_t)ST(name, s))
static void blend_and_color(void) {
    int k = (int)below(STATES), a = (int)below(20), b = (int)below(20), d = (int)below(20), e = (int)below(20), v[4] = {-1, -1, -1, -1}; int *to[4]; NVNboolean m[4] = {9, 9, 9, 9}; NVNboolean *on[4];
    for (int i = 0; i < 4; i++) { to[i] = below(5) ? &v[i] : NULL; on[i] = below(5) ? &m[i] : NULL; }
    NVNblendState *s = (NVNblendState *)&g->blend[k]; NVNcolorState *o = (NVNcolorState *)&g->color[k]; NVNchannelMaskState *w = (NVNchannelMaskState *)&g->mask[k];
    switch (below(17)) {
        case 0: ST(BlendStateSetDefaults, s); break;
        case 1: ST(BlendStateSetBlendTarget, s, a); break;
        case 2: ST(BlendStateSetBlendFunc, s, a, b, d, e); break;
        case 3: ST(BlendStateSetBlendEquation, s, a, b); break;
        case 4: ST(BlendStateSetAdvancedMode, s, (NVNblendAdvancedMode)((int)below(60) - 2)); break;
        case 5: ST(BlendStateSetAdvancedPremultipliedSrc, s, boolean()); break;
        case 6: ST(BlendStateSetAdvancedOverlap, s, a); break;
        case 7: ST(ColorStateSetDefaults, o); break;
        case 8: ST(ColorStateSetBlendEnable, o, small(), boolean()); break;
        case 9: ST(ColorStateSetLogicOp, o, a); break;
        case 10: ST(ColorStateSetAlphaTest, o, a); break;
        case 11: ST(ChannelMaskStateSetDefaults, w); break;
        case 12: ST(ChannelMaskStateSetChannelMask, w, small(), boolean(), boolean(), boolean(), boolean()); break;
        case 13: ST(ChannelMaskStateGetChannelMask, w, small(), on[0], on[1], on[2], on[3]); break;
        case 14: ST(BlendStateGetBlendFunc, s, (void *)to[0], (void *)to[1], (void *)to[2], (void *)to[3]); break;
        case 15: ST(BlendStateGetBlendEquation, s, (void *)to[0], (void *)to[1]); break;
        case 16: GET(BlendStateGetBlendTarget, s); GET(BlendStateGetAdvancedMode, s); GET(BlendStateGetAdvancedPremultipliedSrc, s); GET(BlendStateGetAdvancedOverlap, s);
            num((uint64_t)ST(ColorStateGetBlendEnable, o, small())); GET(ColorStateGetLogicOp, o); GET(ColorStateGetAlphaTest, o); break;
    }
    mix(&g->blend[k], 8); mix(&g->color[k], 4); mix(&g->mask[k], 4); mix(v, sizeof v); mix(m, sizeof m);
}
static void raster(void) {
    int k = (int)below(STATES), a = (int)below(20), b = (int)below(20), d = (int)below(20), v[3] = {-1, -1, -1}; int *to[3]; for (int i = 0; i < 3; i++) to[i] = below(5) ? &v[i] : NULL;
    NVNmultisampleState *s = (NVNmultisampleState *)g->multi[k]; NVNpolygonState *p = (NVNpolygonState *)&g->poly[k]; NVNdepthStencilState *o = (NVNdepthStencilState *)&g->depth[k];
    switch (below(28)) {
        case 0: ST(MultisampleStateSetDefaults, s); break;
        case 1: ST(MultisampleStateSetMultisampleEnable, s, boolean()); break;
        case 2: ST(MultisampleStateSetSamples, s, a); break;
        case 3: ST(MultisampleStateSetAlphaToCoverageEnable, s, boolean()); break;
        case 4: ST(MultisampleStateSetAlphaToCoverageDither, s, boolean()); break;
        case 5: ST(MultisampleStateSetRasterSamples, s, a); break;
        case 6: ST(MultisampleStateSetCoverageModulationMode, s, a); break;
        case 7: ST(MultisampleStateSetCoverageToColorEnable, s, boolean()); break;
        case 8: ST(MultisampleStateSetCoverageToColorOutput, s, a); break;
        case 9: ST(MultisampleStateSetSampleLocationsEnable, s, boolean()); break;
        case 10: ST(MultisampleStateSetSampleLocationsGridEnable, s, boolean()); break;
        case 11: ST(MultisampleStateSetSampleLocations, s, a, b, reals()); break;
        case 12: GET(MultisampleStateGetMultisampleEnable, s); GET(MultisampleStateGetSamples, s); GET(MultisampleStateGetAlphaToCoverageEnable, s); GET(MultisampleStateGetAlphaToCoverageDither, s);
            GET(MultisampleStateGetRasterSamples, s); GET(MultisampleStateGetCoverageModulationMode, s); GET(MultisampleStateGetCoverageToColorEnable, s); GET(MultisampleStateGetCoverageToColorOutput, s);
            GET(MultisampleStateGetSampleLocationsEnable, s); GET(MultisampleStateGetSampleLocationsGridEnable, s); break;
        case 13: ST(PolygonStateSetDefaults, p); break;
        case 14: ST(PolygonStateSetCullFace, p, a); break;
        case 15: ST(PolygonStateSetFrontFace, p, a); break;
        case 16: ST(PolygonStateSetPolygonMode, p, a); break;
        case 17: ST(PolygonStateSetPolygonOffsetEnables, p, a); break;
        case 18: GET(PolygonStateGetCullFace, p); GET(PolygonStateGetFrontFace, p); GET(PolygonStateGetPolygonMode, p); GET(PolygonStateGetPolygonOffsetEnables, p); break;
        case 19: ST(DepthStencilStateSetDefaults, o); break;
        case 20: ST(DepthStencilStateSetDepthTestEnable, o, boolean()); break;
        case 21: ST(DepthStencilStateSetDepthWriteEnable, o, boolean()); break;
        case 22: ST(DepthStencilStateSetDepthFunc, o, a); break;
        case 23: ST(DepthStencilStateSetStencilTestEnable, o, boolean()); break;
        case 24: ST(DepthStencilStateSetStencilFunc, o, (NVNface)below(4), a); break;
        case 25: ST(DepthStencilStateSetStencilOp, o, (NVNface)below(4), a, b, d); break;
        case 26: ST(DepthStencilStateGetStencilOp, o, (NVNface)below(4), (void *)to[0], (void *)to[1], (void *)to[2]); break;
        case 27: GET(DepthStencilStateGetDepthTestEnable, o); GET(DepthStencilStateGetDepthWriteEnable, o); GET(DepthStencilStateGetDepthFunc, o); GET(DepthStencilStateGetStencilTestEnable, o);
            num((uint64_t)ST(DepthStencilStateGetStencilFunc, o, (NVNface)below(4))); break;
    }
    mix(g->multi[k], 16); mix(&g->poly[k], 4); mix(&g->depth[k], 8); mix(v, sizeof v);
}
static void vertex(void) {
    int k = (int)below(STATES), i = (int)below(16), f = -1; ptrdiff_t off = -1; NVNvertexAttribState *s = (NVNvertexAttribState *)&g->attrib[k][i]; NVNvertexStreamState *o = (NVNvertexStreamState *)&g->stream[k][i];
    switch (below(8)) {
        case 0: ST(VertexAttribStateSetDefaults, s); break;
        case 1: case 2: ST(VertexAttribStateSetFormat, s, (NVNformat)below(300), below(50) ? (ptrdiff_t)below(1 << 19) : (ptrdiff_t)below(1 << 21) - (1 << 20)); break;
        case 3: ST(VertexAttribStateSetStreamIndex, s, (int)below(40)); break;
        case 4: ST(VertexAttribStateGetFormat, s, below(5) ? (void *)&f : NULL, below(5) ? &off : NULL); GET(VertexAttribStateGetStreamIndex, s); GET(VertexStreamStateGetStride, o); GET(VertexStreamStateGetDivisor, o); break;
        case 5: ST(VertexStreamStateSetDefaults, o); break;
        case 6: ST(VertexStreamStateSetStride, o, (ptrdiff_t)below(4096)); break;
        case 7: ST(VertexStreamStateSetDivisor, o, small()); break;
    }
    mix(&g->attrib[k][i], 4); mix(&g->stream[k][i], 8); num((uint64_t)f); num((uint64_t)off);
}
#define SETS_TEXTURE(name) RAW(DlssParameters##name, (void *, const NVNtexture *, const NVNtextureView *), p, texture(1), below(30) ? NULL : view())
#define SETS_BASE(name) RAW(DlssParameters##name##SubrectangleBase, (void *, int, int), p, a, b)
static void dlss(void) {
    void *n = g->dlss_buf[below(2)], *p = g->params[below(2)]; int a = small() * 100, b = small() * 100, v[6] = {-1, -1, -1, -1, -1, -1}, *to[6]; float sharp = 3; for (int i = 0; i < 6; i++) to[i] = below(5) ? &v[i] : NULL;
    switch (below(34)) {
        case 0: RAW(DlssNetworkBuilderSetDefaults, (void *), n); break;
        case 1: RAW(DlssNetworkBuilderSetDevice, (void *, NVNdevice *), n, NULL); break;
        case 2: RAW(DlssNetworkBuilderSetOutputResolution, (void *, int, int), n, a, b); break;
        case 3: RAW(DlssNetworkBuilderSetMethod, (void *, int), n, (int)below(5)); break;
        case 4: RAW(DlssNetworkBuilderSetPreset, (void *, int), n, a); break;
        case 5: RAW(DlssNetworkBuilderSetFlags, (void *, uint32_t), n, (uint32_t)below(5)); break;
        case 6: RAW(DlssNetworkBuilderSetMaxEvaluationEntries, (void *, int), n, a); break;
        case 7: RAW(DlssNetworkBuilderSetTextureIDs, (void *, const void *, const int *, int), n, NULL, ints(), 4); break;
        case 8: RAW(DlssNetworkBuilderSetStorage, (void *, void *, size_t), n, g->data, 64); break;
        case 9: num(TYPED(nvnDlssNetworkBuilderGetStorageSize, size_t (*)(const void *), n)); break;
        case 10: num(TYPED(nvnDlssNetworkBuilderGetOptimalSettings, NVNboolean (*)(const void *, int *, int *, int *, int *, int *, int *, float *), n, to[0], to[1], to[2], to[3], to[4], to[5], below(5) ? &sharp : NULL)); break;
        case 11: if (below(20) == 0) num(TYPED(nvnDlssNetworkInitialize, NVNboolean (*)(void *, const void *), g->dlss_buf[0], g->dlss_buf[1])); break;
        case 12: RAW(DlssNetworkFinalize, (void *), n); break;
        case 13: num(TYPED(nvnDlssNetworkResize, NVNboolean (*)(void *, int, int), n, a, b)); break;
        case 14: RAW(DlssParametersSetDefaults, (void *), p); break;
        case 15: SETS_TEXTURE(SetInputColor); break;
        case 16: SETS_TEXTURE(SetDepth); break;
        case 17: SETS_TEXTURE(SetMotionVectors); break;
        case 18: SETS_TEXTURE(SetOutputColor); break;
        case 19: SETS_TEXTURE(SetBiasCurrentColorMask); break;
        case 20: SETS_TEXTURE(SetExposureTexture); break;
        case 21: RAW(DlssParametersSetInputSubrectangleSize, (void *, int, int), p, a, b); break;
        case 22: SETS_BASE(SetInputColor); break;
        case 23: SETS_BASE(SetDepth); break;
        case 24: SETS_BASE(SetMotionVector); break;
        case 25: SETS_BASE(SetOutput); break;
        case 26: SETS_BASE(SetBiasCurrentColor); break;
        case 27: RAW(DlssParametersSetMotionVectorScale, (void *, float, float), p, real(), real()); break;
        case 28: RAW(DlssParametersSetJitterOffset, (void *, float, float), p, real(), real()); break;
        case 29: RAW(DlssParametersSetPreExposure, (void *, float), p, real()); break;
        case 30: RAW(DlssParametersSetHistoryReset, (void *, uint32_t), p, boolean()); break;
        default: RAW(DlssParametersSetEvaluationIndex, (void *, int), p, a); break;
    }
    // Hash only the original 32-byte builder prefix and 128-byte parameters prefix (padded to 0x100) so sums.txt stays frozen.
    static const uint8_t zero[128];
    for (int k = 0; k < 2; k++) mix(g->dlss_buf[k], 32);
    for (int k = 0; k < 2; k++) { mix(g->params[k], 128); mix(zero, 128); }
    mix(v, sizeof v); mix(&sharp, 4);
}
static void list(NVNcommandBuffer *c) {
    cmd_t *o = CB(c); int what = (int)below(12);
    if (what < 6) {
        if (o->recording) { lists[ended++ % LISTS] = DO(EndRecording, c); num(lists[(ended - 1) % LISTS]); read_list(lists[(ended - 1) % LISTS]); } else DO(BeginRecording, c);
    } else if (what == 6) { size_t n = 64 + below(16384); if (!o->recording || below(2)) DO(AddCommandMemory, c, &g->pool, guest(n), n); }
    else if (what == 7) { if (!o->recording) DO(AddCommandMemory, c, NULL, 0, 512); }
    else if (what == 8 && ended) { NVNcommandHandle h[3]; for (int i = 0; i < 3; i++) h[i] = lists[(ended - 1 - below(ended < 3 ? ended : 3)) % LISTS]; if (o->recording) DO(CopyCommands, c, (int)below(3), h); }
    else if (what == 9 && ended) { NVNcommandHandle h[3]; for (int i = 0; i < 3; i++) h[i] = lists[below(LISTS)]; if (o->recording) DO(CallCommands, c, (int)below(4), h); }
    else if (what == 10 && below(200) == 0) DO(BeginRecording, c);
    else if (what == 11) { frame += below(50); cs_dump(); }
    num((uint64_t)DO(IsRecording, c)); at(o->cur); at(o->end); at(o->begin); num(o->used); num(o->mem_size); num((uint64_t)o->tex_base); num((uint64_t)o->samp_base); num((uint64_t)o->copy_row); num((uint64_t)o->copy_img);
}
int main(int argc, char **argv) {
    if (argc < 5) return 1;
    random_state = (uint64_t)atoi(argv[1]) * 0x9e3779b97f4a7c15ull; uint64_t total = (uint64_t)atoi(argv[2]); shader_pools = atoi(argv[3]); render_cond = atoi(argv[4]); for (int i = 5; i < argc && i < 13; i++) env[i - 5] = argv[i];
    int flags = MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE | MAP_NORESERVE;
    if (mmap((void *)GUEST, GUEST_SIZE, PROT_READ | PROT_WRITE, flags, -1, 0) != (void *)GUEST || (g = mmap((void *)GAME, sizeof *g, PROT_READ | PROT_WRITE, flags, -1, 0)) != (void *)GAME
        || mmap((void *)LENT, 2ull << 30, PROT_READ | PROT_WRITE, flags, -1, 0) != (void *)LENT) return 1;
#ifdef NEW
    for (int i = 0; i < 8; i++) if (env[i]) { char name[64]; snprintf(name, sizeof name, "%.*s", (int)strcspn(env[i], "="), env[i]); rust_switch(name, strchr(env[i], '=') + 1); }
    PnNvnProfile profile = {.render_condition = render_cond != 0}; pn_nvn_profile(&profile); test_named = shp_bind_slow;
    const void *empty = rust_named("nvnWindowFinalize");
    for (int i = 0; i < PN_NVN_NAMES; i++) { const void *call = nvn_big_real[i] ? nvn_big_real[i] : nvn_slot[i].call; if (call != (void *)nvn_unimpl_entry && call != empty && !elsewhere(nvn_names[i])) implement(nvn_names[i], (void *)call); }
    void nvn_dpool_base_set(const void *pool, int tex_base, int samp_base); for (int k = 0; k < POOLS; k++) { nvn_dpool_base_set(&g->tp[k], base_of(k, 1), 0); nvn_dpool_base_set(&g->sp[k], 0, base_of(k, 0)); }
#else
    for (const nvn_impl *i = __start_swnvn; i < __stop_swnvn; i++) implement(i->name, i->fn);
#endif
    qsort(all, (size_t)count, sizeof *all, by_name); for (int i = 0; i < count; i++) { if (i && !strcmp(all[i].name, all[i - 1].name)) die(all[i].name); mix(all[i].name, strlen(all[i].name)); }
    printf("%d functions, names %016llx\n", count, (unsigned long long)sum);
    NAMED(shader_pools);
    *(pool_t *)&g->pool = (pool_t){.magic = MAGIC('P', 'O', 'O', 'L'), .mem = (uint8_t *)GUEST, .size = GUEST_SIZE};
    g->of[1].flags = 1; g->of[2].flags = 0x200;
    for (int i = 0; i < TEXTURES; i++) {
        tex_t *t = &g->tex[i]; static const int formats[] = {0x25, 0x1, 0x49, 0x42, 0x79, 0, 0x2e, 0x35}; static const int targets[] = {1, 1, 4, 8, 9, 2, 10, 1}; static const int kinds[] = {0, 0, 0, 0x10, 4, 0x20, 0, 0x40};
        *t = (tex_t){.magic = i == 7 ? 5 : MAGIC('T', 'E', 'X', 0), .mem = i == 9 ? NULL : (uint8_t *)0x7100000000ull + 0x100000 * i, .pool = i == 10 ? NULL : &g->of[i > 8 ? 0 : i % 5 == 4 ? 1 + i % 2 : 0], .serial = 100 + (uint64_t)i};
        t->d.format = formats[i % 8]; t->d.target = targets[(i * 3) % 8]; t->d.flags = kinds[(i * 5) % 8]; t->d.samples = i == 11 ? 4 : i % 2; t->d.width = 64u << i % 4; t->d.height = 32u << i % 5; t->d.depth = 1; t->d.levels = 1; t->L.size = i == 8 ? 0 : 0x4000 * (1 + (uint64_t)i);
    }
    for (size_t i = 0; i < sizeof g->view; i++) ((uint8_t *)g->view)[i] = (uint8_t)below(256);
    for (int i = 0; i < 4; i++) *(ev_t *)&g->event[i] = (ev_t){.magic = 1, .val = &g->words[i]};
    for (size_t i = 0; i < 1200; i++) g->data[i] = random_state * i;
    DO(Initialize, &g->c, NULL); DO(SetMemoryCallback, &g->c, below(2) ? out_of_memory : NULL); DO(SetMemoryCallbackData, &g->c, (void *)0x77);
    for (int i = 0; i < 2; i++) TYPED(nvnDlssParametersSetDefaults, void (*)(void *), g->params[i]);
    for (steps = 1; steps <= total; steps++) {
        int what = (int)below(100);
        if (what < 3) list(&g->c); else if (what < 12) blend_and_color(); else if (what < 22) raster(); else if (what < 26) vertex(); else if (what < 32) dlss();
        else if (!CB(&g->c)->recording) list(&g->c);
        else { seen[2]++; if (what < 52) bind(&g->c); else if (what < 68) draw(&g->c); else if (what < 80) target(&g->c); else setting(&g->c); }
        if (steps % (total / 10) == 0) printf("%llu %016llx\n", (unsigned long long)steps, (unsigned long long)sum);
    }
    printf("callbacks %llu, records read %llu, commands %llu, lent %llu KB; not called:", (unsigned long long)seen[0], (unsigned long long)seen[1], (unsigned long long)seen[2], (unsigned long long)lent_bytes >> 10);
    for (int i = 0; i < count; i++) if (!all[i].used) printf(" %s", all[i].name);
    puts(""); return 0;
}
