// The game: memory pools made, used, flushed and finalized in a random order that is the same in every run. The arguments: a seed, how many pool objects, KiB
// between two pools' storage, how many of a hundred steps finalize one, DM_VK_PLACE_SHADER_POOLS, DM_VK_SHPOOL_LOG, DM_NVN_POOLS (- for unset)
// The old C ends a pool by the range of its memory, today's by the pool: with a new pool over the memory of a live one they differ, so no two live pools share a byte here
// (the crates' unit tests have that case). It releases a pool's memory at a second Finalize too: only live pools are finalized here
enum { STEPS = 60000, LINE = 5000 };
static uint64_t random_state;
static uint64_t below(uint64_t n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (random_state >> 11) % n;
}
static uint64_t seen[4]; static uint8_t live[OBJECTS];
static void finalize(NVNmemoryPool *p) {
#ifdef NEW
    ending = p;
#endif
    h_nvnMemoryPoolFinalize(p);
#ifdef NEW
    uint64_t before = sum; h_nvnMemoryPoolFinalize(p);
    if (sum != before) die("a second Finalize released something");
#endif
}

int main(int argc, char **argv) {
    if (argc < 8) return 1;
    random_state = (uint64_t)atoi(argv[1]) * 0x9e3779b97f4a7c15ull;
    unsigned objects = (unsigned)atoi(argv[2]), finalized = (unsigned)atoi(argv[4]); uint64_t apart = (uint64_t)atoi(argv[3]) << 10;
    const char **env[] = {&place, &log_uses, &census}; for (int i = 0; i < 3; i++) *env[i] = strcmp(argv[5 + i], "-") ? argv[5 + i] : NULL;
#ifdef NEW
    rust_switch("DM_VK_PLACE_SHADER_POOLS", place); rust_switch("DM_VK_SHPOOL_LOG", log_uses); rust_switch("DM_NVN_POOLS", census);
#endif
    storage_size = apart * (objects + 4);
    uint8_t *storage = mmap((void *)STORAGE, storage_size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE | MAP_NORESERVE, -1, 0);
    typedef struct { NVNmemoryPool pools[OBJECTS]; NVNbuffer buffers[256]; } game_t;
    game_t *game = mmap((void *)GAME, sizeof *game, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);
    if (storage != (void *)STORAGE || game != (void *)GAME) return 1;
    for (uint64_t i = 0; i < storage_size; i += 4096 * (1 + below(200))) storage[i + 8 * below(512)] = 1;
    num((uint64_t)nvn_shader_pools_deferred());
    uint64_t presents = 0;
    for (int i = 1; i <= STEPS; i++) {
        unsigned k = (unsigned)below(objects), what = (unsigned)below(100); NVNmemoryPool *p = &game->pools[k]; pool_t *o = (pool_t *)p;
        uint64_t a = STORAGE + below(storage_size), n = below(4) ? below(0x4000) : below(8) ? 0 : below(storage_size);
        if (what < 14) {
            static const int flags[] = {0x22, 0x44, 0x40, 0x62, 0x14, 0x200, 0x21, 0x118};
            uint64_t off = below(12) ? 0 : 256 * below(apart / 256), size = below(20) ? 1 + below(apart - off) : apart - off; int f = flags[below(8)] | (below(2) ? NVN_MEMORY_POOL_FLAGS_SHADER_CODE : 0);
            if (f & 0x200) f = 0x200;
            if (live[k]) finalize(p);
            live[k] = 1;
            NVNmemoryPoolBuilder b; h_nvnMemoryPoolBuilderSetDefaults(&b); h_nvnMemoryPoolBuilderSetDevice(&b, NULL);
            h_nvnMemoryPoolBuilderSetStorage(&b, f & 0x200 || below(200) == 0 ? NULL : storage + k * apart + off, size); h_nvnMemoryPoolBuilderSetFlags(&b, f);
            num((uint64_t)h_nvnMemoryPoolInitialize(p, &b)); num(o->magic); num(o->flags); at(o->mem); num(o->size); num(o->vp != NULL);
#ifdef NEW
            track(o);
#endif
        } else if (what < 14 + finalized) { if (live[k]) finalize(p); live[k] = 0; num(o->magic); }
        else if (what < 40) {
            unsigned flags = 9; int sparse = 9; num(nvn_pool_live(below(40) ? p : NULL, &flags, &sparse)); num(flags); num((uint64_t)sparse); num(nvn_pool_live(p, NULL, NULL)); num(nvn_pool_fin());
        } else if (what < 44) { uint64_t off = below(apart), len = below(5) ? below(0x8000) : 0; if (live[k] && o->mem && off + len <= o->size) h_nvnMemoryPoolFlushMappedRange(p, (ptrdiff_t)off, len); }
        else if (what < 52) { int f = nvn_flushed((const void *)(uintptr_t)a, 1 + below(0x4000)); num((uint64_t)f); seen[0] += (uint64_t)f; }
        else if (what < 56) num(h_nvnMemoryPoolGetBufferAddress(p));
        else if (what < 60) {
            NVNbuffer *buf = &game->buffers[below(256)]; NVNbufferBuilder b; memset(&b, 0, sizeof b); h_nvnBufferBuilderSetDefaults(&b);
            ptrdiff_t off = (ptrdiff_t)below(apart); h_nvnBufferBuilderSetStorage(&b, p, off, below(50) ? below(0x10000) : 2 * apart);
            if (h_nvnBufferInitialize(buf, &b)) { num(h_nvnBufferGetAddress(buf)); at(h_nvnBufferMap(buf)); }
            if (below(3) == 0) h_nvnBufferFinalize(buf);
        } else if (what < 62) { if (o->mem) { USED_BY_TEXTURE(o, below(60) ? (int64_t)below(apart) : -(int64_t)below(4096), n); uint64_t t = (uintptr_t)o->mem + below(apart); num((uint64_t)TEXTURE_PLACED(t, below(0x10000))); } }
        else if (what < 63) { int64_t off = 0x10000 * (int64_t)below(8); if (o->mem) MAPPED(o, off, 0x10000 * below(8)); }
        else if (what < 70) { int r = nvn_shader_code_readable(a, n); num((uint64_t)r); seen[1] += (uint64_t)r; }
        else if (what == 99 && below(200) == 0) nvn_pool_note(p);
        else if (what == 98 && below(60) == 0) { static const uint64_t reported[] = {1, 60, 300, 1800, 1801, 3600}; shp_report(reported[presents++ % 6]); }
        else for (int j = 0; j < 8; j++) {   // one place again and again, as a game binds its buffers
            uint64_t before = sum; int kind = (int)below(SHK_N); uint64_t b = below(3) ? a + 64 * (uint64_t)j : STORAGE + below(storage_size);
            if (below(4)) shp_bind(kind, b, n); else num((uint64_t)shp_skip(kind, b, n));
            seen[2] += sum != before; seen[3]++;
        }
        if (i % LINE == 0) printf("%d %016llx\n", i, (unsigned long long)sum);
        if (i == STEPS / 3 || i == STEPS) pc_log((uint64_t)i);
    }
    printf("flushed %llu, code readable %llu, binds that placed %llu of %llu\n", (unsigned long long)seen[0], (unsigned long long)seen[1], (unsigned long long)seen[2], (unsigned long long)seen[3]);
    return 0;
}
