// Texture follow (crates/rt-texture/src/texfollow.rs, engine/include/pn_texture.h): modes, keys, shape, range set, re-upload, and write-back invariance.
#include <stdio.h>
#include "../../gfx/nvn/include/nvn.h"
#include "../../include/pn_texture.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

typedef struct { uint64_t epoch; int dead; } own;   // an image as the callback sees it
static uint64_t ep(const void *o, void *ctx) { const own *w = o; return (o == ctx || w->dead) ? 0 : w->epoch; }

#define CP (NVN_MEMORY_POOL_FLAGS_CPU_CACHED | NVN_MEMORY_POOL_FLAGS_GPU_CACHED)

// An image as vka_tex.c keeps it, through the decisions that use the header: its first use (vka_tex_get / first_mode), a flush over it once it exists
// (gpb_tex_flushed), a CPU write the prepare re-uploads or declines (follow.rs follow_ends) and the block-linear write-back of a GPU write into it (tiled_wb_kind)
typedef struct { int track, tf, tf_key; } img_m;
// first use. base: the mode-0 decisions track it (data in the storage, a key in force: tex_dirty_upload's first use, tex_flush_upload's mark); first / mark: the rule's first-use
// track or its flush mark before the first use; key: the profile key the rule stands in for is set (mode 2)
static img_m first_use(int base, int first, int mark, int key) {
    img_m im = {0};
    im.track = base || first || mark;
    im.tf = pn_tex_tf_takes(im.track, base, first, mark);
    im.tf_key = im.tf && key;
    return im;
}
static void flushed(img_m *im, int mode, int key) {   // a flush over a texture with an image (no GPU content over it)
    if (pn_tex_tf_key(mode, key)) { im->track = 1; im->tf = 0; return; }   // gpb_tex_cpu_written: uploaded again, then followed through mode 0's path
    if (!pn_tex_tf_follow(mode, key)) return;                   // mode 0, no key: nothing
    if (pn_tex_tf_flush_takes(im->track)) im->tf = 1;
    if (im->tf && key) im->tf_key = 1;
    im->track = 1;
}
static void cpu_write_after_gpu_over(img_m *im, uint64_t gpu_over, uint64_t up) {   // the prepare: a GPU write over its storage, then the CPU's
    if (im->tf && !pn_tex_tf_reupload_ok(gpu_over, up)) { im->track = 0; im->tf = 0; }
}
static int wb(const img_m *im) { return pn_tex_tf_wb_tracked(im->track, im->tf, im->tf_key); }

int main(void) {
    // modes: unset / 0 off, 1 on with keys in force, 2 on with keys ignored; out-of-range values clamp
    CHECK(pn_tex_tf_mode(0) == 0 && pn_tex_tf_mode(-3) == 0 && pn_tex_tf_mode(1) == 1 && pn_tex_tf_mode(2) == 2 && pn_tex_tf_mode(7) == 2, "mode clamp");
    CHECK(pn_tex_tf_key(0, 1) && pn_tex_tf_key(1, 1) && !pn_tex_tf_key(2, 1) && !pn_tex_tf_key(0, 0), "a profile key is in force in modes 0 and 1 only");
    CHECK(!pn_tex_tf_follow(0, 0) && !pn_tex_tf_follow(0, 1), "mode 0: no follow, key or not");
    CHECK(pn_tex_tf_follow(1, 0) && !pn_tex_tf_follow(1, 1), "mode 1: follow where no key, the key's old path where one is set");
    CHECK(pn_tex_tf_follow(2, 0) && pn_tex_tf_follow(2, 1), "mode 2: follow everywhere");

    // first-use shape (dirty_first's conditions)
    CHECK(pn_tex_tf_first_shape(0, CP, 1, 0, 1, 0), "a sampled plain texture in a cached pool");
    CHECK(pn_tex_tf_first_shape(0, CP, 1, 0, 0, 1), "a copy source");
    CHECK(pn_tex_tf_first_shape(0, NVN_MEMORY_POOL_FLAGS_CPU_UNCACHED | NVN_MEMORY_POOL_FLAGS_GPU_CACHED | NVN_MEMORY_POOL_FLAGS_COMPRESSIBLE, 1, 0, 1, 0), "FFT's 0xa2 pool (pool COMPRESSIBLE is no texture flag)");
    CHECK(!pn_tex_tf_first_shape(0, CP, 1, 0, 0, 0), "a first use as a render target / copy destination");
    CHECK(!pn_tex_tf_first_shape(0, CP, 0, 0, 1, 0), "no pool");
    CHECK(!pn_tex_tf_first_shape(0, CP, 1, 1, 1, 0), "a packaged layout");
    CHECK(!pn_tex_tf_first_shape(NVN_TEXTURE_FLAGS_IMAGE, CP, 1, 0, 1, 0), "IMAGE");
    CHECK(!pn_tex_tf_first_shape(NVN_TEXTURE_FLAGS_COMPRESSIBLE, CP, 1, 0, 1, 0), "COMPRESSIBLE texture");
    CHECK(!pn_tex_tf_first_shape(NVN_TEXTURE_FLAGS_SPARSE, CP, 1, 0, 1, 0), "SPARSE");
    CHECK(!pn_tex_tf_first_shape(0, NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS, 1, 0, 1, 0), "CPU_NO_ACCESS pool");
    CHECK(!pn_tex_tf_first_shape(0, CP | NVN_MEMORY_POOL_FLAGS_VIRTUAL, 1, 0, 1, 0), "virtual pool");

    // the range set
    PnTexGwr *s = pn_tex_gwr_new();
    CHECK(s != NULL, "new");
    own a = {5, 0}, b = {9, 0}, c = {3, 0}, big = {2, 0};
    pn_tex_gwr_free(NULL);
    CHECK(pn_tex_gwr_max(NULL, 0, 100, ep, NULL) == 0, "null max");
    CHECK(!pn_tex_gwr_add(NULL, 1, 2, &a), "null add");
    CHECK(!pn_tex_gwr_drop(NULL, &a), "null drop");
    CHECK(pn_tex_gwr_len(NULL) == 0, "null len");
    CHECK(pn_tex_gwr_max(s, 0, 100, ep, NULL) == 0, "empty set");
    CHECK(!pn_tex_gwr_add(s, 10, 10, &a) && !pn_tex_gwr_add(s, 10, 20, NULL), "empty range / no owner refused");
    CHECK(pn_tex_gwr_add(s, 0x2000, 0x3000, &b) && pn_tex_gwr_add(s, 0x1000, 0x2000, &a) && pn_tex_gwr_add(s, 0x5000, 0x6000, &c), "adds");
    CHECK(pn_tex_gwr_len(s) == 3, "len 3");
    CHECK(pn_tex_gwr_max(s, 0x1800, 0x1900, ep, NULL) == 5, "inside a");
    CHECK(pn_tex_gwr_max(s, 0x1fff, 0x2001, ep, NULL) == 9, "across a and b: the newest");
    CHECK(pn_tex_gwr_max(s, 0x3000, 0x5000, ep, NULL) == 0, "the gap: ends touch, no overlap");
    CHECK(pn_tex_gwr_max(s, 0x0, 0x1000, ep, NULL) == 0, "ends at a's start");
    CHECK(pn_tex_gwr_max(s, 0x5fff, 0x7000, ep, NULL) == 3, "the last byte of c");
    CHECK(pn_tex_gwr_max(s, 0x1000, 0x6000, ep, &b) == 5, "the asker itself does not count");
    b.dead = 1; CHECK(pn_tex_gwr_max(s, 0x2000, 0x3000, ep, NULL) == 0, "a dead owner does not count"); b.dead = 0;
    // a long range starting far before the query is still found (maxlen bounds the scan back)
    CHECK(pn_tex_gwr_add(s, 0x100, 0x100000, &big), "long range");
    CHECK(pn_tex_gwr_max(s, 0x80000, 0x80010, ep, NULL) == 2, "inside the long range, past every short one");
    CHECK(pn_tex_gwr_max(s, 0x1800, 0x1801, ep, NULL) == 5, "a short newer range inside the long older one");
    // an owner moves (one entry per owner), and leaves
    CHECK(pn_tex_gwr_add(s, 0x9000, 0xa000, &a) && pn_tex_gwr_len(s) == 4, "a moved, still 4 entries");
    CHECK(pn_tex_gwr_max(s, 0x1800, 0x1801, ep, NULL) == 2, "a's old range gone (only the long range left there)");
    CHECK(pn_tex_gwr_max(s, 0x9800, 0x9801, ep, NULL) == 5, "a's new range");
    CHECK(pn_tex_gwr_drop(s, &big) && !pn_tex_gwr_drop(s, &big) && pn_tex_gwr_len(s) == 3, "drop once");
    CHECK(pn_tex_gwr_max(s, 0x80000, 0x80010, ep, NULL) == 0, "the long range gone");
    // many entries: order kept through growth
    own many[600];
    for (int i = 0; i < 600; i++) { many[i].epoch = 100 + (uint64_t)i; many[i].dead = 0; pn_tex_gwr_add(s, 0x1000000 + (uint64_t)(599 - i) * 0x100, 0x1000000 + (uint64_t)(599 - i) * 0x100 + 0x80, &many[i]); }
    CHECK(pn_tex_gwr_len(s) == 603, "600 more");
    CHECK(pn_tex_gwr_max(s, 0x1000000 + 10 * 0x100, 0x1000000 + 10 * 0x100 + 1, ep, NULL) == 100 + 589, "one of many");
    CHECK(pn_tex_gwr_max(s, 0x1000000 + 10 * 0x100 + 0x80, 0x1000000 + 11 * 0x100, ep, NULL) == 0, "between two of many");
    pn_tex_gwr_free(s);

    // the re-upload decision, as the prepare meets it
    uint64_t epoch = 0, up;
    up = epoch;                                   // uploaded at epoch 0
    CHECK(pn_tex_tf_reupload_ok(0, up), "no GPU image over the storage: upload");
    uint64_t g_before = ++epoch; up = epoch;      // a GPU write over it, then the upload
    CHECK(pn_tex_tf_reupload_ok(g_before, up), "a GPU write before the last upload: upload");
    uint64_t g_after = ++epoch;                   // a GPU write over it after the upload, then a CPU write
    CHECK(!pn_tex_tf_reupload_ok(g_after, up), "a GPU write after the last upload: declined");

    // Block-linear write-back of GPU-rendered mips stays identical in every mode (BotW 96x96 RT flushed before first use: no write-back added).
    for (int mode = 0; mode <= 2; mode++) {
        // no profile key: flushed before its first use, first used as a render target (the rule's flush mark; mode 0: a zero image)
        img_m rt = first_use(0, 0, pn_tex_tf_follow(mode, 0), 0);
        CHECK(rt.track == (mode > 0), "mode %d: the rule's flush mark tracks the render target only with follow on", mode);
        CHECK(!wb(&rt), "mode %d: a render target the rule alone tracks is not written back (mode 0: untracked, no write-back)", mode);
        // no profile key: empty at its first sample, tracked by the rule's first-use path, rendered into later
        img_m ef = first_use(0, mode > 0, 0, 0);
        CHECK(ef.tf == (mode > 0) && !wb(&ef), "mode %d: an empty first sample the rule follows is not written back", mode);
        // no profile key: tracked by mode 0's own decisions, flushed after first use, GPU write then CPU write: keeps write-back
        img_m bt = first_use(1, 0, 0, 0);
        flushed(&bt, mode, 0);
        CHECK(!bt.tf, "mode %d: the flush does not make an image mode 0 tracks a follower of the rule", mode);
        cpu_write_after_gpu_over(&bt, 5, 3);
        CHECK(bt.track && wb(&bt), "mode %d: an image mode 0 tracks keeps its tracking and its write-back", mode);
        // tex_flush_upload set (TotK): flushed before first use as RT; key never stops following so write-back stays in every mode
        img_m kt = first_use(pn_tex_tf_key(mode, 1), 0, pn_tex_tf_follow(mode, 1), 1);
        cpu_write_after_gpu_over(&kt, 5, 3);
        CHECK(wb(&kt), "mode %d: a render target tex_flush_upload tracks is written back, the rule standing in for the key or not", mode);
        // tex_flush_upload set, tex_dirty_upload not: empty at first sample, flushed later, then rendered into: written back in every mode
        img_m fk = first_use(0, mode > 0, 0, 0);
        flushed(&fk, mode, 1);
        cpu_write_after_gpu_over(&fk, 5, 3);
        CHECK(wb(&fk), "mode %d: a texture tex_flush_upload marked after its first use is written back, as mode 0 with the key", mode);
    }

    printf("t_android_texfollow: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
