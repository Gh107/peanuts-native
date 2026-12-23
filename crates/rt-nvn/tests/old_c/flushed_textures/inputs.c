// The game: textures made over storage it fills, flushed, finalized one by one and with their pool, in a random order that is the same in every run. The arguments:
// a seed, the most textures at once, KiB of storage, the profile's tex_flush_upload, the texture-follow mode
enum { STEPS = 60000, LINE = 10000, MOST = 4000 };
static uint64_t random_state;
static uint64_t below(uint64_t n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (random_state >> 11) % n;
}
int main(int argc, char **argv) {
    if (argc < 6) return 1;
    random_state = (uint64_t)atoi(argv[1]) * 0x9e3779b97f4a7c15ull; uint64_t most = (uint64_t)atoi(argv[2]), storage = (uint64_t)atoi(argv[3]) << 10; DM_GAME_TEX_FLUSH_UPLOAD = atoi(argv[4]); follow = atoi(argv[5]);
    uint8_t *base = (uint8_t *)0x200000000000ull; uint64_t serial = 0;
    static pool_t pools[4]; pools[1].flags = NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS; pools[2].vp = &pools[2];
    for (int i = 1; i <= STEPS; i++) {
        unsigned what = (unsigned)below(100); uint64_t registered, marks; nvn_ft_stats(&registered, &marks); num(registered); num(marks);
        uint64_t at = below(storage), n = below(3) ? below(0x20000) : below(2) ? below(0x400) : below(storage / 4);
        if (what < 45 && registered < most) {
            static const int flags[] = {0, 0, 0, NVN_TEXTURE_FLAGS_LINEAR, NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET, NVN_TEXTURE_FLAGS_COMPRESSIBLE, NVN_TEXTURE_FLAGS_IMAGE, NVN_TEXTURE_FLAGS_SPARSE};
            tex_t t = {.magic = MAGIC('T', 'E', 'X', 0), .serial = below(500) ? ++serial : 0, .mem = below(60) ? base + (at & ~0x1ffull) : NULL, .pool = below(60) ? &pools[below(8) ? 0 : below(4)] : NULL};
            t.d.flags = flags[below(8)]; t.d.target = below(20) ? NVN_TEXTURE_TARGET_2D : NVN_TEXTURE_TARGET_BUFFER; t.has_layout = below(12) == 0; t.L.size = below(200) ? 512 * (1 + below(below(5) ? 64 : 0x10000)) : 0;
            ft_add(&t);
        } else if (what < 60) ft_flush(below(100) ? base + at : NULL, n);
        else if (what < 78) ft_del(below(50) ? serial - below(most < serial ? most : serial + 1) : 0);
        else if (what < 88) { int is = nvn_ft_tracked(serial - below(200)); num((uint64_t)is); seen[2] += (uint64_t)is; }
        else if (what < 90) { ft_del_range(below(20) ? base + at : NULL, below(100) ? (size_t)n * 4 : below(2) ? SIZE_MAX : 0); seen[3]++; }
        else if (what == 99 && below(200) == 0) ft_flush(base, ~0ull);
        else if (what == 98 && below(300) == 0) follow = follow ? 0 : atoi(argv[5]);   // DM_VK_TEX_FOLLOW changed live
        if (i % LINE == 0) printf("%d %016llx\n", i, (unsigned long long)sum);
    }
    printf("written %llu, flushed %llu, tracked %llu, pools gone %llu\n", (unsigned long long)seen[0], (unsigned long long)seen[1], (unsigned long long)seen[2], (unsigned long long)seen[3]);
    return 0;
}
