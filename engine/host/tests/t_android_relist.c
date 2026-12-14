// A sampled view in another format of an image's texel size that its format list lacks (engine/gfx/vk_android/vka_relist.h; vka_tex.c img_relist, relist_step): the image
// is remade with the format in its list and the view is made, instead of reading as unbound for the life of an image made before the pair was learned. A 28x33x14
// R32G32_UINT 3D texture sampled as float (an R32G32_SFLOAT class twin) read as unbound ("has no view of shape 0x29") when its image was made at a new size first
#include <stdio.h>
#include "../../gfx/vk_android/vka_relist.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
enum { RGBA8 = 37, RGBA8_SRGB = 43, R32G32_UINT = 101, R32G32_SFLOAT = 103 };   // VkFormat values

int main(void) {
    // The image, made before the pair was learned: its own format only
    vkfl l = {0}; int img_a = 0, img_b = 0;
    // Before: the view of another format was strict and read as unbound. Now: the image is remade with it
    CHECK(vkrl_view_plan(&l, R32G32_UINT, R32G32_SFLOAT, 1, 1, 1) == VKRL_RELIST, "a compatible view format the list lacks was not a remake");
    // The remade image takes the new image's list whole (img_swap_in): the view is then made as asked
    vkfl remade = {.x = {R32G32_SFLOAT}, .nx = 1};
    CHECK(vkrl_view_plan(&remade, R32G32_UINT, R32G32_SFLOAT, 1, 1, 1) == VKRL_LISTED, "after the remake the view format was not listed");
    // Unchanged where nothing is asked: the own format and a listed one are views as before
    vkfl rt = {.alt = RGBA8_SRGB};
    CHECK(vkrl_view_plan(&rt, RGBA8, RGBA8, 0, 1, 1) == VKRL_LISTED && vkrl_view_plan(&rt, RGBA8, RGBA8_SRGB, 0, 1, 1) == VKRL_LISTED, "own or listed format changed");
    // Not remade: a pair of another texel size, an image that cannot be remade (level child, scaled, sparse ...), or a list that would not take it (table full)
    CHECK(vkrl_view_plan(&l, R32G32_UINT, RGBA8, 0, 1, 1) == VKRL_UNBOUND, "a pair of another texel size was remade");
    CHECK(vkrl_view_plan(&l, R32G32_UINT, R32G32_SFLOAT, 1, 0, 1) == VKRL_UNBOUND, "an image that cannot be remade was remade");
    CHECK(vkrl_view_plan(&l, R32G32_UINT, R32G32_SFLOAT, 1, 1, 0) == VKRL_UNBOUND, "a remake whose list would not take the format was tried");

    // Asked inside a pass: pending, then made at the next draw outside one
    vkrl t = {0};
    CHECK(vkrl_pending(&t, &img_a, 1) == 0, "pending with nothing noted");
    CHECK(vkrl_note(&t, &img_a, 1, R32G32_SFLOAT, 10) == 1 && t.npend == 1, "not noted");
    CHECK(vkrl_note(&t, &img_a, 1, R32G32_SFLOAT, 10) == 0 && t.npend == 1, "noted twice");
    CHECK(vkrl_pending(&t, &img_a, 1) == R32G32_SFLOAT, "the pending format was lost");
    CHECK(vkrl_pending(&t, &img_a, 2) == 0 && vkrl_pending(&t, &img_b, 1) == 0, "another image (or one made at a freed one's address) was pending");
    vkrl_tried(&t, &img_a, 1, R32G32_SFLOAT, 0, 11);
    CHECK(vkrl_pending(&t, &img_a, 1) == 0 && t.npend == 0, "still pending after the remake");
    CHECK(vkrl_note(&t, &img_a, 1, R32G32_SFLOAT, 12) == 0, "an image tried once with a format was noted again with it (a pass ended at every draw)");
    // Per format: a second format after a done remake gets its own remake, once
    CHECK(vkrl_note(&t, &img_a, 1, RGBA8_SRGB, 12) == 1 && t.npend == 1, "a second format of an image already remade was not noted");
    CHECK(vkrl_pending(&t, &img_a, 1) == RGBA8_SRGB, "the second format was not the one pending");
    vkrl_tried(&t, &img_a, 1, R32G32_SFLOAT, 0, 12);
    CHECK(vkrl_pending(&t, &img_a, 1) == RGBA8_SRGB && t.npend == 1, "a try of the first format ended the second's");
    vkrl_tried(&t, &img_a, 1, RGBA8_SRGB, 0, 13);
    CHECK(vkrl_pending(&t, &img_a, 1) == 0 && t.npend == 0 && vkrl_note(&t, &img_a, 1, RGBA8_SRGB, 13) == 0, "the second format not done once, or tried again");
    // Put off (held, a pass open): pending until VKRL_TRIES tries, then given up
    CHECK(vkrl_note(&t, &img_b, 7, R32G32_SFLOAT, 20) == 1, "the second image was not noted");
    for (int k = 1; k < VKRL_TRIES; k++) vkrl_tried(&t, &img_b, 7, R32G32_SFLOAT, 1, 20 + k);
    CHECK(vkrl_pending(&t, &img_b, 7) == R32G32_SFLOAT, "given up before %d tries", VKRL_TRIES);
    vkrl_tried(&t, &img_b, 7, R32G32_SFLOAT, 1, 30);
    CHECK(vkrl_pending(&t, &img_b, 7) == 0 && t.npend == 0, "never given up");
    // Full: done entries are reused, pending ones are not
    vkrl f = {0}; int imgs[VKRL_N + 2] = {0};
    for (int k = 0; k < VKRL_N; k++) CHECK(vkrl_note(&f, &imgs[k], k, R32G32_SFLOAT, 1) == 1, "entry %d not noted", k);
    CHECK(vkrl_note(&f, &imgs[VKRL_N], 99, R32G32_SFLOAT, 1) == 0, "a pending entry was overwritten");
    vkrl_tried(&f, &imgs[3], 3, R32G32_SFLOAT, 0, 1);
    CHECK(vkrl_note(&f, &imgs[VKRL_N], 99, R32G32_SFLOAT, 1) == 1 && f.npend == VKRL_N, "a done entry was not reused");

    // Freed images: the table full of pending entries for images then freed (unref_locked: vkrl_forget) still takes a new image's remake, and nothing is left pending
    vkrl g = {0}; int gone[VKRL_N] = {0}, live = 0;
    for (int k = 0; k < VKRL_N; k++) CHECK(vkrl_note(&g, &gone[k], 100 + k, R32G32_SFLOAT, 5) == 1, "freed-image entry %d not noted", k);
    CHECK(vkrl_note(&g, &live, 500, R32G32_SFLOAT, 5) == 0, "the table was not full");
    for (int k = 0; k < VKRL_N; k++) vkrl_forget(&g, &gone[k]);
    CHECK(g.npend == 0 && vkrl_pending(&g, &gone[0], 100) == 0, "a freed image's entry stayed pending (npend %d)", g.npend);
    CHECK(vkrl_note(&g, &live, 500, R32G32_SFLOAT, 6) == 1 && vkrl_pending(&g, &live, 500) == R32G32_SFLOAT && g.npend == 1, "a new image's remake was not taken after the frees");
    vkrl_tried(&g, &live, 500, R32G32_SFLOAT, 0, 6);
    CHECK(g.npend == 0, "the remake did not end the pending count");
    // A freed image's done entries go too, and one never freed is let go after VKRL_AGE frames untried (no draw came back for it)
    vkrl h = {0}; int old[VKRL_N] = {0}, nw = 0;
    vkrl_note(&h, &old[0], 1, R32G32_SFLOAT, 0); vkrl_tried(&h, &old[0], 1, R32G32_SFLOAT, 0, 0); vkrl_forget(&h, &old[0]);
    CHECK(!vkrl_find(&h, &old[0], 1, 0), "a freed image's done entry stayed");
    for (int k = 0; k < VKRL_N; k++) vkrl_note(&h, &old[k], 200 + k, R32G32_SFLOAT, 50);
    vkrl_tried(&h, &old[5], 205, R32G32_SFLOAT, 1, 50 + VKRL_AGE);   // (put off: tried later, so younger)
    vkrl_age(&h, 50 + VKRL_AGE);
    CHECK(h.npend == VKRL_N, "an entry let go before VKRL_AGE frames");
    vkrl_age(&h, 51 + VKRL_AGE);
    CHECK(h.npend == 1 && vkrl_pending(&h, &old[5], 205) == R32G32_SFLOAT, "untried entries not let go after VKRL_AGE frames, or a tried one let go (npend %d)", h.npend);
    CHECK(vkrl_note(&h, &nw, 900, R32G32_SFLOAT, 52 + VKRL_AGE) == 1 && h.npend == 2, "a new remake was not taken after the old ones aged out");
    CHECK(vkrl_note(&h, &old[0], 200, R32G32_SFLOAT, 52 + VKRL_AGE) == 1, "an aged-out image's remake was not noted again at its next view");
    printf("t_android_relist: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
