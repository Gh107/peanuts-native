// image families (crates/rt-memory/src/imgfam.rs, pn_memory.h; rt-vk-backend images.rs, imgmem_plan/allocator.rs vka_imem_bind_fam, DM_VK_IMG_FAMILY): which textures may share one
// allocation with their resolution variants, the live descriptions a family is sized by, and the allocations' lifetime.
// The model: Luigi's Mansion 3's dynamic resolution, one description per render size at the same pool offset, all live, the game drawing at one of them at a time.
// The replay gave each its own image memory (8,094 MiB of images at the opening bus cutscene on Turnip); here they take one allocation the size of the largest
#include <stdio.h>
#include <stdint.h>
#include "../../include/pn_memory.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

#define IMG_RT (0x4u | 0x8u)   // IMAGE | COMPRESSIBLE
#define POOL 0x7000000000ull
#define FMT_RGBA16F 0x2a

// The bytes an image of w x h takes (the driver's requirement, monotonic in the texels for one format)
static uint64_t req(uint32_t w, uint32_t h) { return (uint64_t)w * h * 8 + 4096; }
typedef struct { uint64_t pool; int64_t off; uint32_t format; } key;

// The replay's binding of one image (vka_imem_bind_fam's decision, pn_mem_if_bind_plan, then pn_mem_if_heap_add for a new allocation): the allocation's handle; *fresh when it
// was made. bind_ok 0: the driver refused the bind after the plan (pn_mem_if_bind_fail gives the reference back), 0 returned
static uint64_t g_next = 1;
static uint64_t bind_k(PnMemIfHeaps *t, const PnMemIfCensus *c, uint64_t pool, int64_t off, uint32_t fmt, uint32_t w, uint32_t h, int *fam, int *fresh, int bind_ok, int *plan) {
    uint32_t lw, lh; *fresh = 0; *plan = -1;
    *fam = pn_mem_if_family(c, pool, off, fmt, w, h, &lw, &lh);
    if (!*fam) return 0;   // its own memory
    key k = {pool, off, fmt}; uint64_t need = req(w, h), size; int i;
    *plan = pn_mem_if_bind_plan(t, (const uint8_t *)&k, sizeof k, need, req(lw, lh), &i, &size);
    if (*plan == PN_MEM_IF_FULL) return 0;
    if (*plan == PN_MEM_IF_JOIN) { uint64_t a = t->e[i].h; if (!bind_ok) { pn_mem_if_bind_fail(t, a); return 0; } return a; }
    if (!bind_ok) return 0;   // (a new allocation the bind refused: freed, never in the table)
    uint64_t h_ = g_next++; *fresh = 1;
    return pn_mem_if_heap_add(t, (const uint8_t *)&k, sizeof k, h_, size) >= 0 ? h_ : 0;
}
static uint64_t bind(PnMemIfHeaps *t, const PnMemIfCensus *c, uint64_t pool, int64_t off, uint32_t fmt, uint32_t w, uint32_t h, int *fam, int *fresh) {
    int plan; return bind_k(t, c, pool, off, fmt, w, h, fam, fresh, 1, &plan);
}

int main(void) {
    // the shape (nvn_mtl.m image_shape and image_texture's pool checks)
    CHECK(pn_mem_if_shape(1, IMG_RT, 1, 1, 1, 0, 0, 1, 0x1, 0), "a GPU-only single-level 2D render image: in");
    CHECK(pn_mem_if_shape(1, IMG_RT, 0, 0, 0, 0, 0, 1, 0x1 | 0x10, 0), "depth, levels and samples 0 count as 1; other pool flags beside CPU_NO_ACCESS: in");
    CHECK(!pn_mem_if_shape(1, IMG_RT, 1, 1, 1, 0, 0, 1, 0x0, 0), "a pool the CPU can write: out (its content may be the CPU's)");
    CHECK(!pn_mem_if_shape(1, IMG_RT, 1, 1, 1, 0, 0, 1, 0x1, 1), "a sparse pool: out");
    CHECK(!pn_mem_if_shape(1, IMG_RT, 1, 1, 1, 0, 0, 0, 0x1, 0), "no pool: out");
    CHECK(!pn_mem_if_shape(1, IMG_RT, 1, 2, 1, 0, 0, 1, 0x1, 0), "mipmapped: out");
    CHECK(!pn_mem_if_shape(1, IMG_RT, 1, 1, 4, 0, 0, 1, 0x1, 0), "multisampled: out");
    CHECK(!pn_mem_if_shape(5, IMG_RT, 1, 1, 1, 0, 0, 1, 0x1, 0) && !pn_mem_if_shape(1, IMG_RT, 4, 1, 1, 0, 0, 1, 0x1, 0), "a 2D array or a 3D texture: out");
    CHECK(!pn_mem_if_shape(1, 0x8, 1, 1, 1, 0, 0, 1, 0x1, 0) && !pn_mem_if_shape(1, IMG_RT | 0x1, 1, 1, 1, 0, 0, 1, 0x1, 0), "flags other than exactly IMAGE | COMPRESSIBLE: out");
    CHECK(!pn_mem_if_shape(1, IMG_RT, 1, 1, 1, 256, 0, 1, 0x1, 0) && !pn_mem_if_shape(1, IMG_RT, 1, 1, 1, 0, 1, 1, 0x1, 0), "a stride or a packaged layout: out");

    PnMemIfCensus *c = pn_mem_if_census_new(); PnMemIfHeaps t = {0};
    // a single description at an address: no family, its own memory as before
    { PnMemIfDesc d = {1, POOL, 0x100000, FMT_RGBA16F, 1920, 1080}; pn_mem_if_add(c, &d);
      uint32_t lw, lh; CHECK(!pn_mem_if_family(c, POOL, 0x100000, FMT_RGBA16F, 1920, 1080, &lw, &lh), "one description: no family");
      pn_mem_if_add(c, &d); CHECK(pn_mem_if_census_len(c) == 1, "initialized again: replaced, not added (%d)", pn_mem_if_census_len(c)); }

    // Luigi's Mansion 3: the render sizes the controller may pick, initialized at the same offset, all live
    static const uint32_t W[] = {1600, 1280, 1920, 1440, 1088}, H[] = {900, 720, 1080, 810, 612};
    const int64_t OFF = 0x2000000;
    for (int i = 0; i < 5; i++) { PnMemIfDesc d = {10 + (uint64_t)i, POOL, OFF, FMT_RGBA16F, W[i], H[i]}; CHECK(pn_mem_if_add(c, &d), "description %d recorded", i); }
    { uint32_t lw, lh; CHECK(pn_mem_if_family(c, POOL, OFF, FMT_RGBA16F, 1280, 720, &lw, &lh) && lw == 1920 && lh == 1080, "a family; its largest is 1920x1080 (%ux%u)", lw, lh); }
    // the first image used is a small one: the allocation is the largest description's size already
    int fam, fresh; uint64_t a = bind(&t, c, POOL, OFF, FMT_RGBA16F, 1280, 720, &fam, &fresh);
    CHECK(fam && fresh && a && t.n == 1 && t.e[0].size == req(1920, 1080), "the first image makes the allocation, sized %llu for 1920x1080 (%llu)", (unsigned long long)req(1920, 1080), (unsigned long long)t.e[0].size);
    uint64_t total_before = 0, total_after = t.bytes;
    for (int i = 0; i < 5; i++) { total_before += req(W[i], H[i]);
        uint64_t b = bind(&t, c, POOL, OFF, FMT_RGBA16F, W[i], H[i], &fam, &fresh);
        CHECK(fam && b == a && !fresh, "%ux%u: bound to the same allocation, not made", W[i], H[i]); }
    total_after = t.bytes;
    CHECK(t.n == 1 && t.e[0].refs == 6, "one allocation, six images (%d, %d)", t.n, t.e[0].refs);
    CHECK(total_after * 3 < total_before, "%.1f MiB for the family instead of %.1f MiB", total_after / 1048576.0, total_before / 1048576.0);

    // sharing stays within one pool, offset and format
    { PnMemIfDesc o1 = {30, POOL, OFF, FMT_RGBA16F + 1, 960, 540}, o2 = {31, POOL, OFF + 0x1000000, FMT_RGBA16F, 960, 540}, o3 = {32, POOL + 0x100000000ull, OFF, FMT_RGBA16F, 960, 540};
      pn_mem_if_add(c, &o1); pn_mem_if_add(c, &o2); pn_mem_if_add(c, &o3);
      uint32_t lw, lh;
      CHECK(!pn_mem_if_family(c, POOL, OFF, FMT_RGBA16F + 1, 960, 540, &lw, &lh), "another format at the offset: its own");
      CHECK(!pn_mem_if_family(c, POOL, OFF + 0x1000000, FMT_RGBA16F, 960, 540, &lw, &lh), "another offset: its own");
      CHECK(!pn_mem_if_family(c, POOL + 0x100000000ull, OFF, FMT_RGBA16F, 960, 540, &lw, &lh), "another pool: its own");
      PnMemIfDesc o4 = {33, POOL, OFF, FMT_RGBA16F, 960, 540}; pn_mem_if_add(c, &o4);
      CHECK(pn_mem_if_family(c, POOL, OFF, FMT_RGBA16F, 960, 540, &lw, &lh) && lw == 1920, "a new size at the family's address joins it (%u)", lw); }

    // a description declared later, larger than the allocation: an allocation of its own size; the old one stays with its images
    { PnMemIfDesc big = {40, POOL, OFF, FMT_RGBA16F, 2560, 1440}; pn_mem_if_add(c, &big);
      uint64_t b = bind(&t, c, POOL, OFF, FMT_RGBA16F, 2560, 1440, &fam, &fresh);
      CHECK(fam && fresh && b != a && t.n == 2, "larger than the allocation: a new one (%d allocations)", t.n);
      uint64_t s = bind(&t, c, POOL, OFF, FMT_RGBA16F, 1280, 720, &fam, &fresh);
      CHECK(s == a && !fresh, "a small image takes the smallest allocation that holds it");
      CHECK(pn_mem_if_heap_unref(&t, b, NULL) == 1 && t.n == 1, "the larger allocation's only image gone: freed"); }

    // finalized texture objects and pools
    pn_mem_if_del(c, 40);
    for (int i = 1; i < 5; i++) pn_mem_if_del(c, 10 + (uint64_t)i);
    { uint32_t lw, lh; CHECK(pn_mem_if_family(c, POOL, OFF, FMT_RGBA16F, 1600, 900, &lw, &lh) && lw == 1600 && lh == 900, "1600x900 and 960x540 left: still a family, largest 1600x900 (%ux%u)", lw, lh);
      pn_mem_if_del(c, 30); pn_mem_if_del(c, 31); pn_mem_if_del(c, 32);
      pn_mem_if_drop_pool(c, POOL);
      CHECK(pn_mem_if_census_len(c) == 0, "the pool finalized: its descriptions gone (%d left)", pn_mem_if_census_len(c)); }
    // the images go with their textures, the allocation with the last of them
    { int r = 0, last = -1; for (int k = 0; k < 7; k++) { r = pn_mem_if_heap_unref(&t, a, NULL); if (r == 1) last = k; }
      CHECK(last == 6 && t.n == 0 && t.bytes == 0, "freed with its seventh and last image (%d), nothing counted after", last);
      CHECK(pn_mem_if_heap_unref(&t, a, NULL) == -1, "given back again: not in the table"); }
    // a full table: the image keeps the allocation as its own
    { PnMemIfHeaps f = {0}; key k = {1, 2, 3}; int ok = 1; for (int i = 0; i < PN_MEM_IF_HEAPS_MAX; i++) ok &= pn_mem_if_heap_add(&f, (const uint8_t *)&k, sizeof k, 100 + (uint64_t)i, 4096) == i;
      CHECK(ok && pn_mem_if_heap_add(&f, (const uint8_t *)&k, sizeof k, 9999, 4096) == -1, "a full table refuses a new allocation");
      // the plan says so before anything is allocated (the image is bound as before), and still joins an allocation of the key that holds it
      int i; uint64_t size; key k2 = {1, 2, 4};
      CHECK(pn_mem_if_bind_plan(&f, (const uint8_t *)&k2, sizeof k2, 4096, 8192, &i, &size) == PN_MEM_IF_FULL && i == -1, "a full table: the plan is the image's own memory");
      CHECK(pn_mem_if_bind_plan(&f, (const uint8_t *)&k, sizeof k, 1024, 8192, &i, &size) == PN_MEM_IF_JOIN && i >= 0 && f.e[i].refs == 2, "a full table still joins an allocation that holds the image");
      uint8_t big[PN_MEM_IF_KEY_MAX + 1] = {0};
      PnMemIfHeaps e = {0}; CHECK(pn_mem_if_bind_plan(&e, big, sizeof big, 4096, 8192, &i, &size) == PN_MEM_IF_FULL && !e.n, "a key longer than the table's: the image's own memory"); }

    // the plan's reference counting (pn_mem_if_bind_plan takes the reference of a joined allocation, pn_mem_if_bind_fail gives it back when the driver refuses the bind)
    { PnMemIfCensus *c2 = pn_mem_if_census_new(); PnMemIfHeaps t2 = {0};
      PnMemIfDesc d1 = {50, POOL, 0x400000, FMT_RGBA16F, 1920, 1080}, d2 = {51, POOL, 0x400000, FMT_RGBA16F, 1280, 720}; pn_mem_if_add(c2, &d1); pn_mem_if_add(c2, &d2);
      int fam, fresh, plan;
      uint64_t a2 = bind_k(&t2, c2, POOL, 0x400000, FMT_RGBA16F, 1280, 720, &fam, &fresh, 1, &plan);
      CHECK(plan == PN_MEM_IF_NEW && fresh && t2.n == 1 && t2.e[0].refs == 1 && t2.e[0].size == req(1920, 1080), "the first image: a new allocation for the largest (%d, size %llu)", plan, (unsigned long long)t2.e[0].size);
      uint64_t b2 = bind_k(&t2, c2, POOL, 0x400000, FMT_RGBA16F, 1920, 1080, &fam, &fresh, 1, &plan);
      CHECK(plan == PN_MEM_IF_JOIN && b2 == a2 && t2.e[0].refs == 2, "the second image joins: its reference taken by the plan (%d refs)", t2.e[0].refs);
      uint64_t x = bind_k(&t2, c2, POOL, 0x400000, FMT_RGBA16F, 1920, 1080, &fam, &fresh, 0, &plan);
      CHECK(plan == PN_MEM_IF_JOIN && !x && t2.e[0].refs == 2, "a refused bind gives its reference back (%d refs)", t2.e[0].refs);
      // the two images that hold it go: freed with the second, not left with a reference nobody gives back
      CHECK(pn_mem_if_heap_unref(&t2, a2, NULL) == 0, "the first of two images gone: kept");
      CHECK(pn_mem_if_heap_unref(&t2, a2, NULL) == 1 && t2.n == 0 && t2.bytes == 0, "the second gone: freed (%d left)", t2.n);
      pn_mem_if_census_free(c2); }

    // the allocation's first use (pn_mem_if_heap_use): zeroed whole once, at the first use of any image, whichever made it; a later image keeps what the family drew
    { PnMemIfHeaps u = {0}; key k = {7, 8, 9};
      pn_mem_if_heap_add(&u, (const uint8_t *)&k, sizeof k, 77, req(1920, 1080)); u.e[0].refs = 3;
      // a joined image drawn before the image that made the allocation is first used: the zeroing is the joined image's, and the maker's later use clears nothing
      CHECK(pn_mem_if_heap_use(&u, 77, req(1280, 720), 1) == PN_MEM_IF_USE_ALL && u.e[0].cleared == req(1920, 1080), "the first use of any image zeroes the whole allocation");
      CHECK(pn_mem_if_heap_use(&u, 77, req(1920, 1080), 1) == PN_MEM_IF_USE_KEEP, "the maker's use after a joined image drew: nothing cleared (it would wipe the drawing)");
      CHECK(pn_mem_if_heap_use(&u, 77, req(1600, 900), 1) == PN_MEM_IF_USE_KEEP, "a later image: the family's bytes");
      CHECK(pn_mem_if_heap_use(&u, 78, req(1600, 900), 1) == PN_MEM_IF_USE_OWN, "not in the table: cleared over its own extent as before");
      // no buffer to zero the allocation through: an image reaching past the bytes cleared so far is cleared over its own extent, a smaller one is not
      pn_mem_if_heap_add(&u, (const uint8_t *)&k, sizeof k, 79, req(1920, 1080));
      CHECK(pn_mem_if_heap_use(&u, 79, req(1280, 720), 0) == PN_MEM_IF_USE_OWN && u.e[1].cleared == req(1280, 720), "without the buffer: the first image clears its own extent");
      CHECK(pn_mem_if_heap_use(&u, 79, req(1088, 612), 0) == PN_MEM_IF_USE_KEEP, "a smaller one reads cleared or drawn bytes: kept");
      CHECK(pn_mem_if_heap_use(&u, 79, req(1920, 1080), 0) == PN_MEM_IF_USE_OWN && u.e[1].cleared == req(1920, 1080), "a larger one reaches past them: cleared, and the bytes cleared grow");
      CHECK(pn_mem_if_heap_use(&u, 79, req(1600, 900), 0) == PN_MEM_IF_USE_KEEP, "then nothing below that is cleared again");
      uint64_t zb = 1; u.e[0].zb = 0x55; u.e[0].refs = 1;
      CHECK(pn_mem_if_heap_unref(&u, 77, &zb) == 1 && zb == 0x55, "the last image gone: the zeroing buffer is handed back with the allocation"); }
    pn_mem_if_census_free(c);
    if (fails) { printf("t_android_imgfam: %d FAILED\n", fails); return 1; }
    printf("t_android_imgfam: ok (shape, census, one allocation for a resolution family, separation, a larger late description, lifetime, the bind plan and its references, the first use)\n");
    return 0;
}
