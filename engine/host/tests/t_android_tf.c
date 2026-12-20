// Check the Vulkan transform feedback ABI and validate the rewritten selftest shader.
// DM_VK_SPV_DIR=<folder of .spv vertex modules> also rewrites each of those to capture its lowest vec4 output and validates it
#include "../../gfx/vk_android/vka_tf.h"
#include "../../gfx/vk_android/vka_selftest_spv.h"
#include <dirent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int g_fail;
#define CHECK(c, ...) do { if (!(c)) { g_fail++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
static int have_val(void) { return system("spirv-val --version >/dev/null 2>&1") == 0; }
static int validate(const uint32_t *w, size_t n, const char *tag) {
    char path[256]; snprintf(path, sizeof path, "/tmp/t_tf_%d.spv", (int)getpid());
    FILE *f = fopen(path, "wb"); if (!f) return 0; fwrite(w, 4, n, f); fclose(f);
    char cmd[400]; snprintf(cmd, sizeof cmd, "spirv-val --target-env vulkan1.3 %s", path);
    int r = system(cmd); remove(path);
    if (r) printf("  spirv-val failed on %s\n", tag);
    return r == 0;
}
// Exercise the C ABI with the graphics selftest shader. rt-pso tests the layout and instructions.
static void t_rewrite(int val) {
    _Static_assert(sizeof(vka_tf_layout) == 268, "PNSWTF01 layout");
    vka_tf_layout L = {.stride = {12, 28}, .n = {1, 3}, .loc = {{0}, {0, 0, 5}}, .comp = {{3}, {4, 1, 2}}};
    size_t n = sizeof SPV_TRI_VERT / 4, on = 0; char err[256];
    uint32_t *o = pn_pso_xfb_alloc(SPV_TRI_VERT, n, &L, 16, &on, err, sizeof err);
    CHECK(o && on > n && !err[0], "selftest vertex shader not rewritten: %s", err);
    if (o && val) CHECK(validate(o, on, "selftest vertex with capture"), "valid SPIR-V");
    free(o);
    CHECK(!pn_pso_xfb_alloc(SPV_TRI_VERT, n, &L, 3, &on, err, sizeof err) && err[0], "location limit");
}
// Real modules: each vertex module of the folder captures its lowest float vec4 output as xyz, and all its vec4 outputs interleaved
static void t_dir(const char *dir, int val) {
    DIR *d = opendir(dir); if (!d) { printf("DM_VK_SPV_DIR %s: not a folder\n", dir); g_fail++; return; }
    int made = 0, refused = 0; struct dirent *e;
    while ((e = readdir(d))) {
        size_t l = strlen(e->d_name); if (l < 5 || strcmp(e->d_name + l - 4, ".spv")) continue;
        char p[1024]; snprintf(p, sizeof p, "%s/%s", dir, e->d_name);
        FILE *f = fopen(p, "rb"); if (!f) continue;
        fseek(f, 0, SEEK_END); long sz = ftell(f); fseek(f, 0, SEEK_SET);
        uint32_t *w = malloc((size_t)sz + 4); size_t n = fread(w, 4, (size_t)sz / 4, f); fclose(f);
        // (the module's outputs, found as the rewrite finds them)
        uint8_t locd[4096] = {0}; uint32_t fl = 0, v4 = 0, pv4[8] = {0}, np = 0, outs = 0;
        for (size_t i = 5; i < n && (w[i] >> 16); i += w[i] >> 16) {
            uint32_t op = w[i] & 0xffff, len = w[i] >> 16;
            if (len > n - i) break;
            if (op == 22 && len >= 3 && w[i + 2] == 32) fl = w[i + 1];
            if (len < 4) continue;
            if (op == 71 && w[i + 2] == 30 && w[i + 1] < 4096 && w[i + 3] < 32) locd[w[i + 1]] = (uint8_t)(w[i + 3] + 1);
            if (op == 23 && w[i + 2] == fl && w[i + 3] == 4) v4 = w[i + 1];
            if (op == 32 && w[i + 2] == 3 && w[i + 3] == v4 && np < 8) pv4[np++] = w[i + 1];
            if (op == 59 && w[i + 3] == 3 && w[i + 2] < 4096 && locd[w[i + 2]]) for (uint32_t k = 0; k < np; k++) if (pv4[k] == w[i + 1]) outs |= 1u << (locd[w[i + 2]] - 1);
            if (op == 54) break;
        }
        if (outs) {
            vka_tf_layout L = {0}; int first = __builtin_ctz(outs);
            L.stride[0] = 12; L.n[0] = 1; L.loc[0][0] = (uint8_t)first; L.comp[0][0] = 3;
            for (int b = 0; b < 32 && L.n[1] < 6; b++) if (outs >> b & 1) { L.loc[1][L.n[1]] = (uint8_t)b; L.comp[1][L.n[1]++] = 4; }
            L.stride[1] = (uint16_t)(16 * L.n[1]);
            size_t on = 0; char err[256]; uint32_t *o = pn_pso_xfb_alloc(w, n, &L, 32, &on, err, sizeof err);
            if (!o) { refused++; printf("  %s: refused: %s\n", e->d_name, err); }
            else { made++; if (val) CHECK(validate(o, on, e->d_name), "%s: valid SPIR-V", e->d_name); free(o); }
        }
        free(w);
    }
    closedir(d);
    printf("DM_VK_SPV_DIR: %d modules rewritten, %d refused\n", made, refused);
    CHECK(made > 0, "no module of the folder was rewritten");
}
int main(void) {
    int val = have_val();
    if (!val) printf("spirv-val not on the PATH: structure checks only\n");
    t_rewrite(val);
    const char *dir = getenv("DM_VK_SPV_DIR"); if (dir && *dir) t_dir(dir, val);
    if (g_fail) { printf("t_android_tf: %d FAILED\n", g_fail); return 1; }
    printf("t_android_tf: ok\n");
    return 0;
}
