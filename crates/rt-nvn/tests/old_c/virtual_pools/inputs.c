// The game: virtual pools made, mapped, read and finalized in a random order that is the same in every run. The arguments: a seed, how many virtual pools, how
// many of a hundred steps map, how many finalize
enum { STEPS = 40000, LINE = 5000, PHYSICAL = 16, MOST = 160, OUT = 64 };
static const uint64_t physical_size = 4ull << 20;
static uint64_t random_state = 1;
static uint64_t below(uint64_t n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (random_state >> 11) % n;
}
static uint64_t seen[6];

int main(int argc, char **argv) {
    if (argc < 5) return 1;
    random_state = (uint64_t)atoi(argv[1]) * 0x9e3779b97f4a7c15ull;
    unsigned count = (unsigned)atoi(argv[2]), maps = (unsigned)atoi(argv[3]), finalized = (unsigned)atoi(argv[4]);
#ifdef NEW
    PnNvnProfile profile = {.app_pool = DM_GAME_APP_POOL}; pn_nvn_profile(&profile);
#endif
    uint8_t *storage = mmap((void *)STORAGE, (PHYSICAL + 1) * physical_size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);
    typedef struct { NVNmemoryPool physical[PHYSICAL], pools[MOST]; } game_t;
    game_t *game = mmap((void *)GAME, sizeof *game, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);
    if (storage != (void *)STORAGE || game != (void *)GAME || count > MOST) return 1;
    for (uint64_t i = 0; i < (PHYSICAL + 1) * physical_size; i += 8) *(uint64_t *)(storage + i) = i * 0x9e3779b97f4a7c15ull;
    for (int i = 0; i < PHYSICAL; i++)   // three of them not at a page's start, one with no storage
        *(pool_t *)&game->physical[i] = (pool_t){.magic = MAGIC('P', 'O', 'O', 'L'), .flags = 0x42, .mem = i == 15 ? NULL : storage + (uint64_t)i * physical_size + (i == 3 ? 0x800 : 0), .size = physical_size};
    for (int i = 0; i < PHYSICAL - 1; i++) nvn_dirty_add_range(((pool_t *)&game->physical[i])->mem, physical_size);
    static uint64_t stamps[8];
    static uint64_t base[MOST], size[MOST]; static uint8_t alive[MOST], copy[0x40000];   // base, size: where the pool was, still asked for once it is gone
    for (int i = 1; i <= STEPS; i++) {
        unsigned k = (unsigned)below(count), what = (unsigned)below(100); NVNmemoryPool *p = &game->pools[k]; pool_t *o = (pool_t *)p;
        uint64_t near = below(3) ? below(0x400000) : below(size[k] + 0x4000), a = base[k] + near, n = below(3) ? 1 + below(0x20000) : below(2) ? 0x1000 * (1 + below(64)) : below(0x300000);
        const void *who = below(8) ? (const void *)p : below(2) ? (const void *)&game->pools[below(count)] : NULL; uint64_t gen = nvn_sparse_gen();
        if (what < 6 + finalized && alive[k]) {
            RELEASE(o); at(o->vp); alive[k] = 0; if (below(2)) memset(p, 0xdb, sizeof *p);   // the game uses the memory for something else
        } else if (what < 6 + finalized || !alive[k]) {
            static const uint64_t sizes[] = {0x20000, 0x560000, 0x10000, 0x200000, 0x201000, 0x3000000, 0x8000000, 0x7800};
            uint64_t z = below(60) == 0 ? 0x1200000000ull : below(100) == 0 ? 0 : sizes[below(8)];
            *o = (pool_t){.magic = MAGIC('P', 'O', 'O', 'L'), .flags = below(2) ? 0x200 : 0x2a1, .size = z}; RESERVE(o);
            alive[k] = 1; base[k] = (uint64_t)(uintptr_t)o->mem; size[k] = z; at(o->mem); num(o->vp != NULL); num((uint64_t)o->vmode);
        } else if (what < 6 + finalized + maps) {
            request_t r[6]; int wanted = (int)below(7), whole = below(6) == 0;
            for (int j = 0; j < wanted; j++) {
                uint64_t unit = below(6) ? 0x10000 : below(10) ? 0x1000 : 0x100, len = unit * (below(40) ? 1 + below(24) : 0);
                r[j] = (request_t){.phys = below(6) ? &game->physical[below(below(30) ? 15 : 16)] : NULL, .size = len}; r[j].voff = (int64_t)(unit * below(below(5) ? 40 : 2000));
                r[j].poff = below(3) ? (int64_t)(unit * below(40)) : r[j].voff;
                if (whole) { r[j].voff = 0; r[j].size = o->size; r[j].poff = 0; } else if (below(150) == 0) r[j].voff = -r[j].voff; else if (below(150) == 0) r[j].poff = -r[j].poff;
            }
            int ok = h_nvnMemoryPoolMapVirtual(p, wanted, (const NVNmappingRequest *)r); num((uint64_t)ok); at(o->mem); num((uint64_t)o->vmode); num(o->vp != NULL); seen[0] += (uint64_t)ok;
        } else if (what < 50) { uint64_t ph = 0, run = nvn_sparse_run(a, below(20) ? n : 0, &ph); num(run); num(ph); seen[1] += run != 0; }
        else if (what < 54) {
            uint64_t from[OUT], to[OUT], ph[OUT]; int max = (int)below(OUT + 1), got = nvn_sparse_runs(from, to, ph, max); num((uint64_t)got);
            for (int j = 0; j < got; j++) { num(from[j]); num(to[j]); num(ph[j]); }
            seen[2] += (uint64_t)got;
        } else if (what < 64) {
            uint64_t len = n % sizeof copy, miss = nvn_sparse_copy(who, copy, a, len); num(miss); seen[3] += len - miss;
            uint64_t h = 0; for (uint64_t j = 0; j < len; j++) h = (h ^ copy[j]) * 0x100000001b3ull;
            num(h);
        } else if (what < 76) { uint64_t stamp = stamps[below(8)]; int r = nvn_sparse_since(who, a, n, below(8) ? gen - below(400) : ~0ull, stamp); num(r != 0); seen[4] += r != 0; }
        else if (what < 84) { int r = nvn_sparse_mapped(who, a, n); num((uint64_t)r); seen[5] += (uint64_t)r; num((uint64_t)nvn_sparse_any(who, a, n)); }
        else if (what < 90) { stamps[below(8)] = nvn_dirty_now(); nvn_sparse_protect(who, a, n); if (below(2)) prepare(storage + below(PHYSICAL * physical_size), below(0x4000)); }
        else { num((uint64_t)nvn_host_readable(below(2) ? a : a - below(0x4000), n)); num((uint64_t)nvn_host_readable(base[k] + size[k] + below(0x2000), n)); }
        num(nvn_sparse_gen()); num((uint64_t)nvn_sparse_has());
        if (i % LINE == 0) printf("%d %016llx\n", i, (unsigned long long)sum);
    }
    printf("MapVirtual took %llu, addresses with memory %llu, runs %llu, bytes copied %llu, changed %llu, mapped whole %llu\n", (unsigned long long)seen[0], (unsigned long long)seen[1],
           (unsigned long long)seen[2], (unsigned long long)seen[3], (unsigned long long)seen[4], (unsigned long long)seen[5]);
    return 0;
}
