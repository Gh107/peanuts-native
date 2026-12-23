// The game: texture builders, textures, views, sampler builders and samplers set and asked in a random order that is the same in every run, from memory with anything in it.
// The argument: a seed
enum { STEPS = 400000, N = 6 };
static uint64_t random_state;
static uint64_t below(uint64_t n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (random_state >> 11) % n;
}
#define TB(name, ...) TYPED(nvnTextureBuilder##name, NVNT_nvnTextureBuilder##name)(b, ##__VA_ARGS__)
#define TX(name, ...) TYPED(nvnTexture##name, NVNT_nvnTexture##name)(t, ##__VA_ARGS__)
#define TV(name, ...) TYPED(nvnTextureView##name, NVNT_nvnTextureView##name)(v, ##__VA_ARGS__)
#define SB(name, ...) TYPED(nvnSamplerBuilder##name, NVNT_nvnSamplerBuilder##name)(s, ##__VA_ARGS__)
#define SM(name, ...) TYPED(nvnSampler##name, NVNT_nvnSampler##name)(m, ##__VA_ARGS__)
#define ASK(call) num((uint64_t)(call))
static struct { NVNtextureBuilder tb; } builders[N]; static tex_t textures[N]; static NVNtextureView views[N]; static NVNsamplerBuilder sb[N]; static NVNsampler samplers[N];
static float real(void) { static const float some[] = {0, 1, -1, 0.5f, 1000, -1000, 16, 1e30f}; return below(3) ? some[below(8)] : (float)below(1 << 20) / 77; }
static int size(void) { static const int some[] = {0, 1, 7, 8, 16, 31, 32, 33, 64, 100, 256, 1024, 4096}; return below(5) ? some[below(13)] : (int)below(9000); }
static int out[4]; static void *to(int i) { return below(5) ? &out[i] : NULL; }
static void clear(void) { for (int i = 0; i < 4; i++) out[i] = -7; }
static void builder(void) {
    NVNtextureBuilder *b = &builders[below(N)].tb; tex_builder_t *o = (tex_builder_t *)b; static const int formats[] = {0x25, 0x01, 0x2e, 0x42, 0x44, 0x79, 0x35, 0}, flags[] = {0, 0, 0x20, 0x10, 4, 0x40, 0x220};
    clear();
    switch (below(44)) {
        case 0: TB(SetDefaults); mix((uint8_t *)b + 8, sizeof *o - 8); break;
        case 1: TB(SetDevice, (NVNdevice *)(uintptr_t)below(99)); break;
        case 2: TB(SetFlags, flags[below(7)]); break;
        case 3: TB(SetTarget, (NVNtextureTarget)below(11)); break;
        case 4: TB(SetWidth, size()); break;
        case 5: TB(SetHeight, size()); break;
        case 6: TB(SetDepth, (int)below(40)); break;
        case 7: TB(SetSize1D, size()); break;
        case 8: TB(SetSize2D, size(), size()); break;
        case 9: TB(SetSize3D, size(), size(), (int)below(40)); break;
        case 10: TB(SetLevels, (int)below(13)); break;
        case 11: TB(SetFormat, (NVNformat)formats[below(8)]); break;
        case 12: TB(SetSamples, (int)below(9)); break;
        case 13: TB(SetStride, (ptrdiff_t)below(20000)); break;
        case 14: TB(SetStorage, (NVNmemoryPool *)(uintptr_t)(below(9) * 64), (ptrdiff_t)below(1 << 30)); break;
        case 15: case 16: TB(SetSwizzle, (NVNtextureSwizzle)below(6), (NVNtextureSwizzle)below(6), (NVNtextureSwizzle)below(6), (NVNtextureSwizzle)below(6)); break;
        case 17: TB(SetDepthStencilMode, (NVNtextureDepthStencilMode)below(3)); break;
        case 18: { NVNpackagedTextureLayout l; for (int i = 0; i < 8; i++) l.layout[i] = (uint8_t)below(below(2) ? 6 : 256); TB(SetPackagedTextureLayout, below(3) ? &l : NULL); break; }
        case 19: TB(SetPackagedTextureData, (void *)(uintptr_t)below(999)); break;
        case 20: ASK(TB(GetStorageSize)); break;
        case 21: ASK(TB(GetStorageAlignment)); break;
        case 22: { NVNtextureSparseTileLayout l; memset(&l, 0xaa, sizeof l); TB(GetSparseTileLayout, &l); mix(&l, sizeof l); break; }
        case 23: ASK(TB(GetZCullStorageSize)); break;
        case 24: ASK(TB(GetFlags)); ASK(TB(GetTarget)); ASK(TB(GetWidth)); ASK(TB(GetHeight)); break;
        case 25: ASK(TB(GetDepth)); ASK(TB(GetLevels)); ASK(TB(GetFormat)); ASK(TB(GetSamples)); ASK(TB(GetStride)); break;
        case 26: TB(GetSwizzle, to(0), to(1), to(2), to(3)); mix(out, sizeof out); break;
        case 27: ASK(TB(GetDepthStencilMode)); ASK(TB(GetMemoryOffset)); ASK(TB(GetGLTextureName)); ASK(TB(GetStorageClass)); break;
        case 28: ASK(TYPED(nvnTextureBuilderGetMemoryPool, void *(*)(const void *))(b)); ASK(TYPED(nvnTextureBuilderGetRawStorageClass, int (*)(const void *))(b)); break;
        default: {   // Initialize, as far as the queries see it
            tex_t *t = &textures[below(N)]; memset(t, 0, sizeof *t); t->d = o->d; t->pool = o->pool; t->off = o->off; SET_MODES(t, MODES(o)); t->swz = o->swz; t->mem = (uint8_t *)(uintptr_t)(below(3) * 4096); break;
        }
    }
    mix(&o->d, sizeof o->d); ASK((uintptr_t)o->dev); ASK((uintptr_t)o->pool); ASK(o->off); ASK(o->has_layout); mix(o->layout, 8); ASK((uintptr_t)o->pkg_data); ASK(MODES(o)); ASK(o->swz); ASK(o->gl_name);
}
static void texture(void) {
    const tex_t *o = &textures[below(N)]; const NVNtexture *t = (const NVNtexture *)o; clear();
    switch (below(8)) {
        case 0: ASK(TX(GetFlags)); ASK(TX(GetTarget)); ASK(TX(GetWidth)); ASK(TX(GetHeight)); ASK(TX(GetDepth)); ASK(TX(GetLevels)); break;
        case 1: ASK(TX(GetFormat)); ASK(TX(GetSamples)); ASK(TX(GetStride)); ASK(TX(GetStorageSize)); ASK(TX(GetZCullStorageSize)); break;
        case 2: { NVNtextureSparseTileLayout l; memset(&l, 0xaa, sizeof l); TX(GetSparseTileLayout, &l); mix(&l, sizeof l); break; }
        case 3: ASK((uintptr_t)TX(GetMemoryPool)); ASK(TX(GetMemoryOffset)); ASK(TX(GetDepthStencilMode)); ASK(TX(GetStorageClass)); ASK(TYPED(nvnTextureGetRawStorageClass, int (*)(const void *))(t)); break;
        case 4: TX(GetSwizzle, to(0), to(1), to(2), to(3)); mix(out, sizeof out); break;
        case 5: { tex_t same = *o; if (below(3) == 0) SET_MODES(&same, MODES(&same) ^ 1); if (below(5) == 0) same.d.width++; if (below(5) == 0) same.mem++; ASK(TX(Compare, (const NVNtexture *)(below(5) ? &same : &textures[below(N)]))); break; }
        default: ASK(TX(GetViewOffset, below(6) ? &views[below(N)] : NULL)); break;
    }
}
static void view(void) {
    NVNtextureView *v = &views[below(N)]; clear();
    switch (below(14)) {
        case 0: TV(SetDefaults); break;
        case 1: TV(SetLevels, (int)below(12), (int)below(12)); break;
        case 2: TV(SetLayers, (int)below(300), (int)below(300)); break;
        case 3: TV(SetFormat, (NVNformat)below(300)); break;
        case 4: TV(SetTarget, (NVNtextureTarget)below(11)); break;
        case 5: TV(SetDepthStencilMode, (NVNtextureDepthStencilMode)below(4)); break;
        case 6: case 7: TV(SetSwizzle, (NVNtextureSwizzle)below(6), (NVNtextureSwizzle)below(6), (NVNtextureSwizzle)below(6), (NVNtextureSwizzle)below(6)); break;
        case 8: ASK(TV(GetLevels, &out[0], &out[1])); break;
        case 9: ASK(TV(GetLayers, &out[0], &out[1])); break;
        case 10: ASK(TV(GetFormat, to(0))); break;
        case 11: ASK(TV(GetTarget, (void *)&out[0])); break;
        case 12: ASK(TV(GetDepthStencilMode, to(0))); break;
        case 13: ASK(TV(GetSwizzle, to(0), to(1), to(2), to(3))); break;
    }
    mix(out, sizeof out); mix(v, sizeof(view_t));
}
static void sampler(void) {
    NVNsamplerBuilder *s = &sb[below(N)]; NVNsampler *m = &samplers[below(N)]; samp_builder_t *o = (samp_builder_t *)s; int c[4]; float f[4]; clear();
    for (int i = 0; i < 4; i++) { c[i] = (int)below(1 << 20) - (int)below(9); f[i] = below(4) ? (float)below(300) / 255 : real(); }
    switch (below(30)) {
        case 0: SB(SetDefaults); mix(&o->p, sizeof o->p); break;
        case 1: SB(SetDevice, (NVNdevice *)(uintptr_t)below(99)); break;
        case 2: SB(SetMinMagFilter, (NVNminFilter)below(6), (NVNmagFilter)below(2)); break;
        case 3: SB(SetWrapMode, (NVNwrapMode)below(8), (NVNwrapMode)below(8), (NVNwrapMode)below(8)); break;
        case 4: SB(SetLodClamp, real(), real()); break;
        case 5: SB(SetLodBias, real()); break;
        case 6: SB(SetCompare, (NVNcompareMode)below(2), (NVNcompareFunc)below(9)); break;
        case 7: SB(SetBorderColor, f); break;
        case 8: SB(SetBorderColori, c); break;
        case 9: for (int i = 0; i < 4; i++) c[i] &= 0xfffff; SB(SetBorderColorui, (const uint32_t *)c); break;
        case 10: SB(SetMaxAnisotropy, real()); break;
        case 11: SB(SetReductionFilter, (NVNsamplerReduction)below(3)); break;
        case 12: SB(SetLodSnap, real()); { float x = SB(GetLodSnap); mix(&x, 4); } break;
        case 13: SB(GetMinMagFilter, (void *)&out[0], (void *)&out[1]); break;
        case 14: SB(GetWrapMode, (void *)&out[0], (void *)&out[1], (void *)&out[2]); break;
        case 15: SB(GetLodClamp, (void *)&out[0], (void *)&out[1]); break;
        case 16: { float x[2] = {SB(GetLodBias), SB(GetMaxAnisotropy)}; mix(x, 8); ASK(SB(GetReductionFilter)); break; }
        case 17: SB(GetCompare, (void *)&out[0], (void *)&out[1]); break;
        case 18: SB(GetBorderColor, (void *)out); break;
        case 19: { int in = 1; for (int i = 0; i < 4; i++) in &= o->p.border[i] >= 0 && o->p.border[i] < 2e9f; if (in) { SB(GetBorderColori, out); mix(out, sizeof out); SB(GetBorderColorui, (void *)out); } break; }   // (others are what the CPU makes of them)
        case 20: SM(Finalize); break;
        case 21: SM(GetMinMagFilter, (void *)&out[0], (void *)&out[1]); SM(GetWrapMode, (void *)&out[0], (void *)&out[2], (void *)&out[3]); break;
        case 22: SM(GetLodClamp, (void *)&out[0], (void *)&out[1]); SM(GetCompare, (void *)&out[2], (void *)&out[3]); break;
        case 23: { float x[2] = {SM(GetLodBias), SM(GetMaxAnisotropy)}; mix(x, 8); ASK(SM(GetReductionFilter)); SM(GetBorderColor, (void *)out); break; }
        case 24: case 25: { NVNsampler same = *m; ((uint8_t *)&same)[8 + below(40)] ^= below(3) ? 0 : 1; ASK(SM(Compare, below(5) ? &same : &samplers[below(N)])); break; }
        default: ((samp_t *)m)->magic = 5; ((samp_t *)m)->p = o->p; break;   // Initialize
    }
    mix(out, sizeof out); mix(&o->p, sizeof o->p); ASK((uintptr_t)o->dev); mix(m, sizeof(samp_t));
}
int main(int argc, char **argv) {
    if (argc < 2) return 1;
    random_state = (uint64_t)atoi(argv[1]) * 0x9e3779b97f4a7c15ull;
    NVNtextureBuilder *b = &builders[0].tb; NVNsamplerBuilder *s = sb;
    for (int i = 0; i < N; i++, b++, s++) { memset(b, 0xaa, sizeof *b); memset(s, 0xaa, sizeof *s); TB(SetDevice, NULL); TB(SetDefaults); SB(SetDevice, NULL); SB(SetDefaults); ((tex_builder_t *)b)->gl_name = (uint32_t)i; }
    for (int i = 1; i <= STEPS; i++) {
        switch (below(5)) { case 0: case 1: builder(); break; case 2: texture(); break; case 3: view(); break; case 4: sampler(); break; }
        if (i % (STEPS / 10) == 0) printf("%d %016llx\n", i, (unsigned long long)sum);
    }
    return 0;
}
