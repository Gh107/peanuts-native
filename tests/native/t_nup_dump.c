// SPDX-License-Identifier: GPL-3.0-only
// The host's NUP reader against a dump and a .nup or .nsp of it (fs_host.h; packer/tests/test_nsp.py builds it): t_nup_dump <file>.nup:<selector> <RomFS folder of that package>
// Mounts the package as rom: (as the game does) and reads every file of the folder through OpenFile / ReadFile in 1 MiB pieces,
// comparing each with the folder's copy; then checks the image holds no file the folder lacks. Prints the time spent reading. Exit status 0 when every file matches.
#include "fs_host.h"
static uint64_t nfiles, nbytes, nbad;
static uint8_t g_a[1 << 20], g_b[1 << 20];
static uint64_t ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + t.tv_nsec; }

static void check_file(const char *host, const char *guest) {
    FILE *f = fopen(host, "rb"); uint64_t h; int64_t sz = -1;
    if (!f) { printf("  cannot open %s\n", host); nbad++; return; }
    if (h_fs_OpenFile(&h, guest, MODE_READ) != RES_OK || h_fs_GetFileSize(&sz, h) != RES_OK) { printf("  ✗ %s: does not open in the .nup\n", guest); nbad++; fclose(f); return; }
    int64_t off = 0; int ok = 1;
    for (;;) {
        size_t want = fread(g_a, 1, sizeof g_a, f), got = 0;
        if (h_fs_ReadFile(&got, h, off, g_b, sizeof g_b) != RES_OK || got != want || memcmp(g_a, g_b, want)) { ok = 0; break; }
        off += (int64_t)got; if (!want) break;
    }
    h_fs_CloseFile(h); fclose(f);
    if (!ok || off != sz) { printf("  ✗ %s: differs (at %lld of %lld)\n", guest, (long long)off, (long long)sz); nbad++; }
    nfiles++; nbytes += (uint64_t)off;
}
static void walk(const char *host, const char *guest) {
    DIR *d = opendir(host); struct dirent *e;
    if (!d) { printf("  cannot list %s\n", host); nbad++; return; }
    while ((e = readdir(d))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..") || !strcmp(e->d_name, ".listing")) continue;
        char hp[2048], gp[2048]; snprintf(hp, sizeof hp, "%s/%s", host, e->d_name); snprintf(gp, sizeof gp, "%s/%s", guest, e->d_name);
        struct stat st; if (stat(hp, &st)) continue;
        if (S_ISDIR(st.st_mode)) walk(hp, gp); else check_file(hp, gp);
    }
    closedir(d);
}
static uint64_t files_in(const char *guest) {   // as the game counts them
    static DirectoryEntry e[4096]; uint64_t h, n = 0; int64_t k = 0;
    if (h_fs_OpenDirectory(&h, guest, DIRMODE_FILE | DIRMODE_DIR)) return 0;
    char (*in)[0x301] = NULL; size_t dirs = 0;
    while (!h_fs_ReadDirectory(&k, e, h, 4096) && k > 0) for (int64_t i = 0; i < k; i++) if (e[i].type == ENT_FILE) n++; else { in = realloc(in, (dirs + 1) * sizeof *in); memcpy(in[dirs++], e[i].name, sizeof *in); }
    h_fs_CloseDirectory(h);
    for (size_t i = 0; i < dirs; i++) { char p[4096]; snprintf(p, sizeof p, "%s%s/", guest, in[i]); n += files_in(p); }
    free(in); return n;
}
int main(int argc, char **argv) {
    if (argc != 3) { fprintf(stderr, "usage: %s <file>.nup:<selector> <RomFS folder>\n", argv[0]); return 2; }
    set_env("DM_ROMFS", argv[1]);
    if (h_fs_MountRom("rom", NULL, 0) != RES_OK) { printf("mount failed\n"); return 1; }
    uint64_t t0 = ns(); walk(argv[2], "rom:");
    printf("%llu files, %.2f GiB in %.1f s\n", (unsigned long long)nfiles, nbytes / 1073741824.0, (ns() - t0) / 1e9);
    uint64_t img_files = files_in("rom:/");
    if (img_files != nfiles) { printf("  ✗ the .nup package has %llu files, the folder %llu\n", (unsigned long long)img_files, (unsigned long long)nfiles); nbad++; }
    printf(nbad ? "== %llu problems ==\n" : "== every file matches ==\n", (unsigned long long)nbad);
    return nbad != 0;
}
