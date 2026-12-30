// SPDX-License-Identifier: GPL-3.0-only
// engine/host/hle_uemalloc.c as it was in C, by igawa6, without its opening notes and its includes, and with two %p spelled out (glibc writes a null one as (nil), Android as 0x0): compare_ue_heap.c holds rt-horizon's ue_malloc/heap.rs to it.
#ifndef OLD_UE_HEAP_H
#define OLD_UE_HEAP_H
#define dm_ue_heap_owns old_heap_owns
#define dm_ue_heap_live old_heap_live
#define dm_ue_heap_why old_heap_why
#define dm_ue_malloc_install old_malloc_install
#define dm_ue_malloc_ue4_20 old_malloc_ue4_20

static plat_zone_t *g_zone;
static _Atomic int64_t g_used, g_peak;   // bytes in use (usable sizes) and their high-water mark, for the [mem] line (one per 256 MB of new peak)
static void used(int64_t d) {
    int64_t after = atomic_fetch_add(&g_used, d) + d, peak = atomic_load(&g_peak);
    while (after > peak && !atomic_compare_exchange_weak(&g_peak, &peak, after)) {}
    if (after > peak && after >> 28 != peak >> 28) LOG("[mem] Unreal heap (host malloc zone) up to %.2f GB in use", after / 1073741824.0);
}
static bool ue4_page_allocations;   // page alignment outside the small pools (UE 4.27, #236)
static uint32_t align_of(size_t n, uint32_t a) {
    // A page-aligned block of 64 KB or more gets 64 KB, the Switch's large-page granularity that Unreal's OS allocations come in there. Wwise's rpmalloc maps its spans
    // through FMemory::Malloc(size rounded up to 4 KB, 4096) and finds a span's header by masking a block to 64 KB, so 4 KB alignment read an unmapped page
    // (LEGO Horizon Adventures: SIGSEGV at main+0x515d3d0 setting the aligned-blocks flag, 1 s into the boot)
    if (a >= 4096 && a < 65536 && n >= 65536) return 65536;
    // UE4 Binned3 uses virtual pages outside its small pools. SDK workspaces can depend on this stronger alignment.
    if (ue4_page_allocations && (a > 16 || n > 128 * 1024) && a < 4096) return 4096;
    return a > 16 ? a : 16;
}
// The size asked of the platform's malloc for a 16-byte-aligned block. C requires malloc's alignment only for the types that fit in the size, and jemalloc (some Android
// builds use it instead of Scudo) keeps an 8-byte size class at 8-byte alignment; Unreal's FMemory promises 16 for every size, and PhysX's foundation allocator refuses a
// pointer that is not 16-aligned (returns null). Every size class from 16 up is a multiple of 16 in both allocators, so a size of at least 16 gets 16-aligned memory
static size_t malloc16_size(size_t n) { return n < 16 ? 16 : n; }   // #455
static void *alloc(size_t n, uint32_t a) {
    a = align_of(n, a);   // #236
    void *p = a == 16 ? plat_zone_malloc(g_zone, malloc16_size(n)) : plat_zone_memalign(g_zone, a, n ? n : 1);   // #455
    if (p) used((int64_t)plat_malloc_size(p));
    return p;
}
// DM_UE_FREE_CHECK=1 (diagnostic): a block freed or moved by realloc while it holds the source of a live MapMemory (a thread stack moved into the stack region) is logged with
// [RED]: UnmapMemory copies the stack back over the source, so a block freed before that is written after its reuse
static int free_check(void) { static int v = -1; if (v < 0) { const char *e = pn_env_get("DM_UE_FREE_CHECK"); v = e && *e == '1'; } return v; }
static void check_freed(void *p, const char *how) {
    if (!p || !free_check()) return;
    int dm_map_source_overlap(uint64_t addr, uint64_t size, uint64_t *s, uint64_t *n);   // hle_svc.c
    uint64_t s, n, sz = plat_malloc_size(p);
    if (dm_map_source_overlap((uint64_t)(uintptr_t)p, sz, &s, &n)) { static _Atomic int k; if (atomic_fetch_add(&k, 1) < 32)
        LOG("[RED] Unreal heap: block %p +%#llx %s while it holds the source of a live MapMemory (%#llx +%#llx): its UnmapMemory will copy a stack over it", p, (unsigned long long)sz, how, (unsigned long long)s, (unsigned long long)n); }
}
static void release(void *p) { if (p) { check_freed(p, "freed"); used(-(int64_t)plat_malloc_size(p)); plat_zone_free(g_zone, p); } }
static void *realloc_aligned(void *p, size_t n, uint32_t a) {
    if (!p) return alloc(n, a);
    if (!n) { release(p); return NULL; }
    size_t old = plat_malloc_size(p);
    if (free_check()) check_freed(p, "reallocated");
    a = align_of(n, a);   // #236
    if (a == 16) { void *q = plat_zone_realloc(g_zone, p, malloc16_size(n)); if (q) used((int64_t)plat_malloc_size(q) - (int64_t)old); return q; }   // #455
    if (!((uintptr_t)p & (a - 1)) && old >= n) return p;
    void *q = alloc(n, a); if (!q) return NULL;
    memcpy(q, p, old < n ? old : n); release(p); return q;
}

static void *m_Malloc(void *self, size_t n, uint32_t a) {
    (void)self; void *p = alloc(n, a);
    if (!p) die("Unreal heap: out of memory (%zu bytes, alignment %u, %.2f GB in use)", n, a, atomic_load(&g_used) / 1073741824.0);
    return p;
}
static void *m_TryMalloc(void *self, size_t n, uint32_t a) { (void)self; return alloc(n, a); }
static void *m_Realloc(void *self, void *p, size_t n, uint32_t a) {
    (void)self; void *q = realloc_aligned(p, n, a);
    if (!q && n) die("Unreal heap: out of memory in Realloc (%zu bytes, alignment %u, %.2f GB in use)", n, a, atomic_load(&g_used) / 1073741824.0);
    return q;
}
static void *m_TryRealloc(void *self, void *p, size_t n, uint32_t a) { (void)self; return realloc_aligned(p, n, a); }
static void m_Free(void *self, void *p) { (void)self; release(p); }
static size_t m_QuantizeSize(void *self, size_t n, uint32_t a) { (void)self; (void)a; return plat_malloc_good_size(n); }
static bool m_GetAllocationSize(void *self, void *p, size_t *out) { (void)self; if (!p) return false; *out = plat_malloc_size(p); return true; }
static void *m_Malloc32(void *self, uint32_t n, uint32_t a) { return m_Malloc(self, n, a); }
static void *m_Realloc32(void *self, void *p, uint32_t n, uint32_t a) { return m_Realloc(self, p, n, a); }
static uint32_t m_QuantizeSize32(void *self, uint32_t n, uint32_t a) { (void)self; (void)a; size_t q = plat_malloc_good_size(n); return q > UINT32_MAX ? n : (uint32_t)q; }
static bool m_GetAllocationSize32(void *self, void *p, uint32_t *out) { (void)self; if (!p) return false; *out = (uint32_t)plat_malloc_size(p); return true; }
static void m_Nothing(void *self) { (void)self; }   // Trim (its bool argument is ignored), the thread-local cache setup and teardown, DumpAllocatorStats
static void *g_vt_storage[2 + PN_UE_SLOTS];   // keep the Itanium offset-to-top and RTTI words before the address point
static void **const g_vt = g_vt_storage + 2;
static const char *g_what;

// Observation gate OBS_UE_MALLOC, on the cut constructor call: the object in the register the gate number's upper bits name (x0), before anything calls it
static _Atomic int g_taken;   // the host's allocator has Unreal's object: the gate fired, or a fixed-address row or cut put the vtable in before any guest code
static void obj_made(uint64_t *regs, int param) {
    *(void **)(uintptr_t)regs[param] = g_vt; atomic_store(&g_taken, 1);
    static int once; if (!once++) LOG("%s: Unreal's allocator (FMallocBinned3 at %#llx) runs on a host malloc zone", g_what, (unsigned long long)regs[param]);
    // Unreal Engine 5.8.1's constructor ends by setting GMalloc to the object and its fixed-location pointer to &GMalloc (ue_malloc.py self_stores, fixups UE_MALLOC_SELF /
    // UE_MALLOC_SELF_PTR); with the call cut the host makes both stores, so FMemory finds the object (Professor Layton and the New World of Steam: GMalloc stayed null and
    // the game thread read through it at main+0x1b2fb0). Mains that do not name them (every earlier engine: GCreateMalloc sets GMalloc) are left as they are
    for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "main") && g_mod[i].ue_malloc_self) {
        uint8_t *b = g_mod[i].base; void *obj = (void *)(uintptr_t)regs[param];
        *(void **)(b + g_mod[i].ue_malloc_self) = obj;
        uint64_t var = g_mod[i].ue_malloc_self_ptr ? *(uint64_t *)(b + g_mod[i].ue_malloc_self_ptr) : 0;   // the GOT slot holds the relocated address of the variable
        if (var) *(void **)(uintptr_t)var = b + g_mod[i].ue_malloc_self;
        static int once2; if (!once2++) LOG("%s: GMalloc (main+%#llx) set to the object%s, as the cut constructor would", g_what, (unsigned long long)g_mod[i].ue_malloc_self, var ? " and its fixed-location pointer to GMalloc" : "");
    }
}

// Whether [a, a + n) may be Unreal heap memory: with the host allocator installed, a range outside the guest block that the host has mapped readable and writable.
// Unreal allocates the stacks of the threads it creates with FMemory (OCTOPATH TRAVELER II's game thread: nnMain at main+0x544 mallocs it with 4 KB alignment; its
// FRunnableThreads take theirs from inside larger allocations, so a stack is not always a block start, and malloc has no cheap lookup from an interior pointer), and
// nn::os::CreateThread moves such a stack into the stack region with svcMapMemory, whose source must be backed memory (hle_svc.c map_source_backed): this heap lives
// outside the guest block, so the check refused it and the SDK aborted in MapAliasStack before the game started (the caller has already checked the guest block's own regions)
// The range may span several host mappings: Android's Scudo maps its heap in pieces that /proc/self/maps lists as separate entries (Orbitals' first thread stack, 16 KB at
// 0x6fd233f000, lay across 0x6fd2301000+0x40000 and the next entry), so each mapping from a on is taken in turn, all of them read-write and with no gap between them
int dm_ue_heap_owns(uint64_t a, uint64_t n) {
    if (!g_zone || !a || !n || n > UINT64_MAX - a) return 0;
    int dm_guest_as_contains(uintptr_t a);   // hle_svc.c
    if (dm_guest_as_contains((uintptr_t)a) || dm_guest_as_contains((uintptr_t)(a + n - 1))) return 0;   // inside the guest block: not this heap
    for (uint64_t cur = a, end = a + n; cur < end;) {
        uint64_t at = 0, sz = 0; int prot = 0;
        if (plat_mem_region(cur, &at, &sz, &prot) || at > cur || !sz || (prot & (PROT_READ | PROT_WRITE)) != (PROT_READ | PROT_WRITE)) return 0;
        cur = at + sz;
    }
    return 1;
}
// The game's Unreal heap is on the host: a companion's reads and writes of its objects are let through (crates/rt-companion/src/host/memory.rs is_allowed)
int dm_ue_heap_live(void) { return g_zone != NULL; }

// Why dm_ue_heap_owns refuses [a, a + n), in a sentence for MapMemory's refusal line (the host mapping the platform reports around a)
void dm_ue_heap_why(uint64_t a, uint64_t n, char *buf, size_t len) {
    int dm_guest_as_contains(uintptr_t a);   // hle_svc.c
    uint64_t at = 0, sz = 0; int prot = 0;
    if (!g_zone) snprintf(buf, len, "no host Unreal heap");
    else if (dm_guest_as_contains((uintptr_t)a) || dm_guest_as_contains((uintptr_t)(a + n - 1))) snprintf(buf, len, "inside the guest block");
    else {   // the first mapping of the walk dm_ue_heap_owns makes that does not hold
        uint64_t cur = a;
        while (cur < a + n && !plat_mem_region(cur, &at, &sz, &prot) && at <= cur && sz && (prot & (PROT_READ | PROT_WRITE)) == (PROT_READ | PROT_WRITE)) cur = at + sz;
        if (cur >= a + n) snprintf(buf, len, "host mappings cover it read-write");
        else if (plat_mem_region(cur, &at, &sz, &prot)) snprintf(buf, len, "no host mapping at or after %#llx", (unsigned long long)cur);
        else snprintf(buf, len, "at %#llx: host mapping %#llx+%#llx prot %d%s", (unsigned long long)cur, (unsigned long long)at, (unsigned long long)sz, prot,
                      at > cur ? " (starts after it: unmapped)" : " (not read-write)");
    }
}

// The host's vtable over the guest's (the trivial slots stay the guest's), and the zone behind it
static int g_layout = -1;   // the slot layout fill() installed (-1: none)
static void fill(const uint8_t *vtable, int L, const char *what) {
    g_layout = L;
    ue4_page_allocations = L == PN_UE4_27 || L == PN_UE4_20;   // #236 (BORDERLANDS 3 measures the same virtual-page allocator with its own vtable)
    static const PnUeFns wide = { m_Malloc, m_TryMalloc, m_Realloc, m_TryRealloc, m_Free, m_QuantizeSize, m_GetAllocationSize, m_Nothing };
    static const PnUeFns narrow = { m_Malloc32, NULL, m_Realloc32, NULL, m_Free, m_QuantizeSize32, m_GetAllocationSize32, m_Nothing };   // Unreal Engine 3, with no Try* slots
    pn_hz_ue_vtable(L, (const void *const *)vtable, &wide, &narrow, (const void **)g_vt);
    g_zone = plat_zone_create("guest Unreal heap"); g_what = what;
}

static PnUeMain segments(const module_t *m) { return (PnUeMain){ m->text_end, m->ro_off, m->data_off, m->size }; }

// the profile's ue_malloc row of this main build (DM_UE_MALLOC), installed when it parses, fits main and finds the allocator's cut there: 1; else 0, with a [RED] line for a row that is there
static int row_install(const module_t *m) {
    uint8_t *b = m->base;
    const char *spec = pn_env_get("DM_UE_MALLOC");
    if (!spec || !*spec) return 0;
    // what runs when the row is not taken: the rewriter's cut of UE3's GMalloc setup installs the host allocator next, else the game's own allocator stays
    const char *then = m->ue3_gmalloc_obj ? "the rewriter's ue3_gmalloc cut installs the host allocator instead" : "Unreal's own allocator runs";
    PnUeRow r;
    int n = pn_hz_ue_row(spec, m->build_id, &r);
    if (n < 0) { LOG("[RED] main %.8s: the profile's ue_malloc rows (DM_UE_MALLOC) are malformed: %s", m->build_id, then); return 0; }
    if (!n) { LOG("[RED] main %.8s: the profile's ue_malloc rows are for other main builds: %s", m->build_id, then); return 0; }
    const char *why = pn_hz_ue_row_misfit(r, segments(m));
    if (why) { LOG("[RED] main %.8s: the profile's ue_malloc row does not fit main (%s): %s", m->build_id, why, then); return 0; }
    if (*(uint32_t *)(b + r.cut) != r.cut_insn) { LOG("[RED] main %.8s: main is rewritten without the allocator cut at main+%#llx (its patches.tsv): %s", m->build_id, (unsigned long long)r.cut, then); return 0; }
    static char what[64]; snprintf(what, sizeof what, "main %.8s", m->build_id);
    fill(b + r.vtable, r.layout, what);
    *(void **)(b + r.obj) = g_vt; atomic_store(&g_taken, 1);
    LOG("%s: Unreal's allocator (main+%#llx, layout %s, the profile's ue_malloc row) runs on a host malloc zone", what, (unsigned long long)r.obj, pn_hz_ue_layout_name(r.layout));
    return 1;
}

// Called once the modules are loaded and relocated, before any guest code runs
void dm_ue_malloc_install(void) {
    for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "main")) {
        const module_t *m = &g_mod[i]; uint8_t *b = m->base;
        if (m->ue_malloc_vt) {   // found by the rewriter (ue_malloc.py)
            int L = pn_hz_ue_layout_at(m->ue_malloc_slot);
            if (L < 0) { LOG("[RED] main: Unreal's FMallocBinned3 has its name getter at slot %u, a layout the host does not know: Unreal's own allocator runs on cut code", m->ue_malloc_slot); return; }
            if (!gate_obs_present(OBS_UE_MALLOC)) { LOG("[RED] main: the fixups name Unreal's FMallocBinned3 but main has no allocator gate: the allocator would have no vtable"); return; }
            static char what[64]; snprintf(what, sizeof what, "main %.8s", m->build_id);
            // the rewriter verified this primary header. Preserve RTTI in the replacement.
            memcpy(g_vt_storage, b + m->ue_malloc_vt - 2 * sizeof g_vt[0], 2 * sizeof g_vt[0]);
            fill(b + m->ue_malloc_vt, L, what);
            gate_obs_set(OBS_UE_MALLOC, obj_made);
            return;
        }
        // a main without the name to find (Unreal Engine 3) has its profile's fixed-address row (game.tsv ue_malloc, build.gradle ueMallocOf → DM_UE_MALLOC), or the
        // rewriter's cut of its GMalloc setup (rule ue3_gmalloc: the fixups' UE3_GMALLOC_*), or both. The row comes first; a row that does not parse or fit main writes nothing
        if (row_install(m)) return;
        if (!m->ue3_gmalloc_obj) return;
        PnUeRow r;
        const char *why = pn_hz_ue_rule_row(m->ue3_gmalloc_obj, m->ue3_gmalloc_vt, m->ue3_gmalloc_cut, segments(m), &r);
        if (!why && *(uint32_t *)(b + r.cut) >> 26 != 0x05) why = "the word at its cut is not a b";
        if (why) { LOG("[RED] main %.8s: the rewriter cut UE3's GMalloc setup, but its fixups do not fit main (%s): the allocator has no vtable", m->build_id, why); return; }
        static char what[64]; snprintf(what, sizeof what, "main %.8s", m->build_id);
        fill(b + r.vtable, PN_UE3, what);
        *(void **)(b + r.obj) = g_vt; atomic_store(&g_taken, 1);
        LOG("%s: Unreal's allocator (main+%#llx, layout UE3, the rewriter's ue3_gmalloc cut at main+%#llx) runs on a host malloc zone", what, (unsigned long long)r.obj, (unsigned long long)r.cut);
        return;
    }
}

// whether the host allocator runs with the UE 4.20 layout (BORDERLANDS 3); set by host_preload before any guest code (crates/rt-nvn/src/cmd_memory.rs)
int dm_ue_malloc_ue4_20(void) { return g_layout == PN_UE4_20; }

// nn::os::SetMemoryAllocatorForThreadLocal(alloc, free): the pair the SDK takes the memory of thread-local storage from, which it calls at once for the main thread.
// Unreal Engine 5.8.1 (Professor Layton and the New World of Steam, main cfeb7d84: nninitStartup main+0x21c514, right after the constructor call the rewriter cuts) hands it a pair
// that calls FMallocBinned3's own allocate and free on the object directly (main+0x21c520 / +0x21c550, branching to +0x8fb60 / +0x905d0), not through the vtable the host replaced,
// so with the constructor cut they ran on pools that were never built (a null read at main+0x92214 at 0.37 s). The rewriter names that pair (ue_malloc.py tls_pair: both make the
// cut call's object; fixups UE_TLS_ALLOC / UE_TLS_FREE). When the SDK is handed exactly the named pair and the host's allocator has the object, it gets the host zone's pair instead:
// the same memory the vtable gives. Any other pair goes through unchanged (Unreal Engine 4.26 / 4.27's over another allocator, Unreal Engine 5's through the vtable, every other
// engine's). The SDK's own function does the rest
static void *tls_alloc(size_t n, size_t a) { return alloc(n, a > 16 && a <= 4096 ? (uint32_t)a : 16); }
static void tls_free(void *p, size_t n) { (void)n; release(p); }
HLE_FORCE("_ZN2nn2os32SetMemoryAllocatorForThreadLocalEPFPvmmEPFvS1_mE", "the thread-local allocator pair the rewriter names over a cut FMallocBinned3 (ue_malloc.py tls_pair); any other pair passes through",
          void, os_SetMemoryAllocatorForThreadLocal, void *(*a)(size_t, size_t), void (*f)(void *, size_t)) {
    static void (*real)(void *(*)(size_t, size_t), void (*)(void *, size_t));
    if (!real) real = (void (*)(void *(*)(size_t, size_t), void (*)(void *, size_t)))guest_sym("_ZN2nn2os32SetMemoryAllocatorForThreadLocalEPFPvmmEPFvS1_mE");
    const module_t *mm = NULL;
    for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "main")) mm = &g_mod[i];
    if (mm && mm->ue_tls_alloc && (uintptr_t)a == (uintptr_t)(mm->base + mm->ue_tls_alloc) && (uintptr_t)f == (uintptr_t)(mm->base + mm->ue_tls_free) && atomic_load(&g_taken) && g_zone) {
        static int once; if (!once++) LOG("%s: thread-local storage memory from the host zone, not the game's allocator pair (0x%llx / 0x%llx): Unreal's allocator runs on the host", g_what, (unsigned long long)(uintptr_t)a, (unsigned long long)(uintptr_t)f);
        a = tls_alloc; f = tls_free;
    } else { static int once; if (!once++) LOG("nn::os::SetMemoryAllocatorForThreadLocal: the game's own allocator pair (0x%llx / 0x%llx) passes through", (unsigned long long)(uintptr_t)a, (unsigned long long)(uintptr_t)f); }
    if (!real) die("nn::os::SetMemoryAllocatorForThreadLocal: no module defines it");
    real(a, f);
}

#undef dm_ue_heap_owns
#undef dm_ue_heap_live
#undef dm_ue_heap_why
#undef dm_ue_malloc_install
#undef dm_ue_malloc_ue4_20
#endif
