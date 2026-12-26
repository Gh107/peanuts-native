// SPDX-License-Identifier: GPL-3.0-only
// The custom GPU driver's rules in Rust (src/custom_driver.rs, src/driver_env.rs, rt-gpu-hal's turnip_hints.rs) against the C they were (old_driver.h): made-up settings,
// meta.json files, system drivers and GPUs, the same answers and log lines. It also fails when a kind of case did not come. Built and run by tests/test_driver_old_c.py.
#include <limits.h>
#include <stdlib.h>   // before atoi is another name: glibc defines it inline
#include "pn_vk_backend.h"
// The old C's atoi read on past the bytes it had, into those of the read before, where digits ended the data; and C leaves a number too large for int
// open. Neither comes with a real version (four digits and a dot, all there when it is looked at). Here it ends with the data and at INT_MAX, as in Rust.
static const char *g_read_end;
static int atoi_most(const char *s) {
    long long v = 0;
    while (s < g_read_end && *s >= '0' && *s <= '9' && v <= INT_MAX) v = v * 10 + (*s++ - '0');
    return v > INT_MAX ? INT_MAX : (int)v;
}
#define atoi atoi_most
#include "old_driver.h"
#undef atoi
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) (rnd() % (n))
#define PICK(a) ((a)[R(sizeof(a) / sizeof *(a))])

static size_t join(char *to, size_t cap, const char *const *parts, size_t kinds, size_t most) {
    size_t n = 0;
    for (size_t i = R(most + 1); i--;) {
        const char *p = parts[R(kinds)]; size_t l = strlen(p);
        if (n + l + 1 > cap) break;
        memcpy(to + n, p, l); n += l;
    }
    to[n] = 0;
    return n;
}

static int new_place(const char *drv, const char *file, size_t size, PnVkbDriver *d) {
    PnVkbDriverKind kind = pn_vkb_driver_place(drv, d);
    if (kind == PnVkbDriverKind_System) return 0;
    if (kind == PnVkbDriverKind_NoPath) return -1;
    if (kind == PnVkbDriverKind_Folder && !pn_vkb_driver_library(file, size < 8191 ? size : 8191, d)) return -2;
    return 1;
}

static long places[4], shared, turnip;
static int place_same(void) {
    static const char *const path[] = {"/", "/", "/sdcard", "/storage", "/data/user/0", "drv", "Turnip 26.3", "(a7xx)", "\xc3\xa9", "vulkan.ad07xx.so", ".so", "vulkan.ad0", "system", "-_."};
    static const char *const json[] = {"\"libraryName\"", "\"libraryName\"", ":", ":", " ", "\"", "\"", "vulkan.ad07xx.so", "lib/", "{", "}", ",", "\"name\"", "\n", "libraryName", "x.so"};
    static char drv[2100], file[9000], dir[1024], name[256];
    static PnVkbDriver d;
    size_t n = join(drv, 200, path, sizeof path / sizeof *path, 6);
    if (!R(8)) {   // about as long as the folder's or the library's room
        size_t l = (R(2) ? 1000 : 230) + R(40);
        memmove(drv + l, drv, n + 1); memset(drv, 'd', l); if (R(2)) drv[0] = '/';
        if (R(2)) strcat(drv, R(2) ? "/a.so" : "z.so");
    }
    size_t size = join(file, 500, json, sizeof json / sizeof *json, 12);
    if (!R(3)) size = (size_t)snprintf(file, sizeof file, "{\"name\": \"x\", \"libraryName\"%s: \"%s\"}", R(2) ? " " : "", PICK(path));
    if (!R(16)) { size_t l = 200 + R(80); memset(file + 16, 'n', l); memcpy(file, "\"libraryName\": \"", 17); memcpy(file + 16 + l, "\"", 2); size = 17 + l; }
    if (!R(16)) { size_t l = 8100 + R(100); memmove(file + l, file, size + 1); memset(file, ' ', l); size += l; }   // about as long as what is read
    if (!R(16) && size) file[R(size)] = 0;
    int was = old_place(drv, file, size, dir, name), now = new_place(drv, file, size, &d);
    places[was < 0 ? 1 - was : was]++;
    if (was != now) { printf("DIFF: DM_VK_DRIVER=%s: %d %d\nmeta.json: %s\n", drv, was, now, file); return 1; }
    if (was != 1) return 0;
    char tag[96];
    old_tag(dir, name); pn_vkb_driver_tag(&d, tag, sizeof tag);
    int s = !strncmp(dir, "/sdcard/", 8) || !strncmp(dir, "/storage/", 9), t = !strncmp(name, "vulkan.ad0", 10);
    shared += s; turnip += t;
    if (strcmp(dir, d.dir) || strcmp(name, d.name) || strcmp(g_tag, tag) || s != d.shared || t != d.turnip) {
        printf("DIFF: DM_VK_DRIVER=%s:\n%s %s %s %d %d\n%s %s %s %d %d\n", drv, dir, name, g_tag, s, t, d.dir, d.name, tag, d.shared, d.turnip);
        return 1;
    }
    return 0;
}

static long hints[3];
static int hint_same(void) {
    static const char *const part[] = {"V@", "V@0863.21", "V@0676", "V@0700.", "V@0699.4", "V@0000.", "V", "@", "0", "7", "12", "x", ".", "V@12ab.6"};
    static const char *const gpu[] = {"Adreno740v2\n", "Adreno740", "Adreno740v2", "Adreno750v2\n", "Adreno74", "", "adreno740", "Adreno740 a name so long that the line for the log hardly has the room\n"};
    static char file[12000], buf[1 << 12]; char note[200];
    size_t n = R(9000);
    memset(file, '.', n); n += join(file + n, 200, part, sizeof part / sizeof *part, 8);
    const char *model = PICK(gpu);
    g_file = file; g_file_len = n; g_file_at = 0; g_file_step = R(2) ? sizeof buf : 1 + R(sizeof buf);
    old_ubwc_hint(model);
    g_file_at = 0;
    int v = 0; size_t keep = 0, got;   // adreno_system_version as it is now
    while (pn_vkb_ubwc_hint_needed(model) && !v && (got = old_read(buf + keep, sizeof buf - keep)) > 0) {
        size_t len = keep + got;
        v = pn_vkb_adreno_version(buf, len);
        keep = len < 8 ? len : 8; memmove(buf, buf + len - keep, keep);
    }
    const char *hint = pn_vkb_ubwc_hint(model, v, note, sizeof note);
    hints[!g_features ? 0 : g_features[strlen(g_features) - 1] == '1' ? 1 : 2]++;
    if (!hint != !g_features || (hint && strcmp(hint, g_features)) || strcmp(note, g_ubwc_note)) {
        printf("DIFF: %s\n      %s\n", g_ubwc_note, note);
        return 1;
    }
    return 0;
}

int main(void) {
    for (int i = 0; i < 2000000; i++) if (place_same()) return 1;
    for (int i = 0; i < 200000; i++) if (hint_same()) return 1;
    if (!places[0] || !places[1] || !places[2] || !places[3] || !shared || !turnip || !hints[0] || !hints[1] || !hints[2]) { printf("a kind of case never came\n"); return 1; }
    printf("PASS: old C and Rust agree on 2000000 settings (%ld the system's, %ld custom, %ld without a path, %ld without a library, %ld on shared storage, %ld Turnip)\n"
           "and 200000 hints (%ld none, %ld on, %ld off)\n", places[0], places[1], places[2], places[3], shared, turnip, hints[0], hints[1], hints[2]);
    return 0;
}
