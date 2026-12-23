// nv::SetGraphicsAllocator reaches the SDK's own function only where the SDK's movie library allocates through the driver (android::HeapObject), with the game's callbacks
// nv::GetGraphicsMemoryInfo writes exactly the record its SDK defines: 0x20 bytes on SDK 10 and older, 0x40 from SDK 11 on (and when the version is unknown)
#include "../../gfx/hle_nv.c"
#include <assert.h>

static int sdk;
int dm_sdk_major(void) { return sdk; }

static int has_heapobject, own_calls;
static struct nv_allocator own_got;
static void own_set(nv_alloc_fn a, nv_free_fn f, nv_realloc_fn r, void *u) { own_calls++; own_got = (struct nv_allocator){a, f, r, u}; }
void *guest_sym(const char *name) {
    if (!strcmp(name, NV_SETALLOC)) return (void *)own_set;
    if (!strcmp(name, "_ZN7android10HeapObjectnwEm")) return has_heapobject ? (void *)own_set : NULL;
    return NULL;
}
static void *t_alloc(unsigned long n, unsigned long al, void *u) { (void)al; (void)u; return malloc(n); }
static void t_free(void *p, void *u) { (void)u; free(p); }
static void *t_realloc(void *p, unsigned long n, void *u) { (void)u; return realloc(p, n); }
static void check_allocator(void) {
    int user;
    h_nv_SetAlloc(t_alloc, t_free, t_realloc, &user);
    assert(own_calls == 0 && g_nv_alloc.alloc == t_alloc && g_nv_alloc.user == &user);
    has_heapobject = 1;
    h_nv_SetAlloc(t_alloc, t_free, t_realloc, &user);
    assert(own_calls == 1 && own_got.alloc == t_alloc && own_got.free == t_free && own_got.realloc == t_realloc && own_got.user == &user);
    assert(g_nv_alloc.alloc == t_alloc && g_nv_alloc.user == &user);
}

// The record between two guard words; after it, the old record again in an allocation of exactly its size, for AddressSanitizer
static void check(int major, uint64_t pool) {
    sdk = major;
    unsigned n = DM_SDK_OLD(major) ? 4 : 8;
    const uint64_t guard = UINT64_C(0xa5a5a5a5a5a5a5a5);
    struct { uint64_t before, out[8], after; } block;
    memset(&block, 0xa5, sizeof(block));
    h_nv_MemInfo(block.out);
    assert(block.before == guard && block.after == guard);
    for (unsigned i = 0; i < 8; i++) assert(block.out[i] == (i >= n ? guard : i == 0 || i == 2 ? pool : 0));
    uint64_t *exact = malloc(n * 8); assert(exact);
    h_nv_MemInfo(exact);
    free(exact);
}
int main(void) {
    static const int majors[] = {3, 10, 11, 20, 22, 0};
    unsigned char storage[4096];
    check_allocator();
    for (unsigned i = 0; i < sizeof(majors) / sizeof(majors[0]); i++) {
        check(majors[i], 0);
        h_nv_Init(storage, sizeof(storage));
        check(majors[i], sizeof(storage));
        h_nv_Fin();
        check(majors[i], 0);
    }
    puts("NV memory: the 0x20-byte record on SDK 10 and older, 0x40 bytes from SDK 11 on, pool figures in both; the allocator reaches the SDK's movie library");
    return 0;
}
