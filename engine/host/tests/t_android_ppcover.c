// the pixel-input cover pairs (crates/rt-pso/src/ppcover.rs)
// The preparing step's pairs without the pixel-input cover pairs (pn_pso_ppcover_*)
#include <stdio.h>
#include "../../include/pn_pso.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static void put(uint8_t *pd, size_t row, uint64_t v, uint64_t p) { for (int b = 0; b < 8; b++) { pd[16 * row + b] = (uint8_t)(v >> (56 - 8 * b)); pd[16 * row + 8 + b] = (uint8_t)(p >> (56 - 8 * b)); } }
static int has(const uint8_t *pd, size_t rows, uint64_t v, uint64_t p) { for (size_t i = 0; i < rows; i++) if (pn_pso_ppcover_key(pd, i, 0) == v && pn_pso_ppcover_key(pd, i, 1) == p) return 1; return 0; }

int main(void) {
    static uint8_t pd[16 * 4096]; size_t nc = 9, n;
    // a cover-only list (Yoshi's Crafted World's shape): 500 vertex shaders x 1 cover pixel shader: every row goes
    for (size_t i = 0; i < 500; i++) put(pd, i, 0x1000 + i, 0xC0FE);
    n = pn_pso_ppcover_drop_cover(pd, 500, &nc); CHECK(n == 0 && nc == 1, "cover only: %zu kept, %zu covers", n, nc);
    // two cover pixel shaders (13 Sentinels' greedy cover of two)
    for (size_t i = 0; i < 300; i++) { put(pd, 2 * i, 0x1000 + i, 0xC0FE); put(pd, 2 * i + 1, 0x1000 + i, 0xC0FF); }
    n = pn_pso_ppcover_drop_cover(pd, 600, &nc); CHECK(n == 0 && nc == 2, "two covers: %zu kept, %zu covers", n, nc);
    // a mixed list (pso_pairs.tsv's BAHS variations + a Unity pass cover): 200 real pairs over 40 pixel shaders, 400 single-stage vertex shaders x 1 cover;
    // vertex shader 0x2000 has a real pair AND a cover row: it keeps both
    size_t r = 0;
    for (size_t i = 0; i < 200; i++) put(pd, r++, 0x2000 + i, 0x9000 + i % 40);
    for (size_t i = 0; i < 400; i++) put(pd, r++, 0x5000 + i, 0xC0FE);
    put(pd, r++, 0x2000, 0xC0FE);
    n = pn_pso_ppcover_drop_cover(pd, r, &nc);
    CHECK(nc == 1 && n == 201, "mixed: %zu kept of %zu, %zu covers", n, r, nc);
    CHECK(has(pd, n, 0x2000, 0x9000) && has(pd, n, 0x2000, 0xC0FE) && has(pd, n, 0x20c7, 0x9000 + 199 % 40) && !has(pd, n, 0x5000, 0xC0FE), "mixed: the real pairs and the shared vertex shader's cover row kept, in order");
    CHECK(pn_pso_ppcover_key(pd, 0, 0) == 0x2000 && pn_pso_ppcover_key(pd, 1, 0) == 0x2001, "order kept");
    // a real list whose pixel shaders are each shared by fewer than the threshold: nothing goes
    for (size_t i = 0; i < 1000; i++) put(pd, i, 0x3000 + i, 0x7000 + i % 50);   // (20 vertex shaders a pixel shader; threshold max(64, 125))
    n = pn_pso_ppcover_drop_cover(pd, 1000, &nc); CHECK(n == 1000 && nc == 0, "real list: %zu kept, %zu covers", n, nc);
    // under 64 rows: unchanged
    for (size_t i = 0; i < 63; i++) put(pd, i, 0x4000 + i, 0xC0FE);
    n = pn_pso_ppcover_drop_cover(pd, 63, &nc); CHECK(n == 63 && nc == 0, "short list kept");
    n = pn_pso_ppcover_drop_cover(NULL, 100, &nc); CHECK(n == 100 && nc == 0, "no list");
    // a key of zero still counts (0 marks a free slot inside)
    for (size_t i = 0; i < 100; i++) put(pd, i, i, 0);
    n = pn_pso_ppcover_drop_cover(pd, 100, &nc); CHECK(n == 0 && nc == 1, "zero keys: %zu kept, %zu covers", n, nc);
    printf(fails ? "t_android_ppcover: %d failure(s)\n" : "t_android_ppcover: ok\n", fails);
    return fails != 0;
}
