// Textures as games describe them: every format over all kinds, sizes around every edge of the rules, and random ones. The argument: DM_SPARSE3D_STD (- for unset)
enum { RANDOM = 400000 };
static uint64_t random_state = 0x9e3779b97f4a7c15ull;
static uint64_t below(uint64_t n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (random_state >> 11) % n;
}
static uint64_t textures, tiled, parents, found, wrote;

static void ask(const nvn_texdesc *d) {
    nvn_texlayout l; memset(&l, 0, sizeof l); nvn_tex_layout(d, &l);
    num(l.size); num(l.layer_size); num(l.align); num(l.layers); num(l.bpb); num(l.tileH); num(l.tileD); num(nvn_tex_linear_stride(d, &l, 77));
    unsigned levels = d->levels ? d->levels : 1;
    for (unsigned lv = 0; lv <= levels; lv++) {
        unsigned th = 99, td = 99; nvn_tex_level_tiles(d, lv, &th, &td);
        num(nvn_tex_level_offset(d, lv)); num(nvn_tex_level_gobs(d, lv)); num(th); num(td);
    }
    uint32_t tw = 99, th = 99, td = 99; int n = nvn_tex_sparse_tiles(d, &tw, &th, &td); num((uint64_t)n); num(tw); num(th); num(td); tiled += (uint64_t)n;
    for (unsigned k = 0; k < 4; k++) { uint64_t off = nvn_tex_parent_off(d, k); num(off); parents += off != 0; }
    textures++;
}
// A texture over the levels of another, right and nearly right
static void ask_level(nvn_texdesc p) {
    unsigned k = 1 + (unsigned)below(4), got = 99; nvn_texdesc c = p; c.width = p.width >> k; c.height = p.height >> k; if (!c.width) c.width = 1; if (!c.height) c.height = 1;
    c.levels = 1 + (unsigned)below(p.levels); uint64_t off = nvn_tex_level_offset(&p, k);
    switch (below(9)) { case 0: off += 512; break; case 1: c.width++; break; case 2: c.format = 0x25; break; case 3: c.flags ^= 0x10; break; case 4: off = 0; break; case 5: c.pkg_block_h = 1 + (int)below(6); break; default: break; }
    int is = nvn_tex_level_of(&p, &c, off, &got); num((uint64_t)is); num(got); found += (uint64_t)is;
}
static uint8_t storage[1 << 16], pixels[1 << 16];
static void prepare(void *at, size_t n) { num((uint64_t)((uint8_t *)at - storage)); num(n); }
static void write_linear(void) {
    static const int formats[] = {0x25, 0x01, 0x0d, 0x2e, 0x42, 0x22, 0}; static const int flags[] = {0x10, 0x40, 0x50, 0x12, 0};
    nvn_texdesc d = {.target = below(10) ? 1 : 2, .format = formats[below(7)], .flags = flags[below(5)], .width = 1 + (uint32_t)below(70), .height = 1 + (uint32_t)below(40), .depth = 1, .levels = 1};
    if (below(3) == 0) d.stride = (uint32_t)below(1200);
    nvn_texlayout l; memset(&l, 0, sizeof l); nvn_tex_layout(&d, &l); if (l.size > sizeof storage) return;
    if (below(20) == 0) l.size /= 2;
    int x = (int)below(20) - (below(20) == 0), y = (int)below(12), w = (int)below(40), h = (int)below(20) - (below(30) == 0), z = below(30) == 0, depth = (int)below(3); size_t row = below(2) ? below(700) : 0, stride = 5, from = 5;
    unsigned level = below(30) == 0, layer = below(30) == 0;
    int said = nvn_tex_write_linear(&d, &l, level, layer, x, y, z, w, h, depth, row, storage, pixels + below(64), &stride, &from, below(4) ? prepare : NULL);
    num((uint64_t)said); num(stride); num(from); wrote += said == 1;
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    set_env("DM_SPARSE3D_STD", strcmp(argv[1], "-") ? argv[1] : NULL);
    for (int f = -2; f < 0x120; f++) { int bw = 7, bh = 7; num((uint64_t)nvn_fmt_bpb(f, &bw, &bh)); num((uint64_t)bw); num((uint64_t)bh); num((uint64_t)nvn_fmt_bpb(f, NULL, NULL)); num(!strcmp(nvn_fmt_why(f, "a", "b"), "b")); }
    static const int targets[] = {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10}, flags[] = {0, 0x20, 0x200, 0x220, 0x10, 0x40, 0x50, 0x30, 0xc, 0x24}, samples[] = {0, 1, 2, 4, 8}, packaged[] = {0, 1, 4, 5, 0x41, 0x13, 0x40004, 0x30005, 0x80004, 0x250, 0x100};
    static const uint32_t sizes[] = {1, 2, 7, 8, 9, 40, 48, 63, 64, 65, 85, 100, 127, 128, 130, 160, 192, 256, 270, 320, 384, 512, 672, 1024, 1350, 2048, 3584, 4096, 7168, 16384};
    for (int f = 0; f < 0x9e; f++) for (unsigned t = 0; t < 11; t++) for (unsigned g = 0; g < 10; g++) {
        uint32_t w = sizes[below(30)], h = sizes[below(30)];
        nvn_texdesc d = {.target = targets[t], .format = f, .flags = flags[g], .samples = samples[below(5)], .width = w, .height = h, .depth = (uint32_t)below(70), .levels = (uint32_t)below(13)}; ask(&d);
        d.pkg_block_h = packaged[below(11)]; ask(&d);
    }
    printf("every kind %016llx\n", (unsigned long long)sum);
    for (uint32_t h = 1; h <= 1200; h++) { nvn_texdesc d = {.target = 1, .format = 0x25, .width = 100, .height = h, .depth = 1, .levels = 5}; ask(&d); d.flags = 0x20; d.width = 1024; ask(&d); d.flags = 0x200; ask(&d); d.target = 2; d.depth = h % 200; d.height = 64; ask(&d); d.flags = 0x20; d.width = 512; d.height = 256; ask(&d); }
    printf("every height %016llx\n", (unsigned long long)sum);
    for (int i = 0; i < RANDOM; i++) {
        nvn_texdesc d = {.target = targets[below(11)], .format = (int)below(0x9e), .flags = flags[below(10)], .samples = samples[below(5)]};
        d.width = 1 + (uint32_t)below(below(3) ? 700 : 8192); d.height = 1 + (uint32_t)below(below(3) ? 700 : 8192); d.depth = (uint32_t)below(below(3) ? 8 : 400); d.levels = (uint32_t)below(14);
        if (below(6) == 0) d.stride = 32 * (uint32_t)below(3000);
        if (below(4) == 0) d.pkg_block_h = packaged[below(11)];
        ask(&d);
        nvn_texdesc p = {.target = below(9) ? 1 : 4, .format = below(2) ? 0x33 : 0x42, .flags = 0xc, .samples = 1, .width = 16 << below(8), .height = 16 << below(8), .depth = 1, .levels = 1 + (uint32_t)below(8)}; ask_level(p);
    }
    printf("random %016llx\n", (unsigned long long)sum);
    for (size_t i = 0; i < sizeof pixels; i++) pixels[i] = (uint8_t)(i * 37 + 13);
    for (int i = 0; i < 60000; i++) { write_linear(); if (i % 200 == 0) for (size_t j = 0; j < sizeof storage; j += 8) { uint64_t v; memcpy(&v, storage + j, 8); num(v); } }
    printf("%llu textures, %llu tiled levels, %llu parents, %llu found over levels, %llu regions written, sum %016llx\n", (unsigned long long)textures, (unsigned long long)tiled, (unsigned long long)parents,
           (unsigned long long)found, (unsigned long long)wrote, (unsigned long long)sum);
    return 0;
}
