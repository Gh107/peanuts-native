// SPDX-License-Identifier: GPL-3.0-only
// The SD card with a mod's folder in front of it (DM_SDCARD_OVERLAY; fs_host.h): what the game creates there is found, and a write never changes a mod's file. t_fs_sd_card FOLDER,
// with card and mod/engage/config/{settings.txt,other.txt} in it.
#include "fs_host.h"

static int fails;
#define CHECK(c, what) do { if (!(c)) { fails++; printf("wrong: %s\n", what); } } while (0)
static int found(const char *p) { int32_t type; return h_fs_GetEntryType(&type, p) == RES_OK; }
static const char *read_back(const char *p) {
    static char b[64]; uint64_t h; size_t n = 0; if (h_fs_OpenFile(&h, p, MODE_READ)) return "-";
    h_fs_ReadFile(&n, h, 0, b, sizeof b - 1); h_fs_CloseFile(h); b[n] = 0; return b;
}
int main(int argc, char **argv) {
    char p[1100]; uint64_t h; if (argc != 2) return 2;
    snprintf(p, sizeof p, "%s/card", argv[1]), set_env("DM_SDCARD", p); snprintf(p, sizeof p, "%s/mod", argv[1]), set_env("DM_SDCARD_OVERLAY", p);
    CHECK(h_fs_MountSd("sd") == RES_OK, "the card is mounted"); snprintf(p, sizeof p, "%s/card/engage/config", argv[1]); CHECK(!access(p, F_OK), "with the mod's folders in it");
    // a missing entry, created, then opened; the first lookup in the folder after a create; a folder made after its parent was looked up. (No list of names may be kept here)
    CHECK(!found("sd:/engage/config/save.bin") && !h_fs_CreateFile("sd:/engage/config/save.bin", 0) && found("sd:/engage/config/save.bin"), "a missing save, created");
    CHECK(!h_fs_CreateFile("sd:/engage/new.bin", 0) && found("sd:/engage/new.bin"), "a new file");
    snprintf(p, sizeof p, "%s/card/logs", argv[1]); CHECK(!found("sd:/logs") && !mkdir(p, 0755) && found("sd:/logs"), "a folder that came later");
    // an entry an Unmount freed has the empty name
    h_fs_MountTemp("t"), h_fs_Unmount("t"); CHECK(!found(":/engage"), "a path without a mount name reaches nothing");
    // the game rewrites a file the mod ships: it gets a copy, and reads that back
    CHECK(!h_fs_OpenFile(&h, "sd:/engage/config/settings.txt", MODE_READ | MODE_WRITE) && !h_fs_WriteFile(h, 0, "GAME", 4, NULL), "a mod's file is opened to be written"); h_fs_CloseFile(h);
    CHECK(!strcmp(read_back("sd:/engage/config/settings.txt"), "GAME-settings"), "the game reads its own copy back");
    CHECK(h_fs_DeleteFile("sd:/engage/config/other.txt") == RES_PATH_NOT_FOUND && !strcmp(read_back("sd:/engage/config/other.txt"), "mod-other"), "a file only the mod has is not deleted");
    CHECK(h_fs_CreateFile("sd:/engage/config/other.txt", 0) == RES_PATH_EXISTS && h_fs_CreateDirectory("sd:/engage/config") == RES_PATH_EXISTS && !strcmp(read_back("sd:/engage/config/other.txt"), "mod-other"), "nor created");
    return fails != 0;
}
