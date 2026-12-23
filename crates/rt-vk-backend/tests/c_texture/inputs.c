// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The inputs of sums.txt (generate.py): what a game and the draws ask of the samplers and the buffer textures, at random and at the edges
static uint64_t seed = 1;
static uint32_t rnd(void) {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    return (uint32_t)(seed * 0x2545f4914f6cdd1d >> 32);
}
static uint32_t below(uint32_t n) { return rnd() % n; }
static float real(void) {
    static const float edges[] = {0.0f, -0.0f, 1.0f, -1.0f, 0.25f, 0.24f, 0.5f, 0.51f, 1.5f, 2.0f, 3.0f, 15.0f, 16.0f, 31.0f, 1000.0f, -16.0f, 1e9f, 1e-40f, __builtin_inff(),
                                  -__builtin_inff(), __builtin_nanf("")};
    uint32_t r = below(28);
    return r < 21 ? edges[r] : (float)below(64) * 0.25f;
}
static samp_par sampler(void) {
    samp_par p = {.minf = below(6), .magf = below(2), .ws = below(9), .wt = below(9), .wr = below(9), .cmp_mode = below(3) == 0, .cmp_func = below(10)};
    if (below(4) == 0) p.reduction = below(4);
    if (below(6)) {   // most of a game's: a few kinds
        p.ws = p.wt = p.wr = below(2) ? 1 : 7;
        p.cmp_func = 0;
        p.lod_max = 1000;
        p.aniso = 1 + (float)below(3);
        return p;
    }
    p.lod_min = real(), p.lod_max = below(3) ? real() : p.lod_min, p.lod_bias = real(), p.aniso = real();
    for (int i = 0; i < 4; i++) p.border[i] = real();
    if (below(16) == 0) memset(&p, 0, sizeof p);
    if (below(16) == 0) p.minf = 6 + below(200), p.magf = below(255);
    return p;
}
static int sampler_id(void) {
    static const int edges[] = {0, -1, 1, 255, 256, 257, 511, 512, 4095, 4096, 32767, 32768, INT32_MAX, INT32_MIN};
    return below(12) == 0 ? edges[below(14)] : (int)below(below(4) ? 300 : 5000);
}
static void samplers(void) {
    int id = sampler_id(), pin = 77, n = -5;
    VkFormat f = below(5) == 0 ? VK_FORMAT_UNDEFINED : (VkFormat)(37 + below(90));
    switch (below(12)) {
    case 0:
    case 1: {
        samp_par p = sampler();
        gpb_reg_samp(id, &p);
        break;
    }
    case 2: put(fb_pin_of(id)); break;
    case 3: {
        char text[400];
        memset(text, 'x', sizeof text);
        vka_samp_peek(id, text, below(3) ? sizeof text : 1 + below(100));
        put_text(text);
        break;
    }
    case 4: {
        samp_par p;
        memset(&p, 0x55, sizeof p);
        put(vka_cap_sreg(id, &p, below(2) ? &n : NULL));
        put(n);
        for (int i = 0; i < 10; i++) put(((const uint32_t *)&p)[i]);
        break;
    }
    case 5: if (below(8) == 0) write_slots(below(3) ? 32768 : 200); break;
    case 6: put64((uintptr_t)vka_samp_default()); break;
    case 7: put64((uintptr_t)vka_samp_id_rec(id, f)); break;
    default:
        put64((uintptr_t)samp_id(id, f, &pin));
        put(pin);
    }
}
static void texture(void) {   // the game registers a buffer texture, or gives one up
    static const uint32_t edges[] = {0, 1, 2, 4095, 4096, 4097, 16383, 16384, 16385, 32768, 65536, 65537, 1052640, 268435456, 268435457, UINT32_MAX - 16383};   // (past the last the C overflowed to an image of height 0: refused now)
    int id = 1 + (int)below(TEXTURES - 1);
    if (below(12) == 0) { textures[id].addr = 0; return; }
    textures[id].addr = 0x10000000ull + ((uint64_t)below(4096) << 14) + (below(6) == 0 ? below(64) : 0);
    textures[id].elems = below(4) == 0 ? edges[below(16)] : 1 + below(40000);
    static const int plain[] = {0x25, 0x38, 0x1F, 0x01, 0x23, 0x30};
    textures[id].format = below(4) ? plain[below(6)] : (int)below(0xA0);
}
static void formats(void) {
    static const int edges[] = {-1, 0, 255, 256, 511, 512, 513, 0x10025, INT32_MAX, INT32_MIN};
    static const int depth[] = {0x35, 0x36, 0x37, 0x38, 0x33, 0x34};
    uint32_t r = below(16);
    int nf = r == 0 ? edges[below(10)] : r < 6 ? 0x40 + (int)below(18) : r < 8 ? depth[below(6)] : (int)below(0xA0);
    vka_fmt f = {0};
    int ok = vka_fmt_of(nf, &f);
    put(ok);
    if (ok) { put(f.vk); put(f.view); put(f.kind); put(f.srgb); put(f.bpb); put(f.bw); put(f.bh); }
    VkFormat v = (VkFormat)(below(8) ? below(185) : 1000156000 + below(40));
    put(feats(v));
    put(buf_feats(v));
}
static void buffers(void) {
    static const uint8_t dims[] = {0, 1, 0x40, 0x81, 2, 3, 5, 8, 9, 17, 33};
    int id = below(20) == 0 ? (int)below(3) - 1 : 1 + (int)below(TEXTURES - 1);
    uint8_t dim = dims[below(3) ? below(4) : below(11)];
    VkCommandBuffer cb = (VkCommandBuffer)(uintptr_t)(below(30) == 0 ? 0 : 0x40);
    VkFormat f = 12345;
    switch (below(14)) {
    case 0: texture(); break;
    case 1: frame += below(3); retire_fence++; break;
    case 2: if (below(200) == 0) atomic_fetch_add(&vka_seg_gen, 1); break;
    case 3: vka_tbuf_wrote(0x10000000ull + ((uint64_t)below(4096) << 14), below(8) ? 1 + below(1 << 16) : (uint64_t)rnd() << 32); break;
    case 4: if (below(20) == 0) run_pending(); break;
    case 5:
    case 6:
    case 7: put64((uintptr_t)vka_tbuf_view(id, below(3) == 0)); break;
    default: {   // as a draw does it: what is pending is copied, then bound
        int pending_now = vka_tbuf_pending(id, dim);
        put(pending_now);
        if (pending_now || below(10) == 0) vka_tbuf_refresh(id, dim, cb);
        put(vka_tbuf_pending(id, dim));
        put64((uintptr_t)vka_tbuf_image_view(id, dim, below(4) ? &f : NULL));
        put(f);
    }
    }
}
static void device(int round) {
    VkPhysicalDeviceLimits *l = &V.props.limits;
    l->maxSamplerAllocationCount = round % 5 == 4 ? 40 : 100000;
    l->maxSamplerAnisotropy = round % 3 ? 16 : 1;
    l->maxSamplerLodBias = round % 2 ? 15 : 4;
    l->maxImageDimension1D = round % 4 ? 16384 : 4096;
    l->maxImageDimension2D = round % 7 == 6 ? 8192 : 16384;
    l->maxTexelBufferElements = round % 3 == 2 ? 65536 : 1u << 28;
    l->minTexelBufferOffsetAlignment = round % 4 == 3 ? 64 : round % 4 == 2 ? 0 : 1;
    V.minmax = round % 3 != 1;
    bcn_quirk = round / 4 * 37 & 1023;
    fail_every = round % 4 == 1 ? 9 : round % 4 == 2 ? 200 : 0;
    memory_seed = (uint64_t)round / 3 * 0x1234567;
    atomic_store(&live.tex_memo, round % 6 != 5);
    atomic_store(&live.ubwc, round % 5 != 3);
    atomic_store(&live.tbuf_mode, round % 11 == 10 ? 0 : round % 11 == 9 ? 2 : 1);
    atomic_store(&live.samp_log, round % 2);
    atomic_store(&live.debug_flags, round % 4 < 2 ? 1ull << 24 : 0);
    vka_tex_init();
}
static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (double)t.tv_sec * 1e9 + (double)t.tv_nsec;
}
#ifdef NEW
#define CALL(f) f
#else   // from another file, as the draws call them
#define CALL(f) ({ static __typeof__(&f) volatile f_ = f; f_; })
#endif
#define TIME(what, n, ...) do { \
        double best = 1e18; \
        for (int r = 0; r < 7; r++) { double t0 = now(); for (int i = 0; i < (n); i++) { __VA_ARGS__; } double t = (now() - t0) / (n); if (t < best) best = t; } \
        printf("%-28s %6.2f ns\n", what, best); } while (0)
static void *sleeper(void *arg) { for (;;) pause(); }
static void times(void) {
    static volatile uint64_t keep;
    pthread_t other;   // glibc's mutexes do without atomics in a process of one thread
    pthread_create(&other, NULL, sleeper, NULL);
    device(0);
    uint64_t at = 0x10000000;
    for (int i = 1; i < TEXTURES; i++, at += 1 << 16) {   // all of it placed
        for (VkBuffer b; vka_gpu_addr_run(at, 4000, &b, &(VkDeviceSize){0}) < 4000;) at += 1 << 16;
        textures[i].addr = at, textures[i].elems = 1000, textures[i].format = 0x25;
    }
    for (int id = 1; id < 300; id++) { samp_par p = sampler(); gpb_reg_samp(id, &p); }
    TIME("sampler of a view", 5000000, keep += (uintptr_t)CALL(vka_samp_id_rec)(1 + i % 64, VK_FORMAT_R8G8B8A8_UNORM));
    TIME("default sampler", 5000000, keep += (uintptr_t)CALL(vka_samp_default)());
    TIME("texel buffer view", 1000000, keep += (uintptr_t)CALL(vka_tbuf_view)(1 + i % 32, 0));
    TIME("image pending, not a buffer", 5000000, keep += CALL(vka_tbuf_pending)(0, 1));
    TIME("guest write, no images", 5000000, CALL(vka_tbuf_wrote)(0x1000, 64));
    vka_fmt f;
    TIME("format", 5000000, CALL(vka_fmt_of)(0x25, &f); keep += f.vk);
    TIME("BCn format", 5000000, CALL(vka_fmt_of)(0x42 + i % 8, &f); keep += f.vk);
    for (int i = 0; i < 40; i++) feats((VkFormat)(1 + i * 4));   // a game's
    TIME("image features", 5000000, keep += feats(VK_FORMAT_R8G8B8A8_UNORM));
    TIME("sampler registered", 200000, samp_par p = {.minf = (uint8_t)(i % 6)}; CALL(gpb_reg_samp)(1 + i % 256, &p));
}
int main(int argc, char **argv) {
    if (argc > 1) { times(); return 0; }
    for (device_features = 0; device_features < 4; device_features++) {
        fflush(stdout);
        pid_t child = fork();
        int status;
        if (child) {
            if (waitpid(child, &status, 0) != child || status) return 1;
            continue;
        }
        for (int round = 0; round < 60; round++) if (round / 2 % 4 == (int)device_features) {
            device(round);
            seed = 0x9e3779b97f4a7c15 * (uint64_t)(round + 1);
            for (int i = 0; i < 6000; i++) {
                if (round % 2) samplers(); else buffers();
                if (i % 8 == 0) formats();
            }
            run_pending();
            printf("%d calls %016llx lines %016llx: samplers %llu, buffer views %llu gone %llu, images %llu gone %llu, copies %llu\n", round, (unsigned long long)sum, (unsigned long long)said,
                   (unsigned long long)count[0], (unsigned long long)count[1], (unsigned long long)count[2], (unsigned long long)count[3], (unsigned long long)count[4], (unsigned long long)count[5]);
        }
        return 0;
    }
    return 0;
}
