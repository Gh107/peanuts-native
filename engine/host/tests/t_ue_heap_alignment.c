// the Unreal allocator's alignments through the vtable the host installs (crates/rt-horizon/src/ue_malloc/heap.rs, #236), and its take-over in the swforce table after section garbage collection
#include "../hle.h"
#include <assert.h>
static size_t g_align, g_size; static uint64_t g_image[0x600], g_block[2]; static void (*g_made)(uint64_t *regs, int param);
static void *zone_malloc(plat_zone_t *z, size_t n) { (void)z; g_align = 16; g_size = n; return g_block; }
static void *zone_memalign(plat_zone_t *z, size_t a, size_t n) { (void)z; g_align = a; g_size = n; return g_block; }
static size_t block_size(const void *p) { (void)p; return 16; }
static int gate_present(int id) { return id == OBS_UE_MALLOC; }
static void gate_set(int id, void (*fn)(uint64_t *regs, int param)) { assert(id == OBS_UE_MALLOC); g_made = fn; }
static const struct { unsigned getter; int malloc_slot; size_t n; uint32_t a; size_t align, asked; } k[] = {   // Unreal Engine 4.27 has its name getter at slot 19, 5 at slot 22
    {19, 3, 0xf000, 64, 4096, 0xf000}, {19, 3, 128 * 1024, 16, 16, 128 * 1024}, {19, 3, 128 * 1024 + 1, 0, 4096, 128 * 1024 + 1}, {19, 3, 64, 8192, 8192, 64}, {22, 6, 0xf000, 64, 64, 0xf000}, {22, 6, 128 * 1024 + 1, 0, 16, 128 * 1024 + 1},
    // page-aligned blocks of 64 KB and more get 64 KB in every layout (Wwise's rpmalloc spans, LEGO Horizon Adventures)
    {22, 6, 0x400000, 4096, 65536, 0x400000}, {22, 6, 0x10000, 4096, 65536, 0x10000}, {22, 6, 0x10000, 16384, 65536, 0x10000}, {22, 6, 0xf000, 4096, 4096, 0xf000}, {22, 6, 0x400000, 2048, 2048, 0x400000}, {22, 6, 0x400000, 131072, 131072, 0x400000}, {19, 3, 0x400000, 4096, 65536, 0x400000}, {19, 3, 0x400000, 0, 4096, 0x400000},
    // #455. A 16-aligned block below 16 bytes asks malloc for 16: jemalloc's 8-byte class is 8-aligned (PhysX refuses it, Tetris Effect: Connected, #455)
    {22, 6, 0, 16, 16, 16}, {22, 6, 1, 16, 16, 16}, {22, 6, 8, 16, 16, 16}, {22, 6, 16, 16, 16, 16}, {22, 6, 17, 16, 16, 17}, {22, 6, 4096, 16, 16, 4096}};
int main(void) {
    static const PnUeHost host = {.zone_create = plat_zone_create, .zone_malloc = zone_malloc, .zone_memalign = zone_memalign, .malloc_size = block_size, .gate_present = gate_present, .gate_set = gate_set, .gate = OBS_UE_MALLOC};
    unsigned long bytes = 0; int found = 0; const hle_force_ent *e = plat_table("swforce", &bytes);
    for (size_t i = 0; i < bytes / sizeof *e; i++) found += !strcmp(e[i].name, "_ZN2nn2os32SetMemoryAllocatorForThreadLocalEPFPvmmEPFvS1_mE") && e[i].fn && *e[i].why;
    assert(found == 1);
    for (size_t i = 0; i < sizeof k / sizeof *k; i++) {
        dm_ue_malloc_install(&(PnUeModule){.base = (uint8_t *)g_image, .build_id = "0", .vtable = 0x100, .slot = k[i].getter}, &host);
        uint64_t object = 0, regs[1] = {(uintptr_t)&object}; g_made(regs, 0);
        assert(((void *(*)(void *, size_t, uint32_t))((void **)(uintptr_t)object)[k[i].malloc_slot])(&object, k[i].n, k[i].a) == g_block && g_align == k[i].align && g_size == k[i].asked);
    } return 0; }
