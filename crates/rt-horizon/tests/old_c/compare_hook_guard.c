// SPDX-License-Identifier: GPL-3.0-only
// rt-horizon's hook guard against the C it was (old_hook_guard.h): the same random tables of main, whole, damaged, missing or another build's, and the same random writes into a view
// of it; then the same words refused, the same view and the same log lines from each. Both read the tables once in a process, so every table has a process of its own. It also fails
// when a kind of answer was never given. Built and run by tests/test_hook_guard_old_c.py.
//
// Left out, since the Rust differs on purpose: runs of 4 GiB and more in all, where the C read outside the file's bytes.
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include "old_hook_guard.h"
#include "pn_horizon.h"

enum { TABLES = 1500, VIEWS = 100, SPAN = 0x400, ROOM = 0x240, EDGE = 16 };
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
#define PICK(a) ((a)[R(sizeof(a) / sizeof *(a))])
#define NEED(c) do { if (!(c)) { printf("line %d: %s failed\n", __LINE__, #c); exit(2); } } while (0)

// what was seen, in memory every process shares
static const char *const kinds[] = {"of data written", "written, not checked", "refused: a", "run from a copy", "changed in place", ") written\n", "main.changed.tsv: what a hook",
    " is for build", "main.orig.bin is missing", "hooks: main+0 "};
enum { KINDS = sizeof kinds / sizeof *kinds };
static struct { long views, failed, refused, loaded, seen[KINDS]; } *all;

// ---- the tables ----
typedef struct { uint32_t off, len; } row_t;
static row_t rows[64]; static unsigned nrows; static uint32_t total;   // the rows both should read, and their bytes
static uint8_t orig[1 << 16];
static char text[1 << 16]; static size_t ntext;
static void put(const char *s, size_t n) { NEED(ntext + n < sizeof text); memcpy(text + ntext, s, n); ntext += n; }
static void put_text(const char *s) { put(s, strlen(s)); }

static void a_row(uint32_t off, uint32_t len) {
    static const char *const forms[] = {"%#x\t%#x\n", "%#x\t%#x\n", "%#x\t%#x\n", "0x%x 0x%x\n", "%x %x\n", "  %X\t0X%X  more\n", "+%x+%x\n", "%x\v\f%x\r\n", "1%08x %x\n", "\n%x %xz\n"};
    char s[80]; int n = snprintf(s, sizeof s, PICK(forms), off, len); put(s, (size_t)n);
    NEED(nrows < 64); rows[nrows++] = (row_t){off, len}; total += len;
}
static void a_noise(void) {   // lines that are no row
    static const char *const no[] = {"\n", "# a comment\n", "0x40\n", "40 0\n", "40 1000001\n", "zz 4\n", "40 zz\n", "40 -4\n", "- 4\n", "0xg 4\n", "40 0x\n", "\t \n", "ffffffffffffffffffff\n",
        "40 11112222333344445\n", " # BUILD_ID 00\n", "# BUILD_ID \n", "#\n", "-\n", "\xff\xfe\x85 4\n", "4\240 4z\n"};
    char s[300]; unsigned k = R(24);
    if (k < 20) put_text(PICK(no));
    else if (k == 20) put("\0 40 4\n", 7);                                                     // a 0 ends the line
    else if (k == 21) { memset(s, 'x', 200); s[200] = '\n'; put(s, 201); }                     // a line in two pieces
    else if (k == 22) { memset(s, 'x', 127); put(s, 127); a_row(R(SPAN / 4) * 4, 4); }         // whose second piece is a row
    else { put("30 4\0 5\n", 8); NEED(nrows < 64); rows[nrows++] = (row_t){0x30, 4}; total += 4; }
}
static void a_build(void) {
    static const char *const forms[] = {"# BUILD_ID\t%s\n", "# BUILD_ID\t%s\n", "# BUILD_ID %s\n", "#BUILD_ID%s\n", "#  BUILD_ID \t %s and more\n"};
    char id[80], s[160]; strcpy(id, g_build);
    if (R(3) == 0) for (char *c = id; *c; c++) if (*c >= 'a' && *c <= 'f' && R(2)) *c = (char)(*c - 32);
    if (R(25) == 0) id[R(32)] = 'g';
    if (R(40) == 0) memset(id, '7', 60), id[60] = 0;   // longer than is read
    if (R(60) == 0) { put_text("# BUILD_ID "); put_text(id); put_text(" \n"); id[0] = 0; }
    int n = snprintf(s, sizeof s, PICK(forms), id); put(s, (size_t)n);
}
static void a_table(void) {
    static const uint32_t odd[] = {1, 2, 3, 5, 6, 7, 9};
    nrows = 0; total = 0; ntext = 0;
    if (R(8) == 0) a_noise();
    if (R(30)) a_build();
    int order = R(8) != 0;   // else rows in any order, one over another
    uint32_t at = R(16) * 4;
    for (unsigned k = R(30) ? R(24) : 0; k; k--) {
        if (R(12) == 0) a_noise();
        uint32_t len = R(8) == 0 ? PICK(odd) : R(3) ? 4 : 4 * (1 + R(8)), off = order ? at : R(SPAN);
        a_row(off, len);
        at = (off + len + 3) / 4 * 4 + R(12) * 4;
    }
    if (R(40) == 0) a_build();
    if (R(20) == 0 && ntext) text[ntext - 1] = 0, ntext--;   // no newline at the end
    if (R(12) == 0) for (unsigned k = 1 + R(3); k && ntext; k--) text[R((unsigned)ntext)] = (char)R(256);
    NEED(total <= sizeof orig);
    for (uint32_t i = 0; i < total; i++) orig[i] = (uint8_t)(R(4) ? R(3) : R(256));
}
static void a_file(const char *name, const void *bytes, size_t n) {
    char p[300]; snprintf(p, sizeof p, "%s/%s", g_dir, name);
    FILE *f = fopen(p, "wb"); NEED(f); NEED(fwrite(bytes, 1, n, f) == n); NEED(!fclose(f));
}
static void files(void) {
    char p[300];
    snprintf(p, sizeof p, "%s/main.changed.tsv", g_dir); unlink(p); rmdir(p);
    if (R(40) == 0) NEED(!mkdir(p, 0700));   // opens, and cannot be read
    else if (R(30)) a_file("main.changed.tsv", text, ntext);
    snprintf(p, sizeof p, "%s/main.orig.bin", g_dir); unlink(p);
    unsigned k = R(60);
    if (k == 0) return;
    a_file("main.orig.bin", orig, k == 1 && total ? total - 1 : k == 2 && total < sizeof orig ? total + 1 : k == 3 ? 0 : total);
}

// ---- a view ----
static uint8_t now0[ROOM + 2 * EDGE], was[ROOM + 2 * EDGE], was0[ROOM + 2 * EDGE], one[ROOM + 2 * EDGE], two[ROOM + 2 * EDGE];
static void word(uint8_t *at, uint32_t w) { memcpy(at, &w, 4); }
static void fill(uint64_t off, size_t n) {   // the words as they were: the file's own in some runs, others elsewhere
    for (size_t i = 0; i < sizeof was; i++) { was[i] = (uint8_t)(R(4) ? R(3) : R(256)); if (was[i] == OLD_PAST) was[i]--; }   // never OLD_PAST: no word past the file's bytes is a copy
    uint32_t pos = 0;
    for (unsigned r = 0; r < nrows; pos += rows[r++].len) {
        if (R(3) == 0) continue;
        for (uint32_t b = R(2) ? 4 : 0; b < rows[r].len; b++) {   // often a moved sequence: its first word is rewritten
            uint64_t at = (uint64_t)rows[r].off + b;
            if (at >= off && at - off < n) was[EDGE + (at - off)] = orig[pos + b];
        }
    }
}
static void a_write(size_t n) {
    static const uint32_t near_far[] = {0x58000051, 0xd61f0220, 0xd503201f, 0x58000050, 0xd61f0200, 0};
    size_t words = n / 4; if (!words) return;
    uint32_t w[8]; unsigned k = 0;
    switch (R(6)) {
        case 0: case 1: w[k++] = 0x14000000 | R(1 << 26); break;                               // a hook of one word
        case 2: w[k++] = 0xd503201f; /* fallthrough */
        case 3: w[k++] = 0x58000051; w[k++] = 0xd61f0220; w[k++] = R(1u << 31); w[k++] = R(2); break;   // a far one
        case 4: for (unsigned c = 1 + R(4); c; c--) w[k++] = PICK(near_far); break;            // near to one
        default: for (unsigned c = 1 + R(8); c; c--) w[k++] = R(1u << 31);                     // a patch
    }
    size_t at = R((unsigned)words);
    if (nrows && R(2)) at = (rows[R(nrows)].off / 4 + R(3)) % words;
    for (unsigned i = 0; i < k && at + i < words; i++) word(now0 + EDGE + 4 * (at + i), w[i]);
}
static int logfd;
static void compare(int table, int view) {
    static char log[sizeof old_log];
    uint64_t off = R(3) ? 0 : R(SPAN / 4) * 4; if (R(200) == 0) off += (uint64_t)1 << 32;
    if (R(50) == 0) off += 1 + R(3);
    size_t n = R(4) ? ROOM - R(8) : R(ROOM + 1);
    module_t m = {R(4) ? SPAN : R(2 * SPAN)}; if (R(20) == 0) m.text_end = ~(uint64_t)0;
    fill(off, n);
    memcpy(now0, was, sizeof was); memcpy(was0, was, sizeof was);
    for (unsigned k = R(5); k; k--) a_write(n);
    if (R(5) == 0) for (unsigned k = 1 + R(4); k && n; k--) now0[EDGE + R((unsigned)n)] ^= (uint8_t)(1 + R(255));   // also in the rest that is no word
    memcpy(one, now0, sizeof one); memcpy(two, now0, sizeof two);
    old_logn = 0; old_log[0] = 0;
    int a = dm_hook_guard(&m, off, one + EDGE, was + EDGE, n);
    NEED(!ftruncate(logfd, 0)); NEED(lseek(logfd, 0, SEEK_SET) == 0);
    int b = pn_hz_hook_guard(dm_main_dir(), dm_main_build(), m.text_end, off, two + EDGE, was + EDGE, n);
    ssize_t got = pread(logfd, log, sizeof log - 1, 0); NEED(got >= 0); log[got] = 0;
    NEED(old_logn < sizeof old_log);
    all->views++; all->refused += a > 0; if (!view) all->loaded += g_state == 1;
    for (int k = 0; k < KINDS; k++) all->seen[k] += strstr(old_log, kinds[k]) != NULL;
    if (a == b && !memcmp(one, two, sizeof one) && !memcmp(was, was0, sizeof was) && old_logn == (size_t)got && !memcmp(log, old_log, old_logn)) return;
    if (all->failed++ < 5) printf("DIFF table %d view %d: refused %d %d, view %s\n--- C\n%s--- Rust\n%s", table, view, a, b, memcmp(one, two, sizeof one) ? "differs" : "same", old_log, log);
}

int main(void) {
    const char *tmp = getenv("TMPDIR");
    snprintf(g_dir, sizeof g_dir, "%s/pn_hook_guard.XXXXXX", tmp && *tmp ? tmp : "/tmp"); NEED(mkdtemp(g_dir));
    strcpy(g_build, "00112233445566778899aabbccddeeff");
    all = mmap(NULL, sizeof *all, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANON, -1, 0); NEED(all != MAP_FAILED);
    int broken = 0;
    for (int t = 0; t < TABLES && !broken; t++) {
        a_table(); files(); rnd();
        fflush(stdout);
        pid_t pid = fork(); NEED(pid >= 0);
        if (!pid) {
            FILE *f = tmpfile(); NEED(f);
            int keep = dup(2); NEED(keep >= 0);
            logfd = fileno(f); NEED(dup2(logfd, 2) == 2);
            for (int v = 0; v < VIEWS; v++) compare(t, v);
            fflush(stdout); NEED(dup2(keep, 2) == 2);
            _exit(0);
        }
        int st; NEED(waitpid(pid, &st, 0) == pid);
        if (!WIFEXITED(st) || WEXITSTATUS(st)) { printf("table %d: the process ended with %#x\n", t, (unsigned)st); broken = 1; }
        for (int k = 0; k < 4 + t % 7; k++) rnd();
    }
    char p[300];
    snprintf(p, sizeof p, "%s/main.changed.tsv", g_dir); unlink(p); rmdir(p);
    snprintf(p, sizeof p, "%s/main.orig.bin", g_dir); unlink(p); rmdir(g_dir);
    for (int k = 0; k < KINDS; k++) if (!all->seen[k]) { printf("never seen: %s\n", kinds[k]); broken = 1; }
    printf("%d tables (%ld read whole), %ld views, %ld with a hook refused, %ld differences;", TABLES, all->loaded, all->views, all->refused, all->failed);
    for (int k = 0; k < KINDS; k++) printf(" [%.*s] %ld", (int)strcspn(kinds[k], "\n"), kinds[k], all->seen[k]);
    puts("");
    return broken || all->failed || all->views != (long)TABLES * VIEWS;
}
