// The game: command buffers that get command memory, record lists into it, copy and call them, in a random order that is the same in every run. The arguments: a
// seed, how many command buffers, how many steps, the most bytes of a record, how the callback answers (0 none, 1 as asked, 2 all kinds), DM_NVN_CMDSTAT,
// DM_NVN_CBLOG (- for unset), whether the host allocator is UE 4.20's
enum { MOST = 64, LISTS = 256, LINE = 4000 };
static uint64_t random_state;
static uint64_t below(uint64_t n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (random_state >> 11) % n;
}
static struct { NVNmemoryPool pool, empty; NVNcommandBuffer commands[MOST]; } *game;
static uint64_t ring, lists[LISTS], ended, seen[6];
static int answers;
static const pool_t *pool(void) { return (const pool_t *)&game->pool; }
static uint64_t guest(size_t n) { if (ring + n > GUEST_SIZE - 0x1000) ring = 0; uint64_t off = ring; ring += (n + 63) & ~(size_t)63; return off; }   // round and round: old lists' bytes are given out again
static void state(const cmd_t *o) { at(o->cur); at(o->end); at(o->begin); num(o->used); num(o->mem_size); num(o->recording); }
static void out_of_memory(NVNcommandBuffer *c, NVNcommandBufferMemoryEvent event, size_t need, void *data) {
    num(2); num((uint64_t)event); num(need); num((uint64_t)(uintptr_t)data); seen[0]++;
    int kind = answers == 1 ? 1 : (int)below(8);
    if (kind == 0) return;
    if (kind == 2) { h_nvnCommandBufferAddCommandMemory(c, &game->pool, (ptrdiff_t)guest(256), 256); return; }   // often too little
    if (kind == 3) { h_nvnCommandBufferAddCommandMemory(c, NULL, 0, below(3) ? 0 : 512); return; }
    if (kind == 4) {   // a null call: the hook answers only a branch to 0 from the callback itself
        ucontext_t uc; memset(&uc, 0, sizeof uc); fault_lr = (uint64_t)(uintptr_t)out_of_memory + 8;
        num((uint64_t)fault_hook((void *)8, 0, &uc)); num((uint64_t)fault_hook(NULL, 1, &uc)); fault_lr += 0x200; num((uint64_t)fault_hook(NULL, 0, &uc)); fault_lr -= 0x200;
        num((uint64_t)fault_hook(NULL, 0, &uc)); num(PLAT_UC_PC(&uc) == fault_lr); return;
    }
    if (kind == 5) h_nvnCommandBufferAddCommandMemory(c, &game->pool, (ptrdiff_t)guest(64), 64);
    size_t n = need + 64 + below(4096); h_nvnCommandBufferAddCommandMemory(c, &game->pool, (ptrdiff_t)guest(n), n);
}
static void hash_list(uint64_t handle) {   // the records of a list, across its JUMPs, as long as the game has not given its bytes out again
    const uint8_t *s = (const uint8_t *)(uintptr_t)handle;
    for (int n = 0; s && n < 4000; n++) {
        op_hdr h; memcpy(&h, s, sizeof h); num(h.op); num(h.size);
        if (h.op == OP_END) { seen[1]++; return; }
        if (h.op == OP_JUMP) { memcpy(&s, s + 8, 8); at(s); continue; }
        if (h.size < 8 || h.size > 0x100000 || (h.size & 7) || h.op >= OP_COUNT_) return;
        for (uint32_t i = 8; i < h.size; i += 8) { uint64_t w; memcpy(&w, s + i, 8); num(w); }
        s += h.size;
    }
}
#ifdef NEW
static int counted(PnNvnRecSwitch which) { return which == PnNvnRecSwitch_Counted && cs_on(); }
#endif
static void finish(void) {
    printf("ended at step %llu, sum %016llx\n", (unsigned long long)steps, (unsigned long long)sum);
    printf("callbacks %llu, lists read %llu, records %llu, copies %llu, grants from an empty pool %llu; lent %llu KB\n", (unsigned long long)seen[0], (unsigned long long)seen[1], (unsigned long long)seen[2],
           (unsigned long long)seen[3], (unsigned long long)seen[4], (unsigned long long)lent_bytes >> 10);
}

int main(int argc, char **argv) {
    if (argc < 9) return 1;
    random_state = (uint64_t)atoi(argv[1]) * 0x9e3779b97f4a7c15ull; unsigned count = (unsigned)atoi(argv[2]), total = (unsigned)atoi(argv[3]), largest = (unsigned)atoi(argv[4]);
    answers = atoi(argv[5]); stat_env = strcmp(argv[6], "-") ? argv[6] : NULL; log_env = strcmp(argv[7], "-") ? argv[7] : NULL; ue4_20 = atoi(argv[8]);
    int flags = MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE | MAP_NORESERVE;
    uint8_t *memory = mmap((void *)GUEST, GUEST_SIZE, PROT_READ | PROT_WRITE, flags, -1, 0); game = mmap((void *)GAME, sizeof *game, PROT_READ | PROT_WRITE, flags, -1, 0);
    if (memory != (void *)GUEST || game != (void *)GAME || count > MOST || mmap((void *)LENT, 2ull << 30, PROT_READ | PROT_WRITE, flags, -1, 0) != (void *)LENT) return 1;
    *(pool_t *)&game->pool = (pool_t){.magic = MAGIC('P', 'O', 'O', 'L'), .mem = memory, .size = GUEST_SIZE}; *(pool_t *)&game->empty = (pool_t){.magic = MAGIC('P', 'O', 'O', 'L')};
#ifdef NEW
    static const PnNvnRecHost host = {RUST_NONE, .room = cmd_room, .unmapped = dm_guest_unmapped, .switch_ = counted}; pn_nvn_rec_setup(&host);
#endif
    for (unsigned i = 0; i < count; i++) h_nvnCommandBufferInitialize(&game->commands[i], NULL);
    for (steps = 1; steps <= total; steps++) {
        NVNcommandBuffer *c = &game->commands[below(count)]; cmd_t *o = CB(c); unsigned what = (unsigned)below(100);
        if (what < 3 && !o->recording) { h_nvnCommandBufferInitialize(c, NULL); h_nvnCommandBufferSetMemoryCallback(c, answers ? out_of_memory : NULL); h_nvnCommandBufferSetMemoryCallbackData(c, (void *)0x77); }
        else if (what < 11) {
            size_t n = below(6) ? 64 + below(16384) : below(80); int kind = (int)below(12);
            if (kind == 0) h_nvnCommandBufferAddCommandMemory(c, &game->empty, 0, n);
            else if (kind < 5 && !o->recording) { seen[4]++; h_nvnCommandBufferAddCommandMemory(c, NULL, 0, below(4) ? 1 + below(4096) : below(8192)); }
            else { ptrdiff_t off = (ptrdiff_t)guest(n) + (ptrdiff_t)(below(4) ? 0 : below(8)); h_nvnCommandBufferAddCommandMemory(c, &game->pool, off, n); }
        } else if (what < 24) { if (!o->recording || below(200) == 0) h_nvnCommandBufferBeginRecording(c); }
        else if (what < 36) { if (o->recording) { uint64_t h = h_nvnCommandBufferEndRecording(c); num(h); lists[ended++ % LISTS] = h; hash_list(h); } }
        else if (what < 40) { if (o->recording && ended) { NVNcommandHandle h[2]; h[0] = lists[below(LISTS)]; h[1] = below(30) ? lists[below(LISTS)] : GUEST + GUEST_SIZE - 0x800; seen[3]++; h_nvnCommandBufferCopyCommands(c, 1 + (int)below(2), h); } }
        else if (what < 43) { if (o->recording) { NVNcommandHandle h[3]; for (int i = 0; i < 3; i++) h[i] = lists[below(LISTS)]; h_nvnCommandBufferCallCommands(c, 1 + (int)below(3), h); } }
        else if (what < 45) h_nvnCommandBufferSetCommandMemoryCallbackEnabled(c, (uint32_t)below(3) + 0x100);
        else if (what < 46) h_nvnCommandBufferAddControlMemory(c, NULL, 1 + below(4096));
        else if (what < 49) { frame += 1 + (below(20) == 0 ? 300 : 0); cs_dump(); }
        else if (o->recording) for (int i = 1 + (int)below(12); i > 0; i--) {
            uint32_t size = below(400) == 0 ? (uint32_t)below(300000) + 8 : 8 + (uint32_t)below(largest); static uint64_t data[300000 / 8 + 2];
            for (uint32_t k = 0; k <= size / 8; k++) data[k] = steps * 0x9e3779b97f4a7c15ull + k;
            h_nvnCommandBufferUpdateUniformBuffer(c, 0x7000000000ull, 0, (ptrdiff_t)size, size & ~7u, data); seen[2]++;
        }
        state(o); num(h_nvnCommandBufferGetCommandMemoryUsed(c)); num(h_nvnCommandBufferGetCommandMemoryFree(c)); num(h_nvnCommandBufferGetCommandMemorySize(c)); num((uint64_t)h_nvnCommandBufferIsRecording(c));
        num(h_nvnCommandBufferGetControlMemorySize(c) + h_nvnCommandBufferGetControlMemoryFree(c) + h_nvnCommandBufferGetControlMemoryUsed(c));
        if (steps % LINE == 0) printf("%llu %016llx\n", (unsigned long long)steps, (unsigned long long)sum);
    }
    finish(); return 0;
}
