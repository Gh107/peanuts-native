// the host side of the companion runtime (engine/peanuts/peanuts.c) on a Linux PC, with the runtime itself and the rest of the host replaced by stand-ins that
// record what they are asked. peanuts.c is built as it is, as if for Android. What is checked:
//   1. the runtime is made on the tick thread, not on the thread that presents (making it stops the game's threads to patch main: from the presenting thread that stop
//      waited for a thread that waited for the present);
//   2. it ticks 60 times a second whatever the presents do, and not at all while the game is suspended;
//   3. a tick that overruns its period is not followed at once by the next one;
//   4. the page's presence: hidden until its window asks, shown while it asks, hidden when the launcher says so, and a hide that comes while the game is suspended is
//      the runtime's state after the resume, with the next show taken up again (it stuck at hidden);
//   5. the runtime reads the pad through the host each time it asks (no sample before the tick);
//   6. a read of a range the read cache still holds but the game has unmapped fails instead of faulting, and the same address reads again once it is mapped again;
//   7. a companion reaches only the game's memory: no pointer and no write into a heap page the game gave back (the read cache still lists it), pointers, reads and
//      writes in the heap's open part, a module's image and the helper block, and nothing of the host's own memory (unless the game's Unreal heap is on the host).
#define _GNU_SOURCE
#include <signal.h>
#include <sys/prctl.h>
#include <sys/uio.h>
#include "../../peanuts/peanuts.c"
// the overlay graph (rt-companion) has tests of its own (t_peanuts_frametime, tests/test_graph_old_c.py)
void pn_ft_note(void) {}
void pn_graph_frame(int (*set)(int, const void *, int, int, int), int (*state)(void)) {}
void pn_as_frame(uint64_t now_ns, int fps) { (void)now_ns; (void)fps; }   // the audio follower (peanuts_audiosync.c) has its own test, t_peanuts_audiosync
void pn_as_frame_ns(uint64_t now_ns, uint64_t dt_ns) { (void)now_ns; (void)dt_ns; }   // the same, for a game that steps by elapsed time
uint8_t *dm_fps_state;   // loader.c's frame step state page: none here, so hle.h dm_fps_elapsed_step is 0

// ---- the runtime (rt/peanuts_rt.h): what was asked of it ----
struct PnRt { int unused; };
static struct PnRt g_fake_rt;
static _Atomic int n_create, n_tick, n_present_calls, last_present = -1, n_lifecycle, tick_ms;
static _Atomic uint64_t create_thread, min_gap_ns = UINT64_MAX, last_tick_end;
static PnRtConfig g_cfg;
static char g_cfg_pkg[768];   // the package folder it was given (the host's string is on its stack)
PnRt *pn_rt_create(const PnRtConfig *c) {
    g_cfg = *c;
    snprintf(g_cfg_pkg, sizeof g_cfg_pkg, "%s", c->package_dir ? c->package_dir : "");
    atomic_store(&create_thread, (uint64_t)pthread_self());
    atomic_fetch_add(&n_create, 1);
    return &g_fake_rt;
}
void pn_rt_destroy(PnRt *rt) { (void)rt; }
void pn_rt_tick(PnRt *rt) {
    (void)rt; uint64_t t = (uint64_t)mono_ns(), e = atomic_load(&last_tick_end);
    if (e && t - e < atomic_load(&min_gap_ns)) atomic_store(&min_gap_ns, t - e);
    if (atomic_load(&tick_ms)) usleep((useconds_t)atomic_load(&tick_ms) * 1000);
    atomic_fetch_add(&n_tick, 1); atomic_store(&last_tick_end, (uint64_t)mono_ns());
}
void pn_rt_set_present(PnRt *rt, int shown) { (void)rt; atomic_store(&last_present, shown); atomic_fetch_add(&n_present_calls, 1); }
void pn_rt_lifecycle(PnRt *rt, int suspended) { (void)rt; (void)suspended; atomic_fetch_add(&n_lifecycle, 1); }
void pn_rt_set_panel(PnRt *rt, uint32_t w, uint32_t h) { (void)rt; (void)w; (void)h; }
void pn_rt_set_companions_disabled(int d) { (void)d; }
void pn_rt_touch(PnRt *rt, uint32_t f, uint32_t x, uint32_t y, int down) { (void)rt; (void)f; (void)x; (void)y; (void)down; }
int pn_rt_pad_gate(int slot, uint64_t *b, int32_t a[4]) { (void)slot; (void)b; (void)a; return 0; }
void pn_rt_pad_state(PnRt *rt, uint32_t npad, uint64_t b, const int32_t a[4]) { (void)rt; (void)npad; (void)b; (void)a; }
void pn_rt_stop_stats(uint64_t *s, uint64_t *f, uint64_t *l) { if (s) *s = 0; if (f) *f = 0; if (l) *l = 0; }
size_t pn_rt_status(PnRt *rt, char *buf, size_t n) { (void)rt; return (size_t)snprintf(buf, n, "fake"); }

// ---- the host (dm.h and friends) ----
static module_t g_one_mod; module_t *g_mod = &g_one_mod; int g_nmod;
static char g_pack[512];
int dm_lang_index(void) { return 4; }   // hle_oe.c: the game is given German (DM_LANG=de)
// The guest block (hle_svc.c) as the companion's memory gate asks after it: a block the test maps, whose first g_gb_open bytes are the heap's open part
static uint8_t *g_gb; static size_t g_gb_len, g_gb_open;
int dm_guest_as_contains(uintptr_t a) { return g_gb && a >= (uintptr_t)g_gb && a - (uintptr_t)g_gb < g_gb_len; }
uint64_t dm_guest_unmapped(uintptr_t a, size_t n) {
    uint64_t c = 0; if (!n) return 0;
    for (uintptr_t p = a & ~(uintptr_t)0xFFF; p < a + n; p += 0x1000) c += dm_guest_as_contains(p) && p - (uintptr_t)g_gb >= g_gb_open;
    return c;
}
static uint8_t *g_font_lo; static size_t g_font_len;
int dm_shared_font_contains(uintptr_t addr, size_t len) {
    if (!g_font_lo || !len || addr + (len - 1) < addr) return 0;
    uintptr_t b = (uintptr_t)g_font_lo, last = addr + (len - 1);
    return addr >= b && last - b < g_font_len;
}
static int g_ue_live; int dm_ue_heap_live(void) { return g_ue_live; }   // hle_uemalloc.c: the game's Unreal heap is on the host's malloc
const char *dm_module_dir(void) { return g_pack; }
const char *dm_main_dir(void) { return g_pack; }
void dm_guest_heap_range(uint64_t *base, size_t *open_len) { *base = 0; *open_len = 0; }
void dm_guest_write_prepare(void *addr, size_t len) { (void)addr; (void)len; }
static int (*g_hook)(void *, int, void *);
void dm_fault_hook_register(int (*fn)(void *addr, int is_write, void *uc)) { g_hook = fn; }
int plat_mem_read(uint64_t addr, void *out, size_t len) { struct iovec l = {out, len}, r = {(void *)(uintptr_t)addr, len}; return process_vm_readv(getpid(), &l, 1, &r, 1, 0) == (ssize_t)len ? 0 : -1; }
int plat_mem_write(uint64_t addr, const void *src, size_t len) { struct iovec l = {(void *)src, len}, r = {(void *)(uintptr_t)addr, len}; return process_vm_writev(getpid(), &l, 1, &r, 1, 0) == (ssize_t)len ? 0 : -1; }
uint64_t plat_slot_key_entry(unsigned slot) { (void)slot; return 0x40; }
void *dm_module_arena_tail(size_t size) { (void)size; return NULL; }
void dm_input_set(uint64_t b, int32_t lx, int32_t ly, int32_t rx, int32_t ry) { (void)b; (void)lx; (void)ly; (void)rx; (void)ry; }
void dm_companion_pad_set(uint64_t b, int32_t lx, int32_t ly, int32_t rx, int32_t ry) { (void)b; (void)lx; (void)ly; (void)rx; (void)ry; }
static _Atomic uint64_t g_pad_now; static _Atomic int n_pad_raw;
void dm_pad_raw(uint32_t *npad, uint64_t *b, int32_t a[4]) { atomic_fetch_add(&n_pad_raw, 1); if (npad) *npad = 0x20; if (b) *b = atomic_load(&g_pad_now); if (a) a[0] = a[1] = a[2] = a[3] = 0; }
void (*_Atomic dm_pad_gate)(int slot, uint64_t *buttons, int32_t axes[4]);
int dm_guest_stop_all(uint64_t t) { (void)t; return 0; }
void dm_guest_resume_all(void) {}
int dm_guest_stopped_in(uint64_t lo, uint64_t hi) { (void)lo; (void)hi; return 0; }
void dm_guest_code_range(uint64_t lo, uint64_t hi) { (void)lo; (void)hi; }
int pn_nup_is_spec(const char *spec) { (void)spec; return 0; }
pn_nup *pn_nup_open_for(const char *spec, uint64_t t, const char *b, char *why, size_t wn) { (void)spec; (void)t; (void)b; (void)why; (void)wn; return NULL; }
const char *pn_nup_describe(const pn_nup *n) { (void)n; return ""; }
void pn_nup_provider(pn_nup *n, PnRtRomfs *out) { (void)n; (void)out; }

// The host's crash handler as far as a fault goes (crash.c): the hooks first; a fault no hook takes ends the run
static void on_fault(int sig, siginfo_t *si, void *uc) { (void)sig; if (g_hook && g_hook(si->si_addr, 0, uc)) return; static const char m[] = "FAIL an unhandled fault\n"; if (write(1, m, sizeof m - 1)) {} _exit(98); }

static int g_fail;
static void check(int ok, const char *what) { printf("%s %s\n", ok ? "ok  " : "FAIL", what); g_fail += !ok; fflush(stdout); }
static void ms(int n) { usleep((useconds_t)n * 1000); }
static _Atomic int g_poll;   // the page's window: asks for its size every 33 ms while set
static void *window(void *arg) { (void)arg; for (;;) { if (atomic_load(&g_poll)) { int w, h; nxhost_peanuts_frame_size(&w, &h); } usleep(33000); } return NULL; }

int main(int argc, char **argv) {
    const char *tmp = argc > 1 ? argv[1] : getenv("TMPDIR"); if (!tmp) tmp = "/tmp";
    char cmd[2048], root[400]; snprintf(root, sizeof root, "%s/t_peanuts_host.%d", tmp, (int)getpid());
    // a code-mod build of the profile's title (<title>/mod-<hash>/pack), its companion beside the normal pack, and another title's package first in the same root
    char tid[17]; snprintf(tid, sizeof tid, "%016" PRIX64, (uint64_t)DM_GAME_PROGRAM_ID);
    snprintf(g_pack, sizeof g_pack, "%s/%s/mod-86c06ecc5c84/pack", root, tid);
    snprintf(cmd, sizeof cmd, "mkdir -p '%s' '%s/%s/peanuts/Pkg/dualscreen' '%s/%s/peanuts/APkg/dualscreen' && printf '{\"title_id\": \"%s\"}' > '%s/%s/peanuts/Pkg/dualscreen/manifest.json'"
             " && printf '{\"title_id\": \"0100000000000001\"}' > '%s/%s/peanuts/APkg/dualscreen/manifest.json'", g_pack, root, tid, root, tid, tid, root, tid, root, tid);
    if (system(cmd)) { printf("FAIL cannot make the scratch folders\n"); return 2; }
    setenv("HOME", root, 1); unsetenv("DM_ROMFS"); unsetenv("PN_COMPANION"); unsetenv("DM_AOC_DIR"); setenv("DM_TEMP", root, 1);
    struct sigaction sa = {.sa_sigaction = on_fault, .sa_flags = SA_SIGINFO}; sigemptyset(&sa.sa_mask); sigaction(SIGSEGV, &sa, NULL); sigaction(SIGBUS, &sa, NULL);
    snprintf(g_one_mod.name, sizeof g_one_mod.name, "main"); snprintf(g_one_mod.build_id, sizeof g_one_mod.build_id, "0011223344556677");
    static uint8_t image[1 << 16]; g_one_mod.base = image; g_one_mod.size = sizeof image; g_one_mod.loaded = 1; g_one_mod.text_end = 0x4000;
    pthread_t win; pthread_create(&win, NULL, window, NULL);

    // 1
    g_nmod = 1;
    for (int i = 0; i < 5; i++) { peanuts_tick(); ms(16); }   // the game presents
    for (int i = 0; i < 100 && !atomic_load(&n_create); i++) ms(10);
    check(atomic_load(&n_create) == 1 && atomic_load(&create_thread) != (uint64_t)pthread_self(), "the runtime is made once, on a thread that is not the presenting one");
    check(nxhost_peanuts_rt_state() == 1 && g_cfg.guest.stop && g_cfg.guest.stopped_in && g_cfg.pad.read && g_cfg.helper.sites_tsv, "with the host's stop, its look at the threads, its pad reader and the rewriter's site table handed to it");
    check(g_cfg.title_id == (uint64_t)DM_GAME_PROGRAM_ID && strstr(g_cfg_pkg, "/peanuts/Pkg"), "a code-mod build: the running title's own package, not another title's beside it");
    check(g_cfg.language == 4, "the companion is told the language the game is given (German)");

    // 2: no present at all from here on
    ms(100); int t0 = atomic_load(&n_tick); ms(1000); int per_s = atomic_load(&n_tick) - t0;
    check(per_s >= 55 && per_s <= 62, "60 ticks a second with no present at all");
    printf("     (%d ticks in one second)\n", per_s);

    // 4a: hidden until the window asks
    check(atomic_load(&last_present) == 0, "the page's window has not asked yet: the runtime is told the page is not shown");
    atomic_store(&g_poll, 1); ms(200);
    check(atomic_load(&last_present) == 1, "the window asks: shown");

    // 5
    int r0 = atomic_load(&n_pad_raw); uint32_t npad = 0; uint64_t b = 0; int32_t a[4];
    atomic_store(&g_pad_now, 0x1); g_cfg.pad.read(g_cfg.pad.user, &npad, &b, a); int held = b == 0x1 && npad == 0x20;
    atomic_store(&g_pad_now, 0); g_cfg.pad.read(g_cfg.pad.user, &npad, &b, a);
    check(held && b == 0 && atomic_load(&n_pad_raw) == r0 + 2, "the runtime's pad reads go to the host each time: a release is read at once");
    ms(100);
    check(atomic_load(&n_pad_raw) == r0 + 2, "and the tick takes no sample of its own");

    // 3
    atomic_store(&min_gap_ns, UINT64_MAX); atomic_store(&tick_ms, 25); ms(500); atomic_store(&tick_ms, 0);
    uint64_t gap = atomic_load(&min_gap_ns);
    check(gap != UINT64_MAX && gap >= 1900000ull, "ticks that overrun their period: at least 2 ms between the end of one and the start of the next");
    printf("     (shortest gap %.2f ms)\n", gap / 1e6);
    ms(100);

    // 2 and 4b: suspended; the launcher hides the page meanwhile; resumed; shown again
    peanuts_lifecycle(1); ms(150); t0 = atomic_load(&n_tick); ms(400);
    check(atomic_load(&n_tick) == t0 && atomic_load(&n_lifecycle) == 1, "the game is suspended: no tick, and the runtime was told of the pause");
    nxhost_peanuts_present(0);
    ms(100);
    peanuts_lifecycle(0); ms(300);
    check(atomic_load(&n_tick) > t0 && atomic_load(&n_lifecycle) == 2, "resumed: it ticks again, and was told");
    check(atomic_load(&last_present) == 0, "the hide that came during the suspension is what the runtime has after it");
    nxhost_peanuts_present(1); ms(200);
    check(atomic_load(&last_present) == 1, "and the next show is taken up (it stayed hidden for good)");
    nxhost_peanuts_present(0); ms(100);
    check(atomic_load(&last_present) == 0, "a hide while running: within a tick");
    nxhost_peanuts_present(1); ms(100);
    atomic_store(&g_poll, 0); ms(1800);
    check(atomic_load(&last_present) == 0, "a window that stopped asking (a launcher that never tells): not shown after 1.5 s");

    // 6
    size_t len = 1 << 16; uint8_t *g = mmap(NULL, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    int named = !prctl(PR_SET_VMA, PR_SET_VMA_ANON_NAME, (unsigned long)g, len, (unsigned long)"nxnative guest");
    if (!named) printf("     (this kernel does not name anonymous memory: the cached path cannot be reached, the checks below are skipped)\n");
    else {
        g_gb = g; g_gb_len = g_gb_open = len;
        memset(g, 0x5a, len); rt_ranges_refresh();
        uint32_t v = 0;
        check(rt_range_has((uint64_t)(uintptr_t)g + 0x100, 4) && rt_mem_read(NULL, (uint64_t)(uintptr_t)g + 0x100, &v, 4) == 1 && v == 0x5a5a5a5a, "a guest range is read from the cache");
        munmap(g, len);   // the game gives the memory back; the cache still has the range
        v = 7;
        int got = rt_mem_read(NULL, (uint64_t)(uintptr_t)g + 0x100, &v, 4);
        check(got == 0 && atomic_load(&g_rd_faults) == 1, "the range unmapped under the cache: the read fails, the process lives");
        check(!rt_range_has((uint64_t)(uintptr_t)g + 0x100, 4), "and the cache was read again: the range is gone from it");
        uint8_t *g2 = mmap(g, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
        prctl(PR_SET_VMA, PR_SET_VMA_ANON_NAME, (unsigned long)g2, len, (unsigned long)"nxnative guest");
        memset(g2, 0x33, len);
        check(rt_mem_read(NULL, (uint64_t)(uintptr_t)g + 0x100, &v, 4) == 1 && v == 0x33333333, "mapped again, it reads again");
        mprotect(g2, len, PROT_NONE); rt_ranges_refresh(); mprotect(g2, len, PROT_READ); rt_ranges_refresh(); mprotect(g2, len, PROT_NONE);
        check(rt_mem_read(NULL, (uint64_t)(uintptr_t)g + 0x100, &v, 4) == 0 && atomic_load(&g_rd_faults) == 2, "made inaccessible under the cache: the same");
        v = 1; int after = rt_mem_read(NULL, (uint64_t)(uintptr_t)image + 8, &v, 4);
        check(after == 1 && v == 0, "the tick thread's reads go on afterwards (a second fault would not be blocked)");
        munmap(g2, len);
    }

    // 7
    if (named) {
        size_t bl = 1 << 20; uint8_t *gb = mmap(NULL, bl, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        prctl(PR_SET_VMA, PR_SET_VMA_ANON_NAME, (unsigned long)gb, bl, (unsigned long)"nxnative guest");
        g_gb = gb; g_gb_len = g_gb_open = bl;
        memset(gb, 0x5a, bl); rt_ranges_refresh();
        uint64_t hi = (uint64_t)(uintptr_t)gb + 0x80000, lo = (uint64_t)(uintptr_t)gb + 0x1000;
        check(rt_mem_pointer(NULL, hi, 0x1000) == (uint8_t *)(uintptr_t)hi, "a mapped heap page: a pointer is handed out");
        // hle_svc.c SetHeapSize smaller: the open size first, then guest_release's fresh inaccessible mapping. The read cache still lists the released half
        g_gb_open = 0x80000;
        void *r = mmap(gb + 0x80000, 0x80000, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
        prctl(PR_SET_VMA, PR_SET_VMA_ANON_NAME, (unsigned long)r, 0x80000, (unsigned long)"nxnative guest");
        check(rt_range_has(hi, 0x1000), "(the read cache still holds the released page)");
        check(rt_mem_pointer(NULL, hi, 1) == NULL, "a page the game gave back: no pointer (a sweep's load through it was SIGSEGV)");
        check(rt_mem_pointer(NULL, hi - 8, 16) == NULL, "nor for a span that ends in it");
        uint32_t w = 0x11111111;
        check(rt_mem_write(NULL, hi, &w, 4) == 0, "nor a write");
        uint32_t v = 0;
        check(rt_mem_pointer(NULL, lo, 0x1000) != NULL && rt_mem_read(NULL, lo, &v, 4) == 1 && v == 0x5a5a5a5a, "the heap's open part: a pointer and a read");
        check(rt_mem_write(NULL, lo, &w, 4) == 1 && gb[0x1000] == 0x11, "and a write");
        // a module's image and the package's helper block
        v = 1;
        check(rt_mem_pointer(NULL, (uint64_t)(uintptr_t)image + 16, 16) != NULL && rt_mem_read(NULL, (uint64_t)(uintptr_t)image + 16, &v, 4) == 1 && v == 0, "a module's image: a pointer and a read");
        check(rt_mem_write(NULL, (uint64_t)(uintptr_t)image + 32, &w, 4) == 1 && image[32] == 0x11, "and a write");
        uint64_t hb = rt_code_block(NULL, 0x4000);
        if (!hb) printf("     (no helper block near the test's main: its checks are skipped)\n");
        else check(rt_mem_pointer(NULL, hb + 0x100, 64) != NULL && rt_mem_write(NULL, hb + 0x200, &w, 4) == 1 && rt_mem_read(NULL, hb + 0x200, &v, 4) == 1 && v == w,
                   "the helper block (the load plan's mailbox): a pointer, a write and a read");
        // host memory that is not the game's: a package's absolute address or a followed pointer must not reach it
        static uint8_t host_only[64] = {0x77};
        uint64_t ho = (uint64_t)(uintptr_t)host_only;
        v = 0; w = 0x22222222;
        check(rt_mem_read(NULL, ho, &v, 4) == 0 && v == 0, "host memory outside the game's: a read is refused");
        check(rt_mem_write(NULL, ho, &w, 4) == 0 && host_only[0] == 0x77, "a write is refused");
        check(rt_mem_pointer(NULL, ho, 4) == NULL, "and no pointer");
        g_ue_live = 1;   // a game whose Unreal heap is on the host's malloc: that memory stays readable and writable, never by pointer
        check(rt_mem_read(NULL, ho, &v, 4) == 1 && v == 0x77 && rt_mem_write(NULL, ho, &w, 4) == 1 && host_only[0] == 0x22 && rt_mem_pointer(NULL, ho, 4) == NULL,
              "with the Unreal heap on the host: host memory reads and writes, still no pointer");
        g_ue_live = 0;
        // host-allocated shared font mappings (hle_sdk16.c): read-only access for companions, no writes and no direct pointers
        static uint8_t fake_font[64] = {0x42, 0x46, 0x54, 0x54};
        g_font_lo = fake_font; g_font_len = 32;
        uint64_t sf = (uint64_t)(uintptr_t)fake_font;
        v = 0; w = 0x33333333;
        check(rt_mem_read(NULL, sf, &v, 4) == 1 && v == 0x54544642, "shared font memory: read allowed");
        check(rt_mem_read(NULL, sf + 30, &v, 4) == 0, "shared font memory: span past end refused");
        check(rt_mem_write(NULL, sf, &w, 4) == 0 && fake_font[0] == 0x42, "shared font memory: write refused");
        check(rt_mem_pointer(NULL, sf, 4) == NULL, "shared font memory: no direct pointer");
        g_font_lo = NULL; g_font_len = 0;
        munmap(gb, bl); g_gb = NULL;
    }
    snprintf(cmd, sizeof cmd, "rm -rf '%s'", root); if (system(cmd)) {}
    if (g_fail) printf("FAILED: %d\n", g_fail); else printf("all passed\n");
    fflush(stdout); _exit(g_fail ? 1 : 0);
}
