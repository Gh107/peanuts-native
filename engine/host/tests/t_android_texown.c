// The owner of a texture serial (crates/rt-texture/src/texown.rs, pn_texture.h): a Finalize of a copy of a texture object ends nothing while the original still holds the texture, in either
// order of the two Finalizes; a re-Initialize of a copy leaves the original's texture; an original whose bytes the game overwrote (moved away) no longer holds it, so the
// copy's Finalize ends it; a serial no Initialize was seen for is ended at once
#include <stdio.h>
#include <string.h>
#include "../../include/pn_texture.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

typedef struct { uint32_t magic; uint64_t serial; } obj;   // the two fields of a texture object the check reads
#define TEX_MAGIC 0x00584554u
static int32_t holds(size_t a, uint64_t serial) { const obj *o = (const obj *)(uintptr_t)a; return o->magic == TEX_MAGIC && o->serial == serial; }
static void finalize(obj *o) { o->magic = 0; }

int main(void) {
    PnTexOwnMap *m = pn_tex_own_new();
    obj a = {TEX_MAGIC, 7}, b;

    // the copy finalized first: the original keeps its texture, and its own Finalize then ends it
    pn_tex_own_set(m, a.serial, (size_t)(uintptr_t)&a); b = a;
    CHECK(pn_tex_own_release(m, b.serial, (size_t)(uintptr_t)&b, holds) == 0, "a copy's Finalize ended the original's texture"); finalize(&b);
    CHECK(pn_tex_own_release(m, a.serial, (size_t)(uintptr_t)&a, holds) == 1, "the original's Finalize did not end its texture"); finalize(&a);
    CHECK(!pn_tex_own_get(m, a.serial), "the owner entry outlived the texture");

    // the original finalized first: its texture ends, and the copy's later Finalize has nothing left to keep
    a = (obj){TEX_MAGIC, 8}; pn_tex_own_set(m, a.serial, (size_t)(uintptr_t)&a); b = a;
    CHECK(pn_tex_own_release(m, a.serial, (size_t)(uintptr_t)&a, holds) == 1, "the original's Finalize did not end its texture"); finalize(&a);
    CHECK(pn_tex_own_release(m, b.serial, (size_t)(uintptr_t)&b, holds) == 1, "a copy's Finalize after the original's was kept");

    // a re-Initialize of a live copy (TextureInitialize releases what the object held first): the original's texture stays
    a = (obj){TEX_MAGIC, 9}; pn_tex_own_set(m, a.serial, (size_t)(uintptr_t)&a); b = a;
    CHECK(pn_tex_own_release(m, b.serial, (size_t)(uintptr_t)&b, holds) == 0, "re-initializing a copy ended the original's texture");
    b = (obj){TEX_MAGIC, 10}; pn_tex_own_set(m, b.serial, (size_t)(uintptr_t)&b);
    CHECK(pn_tex_own_release(m, 9, (size_t)(uintptr_t)&a, holds) == 1 && pn_tex_own_release(m, 10, (size_t)(uintptr_t)&b, holds) == 1, "the two textures did not end with their own objects");

    // the game moved the object and reused the old bytes: the old place no longer holds the texture, so the moved object's Finalize ends it
    a = (obj){TEX_MAGIC, 11}; pn_tex_own_set(m, a.serial, (size_t)(uintptr_t)&a); b = a; memset(&a, 0xA5, sizeof a);
    CHECK(pn_tex_own_release(m, b.serial, (size_t)(uintptr_t)&b, holds) == 1, "the Finalize of a moved texture object was kept");

    // a serial with no Initialize seen (an object the host made itself), and serial 0
    obj c = {TEX_MAGIC, 12};
    CHECK(pn_tex_own_release(m, c.serial, (size_t)(uintptr_t)&c, holds) == 1, "a texture with no owner entry was kept");
    CHECK(pn_tex_own_release(m, 0, (size_t)(uintptr_t)&c, holds) == 1, "serial 0 was kept");

    // many owners: a copy's Finalize of each keeps every original (the table grows)
    static obj many[300];
    for (int i = 0; i < 300; i++) { many[i] = (obj){TEX_MAGIC, 1000 + (uint64_t)i}; pn_tex_own_set(m, many[i].serial, (size_t)(uintptr_t)&many[i]); }
    int kept = 0; for (int i = 0; i < 300; i++) { obj cp = many[i]; kept += pn_tex_own_release(m, cp.serial, (size_t)(uintptr_t)&cp, holds) == 0; }
    CHECK(kept == 300, "%d of 300 originals kept through their copies' Finalize", kept);
    int ended = 0; for (int i = 0; i < 300; i++) ended += pn_tex_own_release(m, many[i].serial, (size_t)(uintptr_t)&many[i], holds) == 1;
    int left = 0; for (int i = 0; i < 300; i++) left += pn_tex_own_get(m, many[i].serial) != 0;
    CHECK(ended == 300 && left == 0, "%d of 300 ended by their own Finalize, %d entries left", ended, left);
    pn_tex_own_free(m);
    printf("t_android_texown: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
