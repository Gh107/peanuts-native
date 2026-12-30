// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/cheats.rs and its parts against the C they were ported from (services.h; engine/host/hle_cheats.c and engine/peanuts/peanuts_cheats.inc): the same cheat
// folders, key presses, switches and reloads to both over a made up main, a second module, a heap and a guest block in host memory. After every step the status text the launcher
// reads, the game's memory and the folder's state files must be the same. CHECK has what must hold whatever the other side does, written by hand from
// peanuts-docs/reference/cheats.md. Built and run by tests/test_services_old_c.py.
#include "services.h"
#include <dirent.h>
#include <pthread.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/uio.h>
// the Mac's menu and panel, whose flags dm.h no longer has
enum { DM_CHEAT_LABEL = 1, DM_CHEAT_SECTION_START = 2, DM_CHEAT_SECTION_END = 4, DM_CHEAT_PAIR_ON = 8, DM_CHEAT_PAIR_OFF = 16, DM_CHEAT_ONCE = 32, DM_CHEAT_ASK = 64, DM_CHEAT_HOST = 128, DM_CHEAT_WEAK = 256 };
// the line about the missing alias named the C file
static const char *without_file(const char *line) { static __thread char b[4096]; const char *at = strstr(line, ": engine/peanuts/peanuts_cheats.inc"); if (!at) return line; snprintf(b, sizeof b, "%.*s%s", (int)(at - line), line, at + 35); return b; }
#undef LOG
#define LOG(fmt, ...) do { char *line_; if (asprintf(&line_, "[dm] " fmt "\n", ##__VA_ARGS__) < 0) abort(); fputs(without_file(line_), stderr); free(line_); } while (0)
#define dm_cheats_init old_dm_cheats_init
#define dm_cheats_present old_dm_cheats_present
#define dm_cheats_exit old_dm_cheats_exit
#define nxhost_cheat_set old_nxhost_cheat_set
#define nxhost_cheat_status old_nxhost_cheat_status
#define nxhost_cheats_reload old_nxhost_cheats_reload
void dm_cheats_exit(void); int dm_cheat_set(const char *, int);
#include "../../../../archive/c-reference/engine/host/hle_cheats.c"
#undef dm_cheats_init
#undef dm_cheats_present
#undef dm_cheats_exit
#undef nxhost_cheat_set
#undef nxhost_cheat_status
#undef nxhost_cheats_reload
void dm_cheats_init(uint64_t), dm_cheats_present(void), dm_cheats_exit(void); int nxhost_cheat_set(const char *, int), nxhost_cheats_reload(void); size_t nxhost_cheat_status(char *, size_t);

// ---------- The host and the game ----------
dm_game_profile_t g_profile = {.program_id = 0x0100000000abcdefull};
static module_t mods[3]; module_t *g_mod = mods; int g_nmod = 3;
enum { IMG = 0x10000, SDK = 0x10000, HEAP = 0x4000, GAS = 0x20000 };   // main: text to 0x4000, data to 0xC000, the key page; the guest block: its first half is mapped
static uint8_t *img, *sdk, *heap, *gas; static size_t heap_open = HEAP; static int as_ready = 1, alias_right;
static uint64_t held, ticks; static pthread_t main_thread;
uint64_t now_ns(void) { return pthread_equal(pthread_self(), main_thread) ? (ticks += 1000) : ticks; }   // the ~60 Hz thread always finds a present that was just now
void dm_guest_write_prepare(void *a, size_t n) { TRACE("<prepare %zu>", n); (void)a; }
void dm_guest_heap_range(uint64_t *base, size_t *open_len) { *base = heap_open ? (uint64_t)(uintptr_t)heap : 0; *open_len = heap_open; }
int dm_guest_heap_read(uint64_t a, void *out, size_t n) { memcpy(out, (void *)(uintptr_t)a, n); return 0; }
int dm_guest_heap_write(uint64_t a, const void *src, size_t n) { memcpy((void *)(uintptr_t)a, src, n); return 0; }
int dm_guest_as_contains(uintptr_t a) { return a - (uintptr_t)gas < GAS; }
void svc_guest_range(uint8_t **base, size_t *size) { *base = as_ready ? gas : NULL; *size = as_ready ? GAS : 0; }
void dm_guest_alias_range(uint64_t *base, size_t *cap) { if (base) *base = !as_ready ? 0 : alias_right ? (uint64_t)(uintptr_t)gas + 0x10000000 : (uint64_t)(uintptr_t)heap; if (cap) *cap = as_ready ? HEAP : 0; }
uint64_t dm_cheats_keys(void) { return held; }
// The buttons 0 to 15 and the sticks' directions 16 to 23, for the C and on the front end's path (hid.rs) for the Rust
void dm_input_set(uint64_t, int32_t, int32_t, int32_t, int32_t);
static void hold(uint64_t v) {
    int32_t a[4]; for (int i = 0; i < 4; i++) { int up = i & 1, at = 16 + i / 2 * 4 + up, one = v >> at & 1, other = v >> (at + 2) & 1; a[i] = one ? up ? 32767 : -32767 : other ? up ? -32767 : 32767 : 0; }
    uint64_t axes = (uint64_t)(uint16_t)a[0] | (uint64_t)(uint16_t)a[1] << 16 | (uint64_t)(uint16_t)a[2] << 32 | (uint64_t)(uint16_t)a[3] << 48;
    held = pn_hz_pad_merge(v & 0xffff, &axes, 1).buttons; dm_input_set(v & 0xffff, a[0], a[1], a[2], a[3]);
}
static char moddir[200];
const char *dm_main_dir(void) { return moddir; }
static int stops, stop_fails, stood_inside, in_stop, page_odd;
int dm_guest_stop_all(uint64_t ns) { TRACE("<stop %llu>", (unsigned long long)ns); if (stop_fails) return stop_fails; stops++; in_stop = 1; return 0; }
void dm_guest_resume_all(void) { in_stop = 0; TRACE("<resume>"); }
int dm_guest_stopped_in(uint64_t lo, uint64_t hi) { TRACE("<inside %llx..%llx>", (unsigned long long)(lo - (uintptr_t)img), (unsigned long long)(hi - (uintptr_t)img)); return stood_inside; }
static int vm_copy(uint64_t addr, void *buf, size_t len, int write) {
    struct iovec local = {buf, len}, remote = {(void *)(uintptr_t)addr, len};
    return (write ? process_vm_writev(getpid(), &local, 1, &remote, 1, 0) : process_vm_readv(getpid(), &local, 1, &remote, 1, 0)) == (ssize_t)len ? 0 : -1;
}
int plat_mem_read(uint64_t addr, void *out, size_t len) { return vm_copy(addr, out, len, 0); }
int plat_mem_write(uint64_t addr, const void *src, size_t len) { return vm_copy(addr, (void *)src, len, 1); }
int plat_mem_region(uint64_t addr, uint64_t *start, uint64_t *size, int *prot) {
    if (page_odd) { *start = addr; *size = 0x1000; *prot = PROT_WRITE; return page_odd > 1 ? -1 : 0; }   // no page to read, or none at all
    *start = (uint64_t)(uintptr_t)img; *size = 0x4000; *prot = PROT_READ | PROT_EXEC; return addr - *start < *size ? 0 : -1;
}
void *plat_mem_alias(void *addr, size_t len) { (void)addr; (void)len; return NULL; }
void plat_icache_invalidate(void *p, size_t len) { (void)p; (void)len; }
void *guest_sym(const char *name) { (void)name; abort(); }   // (the other services')
struct plat_queue { int unused; };
plat_queue_t *plat_queue_create(const char *name) { TRACE("<queue %s>", name); static plat_queue_t q; return &q; }
void plat_queue_async(plat_queue_t *q, void (*fn)(void *), void *ctx) { (void)q; fn(ctx); }
void plat_queue_drain(plat_queue_t *q) { (void)q; }

// ---------- What the scripts do ----------
#define DO(name) (is_rust ? name : old_##name)
static char root[100], folder[160];
static void put(const char *name, const char *text) { char p[400]; snprintf(p, sizeof p, "%s/%s", folder, name); FILE *f = fopen(p, "w"); if (!f) abort(); fputs(text, f); fclose(f); }
static void gone(const char *name) { char p[400]; snprintf(p, sizeof p, "%s/%s", folder, name); unlink(p); }
static const char *get(const char *name) {
    static char b[1 << 16]; char p[400]; snprintf(p, sizeof p, "%s/%s", folder, name); FILE *f = fopen(p, "r"); if (!f) return "(none)";
    b[fread(b, 1, sizeof b - 1, f)] = 0; fclose(f); return b;
}
static uint32_t rd(uint64_t off) { uint32_t v; memcpy(&v, img + off, 4); return v; }
static void wr(uint64_t off, uint32_t v) { memcpy(img + off, &v, 4); }
static void code(uint64_t off, uint32_t v) { mprotect(img, 0x4000, PROT_READ | PROT_WRITE); wr(off, v); mprotect(img, 0x4000, PROT_READ | PROT_EXEC); }   // the game's own word
static const char *status(void) { static char b[1 << 17]; size_t n = DO(nxhost_cheat_status)(b, sizeof b); if (n != strlen(b)) abort(); return b; }
static const char *row(const char *name) {   // a cheat's line of the status, "" for none
    static char b[600]; const char *s = status(); size_t n = strlen(name);
    while (*s && (strncmp(s, name, n) || s[n] != '\t')) { s = strchr(s, '\n') + 1; }
    snprintf(b, sizeof b, "%.*s", (int)strcspn(s, "\n"), s); return b;
}
static uint64_t sum(const uint8_t *p, size_t n) { uint64_t h = 14695981039346656037ull; for (size_t i = 0; i < n; i++) h = (h ^ p[i]) * 1099511628211ull; return h; }
static void look(void) {
    if (in_stop) abort();
    TRACE("status:\n%sfiles: %s| memory %llx %llx %llx %llx stops %d\n", status(), get("1111111111111111.enabled"), (unsigned long long)sum(img, IMG), (unsigned long long)sum(sdk, SDK), (unsigned long long)sum(heap, HEAP),
          (unsigned long long)sum(gas, GAS / 2), stops);
}
static void pass(void) { DO(dm_cheats_present)(); }
static void set(const char *name, int on) { TRACE("set %s %d = %d\n", name, on, DO(nxhost_cheat_set)(name, on)); }
static int reload(void) { int n = DO(nxhost_cheats_reload)(); TRACE("reloaded: %d\n", n); return n; }
static void begin(int rust) {   // a folder of its own for the start, and the memory as the game has it then
    is_rust = rust; main_thread = pthread_self();
    snprintf(folder, sizeof folder, "%s/cheats", root); char cmd[400]; snprintf(cmd, sizeof cmd, "rm -rf '%s' && mkdir -p '%s' '%s/modules'", folder, folder, root); if (system(cmd)) abort();
    snprintf(moddir, sizeof moddir, "%s/modules", root); char p[260]; snprintf(p, sizeof p, "%s/main.changed.tsv", moddir);
    FILE *f = fopen(p, "w"); fprintf(f, "# BUILD_ID\t1111111111111111aaaaaaaaaaaaaaaa\n0x300\t0x8\n0x3000\t0x4\n"); fclose(f);
    env("DM_CHEATS", folder); env("DM_ROOT", root); env("DM_CHEATS_ON", NULL); env("DM_CHEATS_ANY_BUILD", NULL); env("DM_CHEATS_DEBUG", NULL);
    if (mprotect(img, 0x4000, PROT_READ | PROT_EXEC)) abort();
}
static void start(const char *txt) { if (txt) put("1111111111111111.txt", txt); if (is_rust) dm_cheats_init(g_profile.program_id); else old_dm_cheats_init(); look(); }
static void load(const char *txt) { put("1111111111111111.txt", txt); reload(); look(); }

static void switches(int rust, const void *a) {   // toggles, duplicate names, pairs, masters, labels
    (void)a; begin(rust);
    put("1111111111111111.enabled", "X\nX\n");
    start("[www.example.com]\n[--SectionStart:Stats--]\n[X]\n04000000 00004080 00000001\n[X]\n04000000 00004084 00000002[Glued]\n04000000 00004088 00000003\n[--SectionEnd:Stats--]\n{M}\n04000000 0000408C 00000004\n[Bad]\n0400000 00004090 00000005\n"
          "[Y - off]\n04000000 00000100 D503201F\n[Y - on]\n04000000 00000100 52800020\n[A\tb]\n20000000\n");
    CHECK(!strcmp(row("X"), "X\ton\t\t") && !strcmp(row("X #2"), "X #2\ton\t\t"), "an older file that names X twice keeps both on");
    CHECK(!strcmp(row("M"), "M\tmaster\t\t") && !strcmp(row("www.example.com"), "www.example.com\tlabel\t\t") && !strncmp(row("Bad"), "Bad\tunsupported\t\tother:malformed line ", 38), "a master, a label and a malformed line: %s", row("Bad"));
    pass(); look(); CHECK(rd(0x4080) == 1 && rd(0x4084) == 2 && rd(0x408C) == 4 && !rd(0x4088), "what is on is written");
    set("X", 0); look(); CHECK(!strcmp(get("1111111111111111.enabled"), "X #2\n"), "the second entry of a name is saved as X #2");
    set("x #2", 0), set("glued", 1), set("GLUED", 1), set("M", 0), set("M", 1), set("nobody", 1), set("", 1), set("Bad", 1), set("www.example.com", 1), set("A\tb", 1); look();
    CHECK(!strcmp(get("1111111111111111.enabled"), "Glued\nA\tb\n"), "keys in any case");
    set("Y - on", 1); pass(); look(); CHECK(rd(0x100) == 0x52800020 && !strcmp(row("Y - on"), "Y - on\ton\tcode\t"), "the pair's on half runs");
    set("Y - on", 0); look(); pass(); look(); CHECK(rd(0x100) == 0xD503201F && !strcmp(row("Y - off"), "Y - off\toff\tcode\t"), "the restore runs one pass, then turns itself off");
    set("Y - off", 1), set("Y - on", 1); look(); set("Y - off", 1); pass(); look(); pass(); look();
    for (int i = 0; i < 9; i++) DO(nxhost_cheat_set)(NULL, 1);
    char few[9]; TRACE("%zu %s\n", DO(nxhost_cheat_status)(few, sizeof few), few); TRACE("%zu\n", DO(nxhost_cheat_status)(NULL, 5));
}
static void vm_and_memory(int rust, const void *a) {   // the registers a pass shares, and what an access may reach
    (void)a; begin(rust); char t[3000]; wr(0x4300, 0xAABBCCDD); wr(0x4304, 0x11223344);
    uint64_t in = (uint64_t)(uintptr_t)gas + 0x100, out = (uint64_t)(uintptr_t)gas + GAS / 2, lib = (uint64_t)(uintptr_t)sdk + 0x100, data = (uint64_t)(uintptr_t)sdk + 0x2000, sealed = (uint64_t)(uintptr_t)sdk + 0x8000;
#define W(a) (unsigned)((uint64_t)(a) >> 32), (unsigned)(uint64_t)(a)
    snprintf(t, sizeof t, "[P2]\n40010000 00000000 00000005\n[Q2]\nA4100400 000043E0\n[Q3]\nA4200400 000043E8\n{M2}\n40020000 00000000 00000009\n"
             "[Fail]\n40010000 00000000 00000010\n58011000 00000000\nA8100400 000043A0\n[Ptr]\n58010000 000043B0\n54011000 00000000\nA4100400 000043B8\n[FarW]\n040000FF FFFFFF00 00000001\n04000000 000043C0 00000001\n"
             "[Stack]\n40010000 %08X %08X\n54011000 00000000\nA4100400 000043C8\n40020000 %08X %08X\n54021000 00000000\nA8200400 000043D0\n40030000 %08X %08X\n64030000 00000000 00000077\n40040000 %08X %08X\n64040000 00000000 00000077\n"
             "[Module]\n40010000 %08X %08X\n54011000 00000000\nA4100400 000043D8\n40020000 %08X %08X\n64020000 00000000 00000001\n40030000 %08X %08X\n64030000 00000000 00000002\n40040000 %08X %08X\n64040000 00000000 00000002\n"
             "[Heap]\n04100000 00000010 0000002A\n[Alias]\n04200000 00000010 00000001\n[Aslr]\n04300000 00000020 00000005\n[Loop0]\n30050000 00000000\n31050000\n[Else0]\n21000000\n[Hold]\n80000003\n04000000 00004230 00000001\n20000000\n[C4]\nC4000000 00000000 00000001\n78060000 00000001\nA8600400 00004240\n20000000\n",
             W(in), W(out), W(in + 0x100), W(out), W(lib), W(lib), W(data), W(sealed));
    heap_open = 0; as_ready = 0; start(t); static const char *const all[] = {"P2", "Q2", "Q3", "Fail", "Ptr", "FarW", "Stack", "Module", "Heap", "Alias", "Aslr", "Loop0", "Else0", "Hold", "C4"};
    for (size_t i = 0; i < sizeof all / sizeof *all; i++) set(all[i], 1);
    memcpy(sdk + 0x100, "\x33", 1); memcpy(gas + 0x100, "\x5A\x5A", 2);
    pass(); look(); CHECK(!strcmp(row("Heap"), "Heap\ton\t\t") && !strcmp(row("Alias"), "Alias\ton\t\t"), "a cheat waits for its region, still on");
    heap_open = HEAP; as_ready = 1; pass(); look();
    CHECK(rd(0x43E0) == 5 && rd(0x43E8) == 9, "a register set by an earlier cheat, or by the master, is seen by a later one of the pass");
    CHECK(rd(0x43A0) == 0x10 && strstr(row("Fail"), "access:no effect: 2 accesses out of mapped memory"), "a failed load keeps the register, the failure is counted: %s", row("Fail"));
    CHECK(rd(0x43C0) == 1 && rd(0x43C8) == 0x5A5A && rd(0x43D8) == 0x33 && gas[0x200] == 0x77 && sdk[0x100] == 0x33 && sdk[0x2000] == 2 && !sdk[0x8000], "reads and writes in reach land, the others do nothing");
    CHECK(heap[0x10] == 0x2A && gas[0x20] == 5 && strstr(row("Loop0"), "refused\t\tother:over 4000000 instructions") && strstr(row("Else0"), "refused\t\tother:mismatched else"), "the heap once it is open; a runaway loop and a lone else are off");
    alias_right = 1; hold(3); for (int i = 0; i < 9; i++) { pass(); if (i == 4) hold(1); look(); } hold(0); pass(); hold(1); pass(); look(); ticks += 2000000000; pass(); look(); ticks += 10; pass(); look();
    uint64_t p = (uint64_t)(uintptr_t)img + 0x4300; memcpy(img + 0x43B0, &p, 8); pass(); look(); CHECK(rd(0x43B8) == 0xAABBCCDD && !strcmp(row("Ptr"), "Ptr\ton\t\t"), "once the pointer is set the chase works and the note goes");
    p = (uint64_t)(uintptr_t)img + 0xC000; memcpy(img + 0x43B0, &p, 8); set("P2", 0); pass(); look(); CHECK(!rd(0x43E0), "the registers are reset at the start of every pass");
}
static void code_words(int rust, const void *a) {   // code written with the game's threads stopped
    (void)a; begin(rust); code(0x400, 0xB9004008); code(0x440, 0x54000949); code(0x500, 0x1E2E1000); code(0x410, 0x2A0003E0); code(0x304, 0x14000123);
    start("[Restore Code]\n04000000 00000400 B9004008\n[Money]\n04000000 00000400 B9004009\n[Also]\n04000000 00000400 B900400A\n[Berries]\n04000000 00000440 D503201F\n"
          "[Speed x8]\n80000100\n04000000 00000500 1E241000\n21000000\n04000000 00000500 1E2E1000\n20000000\n[Cave]\n08000000 00000600 1763D8B3 F9000102\n[Site]\n04000000 00000304 D503201F\n[Edge]\n08000000 000002FC D503201F D503201F\n[Near]\n04000000 00000308 D503201F\n"
          "[Key]\n04000000 0000C000 00000001\n[Reads it]\n14050000 00000400 B9004009\n04000000 00004500 00000001\n20000000\n[Dies]\n04000000 00000410 D503201F\n21000000\n[Odd]\n02000000 00000442 0000BEEF\n01000000 00000445 000000AA\n[Last]\n08000000 00003FFC 00000001 00000002\n");
    pass(); look(); CHECK(!stops, "no cheat on, no stop of the game's threads");
    set("Money", 1); for (int i = 0; i < 30; i++) pass();
    look(); CHECK(rd(0x400) == 0xB9004009 && stops == 1 && !strcmp(row("Money"), "Money\ton\tcode\t"), "one stop writes the word, and none while it holds the value");
    set("Money", 0); pass(); look(); CHECK(rd(0x400) == 0xB9004008 && stops == 2, "off puts the game's word back");
    set("Money", 1), set("Also", 1); pass(); look(); set("Also", 0); pass(); look(); CHECK(rd(0x400) == 0xB9004009, "the other running cheat's word, not the original");
    set("Also", 1); pass(); set("Money", 0); pass(); look(); set("Also", 0); pass(); look(); CHECK(rd(0x400) == 0xB9004008, "the last writer off: the original");
    int s = stops; set("Restore Code", 1), set("Money", 1); for (int i = 0; i < 20; i++) pass();
    look(); CHECK(rd(0x400) == 0xB9004009 && stops == s + 1, "the same pass's undo is no write"); set("Restore Code", 0);
    set("Reads it", 1); set("Money", 0); pass(); set("Money", 1); pass(); look(); CHECK(rd(0x4500) == 1, "a conditional sees a code word queued earlier in the pass");
    s = stops; set("Speed x8", 1); for (int i = 0; i < 40; i++) { hold(i / 10 & 1 ? 1ull << 8 : 0); pass(); } hold(0); pass(); look(); CHECK(stops == s + 4 && !strcmp(row("Speed x8"), "Speed x8\ton\tcode,hold\t"), "a stop only when the key changes: %d", stops - s);
    set("Site", 1), set("Edge", 1), set("Near", 1), set("Key", 1), set("Odd", 1), set("Last", 1); pass(); look(); pass(); look();
    CHECK(rd(0x304) == 0x14000123 && !rd(0x300) && rd(0x308) == 0xD503201F && strstr(row("Site"), "Site\trefused\t\trewritten:writes main+0x304, which the rewriter changed or moved") && strstr(row("Key"), "refused\t\tregion:write at main+0xC000 is past the game's image"), "a rewritten word and the host's pages are refused: %s", row("Site"));
    set("Money", 0); pass(); stop_fails = -1; s = stops; set("Money", 1); pass(); look(); CHECK(rd(0x400) == 0xB9004008 && strstr(row("Money"), "on\tcode,wait\twait:the game's threads did not stop in time"), "threads that do not stop: it waits");
    for (int i = 0; i < 9; i++) { stop_fails = i < 6 ? -2 : 0; pass(); look(); } for (int i = 0; i < 9; i++) pass(); look(); CHECK(rd(0x400) == 0xB9004009 && stops == s + 1, "then it is written");
    stood_inside = 1; set("Cave", 1); pass(); look(); CHECK(!rd(0x600) && strstr(row("Cave"), "wait:a game thread stands inside"), "a thread inside the two words: they wait"); pass();
    stood_inside = 0; pass(); look(); CHECK(rd(0x600) == 0xF9000102 && rd(0x604) == 0x1763D8B3, "then both are written"); set("Cave", 0); pass(); look();
    set("Dies", 1); pass(); pass(); look(); CHECK(rd(0x410) == 0x2A0003E0, "a cheat turned off by its own error gives its word back");
    set("Berries", 1); pass(); put("1111111111111111.enabled", "New\n"); s = stops;
    put("1111111111111111.txt", "[--SectionStart:Item--]\n[New]\n04000000 00000500 1E241000\n[Old]\n04000000 00004504 00000001\n[Money]\n04000000 00000400 B9004009\n[--SectionEnd:Item--]\n");
    CHECK(reload() == 5 && !strcmp(get("1111111111111111.enabled"), "New\nMoney\n"), "a loaded cheat keeps its switch, a new one takes the file's"); look();
    pass(); look(); CHECK(rd(0x440) == 0x54000949 && rd(0x400) == 0xB9004009 && rd(0x500) == 0x1E241000, "the cheat that is gone gives its word back");
    reload(); reload(); pass(); look(); gone("1111111111111111.txt"); CHECK(reload() == -1 && !strcmp(row("Money"), "Money\ton\tcode\t"), "a file that cannot be read leaves everything as it was"); look();
    page_odd = 1; set("Money", 0); pass(); look(); load("[A]\n04000000 00000700 00000001\n08000000 00000708 00000001 00000002\n[B]\n04000000 00000700 00000002\n"); set("A", 1), set("B", 1); pass(); look(); page_odd = 2; load("[A]\n04000000 00000704 00000001\n"); pass(); look(); page_odd = 0; pass(); look();
    char many[60000]; size_t o = 0; for (int i = 0; i < 300; i++) o += (size_t)snprintf(many + o, sizeof many - o, "[C%d]\n04000000 0000%04X 00000%03X\n08000000 0000%04X 00000001 00000%03X\n", i, 0x800 + 12 * i, i, 0x804 + 12 * i, i);
    load(many); for (int i = 0; i < 300; i++) { char n[8]; snprintf(n, sizeof n, "C%d", i); DO(nxhost_cheat_set)(n, 1); } pass(); look(); stood_inside = 1; for (int i = 0; i < 300; i += 3) { char n[8]; snprintf(n, sizeof n, "C%d", i); DO(nxhost_cheat_set)(n, 0); } pass(); look(); stood_inside = 0; pass(); look();
    load("(nothing)\n"); look();
}
static void meta(int rust, const void *a) {   // the compiled file: values, "set", never-decrease, toggles carried over
    (void)a; begin(rust);
    static const char *const head = "# cheat_anchor.py: compiled from s.cheats.toml for build 1111111111111111 on 2026-10-26\n# build 1111111111111111 9.9.9\nname\tkind\tsection\ttype\taction\tvalue\task\tvalue_words\tonce\tpair\tresolved\tnote\taddress\n";
    static const char *const txt = "[Gold]\n04000000 00004090 000001F4\n[Big]\n08000000 00004098 00000000 00000005\n[Speed]\n04000000 000040A8 3F800000\n[Signed]\n02000000 000040AC 00000001\n[HP keeps]\n[Heap keeps]\n[Silver]\n04000000 000040D4 00000001\n";
    char m[3000]; snprintf(m, sizeof m, "%sGold\tdata\tItems\tu32\tset\t500\t0..9999\t2\t1\t\texact\t\t0:0x4090\nBig\tdata\t\tu64\tset\t5\t..\t2,3\t\t\t\t\t0:0x4098\nSpeed\tdata\t\tf32\tset\t1.0\t0.5..8\t2\t\t\t\t\t0:0x40A8\nSigned\tdata\t\ts16\tset\t1\t-5..5\t2\t\t\t\t\t0:0x40AC\n"
        "HP keeps\tdata\t\ts16\tnever-decrease\t\t\t\t\t\t2/2 refs (2 exact); nxnative only\t\t0:0x40A0\nHeap keeps\tdata\t\tf32\tnever-decrease\t\t\t\t\t\t\t\t1:0x40\nLost\tunresolved\t\t\t\t\t\t\t\t\t\tanchor s_10: its function is not in this build\t\n", head);
    put("1111111111111111.meta.tsv", m); put("2222222222222222.enabled", "Silver\n"); put("1111111111111111.values", "Gold\t1234\r\nnobody\t5\nBig\t0x1122334455\nSpeed\t2.5\nSigned\t-3\n\nno tab\nGold\n");
    start(txt); CHECK(!strcmp(row("Silver"), "Silver\toff\t\t"), "no toggles of a build whose file has another source");
    static const char *const names[] = {"Gold", "Big", "Speed", "Signed"}; for (int i = 0; i < 4; i++) set(names[i], 1);
    pass(); look(); CHECK(rd(0x4090) == 1234 && rd(0x4098) == 0x22334455 && rd(0x409C) == 0x11 && rd(0x40A8) == 0x40200000 && (uint16_t)rd(0x40AC) == 0xFFFD, "the values of the player's file: %x %x %x", rd(0x4098), rd(0x40A8), rd(0x40AC));
    CHECK(!strcmp(row("Gold"), "Gold\toff\t\t") && !strcmp(get("1111111111111111.enabled"), "Big\nSpeed\nSigned\n"), "a set cheat writes once and turns itself off");
    static const char *const values[] = {"Gold\t10000\nSpeed\t0.4\nSigned\t6\nBig\t-1\n", "Gold\t-1\nSpeed\tx\nSigned\t-6\nBig\t18446744073709551615\n", "Gold\t010\nSpeed\t1e1\nSigned\t0x5\nBig\t18446744073709551616\n", "Gold\t0x10\nSpeed\t 8 \nSigned\t 4z\nBig\t+7\n", "Gold\t\nSpeed\tnan\nSigned\t70000\nBig\t5 5\n", "Gold\t\t7\nSpeed\t0x1p1\nSigned\t-0x5\nBig\t 0X1f\n"};
    for (size_t i = 0; i < sizeof values / sizeof *values; i++) { put("1111111111111111.values", values[i]); reload(); for (int k = 0; k < 4; k++) set(names[k], 1); pass(); look(); }
    set("HP keeps", 1), set("Heap keeps", 1); float f = 2; memcpy(heap + 0x40, &f, 4); wr(0x40A0, 100); pass(); wr(0x40A0, 50); f = 1; memcpy(heap + 0x40, &f, 4); pass(); look(); CHECK((uint16_t)rd(0x40A0) == 100, "a lower value is put back");
    wr(0x40A0, 200); pass(); wr(0x40A0, (uint16_t)-5); pass(); look(); CHECK((uint16_t)rd(0x40A0) == 200, "it follows an increase, and a negative s16 is lower");
    set("HP keeps", 0), set("HP keeps", 1); wr(0x40A0, 10); heap_open = 0x20; pass(); wr(0x40A0, 5); heap_open = 0; pass(); look(); CHECK((uint16_t)rd(0x40A0) == 10, "on again: from the value there then"); heap_open = HEAP;
    put("2222222222222222.meta.tsv", "# cheat_anchor.py: compiled from s.cheats.toml for build 2222222222222222 on 2026-10-25\nname\tkind\n"); gone("1111111111111111.enabled"); reload(); look();
}
static void carried(int rust, const void *a) {   // the first start of a new build: the toggles of the newest other one of the same source
    (void)a; begin(rust); static const char *const m = "# cheat_anchor.py: compiled from s.cheats.toml for build X on 2026-10-26\nname\tkind\nGold\tdata\nSilver\tdata\n";
    put("1111111111111111.meta.tsv", m); put("2222222222222222.meta.tsv", m); put("3333333333333333.meta.tsv", "# cheat_anchor.py: compiled from other.cheats.toml for build X on 2026-10-26\n"); put("4444444444444444.META.tsv", m);
    put("2222222222222222.enabled", "Silver\n"); put("3333333333333333.enabled", "Gold\n"); put("4444444444444444.enabled", "Gold\n"); put("5555555555555555.enabled", "Gold\n"); put("222222222222222.enabled", "Gold\n");
    env("DM_CHEATS_ON", ",gold,,nobody,"); start("[Gold]\n04000000 000040D0 00000001\n[Silver]\n04000000 000040D4 00000001\n");
    CHECK(!strcmp(row("Silver"), "Silver\ton\t\t") && !strcmp(row("Gold"), "Gold\ton\t\t"), "carried over by name, and DM_CHEATS_ON's in any case");
}
typedef struct { const char *name, *any, *debug, *folder, *build, *says; } way;
static void folders(int rust, const void *a) {   // which file is picked
    const way *w = a; begin(rust); char p[400]; env("DM_CHEATS_ANY_BUILD", w->any); env("DM_CHEATS_DEBUG", w->debug);
    snprintf(mods[0].build_id, sizeof mods[0].build_id, "%s", w->build ? w->build : "1111111111111111aaaaaaaaaaaaaaaa");
    if (w->folder && !*w->folder) env("DM_CHEATS", NULL), env("DM_ROOT", NULL); else if (w->folder) env("DM_CHEATS", NULL);
    static const char *const one = "[One]\n04000000 00004010 00000001\n04100000 00000018 00000002\n04000000 00000010 00000003\n"; put("readme.txt", "hello\n");
    if (strstr(w->name, "other")) put("2222222222222222.txt", one), put("2222222222222222 (old).TXT", w->any ? "x" : one), gone(w->any ? "2222222222222222 (old).TXT" : "none");
    if (strstr(w->name, "others")) put("aaaaaaaaaaaaaaaa.txt", one), put("AAAAAAAAAAAAAAAA v2.txt", one);
    if (strstr(w->name, "tree")) { snprintf(p, sizeof p, "mkdir -p '%s/atmosphere/contents/0100000000ABCDEF/cheats' '%s/contents/0100000000ABCDEF/cheats'", folder, folder); if (system(p)) abort(); put("atmosphere/contents/0100000000ABCDEF/cheats/1111111111111111.TXT", one); put("contents/0100000000ABCDEF/cheats/1111111111111111.txt", "[Two]\n20000000\n"); }
    if (strstr(w->name, "long")) put("1111111111111111aaaaaaaaaaaaaaaa.txt", one);
    if (strstr(w->name, "large")) { snprintf(p, sizeof p, "%s/1111111111111111.txt", folder); FILE *f = fopen(p, "w"); fprintf(f, "%s", one); fseek(f, 4 << 20, SEEK_SET); fputc(10, f); fclose(f); }
    if (strstr(w->name, "off")) put(".cheats-off-0100000000ABCDEF", ""), put("1111111111111111.txt", one), put("1111111111111111.enabled", "One\n");
    if (strstr(w->name, "list")) { put("1111111111111111.txt", one); put("1111111111111111.enabled", "One\n"); snprintf(p, sizeof p, "%s/main.changed.tsv", moddir); if (strstr(w->name, "no list")) unlink(p); else { FILE *f = fopen(p, "w"); fprintf(f, "# BUILD_ID 2222\n0x10 0x4\n"); fclose(f); } }
    start(NULL); set("One", 1); pass(); look(); put(".cheats-running-0100000000ABCDEF", "x"); (rust ? dm_cheats_exit : old_dm_cheats_exit)(); TRACE("%s\n", get(".cheats-running-0100000000ABCDEF")); reload(); pass(); look();
}

static void a_game_s_file(int rust, const void *a) {   // the cheat files of two games, all on, over a memory with pointers to follow
    begin(rust); char p[400]; snprintf(p, sizeof p, "%.*s../../../../tests/fixtures/profiles/%s", (int)(strrchr(__FILE__, '/') + 1 - __FILE__), __FILE__, (const char *)a);
    static char t[1 << 18]; FILE *f = fopen(p, "r"); if (!f) abort(); t[fread(t, 1, sizeof t - 1, f)] = 0; fclose(f); start(t);
    for (int round = 0; round < 60; round++) {
        for (uint64_t at = 0x4000; at < 0xC000; at += 8) { uint64_t v = R(3) ? (uint64_t)R(300) : (uint64_t)(uintptr_t)(R(2) ? img + 0x4000 : heap) + 8 * (uint64_t)R(0x700); memcpy(img + at, &v, 8); }
        for (uint64_t at = 0; at < HEAP; at += 8) { uint64_t v = R(3) ? (uint64_t)R(300) : (uint64_t)(uintptr_t)img + 0x4000 + 8 * (uint64_t)R(0xF00); memcpy(heap + at, &v, 8); }
        const char *s = status(); static char names[400][160]; int n = 0; while (*s && n < 400) { snprintf(names[n++], 160, "%.*s", (int)strcspn(s, "\t"), s); s = strchr(s, '\n') + 1; }
        for (int i = 0; i < n; i++) if (!round || !R(20)) DO(nxhost_cheat_set)(names[i], !round || R(3));
        hold(rnd() & rnd() & 0xFFFFFF); pass(); look();
    }
}

// Random files, keys, switches and reloads in one start
static void random_cheat(char *t, size_t cap) {
    static const char *const names[] = {"A", "B", "B", "C - on", "C - off", "D", "E", "F", "G - on", "G - off"}; size_t o = strlen(t);
#define ADD(...) o += (size_t)snprintf(t + o, cap - o, __VA_ARGS__)
    if (!R(9)) ADD("{%s}\n", PICK(names)); else ADD("[%s]\n", PICK(names));
    static const unsigned at[] = {0x10, 0x14, 0x18, 0x2FC, 0x2FE, 0x300, 0x306, 0x308, 0x400, 0x402, 0x404, 0x3FF8, 0x3FFE, 0x4000, 0x4004, 0x4100, 0x4108, 0xBFFC, 0xC000, 0xFFFC, 0x20000}, width[] = {1, 2, 4, 4, 8};
    for (int n = R(7); n >= 0; n--) {
        unsigned w = PICK(width), r = R(3), off = PICK(at);
        switch (R(11)) {
            case 0: case 1: case 2: case 3: ADD("0%u%d00000 %08X %08X", w, R(6) ? 0 : R(5), off, (unsigned)rnd() & 3); ADD(w == 8 ? " %08X\n" : "\n", (unsigned)R(4)); break;
            case 4: ADD("5%u0%u0000 %08X\n", w, r, off); break;
            case 5: ADD("400%u0000 00000000 %08X\n", r, off); break;
            case 6: ADD("6%u0%u0000 00000000 %08X\n", w, r, (unsigned)R(5)); break;
            case 7: ADD("8000000%d\n", 1 + R(3)); break;
            case 8: ADD("1%u0%d0000 %08X %08X%s\n", w, 1 + R(6), off, (unsigned)R(4), w == 8 ? " 00000001" : ""); break;
            case 9: ADD("20000000\n"); break;
            default: ADD(R(4) ? "780%u0000 00000001\n" : R(2) ? "21000000\n" : "%uFF00000\n", R(4) ? r : 15); break;
        }
    }
#undef ADD
}
static void at_random(int rust, const void *a) {
    rng += *(const int *)a * 7919ull; begin(rust); start("[A]\n20000000\n"); static char t[1 << 16];
    for (int step = 0; step < 4000; step++) {
        static const char *const names[] = {"A", "A #2", "B", "B #2", "C - on", "C - off", "D", "E", "F", "G - on", "G - off", "nobody"};
        switch (R(16)) {
            case 0: if (R(3)) break; t[0] = 0; for (int n = R(9); n >= 0; n--) random_cheat(t, sizeof t); if (R(5)) put("1111111111111111.txt", t); else gone("1111111111111111.txt"); if (!R(4)) put("1111111111111111.enabled", PICK(names)); reload(); break;
            case 1: case 2: case 3: case 4: DO(nxhost_cheat_set)(PICK(names), R(4) != 0); break;
            case 5: hold((uint64_t)R(4)); break;
            case 6: stop_fails = R(3) ? 0 : -1 - R(2); break;
            case 7: stood_inside = !R(4); break;
            case 8: heap_open = R(4) ? HEAP : 0; break;
            case 9: page_odd = R(9) ? 0 : 1 + R(2); break;
            case 10: wr(0x4100 + 4 * (unsigned)R(4), (unsigned)R(4)); break;
            case 11: ticks += (uint64_t)R(2000) * 1000000; pass(); break;   // (less than the ~60 Hz thread waits for could be shorter: the clock moves with the present)
            default: pass(); break;
        }
        look();
    }
}

int main(void) {
    snprintf(root, sizeof root, "/tmp/compare_cheats.XXXXXX"); if (!mkdtemp(root)) return 2;
#define MAP(n) mmap(NULL, n, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0)
    img = MAP(IMG), sdk = MAP(SDK), heap = MAP(HEAP), gas = MAP(GAS); if (mprotect(gas + GAS / 2, GAS / 2, PROT_NONE) || mprotect(sdk + 0x8000, 0x8000, PROT_READ)) return 2;
    snprintf(mods[0].name, 16, "main"), mods[0].base = img, mods[0].size = IMG, mods[0].text_end = 0x3F00, mods[0].key_page_off = 0xC000, mods[0].key_page_size = 0x4000, mods[0].patch_off = -1;
    snprintf(mods[0].build_id, sizeof mods[0].build_id, "1111111111111111aaaaaaaaaaaaaaaa");
    snprintf(mods[1].name, 16, "sdk"), mods[1].base = sdk, mods[1].size = SDK, mods[1].text_end = 0x1000, mods[1].data_off = 0x2000, mods[1].key_page_off = 0x4000, mods[1].key_page_size = 0x4000, mods[1].patch_off = 0x8000;
    snprintf(mods[2].name, 16, "main"), mods[2].nro = 1;   // an NRO called main is not main
    same_trace("switches", switches, NULL, "cheats: main's code is written", 0);
    same_trace("the VM and the memory", vm_and_memory, NULL, "[RED] cheat \"Alias\": region 2 (alias) refused", 0);
    same_trace("code words", code_words, NULL, " and others, 0 put back) with the game's threads stopped for ", 0);
    same_trace("the meta file", meta, NULL, ", with its meta file", 0);
    same_trace("a new build", carried, NULL, "2 on", 0);
    static const way ways[] = {{.name = "none", .says = "no file for build 1111111111111111"}, {.name = "others", .debug = "1", .says = "2 .txt of other builds in the folder:"}, {.name = "other", .any = "1", .says = "loading "}, {.name = "others", .any = "1", .says = "no file for build"}, {.name = "tree", .debug = "", .says = "(heap)"},
        {.name = "long", .says = "no file"}, {.name = "large", .says = "is larger than 4194304 bytes"}, {.name = "off", .says = "1 on"}, {.name = "no list", .says = "code writes are refused; rewrite them"}, {.name = "list of another build", .says = "is for build 2222, not main's"}, {.name = "tree", .build = "", .says = "has no build ID"},
        {.name = "tree", .build = "123", .says = "has no build ID"}, {.name = "tree", .folder = "root", .says = "1 cheats"}, {.name = "tree", .folder = "", .says = "cheats: off (neither DM_CHEATS nor DM_ROOT is set)"}};
    for (size_t i = 0; i < sizeof ways / sizeof *ways; i++) same_trace(ways[i].name, folders, &ways[i], ways[i].says, 0);
    same_trace("a game's file", a_game_s_file, "ocarina/cheats/E0F3CCFAF50065AE.txt", " cheats (", 0);
    same_trace("another game's file", a_game_s_file, "fortunes-weave/cheats/DB93B0125F485060.txt", " cheats (", 0);
    for (int i = 0; i < 12; i++) same_trace("at random", at_random, &i, "[dm] cheats: reloaded", 0);
    char cmd[200]; snprintf(cmd, sizeof cmd, "rm -rf '%s'", root); if (system(cmd)) return 2;
    if (!failures) printf("cheats: %ld bytes of traces the same\n", traced_bytes);
    return failures != 0;
}
