// SPDX-License-Identifier: GPL-3.0-only
// The custom GPU driver's rules as engine/gfx/vk_android/vka_driver.c had them before custom_driver.rs and rt-gpu-hal's turnip_hints.rs, for compare_driver.c.
// Unchanged but for the files and the environment: meta.json, the system driver, the GPU's name and DM_VK_DRIVER are arguments, FD_DEV_FEATURES is g_features.
#include <ctype.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static char g_tag[96], g_ubwc_note[200];
static const char *g_features;

static int meta_library(const char *file, size_t size, char *out, size_t cap) {
    char buf[8192]; size_t n = size < sizeof buf - 1 ? size : sizeof buf - 1; memcpy(buf, file, n); buf[n] = 0;
    char *k = strstr(buf, "\"libraryName\""); if (!k) return 0;
    char *c = strchr(k + 13, ':'); if (!c) return 0;
    char *q = strchr(c, '"'); if (!q) return 0;
    char *e = strchr(q + 1, '"'); if (!e || (size_t)(e - q - 1) >= cap || e == q + 1) return 0;
    memcpy(out, q + 1, (size_t)(e - q - 1)); out[e - q - 1] = 0;
    return !strchr(out, '/');
}

static void set_tag(const char *s) {
    size_t n = 0;
    for (; *s && n + 1 < sizeof g_tag; s++) g_tag[n++] = isalnum((unsigned char)*s) || *s == '-' || *s == '_' || *s == '.' ? *s : '_';
    g_tag[n] = 0;
}

static const char *g_file; static size_t g_file_len, g_file_at, g_file_step;   // the system driver, read g_file_step bytes at a time
static size_t old_read(char *to, size_t most) {
    size_t n = g_file_len - g_file_at;
    if (n > most) n = most;
    if (n > g_file_step) n = g_file_step;
    memcpy(to, g_file + g_file_at, n); g_file_at += n;
    g_read_end = to + n;
    return n;
}
static int adreno_system_version(void) {
    static char buf[1 << 12]; size_t keep = 0; int v = 0; size_t n;
    memset(buf, 0, sizeof buf);
    while (!v && (n = old_read(buf + keep, sizeof buf - keep)) > 0) {
        size_t len = keep + n;
        for (size_t i = 0; i + 7 <= len && !v; i++)
            if (buf[i] == 'V' && buf[i + 1] == '@' && isdigit((unsigned char)buf[i + 2]) && isdigit((unsigned char)buf[i + 5])) v = atoi(buf + i + 2);
        keep = len < 8 ? len : 8; memmove(buf, buf + len - keep, keep);
    }
    return v;
}

static void old_ubwc_hint(const char *m) {
    g_features = NULL;
    if (strncmp(m, "Adreno740", 9)) { snprintf(g_ubwc_note, sizeof g_ubwc_note, "Turnip: not an Adreno 740 (gpu_model \"%s\"): FD_DEV_FEATURES left alone", m); return; }
    int v = adreno_system_version();
    if (!v) { snprintf(g_ubwc_note, sizeof g_ubwc_note, "Turnip on an Adreno 740: the system driver's version was not found, FD_DEV_FEATURES left alone"); return; }
    g_features = v >= 700 ? "enable_tp_ubwc_flag_hint=1" : "enable_tp_ubwc_flag_hint=0";
    snprintf(g_ubwc_note, sizeof g_ubwc_note, "Turnip on an Adreno 740 (%s), system driver V@%04d: FD_DEV_FEATURES=%s (DM_VK_TU_UBWC_HINT)", m, v, g_features);
}

// driver_open up to the driver's place: 0 the system's, 1 a custom one, -1 not a full path, -2 no library in the meta.json
static int old_place(const char *drv, const char *file, size_t size, char dir[1024], char name[256]) {
    if (!drv || !*drv || !strcmp(drv, "system")) return 0;
    size_t l = strlen(drv);
    if (l > 3 && !strcmp(drv + l - 3, ".so")) {
        const char *sl = strrchr(drv, '/');
        if (!sl || (size_t)(sl - drv) + 2 > 1024 || strlen(sl + 1) >= 256) return -1;
        snprintf(dir, 1024, "%.*s/", (int)(sl - drv), drv); snprintf(name, 256, "%s", sl + 1);
    } else {
        snprintf(dir, 1024, "%s%s", drv, drv[l - 1] == '/' ? "" : "/");
        if (!meta_library(file, size, name, 256)) return -2;
    }
    return 1;
}
static void old_tag(const char *dir, const char *name) {
    const char *base = dir + strlen(dir) - 1; while (base > dir && base[-1] != '/') base--;   // the folder's name, else the library's
    char b[128]; snprintf(b, sizeof b, "%.*s", (int)(dir + strlen(dir) - 1 - base), base);
    set_tag(b[0] ? b : name);
}
