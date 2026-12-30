// SPDX-License-Identifier: GPL-3.0-only
// The companion's side of the host in Rust (src/host.rs) against the C it was ported from (archive/c-reference/engine/peanuts/peanuts.c), which is built as it was,
// as if for Android. The runtime and the rest of the host are stand-ins that record what they are asked. Three runs, each in a process of its own:
//   1. both at once over the same modules, files and commands: the same snapshots, scans, configuration, reads, pages and pace;
//   2. and 3. each alone through the behaviour the C's own test held:
//      - the runtime is made on a thread that is not the presenting one, which a stop of the game's threads would wait for;
//      - 60 ticks a second, none while the game is suspended, none made up for;
//      - the window's polls, the launcher's word and the suspension control the page's presence;
//      - each pad request reads the current state;
//      - reads survive a range that goes away, and only the game's live memory is reached.
#define _GNU_SOURCE
#include <math.h>
#include <signal.h>
#include <sys/prctl.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <utime.h>
#include "dm.h"
#define SIDE(name) old_##name
#define peanuts_tick SIDE(tick)
#define peanuts_lifecycle SIDE(lifecycle)
#define peanuts_frame_polls SIDE(polls)
#define nxhost_peanuts_snapshot SIDE(snapshot)
#define nxhost_peanuts_frame_size SIDE(frame_size)
#define nxhost_peanuts_frame SIDE(frame)
#define nxhost_peanuts_frame_again SIDE(frame_again)
#define nxhost_peanuts_touch SIDE(touch)
#define nxhost_peanuts_panel SIDE(panel)
#define nxhost_peanuts_present SIDE(present)
#define nxhost_peanuts_rt_state SIDE(rt_state)
#define nxhost_peanuts_haptic SIDE(haptic)
#include "../../../../archive/c-reference/engine/peanuts/peanuts.c"
#undef peanuts_tick
#undef peanuts_lifecycle
#undef peanuts_frame_polls
#undef nxhost_peanuts_snapshot
#undef nxhost_peanuts_frame_size
#undef nxhost_peanuts_frame
#undef nxhost_peanuts_frame_again
#undef nxhost_peanuts_touch
#undef nxhost_peanuts_panel
#undef nxhost_peanuts_present
#undef nxhost_peanuts_rt_state

// the Rust
void peanuts_tick(void); void peanuts_lifecycle(int suspended); unsigned peanuts_frame_polls(void);
size_t nxhost_peanuts_snapshot(char *out, size_t n); void nxhost_peanuts_frame_size(int *w, int *h); int nxhost_peanuts_frame(void *out, int w, int h);
void nxhost_peanuts_frame_again(void); void nxhost_peanuts_touch(int id, float x, float y, int down); void nxhost_peanuts_panel(int w, int h);
void nxhost_peanuts_present(int shown); int nxhost_peanuts_rt_state(void); int pn_companion_pulse(void);

typedef struct {
    const char *name;
    void (*tick)(void); void (*lifecycle)(int); unsigned (*polls)(void); size_t (*snapshot)(char *, size_t); void (*frame_size)(int *, int *);
    int (*frame)(void *, int, int); void (*frame_again)(void); void (*touch)(int, float, float, int); void (*panel)(int, int); void (*present)(int); int (*rt_state)(void);
} side_t;
static const side_t OLD = {"the old C", old_tick, old_lifecycle, old_polls, old_snapshot, old_frame_size, old_frame, old_frame_again, old_touch, old_panel, old_present, old_rt_state};
static const side_t NEW = {"the Rust", peanuts_tick, peanuts_lifecycle, peanuts_frame_polls, nxhost_peanuts_snapshot, nxhost_peanuts_frame_size, nxhost_peanuts_frame,
                           nxhost_peanuts_frame_again, nxhost_peanuts_touch, nxhost_peanuts_panel, nxhost_peanuts_present, nxhost_peanuts_rt_state};

// ---- the runtime (rt/peanuts_rt.h): what was asked of it ----
struct PnRt { int unused; };
static struct PnRt g_fake_rt[2];
static _Atomic int n_create, n_tick, n_present_calls, last_present = -1, n_lifecycle, tick_ms;
static _Atomic uint64_t create_thread, min_gap_ns = UINT64_MAX, last_tick_end;
static PnRtConfig g_cfg[2];
static char g_cfg_text[2][4096];   // what it points to is its maker's
static char g_told[256];           // the last touch or panel
static const char *text_of(const char *s) { return s ? s : "(none)"; }
PnRt *pn_rt_create(const PnRtConfig *c) {
    int n = atomic_load(&n_create);
    g_cfg[n] = *c;
    snprintf(g_cfg_text[n], sizeof g_cfg_text[n], "package %s\nromfs %s\noverlay %s\ndata %s\nsave %s\nsysfont %s\ntitle %" PRIx64 "\nbuild %s\nmain %" PRIx64 " %" PRIx64
             "\npanel %u x %u\nlog %d\nlanguage %d\nslot %x\ntext end %" PRIx64 "\nsites %s\nprovider %d\n",
             c->package_dir, text_of(c->romfs_dir), text_of(c->romfs_overlay_dirs), text_of(c->data_dir), text_of(c->save_dir), text_of(c->sysfont_dir), c->title_id, c->build_id_hex,
             c->main_base, c->main_size, c->panel_w, c->panel_h, c->log_level, c->language, c->helper.slot18_offset, c->helper.text_end, text_of(c->helper.sites_tsv), c->romfs.open != NULL);
    atomic_store(&create_thread, (uint64_t)pthread_self());
    atomic_fetch_add(&n_create, 1);
    return &g_fake_rt[n];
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
void pn_rt_set_panel(PnRt *rt, uint32_t w, uint32_t h) { (void)rt; snprintf(g_told, sizeof g_told, "panel %u %u", w, h); }
void pn_rt_set_companions_disabled(int d) { (void)d; }
void pn_rt_touch(PnRt *rt, uint32_t f, uint32_t x, uint32_t y, int down) { (void)rt; snprintf(g_told, sizeof g_told, "touch %u %u %u %d", f, x, y, down); }
int pn_rt_pad_gate(int slot, uint64_t *b, int32_t a[4]) { (void)a; *b = (uint64_t)slot; return 1; }
void pn_rt_pad_state(PnRt *rt, uint32_t npad, uint64_t b, const int32_t a[4]) { (void)rt; (void)npad; (void)b; (void)a; }
void pn_rt_stop_stats(uint64_t *s, uint64_t *f, uint64_t *l) { if (s) *s = 0; if (f) *f = 0; if (l) *l = 0; }
size_t pn_rt_status(PnRt *rt, char *buf, size_t n) { (void)rt; return (size_t)snprintf(buf, n, "fake page=x"); }

// ---- the host (dm.h and friends) ----
dm_game_profile_t g_profile;
uint8_t *dm_fps_state;   // loader.c's frame step state page
static module_t g_mods[3]; module_t *g_mod = g_mods; int g_nmod;
static char g_pack[512];
int dm_lang_index(void) { return 4; }   // rt-horizon host_os/oe.rs: the game is given German (DM_LANG=de)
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
static int g_ue_live; int dm_ue_heap_live(void) { return g_ue_live; }   // rt-horizon ue_malloc/heap.rs: the game's Unreal heap is on the host's malloc
const char *dm_module_dir(void) { return g_pack; }
const char *dm_main_dir(void) { return g_pack; }
void dm_guest_heap_range(uint64_t *base, size_t *open_len) { *base = 0x1234; *open_len = 0x5678; }
void dm_guest_write_prepare(void *addr, size_t len) { (void)addr; (void)len; }
static int (*g_hook[2])(void *, int, void *); static int g_nhook;
void dm_fault_hook_register(int (*fn)(void *addr, int is_write, void *uc)) { g_hook[g_nhook++] = fn; }
static int g_vm_refused;   // a policy that refuses process_vm_writev
int plat_mem_read(uint64_t addr, void *out, size_t len) { struct iovec l = {out, len}, r = {(void *)(uintptr_t)addr, len}; return process_vm_readv(getpid(), &l, 1, &r, 1, 0) == (ssize_t)len ? 0 : -1; }
int plat_mem_write(uint64_t addr, const void *src, size_t len) { if (g_vm_refused) { errno = EPERM; return -1; } struct iovec l = {(void *)src, len}, r = {(void *)(uintptr_t)addr, len}; return process_vm_writev(getpid(), &l, 1, &r, 1, 0) == (ssize_t)len ? 0 : -1; }
uint64_t plat_slot_key_entry(unsigned slot) { return 0x40 + slot; }
void *dm_module_arena_tail(size_t size) { (void)size; return NULL; }
static char g_pad[128];
void dm_companion_pad_set(uint64_t b, int32_t lx, int32_t ly, int32_t rx, int32_t ry) { snprintf(g_pad, sizeof g_pad, "%" PRIx64 " %d %d %d %d", b, lx, ly, rx, ry); }
static _Atomic uint64_t g_pad_now; static _Atomic int n_pad_raw;
void dm_pad_raw(uint32_t *npad, uint64_t *b, int32_t a[4]) { atomic_fetch_add(&n_pad_raw, 1); if (npad) *npad = 0x20; if (b) *b = atomic_load(&g_pad_now); if (a) a[0] = a[1] = a[2] = a[3] = 0; }
void (*_Atomic dm_pad_gate)(int slot, uint64_t *buttons, int32_t axes[4]);
static int g_stop; int dm_guest_stop_all(uint64_t t) { (void)t; return g_stop; }
void dm_guest_resume_all(void) {}
int dm_guest_stopped_in(uint64_t lo, uint64_t hi) { return (int)(hi - lo); }
static uint64_t g_code[2]; void dm_guest_code_range(uint64_t lo, uint64_t hi) { g_code[0] = lo; g_code[1] = hi; }
int nxhost_overlay_set(int slot, const void *px, int w, int h, int stride) { (void)slot; (void)px; (void)w; (void)h; (void)stride; return 0; }
int nxhost_overlay_state(void) { return -1; }
int dm_account_start_save_dir(const char *base, char *out, size_t cap) { snprintf(out, cap, "%s_user_1", base); return 0; }
// the pace (rt-scheduler audio_follow.rs) as the frame told it
static char g_pace[64]; static int g_gfps = 60, g_limit, g_plan, g_unreal; static uint64_t g_given;
void pn_as_frame(uint64_t now_ns, int fps) { (void)now_ns; snprintf(g_pace, sizeof g_pace, "%d fps", fps); }
void pn_as_frame_ns(uint64_t now_ns, uint64_t dt_ns) { (void)now_ns; if (dt_ns == g_given || dt_ns == 66666667ull) snprintf(g_pace, sizeof g_pace, "%" PRIu64 " ns", dt_ns); else snprintf(g_pace, sizeof g_pace, "measured"); }
int nvn_game_fps(void) { return g_gfps; }
int nxhost_fps_limit_get(void) { return g_limit; }
int dm_fps_lock_unreal(void) { return g_unreal; }
int dm_fps_plan_step_take(uint64_t *ns) { *ns = g_given; return g_plan; }
uint64_t vka_frame(void) { return 777; } double gpb_gpu_ms(uint64_t f) { (void)f; return -1; }
// The test's RomFS is a folder: the image provider is asked whether the spec is one of its, and must never be opened
static int no_split(const char *spec, char *file, size_t fn, char *sel, size_t sn) { return 0; }
static int no_dump(const char *spec) { return 0; }
const struct pn_nup_ops { void *split, *open, *close, *read, *pin, *unpin, *is_dump, *dump_open, *describe, *dump_read, *nx_read; } pn_nup_images = {.split = no_split, .is_dump = no_dump};

// The host's crash handler as far as a fault goes (crash.c): the hooks first; a fault no hook takes ends the run
static void on_fault(int sig, siginfo_t *si, void *uc) {
    (void)sig; for (int i = 0; i < g_nhook; i++) if (g_hook[i](si->si_addr, 0, uc)) return;
    static const char m[] = "FAIL an unhandled fault\n"; if (write(1, m, sizeof m - 1)) {} _exit(98);
}

static int g_fail;
static void check(int ok, const char *what) { if (!ok) printf("FAIL %s\n", what); g_fail += !ok; fflush(stdout); }
static void ms(int n) { usleep((useconds_t)n * 1000); }
static char g_root[400];
static uint8_t g_image[1 << 16];

static void put(const char *name, const char *text, size_t len) {   // a file under the scratch folder, one second younger than the one before
    static time_t at = 1700000000;
    char path[900]; snprintf(path, sizeof path, "%s/%s", g_root, name);
    FILE *f = fopen(path, "wb"); if (!f || fwrite(text, 1, len, f) != len || fclose(f)) { printf("FAIL cannot write %s\n", path); _exit(2); }
    utime(path, &(struct utimbuf){++at, at});
}

// a code-mod build of the profile's title (<title>/mod-<hash>/pack), its companion beside the normal pack, and other folders of the same root that must not be taken
static void world(const char *tmp) {
    snprintf(g_root, sizeof g_root, "%s/compare_host.%d", tmp, (int)getpid());
    g_profile.program_id = 0x0100000000000002ull;
    void pn_companion_profile(uint64_t program_id, int own_audio_clock); pn_companion_profile(g_profile.program_id, 0);
    snprintf(g_pack, sizeof g_pack, "%s/0100000000000002/mod-86c06ecc5c84/pack", g_root);
    char cmd[4096];
    snprintf(cmd, sizeof cmd, "cd / && mkdir -p '%s' '%s/peanuts' '%s/game/base/romfs' '%s/aoc' && cd '%s' && P=0100000000000002/peanuts && for d in Pkg APkg Pkg.new Pkg.old .hidden Empty; do mkdir -p $P/$d/dualscreen; done"
             " && printf '{\"title_id\": \"0100000000000002\"}' | tee $P/Pkg/dualscreen/manifest.json $P/Pkg.new/dualscreen/manifest.json $P/Pkg.old/dualscreen/manifest.json > $P/.hidden/dualscreen/manifest.json"
             " && printf '{\"title_id\": \"0100000000000001\"}' > $P/APkg/dualscreen/manifest.json", g_pack, g_root, g_root, g_root, g_root);
    if (system(cmd)) { printf("FAIL cannot make the scratch folders\n"); _exit(2); }
    char v[900];
    setenv("HOME", g_root, 1); setenv("DM_TEMP", g_root, 1); unsetenv("PN_COMPANION"); unsetenv("DM_PROGRAM_ID"); unsetenv("DM_AUDIO_CLOCK");
    snprintf(v, sizeof v, "%s/game/updates/65536/romfs", g_root); setenv("DM_ROMFS", v, 1);
    snprintf(v, sizeof v, "%s/files/aoc/0100000000000002", g_root); setenv("DM_AOC_DIR", v, 1);
    snprintf(v, sizeof v, "%s/files", g_root); mkdir(v, 0700);
    snprintf(v, sizeof v, "%s/save//", g_root); setenv("DM_SAVE", v, 1); setenv("DM_ROMFS_OVERLAY", "/mods/a:/mods/b", 1);
    setenv("PN_BUILD_ID", "0011223344556677AABBCCDDEEFF00112233445566778899AABBCCDDEEFF0011", 1);
    // two rewritten runs of main, one a page further, and the file's own bytes of them
    char orig[0x30]; memset(orig, 0x77, sizeof orig);
    snprintf(cmd, sizeof cmd, "0100000000000002/mod-86c06ecc5c84/pack/main.changed.tsv"); static const char tsv[] = "# offset\tlength\n2000\t10\n0x3008\t0x20\n"; put(cmd, tsv, sizeof tsv - 1);
    snprintf(cmd, sizeof cmd, "0100000000000002/mod-86c06ecc5c84/pack/main.orig.bin"); put(cmd, orig, sizeof orig);
    struct sigaction sa = {.sa_sigaction = on_fault, .sa_flags = SA_SIGINFO}; sigemptyset(&sa.sa_mask); sigaction(SIGSEGV, &sa, NULL); sigaction(SIGBUS, &sa, NULL);
    module_t *m = &g_mods[0]; snprintf(m->name, sizeof m->name, "main"); snprintf(m->build_id, sizeof m->build_id, "0011223344556677");
    m->base = g_image; m->size = sizeof g_image; m->loaded = 1; m->text_end = 0x4000;
    g_mods[1] = *m; snprintf(g_mods[1].name, sizeof m->name, "ro.nro"); g_mods[1].nro = 1; g_mods[1].size = 0;
    static uint8_t data[8192]; g_mods[2] = *m; snprintf(g_mods[2].name, sizeof m->name, "subsdk0"); g_mods[2].base = data; g_mods[2].size = sizeof data;
}
static void clean(void) { char cmd[500]; snprintf(cmd, sizeof cmd, "rm -rf '%s'", g_root); if (system(cmd)) {} }

// ---- 1. both at once ----
static char g_shot[2][8192], g_out[2][1 << 19];
static size_t slurp(const char *name, char *to, size_t cap) {
    char path[900]; snprintf(path, sizeof path, "%s/%s", g_root, name);
    FILE *f = fopen(path, "rb"); size_t n = f ? fread(to, 1, cap - 1, f) : 0; if (f) fclose(f); to[n] = 0; return n;
}
static void both(void (*f)(const side_t *)) { f(&OLD); f(&NEW); }
static void two_ticks(const side_t *s) { s->tick(); s->tick(); }
static void shoot(int k, const side_t *s) { s->snapshot(g_shot[k], sizeof g_shot[k]); }
static void same(const char *what) {   // the snapshots of both now
    shoot(0, &OLD); shoot(1, &NEW);
    if (strcmp(g_shot[0], g_shot[1])) { printf("FAIL %s: another snapshot\n--- the old C\n%s--- the Rust\n%s", what, g_shot[0], g_shot[1]); g_fail++; }
}
static void chains(const char *text, size_t len, const char *what) { put("peanuts/chains.tsv", text, len); both(two_ticks); same(what); }
// Whether a snapshot has all of a scan that is over: it says how many it found before it lets go of their lines, and a snapshot made in between lacks them
static int scan_told(const char *shot) {
    const char *state = strstr(shot, "scan=");
    return state && !strstr(state, ": running") && (!strstr(state, " candidates") || strstr(state, ": 0 candidates") || strstr(state, "\ncand0="));
}
static void scan(const char *command) {   // one after the other: both write the same file
    static char zero[1]; const side_t *sides[2] = {&OLD, &NEW};
    char line[200]; snprintf(line, sizeof line, "%s\n", command);
    put("peanuts/scan.txt", line, strlen(line));
    for (int k = 0; k < 2; k++) {
        put("peanuts/scan-out.txt", zero, 0);
        for (int i = 0; i < 300; i++) {
            two_ticks(sides[k]); ms(20); shoot(k, sides[k]);
            if (i > 2 && scan_told(g_shot[k])) break;
        }
        // the frames differ, as one side waited longer
        slurp("peanuts/scan-out.txt", g_out[k], sizeof g_out[k]);
    }
    char *a = strstr(g_shot[0], "\nbuild="), *b = strstr(g_shot[1], "\nbuild=");
    if (!a || !b || strcmp(a, b) || strcmp(g_out[0], g_out[1])) { printf("FAIL scan \"%s\"\n--- the old C\n%s%.600s--- the Rust\n%s%.600s", command, g_shot[0], g_out[0], g_shot[1], g_out[1]); g_fail++; }
    if (getenv("SHOW")) printf("%s\n%s", command, strstr(g_shot[0], "scan="));
}
static void pace(const char *what, const char *want) {
    static char first[64];
    OLD.tick(); ms(3); OLD.tick(); snprintf(first, sizeof first, "%s", g_pace); NEW.tick(); ms(3); NEW.tick();
    if (strcmp(first, g_pace) || strcmp(first, want)) { printf("FAIL the pace, %s: \"%s\" and \"%s\", not \"%s\"\n", what, first, g_pace, want); g_fail++; }
}
static int at_once(const char *tmp) {
    world(tmp);
    // before a module is loaded: nothing starts
    both(two_ticks); check(!atomic_load(&n_create) && !OLD.rt_state() && !NEW.rt_state(), "no module: the runtime waits");
    g_nmod = 3;
    // the pack's main.orig.bin is being made: the runtime waits for it
    char part[700]; snprintf(part, sizeof part, "%s/main.orig.bin.part", g_pack); FILE *f = fopen(part, "w"); if (f) fclose(f);
    both(two_ticks); ms(150); both(two_ticks); check(!atomic_load(&n_create), "main.orig.bin is being made: the runtime waits");
    unlink(part); ms(150);
    OLD.tick(); for (int i = 0; i < 200 && OLD.rt_state() != 1; i++) ms(10);
    NEW.tick(); for (int i = 0; i < 200 && NEW.rt_state() != 1; i++) ms(10);
    check(atomic_load(&n_create) == 2, "both make the runtime");
    if (strcmp(g_cfg_text[0], g_cfg_text[1])) { printf("FAIL another configuration\n--- the old C\n%s--- the Rust\n%s", g_cfg_text[0], g_cfg_text[1]); g_fail++; }
    check(strstr(g_cfg_text[0], "/peanuts/Pkg\n") && strstr(g_cfg_text[0], "/game/base/romfs\n") && strstr(g_cfg_text[0], "_user_1\n") && strstr(g_cfg_text[0], "build 0011223344556677AABB"), "and the one expected");
    if (getenv("SHOW")) printf("%s", g_cfg_text[0]);
    // the frames so far differ by none: the same ticks on both sides
    same("the first frames");

    // chains
    struct { uint8_t raw[64]; uint64_t next; float f; double d; char s[80]; } *v = (void *)(g_image + 0x100);
    for (int i = 0; i < 64; i++) v->raw[i] = (uint8_t)(0xf3 - 7 * i);
    v->next = (uint64_t)(uintptr_t)v; v->f = -1234.5678f; v->d = 6.02214076e23; snprintf(v->s, sizeof v->s, "two\nlines \xe3\x81\x82 and a tail that is longer than sixty-three bytes for the cut");
    char t[16384]; int n = 0;
#define L(...) n += snprintf(t + n, sizeof t - (size_t)n, __VA_ARGS__)
    static const char *types[] = {"u8", "u16", "u32", "u64", "s8", "s16", "s32", "s64", "f32", "f64", "str", "what", "toolongtype"};
    L("# a comment\n\n\r\n");
    for (unsigned i = 0; i < sizeof types / sizeof *types; i++) L("v_%s\t%s\tmain+0x100\n", types[i], types[i]);
    L("float\tf32\tmain+0x%zx\n", 0x100 + offsetof(__typeof__(*v), f)); L("double\tf64\tmain+0x%zx\r\n", 0x100 + offsetof(__typeof__(*v), d));
    L("text\tstr\tmain+0x%zx\n", 0x100 + offsetof(__typeof__(*v), s)); L("follow\tu32\tmain+0x%zx,8\n", 0x100 + offsetof(__typeof__(*v), next));
    L("twice\tu32\tmain+0x%zx,0x%zx,010\n", 0x100 + offsetof(__typeof__(*v), next), offsetof(__typeof__(*v), next)); L("null\tu32\tmain+0x100,0\n"); L("absolute\tu8\tabs+%#lx\n", (unsigned long)(uintptr_t)v);
    L("unmapped\tstr\tabs+0x10\n"); L("no module\tu8\tsdk+0\n"); L("a nro\tu8\tro.nro+0\n"); L("no plus\tu8\tmain\n"); L("no spec\tu8\n"); L("a name that is far longer than thirty-one bytes\tu8\tmain+1\n");
    L("a module that is\tu8\tmuch too long a name+1\n"); L("nine\tu8\tabs+1,2,3,4,5,6,7,8,9,10\n"); L("minus\tu64\tmain+0x101,-1\n"); L("wide   \t\t u8\tmain+0x102\n");
    chains(t, (size_t)n, "chains of every type");
    if (getenv("SHOW")) printf("%s", g_shot[0]);
    n = 0; for (int i = 0; i < 90; i++) L("chain_number_%d\tstr\tmain+0x%zx\n", i, 0x100 + offsetof(__typeof__(*v), s)); chains(t, (size_t)n, "more chains than there is room, and a snapshot that does not fit");
    check(strlen(g_shot[0]) == 4095, "(cut at its size)");
    memset(t, 'x', 1500); t[1500] = '\n'; memcpy(t + 1501, "z\tu8\tmain+0\n", 12); chains(t, 1513, "a line that is too long");
    chains("a\0b\tu8\tmain+0\nb\tu8\tmain+0x100\n", 32, "a zero in a line"); chains("", 0, "an empty file");
    { char p[700]; snprintf(p, sizeof p, "%s/peanuts/chains.tsv", g_root); unlink(p); both(two_ticks); same("no file"); }

    // the scanner over the modules and a guest block
    size_t len = 3 << 20; uint8_t *g = mmap(NULL, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    int named = !prctl(PR_SET_VMA, PR_SET_VMA_ANON_NAME, (unsigned long)g, len, (unsigned long)"nxnative guest");
    if (!named) printf("(this kernel does not name anonymous memory: the guest block's checks are skipped)\n");
    uint32_t *w = (uint32_t *)g; for (int i = 0; i < 40; i++) w[1000 * i + 7] = 0xBEEF; w[3] = (uint32_t)-5; ((float *)g)[5] = 3.14159f; ((float *)g)[6] = NAN; *(uint64_t *)(g + 64) = (uint64_t)(uintptr_t)g + 0x300;
    memcpy(g_image + 0x8000, &(uint32_t){0xBEEF}, 4);
    scan("new u32 0xBEEF"); scan("unchanged"); w[7] = 0xBEF0; w[1007] = 0xBEEE; scan("inc"); scan("new u32 48879"); w[2007] = 1; scan("dec"); scan("new u32 0xBEEF"); w[3007] = 1; scan("changed");
    scan("next = 1"); scan("next != 1"); scan("new s32 -5"); scan("next < 0"); scan("next > 0"); scan("new f32 3.1416"); scan("next = 3.1416"); scan("next ! 3"); scan("new u8 0xf3"); scan("new u16 0xecf3");
    scan("new u64 1"); scan("new odd 0xBEEF"); scan("clear"); scan("next = 1"); scan("nonsense"); scan("new u32"); scan("a word that is longer than fifteen"); scan("  ptr   0"); scan("");
    { char p[100]; snprintf(p, sizeof p, "ptr %lx", (unsigned long)(uintptr_t)g + 0x310); scan(p); snprintf(p, sizeof p, "ptr 0x%lx 8", (unsigned long)(uintptr_t)g + 0x310); scan(p); }

    // the pace
    pace("a game at 60", "60 fps"); g_gfps = 30; g_limit = 45; pace("a limit above its rate", "30 fps"); g_limit = 20; pace("a limit below its rate", "20 fps");
    g_plan = 1; g_given = 16683350; pace("a planned step", "16683350 ns"); g_unreal = 1; pace("an Unreal game", "measured"); g_unreal = 0;
    static uint32_t state[32]; state[15] = 1; dm_fps_state = (uint8_t *)state; pace("an elapsed-time step", "measured"); ms(80); g_given = 0; OLD.tick(); char first[64]; strcpy(first, g_pace); NEW.tick(); (void)first;
    dm_fps_state = NULL; g_plan = 0;

    // reads and writes through each side's configuration
    g_gb = g; g_gb_len = g_gb_open = len; uint64_t base = (uint64_t)(uintptr_t)g_image, gb = (uint64_t)(uintptr_t)g;
    for (int i = 0; i < 0x4000; i++) g_image[i] = (uint8_t)(i * 31 >> 3);
    struct { uint64_t at; size_t len; } spans[] = {{base, 16}, {base + 0x1ff8, 8}, {base + 0x1ff8, 9}, {base + 0x1ff0, 0x40}, {base + 0x2000, 0x10}, {base + 0x2004, 4}, {base + 0x200f, 2}, {base + 0x2010, 8}, {base + 0x1000, 0x3000},
        {base + 0x3000, 8}, {base + 0x3000, 9}, {base + 0x3027, 2}, {base + 0x3028, 4}, {base + 0x4000, 4}, {base + sizeof g_image - 4, 4}, {base + sizeof g_image - 4, 5}, {gb, 1}, {gb + 5, 3}, {gb + 1, 0xfff}, {gb + len - 1, 1}, {gb + len - 1, 2},
        {gb, 0}, {UINT64_MAX, 2}, {(uint64_t)(uintptr_t)&g_fail, 4}, {8, 8}};
    ms(2300);   // the tick threads read /proc/self/maps again
    static uint8_t got[2][0x4000];
    for (unsigned i = 0; i < sizeof spans / sizeof *spans; i++) {
        int ok[2], re[2]; uint8_t *p[2];
        for (int k = 0; k < 2; k++) {
            memset(got[k], 0, sizeof got[k]); ok[k] = g_cfg[k].memory.read(NULL, spans[i].at, got[k], spans[i].len); if (!ok[k]) memset(got[k], 0, sizeof got[k]);
            p[k] = g_cfg[k].memory.pointer_at(NULL, spans[i].at, spans[i].len); re[k] = g_cfg[k].helper.code_rewritten(NULL, spans[i].at, spans[i].len);
        }
        char what[100]; snprintf(what, sizeof what, "span %u: read %d and %d, pointer %d and %d, rewritten %d and %d", i, ok[0], ok[1], p[0] != NULL, p[1] != NULL, re[0], re[1]);
        check(ok[0] == ok[1] && p[0] == p[1] && re[0] == re[1] && !memcmp(got[0], got[1], sizeof got[0]), what);
    }
    check(g_cfg[1].memory.read(NULL, base + 0x2004, got[1], 4) && got[1][0] == 0x77, "a rewritten run reads as the file has it");
    for (int k = 0; k < 2; k++) {
        uint32_t x = 0x01020304u + (uint32_t)k, y = 0; uint64_t h = 0, o = 0;
        check(g_cfg[k].memory.write(NULL, gb + 0x100, &x, 4) == 1 && g_cfg[k].memory.read(NULL, gb + 0x100, &y, 4) == 1 && x == y, "a write arrives");
        g_vm_refused = 1; x += 100; static uint8_t big[10000]; memset(big, 0x40 + k, sizeof big);
        check(g_cfg[k].memory.write(NULL, gb + 0x100, &x, 4) == 1 && g_cfg[k].memory.write(NULL, gb + 0x10000, big, sizeof big) == 1 && !memcmp(g + 0x100, &x, 4) && !memcmp(g + 0x10000, big, sizeof big), "through a pipe too");
        mprotect(g + 0x20000, 0x1000, PROT_READ); check(g_cfg[k].memory.write(NULL, gb + 0x20000, &x, 4) == 0, "a page that is read-only: refused"); mprotect(g + 0x20000, 0x1000, PROT_READ | PROT_WRITE);
        g_vm_refused = 0;
        g_cfg[k].memory.heap_range(NULL, &h, &o); check(h == 0x1234 && o == 0x5678, "the heap's range");
        g_stop = 0; int s0 = g_cfg[k].guest.stop(NULL, 5); g_stop = -2; int s2 = g_cfg[k].guest.stop(NULL, 5); g_stop = -1; int s1 = g_cfg[k].guest.stop(NULL, 5);
        check(s0 == 1 && s2 == -1 && s1 == 0 && g_cfg[k].guest.stopped_in(NULL, 3, 10) == 7, "the stop's answers");
        g_cfg[k].pad.set_button(NULL, 0, 3, 1); g_cfg[k].pad.set_button(NULL, 0, 15, 1); g_cfg[k].pad.set_button(NULL, 0, 3, 0); g_cfg[k].pad.set_button(NULL, 0, 16, 1); g_cfg[k].pad.set_button(NULL, 1, 1, 1);
        g_cfg[k].pad.set_stick(NULL, 0, 1, -1.0f, 0.5f); g_cfg[k].pad.set_stick(NULL, 0, 2, 1, 1);
        check(!strcmp(g_pad, "8000 0 0 -32767 16383"), g_pad);
    }
    { uint64_t b = 0; int32_t a[4] = {0}; atomic_load(&dm_pad_gate)(8, &b, a); check(b == 8, "the pad gate is the runtime's"); }

    // the page
    static uint32_t px[30 * 20]; static uint8_t page[2][30 * 20 * 4]; for (unsigned i = 0; i < 600; i++) px[i] = 0x80010203u + i * 0x010307u;
    int32_t boxes[][4] = {{0, 0, 30, 20}, {5, 5, 3, 4}, {-3, -2, 10, 6}, {25, 18, 90, 90}, {40, 40, 2, 2}, {3, 3, -1, 5}};
    for (unsigned i = 0; i < sizeof boxes / sizeof *boxes; i++) {
        for (unsigned j = 0; j < 600; j++) px[j] = px[j] * 5 + 1;
        int got_new[2], w0[2], h0[2];
        for (int k = 0; k < 2; k++) {
            const side_t *s = k ? &NEW : &OLD;
            if (i) g_cfg[k].ui.publish_ui_partial(NULL, 30, 20, px, boxes[i]); else g_cfg[k].ui.publish_ui(NULL, 30, 20, px);
            s->frame_size(&w0[k], &h0[k]); got_new[k] = s->frame(page[k], 30, 20);
            check(!s->frame(page[k], 30, 20) && !s->frame(page[k], 20, 30), "handed out once"); s->frame_again(); check(s->frame(page[k], 30, 20), "and once more when asked");
        }
        check(got_new[0] == got_new[1] && w0[0] == w0[1] && h0[0] == 20 && h0[1] == 20 && !memcmp(page[0], page[1], sizeof page[0]), "the same page");
    }
    check(OLD.polls() == NEW.polls() && !NEW.polls(), "the same count of polls");
    // the launcher's word
    static const struct { float x, y; int id, down; } touches[] = {{12.9f, 3, 1, 1}, {-0.5f, 3, 1, 1}, {0, 1079.9f, 7, 0}};
    for (unsigned i = 0; i < 3; i++) { char a[256]; g_told[0] = 0; OLD.touch(touches[i].id, touches[i].x, touches[i].y, touches[i].down); strcpy(a, g_told); g_told[0] = 0; NEW.touch(touches[i].id, touches[i].x, touches[i].y, touches[i].down); check(!strcmp(a, g_told), "the same touch"); }
    g_told[0] = 0; NEW.panel(0, 5); check(!g_told[0], "no panel of no size"); NEW.panel(1920, 1080); check(!strcmp(g_told, "panel 1920 1080"), "the panel's size");
    static const struct { float amp; uint32_t ms; int respect, kind; } pulses[] = {{0.5f, 30, 1, 0}, {0, 0, 0, 8}, {2, 100000, 1, 99}, {-1, 5, 0, -4}};
    for (unsigned i = 0; i < 4; i++) {   // packed as peanuts_jni.c did
        for (int k = 0; k < 2; k++) g_cfg[k].haptics.pulse(NULL, pulses[i].amp, pulses[i].ms, pulses[i].respect, pulses[i].kind);
        float amp = 0; int t0 = 0, respect = 0, kind = 0; old_haptic(&amp, &t0, &respect, &kind);
        int amp8 = (int)(amp * 255.0f + 0.5f); if (amp8 < 1) amp8 = 1; if (amp8 > 255) amp8 = 255;
        if (t0 < 1) t0 = 1; if (t0 > 65535) t0 = 65535; if (kind < 0) kind = 0; if (kind > 15) kind = 15;
        check(pn_companion_pulse() == ((kind << 25) | (respect ? (1 << 24) : 0) | (amp8 << 16) | t0) && !pn_companion_pulse(), "the same pulse, once");
    }
    clean();
    return g_fail;
}

// ---- 2. and 3. one side alone ----
static const side_t *g_side;
static _Atomic int g_poll;   // the page's window: asks for its size every 33 ms while set
static void *window(void *arg) { (void)arg; for (;;) { if (atomic_load(&g_poll)) { int w, h; g_side->frame_size(&w, &h); } usleep(33000); } return NULL; }
static int alone(const side_t *side, const char *tmp) {
    g_side = side; world(tmp);
    pthread_t win; pthread_create(&win, NULL, window, NULL);
    PnRtMemory *mem = &g_cfg[0].memory; PnRtPad *pad = &g_cfg[0].pad;
    // made once
    g_nmod = 1;
    for (int i = 0; i < 5; i++) { side->tick(); ms(16); }   // the game presents
    for (int i = 0; i < 100 && side->rt_state() != 1; i++) ms(10);
    check(atomic_load(&n_create) == 1 && atomic_load(&create_thread) != (uint64_t)pthread_self(), "the runtime is made once, on a thread that is not the presenting one");
    check(side->rt_state() == 1 && g_cfg[0].guest.stop && g_cfg[0].guest.stopped_in && pad->read && g_cfg[0].helper.sites_tsv, "with the host's stop, its look at the threads, its pad reader and the rewriter's site table handed to it");
    check(g_cfg[0].language == 4, "the companion is told the language the game is given (German)");

    // no present at all from here on
    ms(100); int t0 = atomic_load(&n_tick); ms(1000); int per_s = atomic_load(&n_tick) - t0;
    if (per_s < 55 || per_s > 62) printf("(%d ticks in one second)\n", per_s);
    check(per_s >= 55 && per_s <= 62, "60 ticks a second with no present at all");
    // hidden until the window asks
    check(atomic_load(&last_present) == 0, "the page's window has not asked yet: the runtime is told the page is not shown");
    atomic_store(&g_poll, 1); ms(200);
    check(atomic_load(&last_present) == 1, "the window asks: shown");

    int r0 = atomic_load(&n_pad_raw); uint32_t npad = 0; uint64_t b = 0; int32_t a[4];
    atomic_store(&g_pad_now, 0x1); pad->read(pad->user, &npad, &b, a); int held = b == 0x1 && npad == 0x20;
    atomic_store(&g_pad_now, 0); pad->read(pad->user, &npad, &b, a);
    check(held && b == 0 && atomic_load(&n_pad_raw) == r0 + 2, "the runtime's pad reads go to the host each time: a release is read at once");
    ms(100);
    check(atomic_load(&n_pad_raw) == r0 + 2, "and the tick takes no sample of its own");

    atomic_store(&min_gap_ns, UINT64_MAX); atomic_store(&tick_ms, 25); ms(500); atomic_store(&tick_ms, 0);
    uint64_t gap = atomic_load(&min_gap_ns);
    check(gap != UINT64_MAX && gap >= 1900000ull, "ticks that overrun their period: at least 2 ms between the end of one and the start of the next");
    ms(100);

    // suspended; the launcher hides the page meanwhile; resumed; shown again
    side->lifecycle(1); ms(150); t0 = atomic_load(&n_tick); ms(400);
    check(atomic_load(&n_tick) == t0 && atomic_load(&n_lifecycle) == 1, "the game is suspended: no tick, and the runtime was told of the pause");
    side->present(0); ms(100);
    side->lifecycle(0); ms(300);
    check(atomic_load(&n_tick) > t0 && atomic_load(&n_lifecycle) == 2, "resumed: it ticks again, and was told");
    check(atomic_load(&last_present) == 0, "the hide that came during the suspension is what the runtime has after it");
    side->present(1); ms(200);
    check(atomic_load(&last_present) == 1, "and the next show is taken up (it stayed hidden for good)");
    side->present(0); ms(100);
    check(atomic_load(&last_present) == 0, "a hide while running: within a tick");
    side->present(1); ms(100);
    atomic_store(&g_poll, 0); ms(1800);
    check(atomic_load(&last_present) == 0, "a window that stopped asking (a launcher that never tells): not shown after 1.5 s");

    // a range that goes away under the read cache, which the tick thread reads again every 2 s
    size_t bl = 1 << 20; uint8_t *gb = mmap(NULL, bl, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (prctl(PR_SET_VMA, PR_SET_VMA_ANON_NAME, (unsigned long)gb, bl, (unsigned long)"nxnative guest")) return g_fail;   // (said above)
    uint64_t at = (uint64_t)(uintptr_t)gb + 0x100; uint32_t v = 0, w = 0x11111111;
    g_gb = gb; g_gb_len = g_gb_open = bl; memset(gb, 0x5a, bl);
    ms(2300); side->lifecycle(1); ms(200);   // in the cache, and no refresh from here on
    static uint8_t big[2][5000]; int sizes_ok = 1;
    for (int n = 1; n < 300; n++) for (int off = 0; off < 3; off++) { for (int i = 0; i < n; i++) gb[0x5000 + off + i] = (uint8_t)(i * 7 + n); memset(big[0], 0xEE, 400); sizes_ok &= mem->read(NULL, (uint64_t)(uintptr_t)gb + 0x5000 + off, big[0], (size_t)n) == 1 && !memcmp(big[0], gb + 0x5000 + off, (size_t)n) && big[0][n] == 0xEE; }
    check(sizes_ok, "a read of every size from the cache, and not a byte more");
    munmap(gb, bl);
    v = 7; check(mem->read(NULL, at, &v, 4) == 0, "the range unmapped under the cache: the read fails, the process lives");
    gb = mmap(gb, bl, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0); prctl(PR_SET_VMA, PR_SET_VMA_ANON_NAME, (unsigned long)gb, bl, (unsigned long)"nxnative guest");
    memset(gb, 0x33, bl);
    check(mem->read(NULL, at, &v, 4) == 1 && v == 0x33333333, "mapped again, it reads again");
    ms(600); mem->read(NULL, at, &v, 4);   // a miss reads the cache again
    mprotect(gb + 0x3000, 0x1000, PROT_NONE);
    check(mem->read(NULL, at + 0x2000, big[0], 0x2000) == 0, "made inaccessible under the cache, in the middle of a read: the same");
    check(mem->read(NULL, at + 0x3000, &v, 4) == 0, "and once more: a second fault is not blocked");
    mprotect(gb + 0x3000, 0x1000, PROT_READ | PROT_WRITE);
    v = 1; check(mem->read(NULL, (uint64_t)(uintptr_t)g_image + 8, &v, 4) == 1 && v == 0, "the reads go on afterwards");

    // only the game's live memory
    memset(gb, 0x5a, bl); ms(600); mem->read(NULL, at, &v, 4);
    uint64_t hi = (uint64_t)(uintptr_t)gb + 0x80000, lo = (uint64_t)(uintptr_t)gb + 0x1000;
    check(mem->pointer_at(NULL, hi, 0x1000) == (uint8_t *)(uintptr_t)hi, "a mapped heap page: a pointer is handed out");
    // hle_svc.c SetHeapSize smaller: the open size first, then guest_release's fresh inaccessible mapping. The read cache still lists the released half
    g_gb_open = 0x80000;
    void *r = mmap(gb + 0x80000, 0x80000, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0); prctl(PR_SET_VMA, PR_SET_VMA_ANON_NAME, (unsigned long)r, 0x80000, (unsigned long)"nxnative guest");
    check(mem->pointer_at(NULL, hi, 1) == NULL, "a page the game gave back: no pointer (a sweep's load through it was SIGSEGV)");
    check(mem->pointer_at(NULL, hi - 8, 16) == NULL, "nor for a span that ends in it");
    check(mem->write(NULL, hi, &w, 4) == 0, "nor a write");
    check(mem->pointer_at(NULL, lo, 0x1000) != NULL && mem->read(NULL, lo, &v, 4) == 1 && v == 0x5a5a5a5a, "the heap's open part: a pointer and a read");
    check(mem->write(NULL, lo, &w, 4) == 1 && gb[0x1000] == 0x11, "and a write");
    v = 1; uint64_t image = (uint64_t)(uintptr_t)g_image;
    check(mem->pointer_at(NULL, image + 16, 16) != NULL && mem->read(NULL, image + 16, &v, 4) == 1 && v == 0, "a module's image: a pointer and a read");
    check(mem->write(NULL, image + 32, &w, 4) == 1 && g_image[32] == 0x11, "and a write");
    uint64_t hb = g_cfg[0].helper.code_block(NULL, 0x4000);
    check(hb && g_code[0] == hb && g_code[1] == hb + 0x4000 && hb >= image + sizeof g_image, "a helper block near main, which the host's pause knows as code");
    if (hb) check(mem->pointer_at(NULL, hb + 0x100, 64) != NULL && mem->write(NULL, hb + 0x200, &w, 4) == 1 && mem->read(NULL, hb + 0x200, &v, 4) == 1 && v == w, "the helper block (the load plan's mailbox): a pointer, a write and a read");
    check(!g_cfg[0].helper.code_block(NULL, 0x1234) && !g_cfg[0].helper.code_block(NULL, 0), "no block of an odd size");
    uint8_t *before = mmap(NULL, 0x40000, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0); g_mods[0].base = before + 0x40000 - 0x4000; g_mods[0].patch_off = -0x3c000; g_mods[0].patch_len = 0x8000;
    check(g_cfg[0].helper.code_block(NULL, 0x8000) == (uint64_t)(uintptr_t)before + 0x34000 && before[0x34000] == 0 && before[0x3bfff] == 0, "a main with its patches before it: the end of the gap between"); g_mods[0].base = g_image;
    // host memory that is not the game's: a package's absolute address or a followed pointer must not reach it
    static uint8_t host_only[64] = {0x77};
    uint64_t ho = (uint64_t)(uintptr_t)host_only;
    v = 0; w = 0x22222222;
    check(mem->read(NULL, ho, &v, 4) == 0 && v == 0, "host memory outside the game's: a read is refused");
    check(mem->write(NULL, ho, &w, 4) == 0 && host_only[0] == 0x77, "a write is refused");
    check(mem->pointer_at(NULL, ho, 4) == NULL, "and no pointer");
    g_ue_live = 1;   // a game whose Unreal heap is on the host's malloc: that memory stays readable and writable, never by pointer
    check(mem->read(NULL, ho, &v, 4) == 1 && v == 0x77 && mem->write(NULL, ho, &w, 4) == 1 && host_only[0] == 0x22 && mem->pointer_at(NULL, ho, 4) == NULL,
          "with the Unreal heap on the host: host memory reads and writes, still no pointer");
    g_ue_live = 0;
    // host-allocated shared font mappings (rt-horizon host_os/pl.rs): read-only access for companions, no writes and no direct pointers
    static uint8_t fake_font[64] = {0x42, 0x46, 0x54, 0x54};
    g_font_lo = fake_font; g_font_len = 32;
    uint64_t sf = (uint64_t)(uintptr_t)fake_font;
    v = 0; w = 0x33333333;
    check(mem->read(NULL, sf, &v, 4) == 1 && v == 0x54544642, "shared font memory: read allowed");
    check(mem->read(NULL, sf + 30, &v, 4) == 0, "shared font memory: span past end refused");
    check(mem->write(NULL, sf, &w, 4) == 0 && fake_font[0] == 0x42, "shared font memory: write refused");
    check(mem->pointer_at(NULL, sf, 4) == NULL, "shared font memory: no direct pointer");
    clean();
    return g_fail;
}

int main(int argc, char **argv) {
    const char *tmp = argc > 1 ? argv[1] : getenv("TMPDIR"); if (!tmp) tmp = "/tmp";
    int failed = 0;
    for (int run = 0; run < 3; run++) {
        printf("%s\n", run == 0 ? "both at once" : run == 1 ? OLD.name : NEW.name); fflush(stdout);
        pid_t p = fork();
        if (!p) { int n = run == 0 ? at_once(tmp) : alone(run == 1 ? &OLD : &NEW, tmp); if (n) printf("FAILED: %d\n", n); fflush(stdout); _exit(n != 0); }
        int st = 0; waitpid(p, &st, 0);
        if (!WIFEXITED(st) || WEXITSTATUS(st)) { printf("this run failed (status %#x)\n", (unsigned)st); failed = 1; }
    }
    printf(failed ? "FAILED\n" : "the same\n");
    return failed;
}
