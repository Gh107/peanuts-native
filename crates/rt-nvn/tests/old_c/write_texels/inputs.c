// The game: texels written into textures of all kinds, and levels copied from one to another, at regions inside, at the edges and outside. After each call the whole
// storage goes into the sum. The arguments: a seed, whether the textures are a Switch 2 game's
enum { STEPS = 60000 };
static uint64_t random_state;
static uint64_t below(uint64_t n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (random_state >> 11) % n;
}
static uint64_t seen[4];
static tex_t texture(int plain, uint64_t at) {
    static const int formats[] = {0x25, 0x25, 0x01, 0x0d, 0x2e, 0x42, 0x44, 0x79, 0x7a}, targets[] = {1, 1, 1, 4, 8, 2, 0, 3}, flags[] = {0, 0, 0, 0, 0x20, 4}, linear[] = {0x10, 0x40, 0x12};
    static const uint32_t sizes[] = {1, 3, 4, 7, 8, 16, 17, 31, 32, 48, 64, 65, 100, 128, 130, 200, 256};
    for (;;) {
        tex_t t = {.magic = 1, .d = {.target = targets[below(plain ? 3 : 8)], .format = formats[below(9)], .flags = flags[below(6)], .width = sizes[below(17)], .height = sizes[below(17)], .depth = 1, .levels = 1 + (uint32_t)below(6)}};
        if (t.d.target == 2) { t.d.depth = 1 + (uint32_t)below(12); t.d.width = 1 + t.d.width / 4; t.d.height = 1 + t.d.height / 4; } else if (t.d.target > 2) t.d.depth = t.d.target == 8 ? 6 : 1 + (uint32_t)below(5);
        if (t.d.target == 0 || t.d.target == 3) t.d.height = 1;
        int rows = !plain && below(3) == 0; if (rows) { t.d.flags = linear[below(3)]; t.d.levels = 1; t.d.target = 1; t.d.depth = 1; if (below(2)) t.d.stride = 32 * (uint32_t)below(40); }
        if (!plain && below(60) == 0) t.d.samples = 4;
        if (!plain && below(80) == 0) t.d.format = 0;
        LAYOUT(&t.d, &t.L); if (t.L.size > STORAGE / 2) continue; if (rows && below(20) == 0) t.L.size /= 2;
        t.mem = plain || below(200) ? storage + at : NULL; return t;
    }
}
static int coordinate(uint32_t size) { return below(12) == 0 ? (int)below(2 * size + 8) - 4 : 4 * (int)below(size / 4 + 1); }
static int length(uint32_t size, int at) { int left = (int)size - at; return below(12) == 0 ? (int)below(size + 8) - 2 : below(3) == 0 ? 1 : left <= 0 ? 0 : below(3) ? left : 1 + (int)below((uint64_t)left); }
static NVNcopyRegion region(const tex_t *t, unsigned level) {
    uint32_t w = t->d.width >> level ? t->d.width >> level : 1, h = t->d.height >> level ? t->d.height >> level : 1, d = t->d.target == 2 && t->d.depth >> level ? t->d.depth >> level : 1;
    NVNcopyRegion r = {.xoffset = coordinate(w), .yoffset = coordinate(h)}; r.width = length(w, r.xoffset); r.height = length(h, r.yoffset);
    if (below(5) == 0) r = (NVNcopyRegion){0, 0, 0, (int)w, (int)h, 0};
    r.zoffset = below(3) ? 0 : (int)below(d + 1) - (below(20) == 0); r.depth = below(3) ? (int)below(2) : 1 + (int)below(d); if (below(60) == 0) r.depth = -1;
    return r;
}
int main(int argc, char **argv) {
    if (argc < 3) return 1;
    random_state = (uint64_t)atoi(argv[1]) * 0x9e3779b97f4a7c15ull; is_switch2 = atoi(argv[2]);
    storage = malloc(STORAGE); source = malloc(1 << 23); for (size_t i = 0; i < STORAGE; i++) storage[i] = (uint8_t)below(256); for (size_t i = 0; i < 1 << 23; i++) source[i] = (uint8_t)(i * 31 + (i >> 8));
    for (int i = 1; i <= STEPS; i++) {
        uint64_t before = sum;
        if (below(4)) {
            tex_t t = texture(0, 0); unsigned level = (unsigned)below(t.d.levels + (below(20) == 0)); view_t v = {.set_levels = 1, .set_layers = below(2) != 0, .base_level = (uint8_t)level, .min_layer = (uint16_t)below(t.L.layers + 1ull)};
            int viewed = level || below(2); NVNcopyRegion r = region(&t, level); size_t row = below(3) ? 0 : 4096 + 16 * below(9), img = below(3) || !row ? 0 : row * 300;
            write_texels(&t, viewed ? &v : NULL, &r, source + below(4096), row, img); seen[0] += sum != before; seen[1]++;
            if (t.mem) mix(storage, t.L.size);
        } else {
            tex_t s = texture(1, 0), d = below(3) ? s : texture(1, STORAGE / 2); if (below(3)) { d = s; if (below(2)) { d.d.width *= 2; d.d.height *= 2; d.d.levels++; LAYOUT(&d.d, &d.L); } } d.mem = storage + STORAGE / 2; if (d.L.size > STORAGE / 2) continue;
            unsigned sl = (unsigned)below(s.d.levels), dl = (unsigned)below(d.d.levels); if (below(2) && d.d.levels > s.d.levels) dl = sl + 1; else if (below(3)) dl = sl < d.d.levels ? sl : 0;
            NVNcopyRegion from = region(&s, sl), to = from; if (below(4) == 0) { to.xoffset = coordinate(32); to.yoffset = coordinate(32); } if (below(30) == 0) to.width++;
            int done = nvn_tex_mirror_t2t(&s, sl, (unsigned)below(2) * (unsigned)below(3), &from, &d, dl, 0, &to); num((uint64_t)done); seen[2] += !done; seen[3]++;
            mix(storage + STORAGE / 2, d.L.size);
        }
        if (i % (STEPS / 10) == 0) printf("%d %016llx\n", i, (unsigned long long)sum);
    }
    printf("writes that did something %llu of %llu, copies %llu of %llu\n", (unsigned long long)seen[0], (unsigned long long)seen[1], (unsigned long long)seen[2], (unsigned long long)seen[3]);
    return 0;
}
