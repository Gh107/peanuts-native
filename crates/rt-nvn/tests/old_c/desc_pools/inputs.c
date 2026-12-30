// The game: texture and sampler pools made, registered into, bound and finalized in a random order that is the same in every run. The arguments: a seed, how many
// pool objects, how many of a hundred steps finalize one, of 3 pools how many share storage, whether there are large pools, DM_NVN_TEXPOOL_RANGE
enum { STEPS = 60000, LINE = 5000, OBJECTS = 6000 };
static uint64_t random_state;
static unsigned below(unsigned n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (unsigned)(random_state >> 11) % n;
}
static NVNtexturePool tex_pools[OBJECTS]; static NVNsamplerPool samp_pools[OBJECTS];
static uint8_t storage[200 * 64];   // only its addresses are used

static int entries(int large) {
    static const int small[] = {257, 272, 300, 512}, any[] = {1, 256, 513, 2304, 4096, 1 << 20};
    if (!large || below(4)) return small[below(4)];
    return below(4) ? any[below(6)] : 1 + (int)below(5000);
}

int main(int argc, char **argv) {
    if (argc < 7) return 1;
    random_state = (uint64_t)atoi(argv[1]) * 0x9e3779b97f4a7c15ull;
    unsigned objects = (unsigned)atoi(argv[2]), finalized = (unsigned)atoi(argv[3]), shared = (unsigned)atoi(argv[4]); int large = atoi(argv[5]); range = atoi(argv[6]) ? argv[6] : NULL;
#ifdef NEW
    rust_switch("DM_NVN_TEXPOOL_RANGE", range);
#endif
    pool_t memory = {.mem = storage}, none = {0}; NVNtexture t = {0}; NVNsampler s = {0}; NVNsamplerBuilder b = {0};
    uint64_t skipped = 0, tried = 0;
    for (int i = 1; i <= STEPS; i++) {
        unsigned k = below(objects), what = below(100); int texture = below(2), id = (int)below(700);
        NVNtexturePool *tp = &tex_pools[k]; NVNsamplerPool *sp = &samp_pools[k];
        if (what < 30) {
            const NVNmemoryPool *m = (const NVNmemoryPool *)(below(3) < shared ? &memory : below(2) ? &none : NULL); ptrdiff_t off = 64 * (ptrdiff_t)below(200); int n = entries(large);
            if (texture) { h_nvnTexturePoolInitialize(tp, m, off, n); num((uint64_t)h_nvnTexturePoolGetSize(tp)); num((uint64_t)h_nvnTexturePoolGetMemoryOffset(tp)); }
            else { h_nvnSamplerPoolInitialize(sp, m, off, n); num((uint64_t)h_nvnSamplerPoolGetSize(sp)); num((uint64_t)h_nvnSamplerPoolGetMemoryOffset(sp)); }
        } else if (what < 30 + finalized) {
            if (texture) h_nvnTexturePoolFinalize(tp); else h_nvnSamplerPoolFinalize(sp);
        } else if (what == 99 && below(20) == 0) {
            int base = (int)below(100000); nvn_dpool_base_set(texture ? (const void *)tp : sp, base, (int)below(10000));
        } else if (what < 85) {
            uint64_t before = registered; tried++;
            if (below(8) == 0) id = (int)below(1 << 20);
            if (!texture) { if (below(2)) h_nvnSamplerPoolRegisterSampler(sp, id, &s); else h_nvnSamplerPoolRegisterSamplerBuilder(sp, id, &b); }
            else if (below(3)) h_nvnTexturePoolRegisterTexture(tp, id, &t, NULL); else h_nvnTexturePoolRegisterImage(tp, id, &t, NULL);
            skipped += registered == before;
        } else {
            int first = -1; const void *p = texture ? (const void *)tp : sp;
            num((uint64_t)nvn_dpool_base_first(p, texture, &first)); num((uint64_t)first); num((uint64_t)nvn_dpool_base(p, texture));
        }
        if (i % LINE == 0) printf("%d %016llx\n", i, (unsigned long long)sum);
    }
    printf("registrations: %llu, skipped %llu\n", (unsigned long long)tried, (unsigned long long)skipped);
    return 0;
}
