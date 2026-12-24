// SPDX-License-Identifier: GPL-3.0-only
// The path functions of engine/host/hle_fs.c (new_fs_paths.h, cut out of it by tests/test_fs_paths_old_c.py) with rt-horizon's rules under them, against the C they were
// (old_fs_paths.h): the same random guest paths to both, and the same answer, errno, host path and lookups from each. It also fails when a case was never reached.
#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
#include "pn_horizon.h"

// The host around those functions: every lookup on the disk is a line in the log
static char log_text[1 << 16];
static size_t log_n;
#define NOTE(...) (log_n += (size_t)snprintf(log_text + log_n, sizeof log_text - log_n, __VA_ARGS__))
static size_t copy(char *d, const char *s, size_t n) { size_t k = strlen(s), c = k < n ? k : n - 1; memcpy(d, s, c); d[c] = 0; return k; }
#undef strlcpy
#define strlcpy copy
typedef struct { char name[32]; char dir[1024]; char overlay[4096]; void *img; int img_slot, ro, save; } mount_t;
static mount_t g_mnt[8];
static int g_nmnt;
static struct { _Atomic int refs; uint16_t gen; } g_imgs[1];
static pthread_mutex_t g_img_lock[1] = {PTHREAD_MUTEX_INITIALIZER};
static void img_locks_ensure(void) {}
#define PATH_LOCK() ((void)0)
#define FS_GUEST_NAME "guest-name"
#define PLAT_ENOATTR 9999
static int64_t img_find(const void *m, const char *rest) { (void)m; NOTE("image <%s>\n", rest); return (int64_t)strlen(rest); }
static int rom_overlay_path(const mount_t *m, const char *rest, char *out, size_t n) { NOTE("overlay %s <%s>\n", m->name, rest); copy(out, rest, n); return strlen(rest) % 3 != 0; }
static int path_component(char *parent, size_t n, const char *name, int create, int ro) {
    NOTE("look <%s> create %d ro %d\n", name, create, ro);
    if (name[0] == 'm') { errno = EACCES; return 0; }
    size_t len = strlen(parent), k = strlen(name);
    if (len + k + 2 > n) { errno = ENAMETOOLONG; return 0; }
    parent[len] = '/'; memcpy(parent + len + 1, name, k + 1); return 1;
}
static int plat_setxattr(const char *p, const char *a, const void *v, size_t n) { NOTE("set %s %s <%.*s>\n", p, a, (int)n, (const char *)v); return 0; }
static int plat_removexattr(const char *p, const char *a) { NOTE("remove %s %s\n", p, a); errno = PLAT_ENOATTR; return -1; }

#include "old_fs_paths.h"
#include "new_fs_paths.h"

static uint64_t rs = 88172645463325252ull;
static unsigned R(unsigned n) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return (unsigned)((rs >> 7) % n); }
enum { NO_MOUNT, UNKNOWN, FREED, FOUND, LOOKUP_FAILED, ABOVE_ROOT, UP_AS_NAME, NORMALIZED, NORM_TOO_LONG, PART_TOO_LONG, OUT_TOO_LONG, SLASHED, SLASHED_TOO_LONG, OVERLAY, IMAGE, IMAGE_ABOVE,
       CREATED, SAVE, NOT_SAVE, RENAMED, SAME_NAME, NAME_TOO_LONG, FULL_NAME, FULL_PATH, NO_UTF8, ROOT, DOTS_BEHIND, COLON_IN_NAME, STATES };
static const char *const names[] = {"no mount name", "unknown mount", "freed entry's name", "found", "lookup failed", "above the root", "'..' as a component", "normalized", "normalized too long",
    "component too long", "host path too long", "backslashes", "backslashes too long", "overlay", "image", "image above the root", "last component created", "save path", "no save path",
    "guest name kept", "guest name dropped", "guest name too long", "longest component", "longest path with backslashes", "not UTF-8", "the mount's root", "dots behind the name", "':' in the name"};
static uint64_t reached[STATES];
static long failed;

static void make_path(char *p, size_t cap) {
    static const char *const heads[] = {"save:", "save:/", "sd:/", "aoc:/", "rom:/", "rom:\\", "tmp:/", "long:/", "SAVE:/", "sav:/", ":/", ":", "", "/", "save", "save::", "rom:/rom:/"};
    static const char *const parts[] = {"/", "/", "/", "/", "//", "\\", ".", "..", "/.", "/..", "/../", "/./", "...", ".a", "a.", "a", "A", "name", "m", ":", " ", "\xff", "\xc3\xa4", "\xc3", "\x80\xfe", ".dm-case-1"};
    size_t len = copy(p, heads[R(sizeof heads / sizeof *heads)], cap);
    for (unsigned k = R(R(8) ? 9 : 40); k; k--) {
        char big[0x400]; const char *s = parts[R(sizeof parts / sizeof *parts)];
        if (!R(24)) {   // a component, or a whole path, at a limit: 0x301 bytes a component, 1024 a path
            size_t n = R(2) ? 0x2fe + R(5) : len < 1020 ? 1020 - len + R(8) : 3;
            if (n >= sizeof big) n = sizeof big - 1;
            memset(big, R(2) ? 'n' : 0xe9, n); big[n] = 0; s = big;
            if (R(2) && len + 1 < cap) { p[len++] = "/\\"[R(2)]; p[len] = 0; }
        }
        size_t n = strlen(s); if (len + n >= cap) break;
        memcpy(p + len, s, n + 1); len += n;
    }
}
typedef struct { int r, e, ro, mi; int64_t k; char out[1100]; char log[1 << 16]; } answer;
static answer was, is;
#define RUN(a, call) do { log_n = 0; log_text[0] = 0; errno = 0; (a).ro = (a).mi = -7; (a).k = -7; memset((a).out, 0x5a, sizeof (a).out); (a).r = (call); (a).e = errno; memcpy((a).log, log_text, log_n + 1); } while (0)
static void same(const char *what, const char *p) {
    if (was.r == is.r && was.e == is.e && was.ro == is.ro && was.mi == is.mi && was.k == is.k && !memcmp(was.out, is.out, sizeof was.out) && !strcmp(was.log, is.log)) return;
    if (failed++ < 5) printf("DIFF %s <%s>\n  was %d errno %d <%.80s>\n%s  is %d errno %d <%.80s>\n%s", what, p, was.r, was.e, was.out, was.log, is.r, is.e, is.out, is.log);
}
#define SAME(what, call_old, call_new) do { RUN(was, call_old); RUN(is, call_new); same(what, p); } while (0)

// The one rule that is no longer the old one: the old C took an entry's name from the path as written, so "save:/A/." was named "." and "save:/a:b" was named "b".
// The name must be the last one the lookup took; where the path has neither, it is still the old C's
static int renamed_rule(const char *p) {
    for (const char *d = p; (d = strchr(d, '.')); d++) if (d == p || strchr("/\\:", d[-1])) return 1;
    const char *c = strchr(p, ':'); return c && strchr(c + 1, ':');
}
static void name_is_the_one_looked_up(const char *p) {
    RUN(was, host_path_ex(p, was.out, 1024, &was.ro, 1)); if (!was.r) return;
    char want[0x301] = ""; for (char *l = was.log; (l = strstr(l, "look <")); l += 6) snprintf(want, sizeof want, "%.*s", (int)strcspn(l + 6, ">"), l + 6);
    RUN(is, set_guest_name("host/\1", p));
    char line[0x400]; snprintf(line, sizeof line, "set host/\1 " FS_GUEST_NAME " <%s>\n", want);
    if ((is.r || strcmp(is.log, line)) && failed++ < 5) printf("DIFF name <%s>: looked up <%s>, %s", p, want, is.log);
    size_t len = strlen(p); reached[ROOT] += !want[0]; reached[DOTS_BEHIND] += want[0] && len && p[len - 1] == '.' && want[strlen(want) - 1] != '.'; reached[COLON_IN_NAME] += strchr(want, ':') != NULL;
}
static void one_path(void) {
    static char p[1500]; make_path(p, sizeof p);
    size_t len = strlen(p), n = R(6) ? 1024 : 1 + R(60); int create = (int)R(3);
    const char *c = strchr(p, ':'), *bs = strchr(p, '\\');
    SAME("host path", old_host_path_ex(p, was.out, n, &was.ro, create), host_path_ex(p, is.out, n, &is.ro, create));
    reached[NO_MOUNT] += !c; reached[FREED] += c == p; reached[UNKNOWN] += c && c != p && is.ro == -7;
    reached[FOUND] += is.r && is.ro != -7; reached[LOOKUP_FAILED] += is.e == EACCES; reached[OVERLAY] += !strncmp(is.log, "overlay", 7);
    reached[ABOVE_ROOT] += is.ro != -7 && !is.r && is.e == ENOENT && strstr(p, "/.."); reached[UP_AS_NAME] += is.ro != -7 && !is.r && is.e == ENOENT && !strstr(p, "/.") && !bs;
    reached[NORMALIZED] += is.r && c && strstr(c, "/."); reached[SLASHED] += is.r && bs && len < 1024; reached[SLASHED_TOO_LONG] += is.ro != -7 && bs && len >= 1024; reached[FULL_PATH] += is.ro != -7 && bs && len == 1023;
    reached[NORM_TOO_LONG] += is.ro != -7 && is.e == ENAMETOOLONG && !is.log[0] && c && strstr(c, "/."); reached[PART_TOO_LONG] += is.ro != -7 && is.e == ENAMETOOLONG && !is.log[0] && !strstr(p, "/.");
    reached[OUT_TOO_LONG] += is.e == ENAMETOOLONG && is.log[0] == 'l'; reached[CREATED] += strstr(is.log, "create 1") != NULL; reached[NO_UTF8] += is.r && strchr(p, '\xff');
    for (char *l = is.log; (l = strstr(l, "look <")); l += 6) reached[FULL_NAME] += strcspn(l + 6, ">") == 0x300;
    SAME("folder", old_root_path("folder", p, was.out, n, create & 1), root_path("folder", p, is.out, n, create & 1));
    SAME("image", old_img_path_ex(p, &was.mi, &was.k, 0, NULL, NULL), img_path_ex(p, &is.mi, &is.k, 0, NULL, NULL));
    reached[IMAGE] += is.r && is.k >= 0; reached[IMAGE_ABOVE] += is.r && is.k < 0 && is.e == ENOENT;
    SAME("save path", old_is_save_path(p), is_save_path(p));
    reached[SAVE] += is.r; reached[NOT_SAVE] += !is.r;
    const char *host = R(2) ? "host/name" : "host/a";
    name_is_the_one_looked_up(p); if (renamed_rule(p)) return;
    SAME("guest name", old_set_guest_name(host, p), set_guest_name(host, p));
    reached[RENAMED] += !strncmp(is.log, "set", 3); reached[SAME_NAME] += !strncmp(is.log, "remove", 6); reached[NAME_TOO_LONG] += is.r < 0;
}
static void one_table(void) {
    size_t ndir = 1, dbytes = 0x18, nfile = 0, fbytes = 0; PnRomfsTables t = {0};
    for (unsigned k = R(R(4) ? 40 : 3000); k; k--) {
        int file = R(3) != 0; size_t nlen = R(0x301);
        *(file ? &nfile : &ndir) += 1; *(file ? &fbytes : &dbytes) += old_entry(file, nlen); pn_hz_fs_romfs_add(&t, file, nlen);
        size_t a = old_work_size(ndir, dbytes, nfile, fbytes), b = pn_hz_fs_romfs_work_size(&t);
        if (a != b && failed++ < 5) printf("DIFF table of %zu directories, %zu files: %zu %zu\n", ndir, nfile, a, b);
    }
}
static void mount(const char *name, const char *dir, const char *overlay, void *img, int ro, int save) {
    mount_t *m = &g_mnt[g_nmnt++]; copy(m->name, name, sizeof m->name); copy(m->dir, dir, sizeof m->dir); copy(m->overlay, overlay, sizeof m->overlay); m->img = img; m->ro = ro; m->save = save;
}
int main(void) {
    char deep[1000]; memset(deep, 'd', sizeof deep); deep[sizeof deep - 1] = 0;
    mount("", "freed", "", NULL, 0, 1); mount("save", "saves/game.work", "", NULL, 0, 1); mount("sd", "card", "mod", NULL, 0, 0); mount("aoc", "dlc", "mod", NULL, 1, 0);
    mount("rom", "RomFS.img", "", g_imgs, 1, 0); mount("tmp", "tmp", "", NULL, 0, 0); mount("long", deep, "", NULL, 1, 0);
    for (int i = 0; i < 200000; i++) one_path();
    for (int i = 0; i < 300; i++) one_table();
    for (int i = 0; i < STATES; i++) if (!reached[i]) { printf("never reached: %s\n", names[i]); failed++; }
    if (getenv("COUNTS")) for (int i = 0; i < STATES; i++) printf("%s: %llu\n", names[i], (unsigned long long)reached[i]);
    if (failed) { printf("guest paths: %ld FAILED\n", failed); return 1; }
    puts("guest paths: as the old C");
    return 0;
}
