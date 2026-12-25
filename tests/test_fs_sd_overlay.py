"""The writable SD folder under an overlay (DM_SDCARD_OVERLAY, engine/host/hle_fs.c rom_overlay_path): a file or folder the game creates there is found when it opens it.
The name index (dir_index_get) is built once per folder and never refreshed, so only read-only folders may use it; a writable mount walks its folder.
A path with no mount name never reaches an entry an Unmount freed (its name is empty).
A write never changes a mod's file: OpenFile for writing gets the game's own copy (made from the mod's), the game reads that copy back, and a delete of a file
only a mod has answers "not found" with the mod's file kept. OpenFile's path lines are compiled as they are, so the harness opens files as the host does.
The path lookup of hle_fs.c (from the case-name comment to host_path_ex) is compiled as it is, with the few host functions it calls stubbed below
and rt-horizon's path rules (pn_hz_fs_*) linked."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib
else:
    from native_tools import ROOT, host_hal_lib

SRC = ROOT / 'engine/host/hle_fs.c'

HARNESS = r'''
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/xattr.h>
#include <unistd.h>
#include "pn_horizon.h"
#define PLAT_ENOATTR ENODATA
static void die(const char *m) { fprintf(stderr, "die: %s\n", m); exit(2); }
static ssize_t plat_getxattr(const char *p, const char *n, void *b, size_t k) { return lgetxattr(p, n, b, k); }
static const char *dm_mod_rom_redirect(const char *r) { (void)r; return NULL; }
typedef struct { char name[32]; char dir[1024]; char overlay[4096]; void *img; int ro; } mount_t;
static mount_t g_mnt[2]; static int g_nmnt;
#include "excerpt.c"
static int found(const char *g) { char hp[1024]; int ro; return host_path_ex(g, hp, sizeof hp, &ro, 0) && !access(hp, F_OK); }
static void create(const char *g) { char hp[1024]; int ro; if (host_path_ex(g, hp, sizeof hp, &ro, 1)) close(open(hp, O_CREAT | O_WRONLY, 0644)); }
int main(void) {   // run in a folder holding card/engage/config and mod/engage/config
    strcpy(g_mnt[0].name, "sd"); strcpy(g_mnt[0].dir, "card"); strcpy(g_mnt[0].overlay, "mod"); g_nmnt = 1;
    int a0 = found("sd:/engage/config/save.bin"); create("sd:/engage/config/save.bin");
    printf("A %d\n", !a0 && found("sd:/engage/config/save.bin"));   // a missing save, created, then opened
    create("sd:/engage/new.bin");
    printf("B %d\n", found("sd:/engage/new.bin"));                   // the first lookup in the folder comes after the create
    int c0 = found("sd:/logs"); mkdir("card/logs", 0755);
    printf("C %d\n", !c0 && found("sd:/logs"));                      // a folder created after its parent was looked up
    strcpy(g_mnt[1].dir, "card"); g_nmnt = 2;                          // an entry an Unmount freed: its name is empty
    printf("D %d\n", !found(":/engage"));                            // a path without a mount name does not reach it
    return 0;
}
'''


WRITES = r'''
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/xattr.h>
#include <unistd.h>
#include "pn_horizon.h"
#define PLAT_ENOATTR ENODATA
#define LOG(...) ((void)0)
#define PATH_LOCK() ((void)0)
enum { MODE_READ = 1, MODE_WRITE = 2, MODE_APPEND = 4 };
static void die(const char *m) { fprintf(stderr, "die: %s\n", m); exit(2); }
static ssize_t plat_getxattr(const char *p, const char *n, void *b, size_t k) { return lgetxattr(p, n, b, k); }
static int plat_setxattr(const char *p, const char *n, const void *b, size_t k) { (void)p; (void)n; (void)b; (void)k; return 0; }   // no case collisions here
static int plat_removexattr(const char *p, const char *n) { (void)p; (void)n; return 0; }
static const char *dm_mod_rom_redirect(const char *r) { (void)r; return NULL; }
typedef struct { char name[32]; char dir[1024]; char overlay[4096]; void *img; int ro; } mount_t;
static mount_t g_mnt[1]; static int g_nmnt;
#include "excerpt.c"
static int host_path(const char *p, char *out, size_t n, int *ro) { return host_path_ex(p, out, n, ro, 0); }
#include "names.c"
#define err_res(op, p) -1
#define err_change(op, p) -1
#define HP_EX(path, create) PATH_LOCK(); char hp[1024]; int ro = 0; if (!host_path_ex(path, hp, sizeof hp, &ro, create)) return err_res("path", path)
#define HP(path) HP_EX(path, 0)
#define RW() if (ro) return -1
static int open_file(const char *path, int mode) {
#include "open.c"
    return open(hp, (mode & (MODE_WRITE | MODE_APPEND)) ? ((mode & MODE_READ) ? O_RDWR : O_WRONLY) : O_RDONLY);
}
enum { RES_OK = 0, RES_PATH_EXISTS = 2 };
#define RW_CREATE() if (ro) return -1
static int create_file(const char *path, int64_t sz) {
#include "create.c"
}
static void show(const char *g) { char b[64] = ""; int fd = open_file(g, MODE_READ); if (fd >= 0) { b[read(fd, b, sizeof b - 1) > 0 ? strlen(b) : 0] = 0; close(fd); } printf("%s ", fd >= 0 ? b : "-"); }
int main(void) {   // run in a folder holding mod/engage/config/settings.txt ("mods-settings") and the mirrored card/engage/config
    strcpy(g_mnt[0].name, "sd"); strcpy(g_mnt[0].dir, "card"); strcpy(g_mnt[0].overlay, "mod"); g_nmnt = 1;
    int fd = open_file("sd:/engage/config/settings.txt", MODE_READ | MODE_WRITE);   // the game rewrites a file the mod ships
    if (fd < 0 || pwrite(fd, "GAME", 4, 0) != 4) return 3;
    close(fd);
    show("sd:/engage/config/settings.txt");                    // the game reads its own copy back
    char hp[1024]; int ro;                                     // a delete of a file only the mod has: DeleteFile's lookup
    printf("%d ", host_path_ex("sd:/engage/config/other.txt", hp, sizeof hp, &ro, 2));
    show("sd:/engage/config/other.txt");                       // CreateFile of a file only the mod has: "already exists", the mod's file still read
    printf("%d ", create_file("sd:/engage/config/other.txt", 0));
    show("sd:/engage/config/other.txt");
    printf("\n");
    return 0;
}
'''


def excerpt():
    s = SRC.read_text(encoding='utf-8')
    a = s.index('// APFS is case-insensitive by default')
    return s[a:s.index('static int host_path(const char *p, char *out, size_t n, int *ro)', a)]


def build(exe, source):
    subprocess.run(['cc', '-std=gnu11', '-O1', '-w', '-I', str(ROOT / 'engine/include'), '-o', str(exe), str(source), str(host_hal_lib()), '-lpthread', '-ldl', '-lm'], check=True)


def write_excerpts():
    s = SRC.read_text(encoding='utf-8')
    a = s.index('static int set_guest_name(')
    names = s[a:s.index('static Result err_res(', a)]
    o = s.index('dm_thread_save_request();   // save mounts only, after RomFS/image fast path', s.index('h_fs_OpenFile'))
    o = s.index('\n', o) + 1
    c = s.index('dm_thread_save_request();   // #299', s.index('h_fs_CreateFile'))
    c = s.index('\n', c) + 1
    return names, s[o:s.index('    int fd = open(hp,', o)], s[c:s.index('\n}\n', c) + 1]


@unittest.skipUnless(shutil.which('cc'), 'needs a C compiler')
class SdOverlay(unittest.TestCase):
    def test_created_entries_are_found(self):
        with tempfile.TemporaryDirectory() as d:
            Path(d, 'excerpt.c').write_text(excerpt())
            Path(d, 'h.c').write_text(HARNESS)
            for p in ('card/engage/config', 'mod/engage/config'):
                Path(d, p).mkdir(parents=True)
            exe = Path(d, 'h')
            build(exe, Path(d, 'h.c'))
            out = subprocess.run([str(exe)], cwd=d, capture_output=True, text=True, check=True).stdout
            self.assertEqual(out.split(), ['A', '1', 'B', '1', 'C', '1', 'D', '1'])

    def test_writes_leave_the_mod_unchanged(self):
        with tempfile.TemporaryDirectory() as d:
            names, opening, creating = write_excerpts()
            Path(d, 'excerpt.c').write_text(excerpt())
            Path(d, 'names.c').write_text(names)
            Path(d, 'open.c').write_text(opening)
            Path(d, 'create.c').write_text(creating)
            Path(d, 'h.c').write_text(WRITES)
            Path(d, 'card/engage/config').mkdir(parents=True)
            Path(d, 'mod/engage/config').mkdir(parents=True)
            Path(d, 'mod/engage/config/settings.txt').write_text('mods-settings')
            Path(d, 'mod/engage/config/other.txt').write_text('mod-other')
            exe = Path(d, 'h')
            build(exe, Path(d, 'h.c'))
            out = subprocess.run([str(exe)], cwd=d, capture_output=True, text=True, check=True).stdout
            self.assertEqual(out.split(), ['GAME-settings', '0', 'mod-other', '2', 'mod-other'])
            self.assertEqual(sorted(p.name for p in Path(d, 'card/engage/config').iterdir()), ['settings.txt'])   # no temporary copy left, no empty other.txt
            self.assertEqual(Path(d, 'mod/engage/config/settings.txt').read_text(), 'mods-settings')
            self.assertEqual(Path(d, 'card/engage/config/settings.txt').read_text(), 'GAME-settings')
            self.assertEqual(Path(d, 'mod/engage/config/other.txt').read_text(), 'mod-other')


if __name__ == '__main__':
    unittest.main()
