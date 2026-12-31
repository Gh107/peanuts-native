// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/imports.rs and gates.rs against the C they were ported from, hle.c (services.h): random imports, stub calls, gates and modules over a stand-in for the
// rest of the host that traces what it is asked, each way the host stops, and the counting of DM_HLECOUNT. engine/host/tests/t_symbols.c and t_peanuts_eoswire.c have the imports with
// the real loader. Built and run by tests/test_services_old_c.py, with the library that has them (c-imports).
#include "services.h"

#define RENAMED(name) old_##name
#define unimpl_c RENAMED(unimpl_c)
#define eos_standin_on RENAMED(eos_standin_on)
#define resolve_import RENAMED(resolve_import)
#define hle_implements RENAMED(hle_implements)
#define stubs_report RENAMED(stubs_report)
#define gate_obs_set RENAMED(gate_obs_set)
#define gate_obs_present RENAMED(gate_obs_present)
#define gate_obs_attached RENAMED(gate_obs_attached)
#define gate_obs_max RENAMED(gate_obs_max)
#define gate_register RENAMED(gate_register)
#define gate_dispatch RENAMED(gate_dispatch)
#define dm_guest_x18 RENAMED(dm_guest_x18)
#define dm_main_build_id RENAMED(dm_main_build_id)
#define dm_module_base RENAMED(dm_module_base)
#define dm_guest_suspend_wait(none) old_wait_##none(none)   // the file's own weak one becomes old_wait_void, its calls old_wait_
static void old_wait_(void);
#include "../../../../archive/c-reference/engine/host/hle.c"
#undef unimpl_c
#undef eos_standin_on
#undef resolve_import
#undef hle_implements
#undef stubs_report
#undef gate_obs_set
#undef gate_obs_present
#undef gate_obs_attached
#undef gate_obs_max
#undef gate_register
#undef gate_dispatch
#undef dm_guest_x18
#undef dm_main_build_id
#undef dm_module_base
#undef dm_guest_suspend_wait
static void old_wait_(void) { dm_guest_suspend_wait(); }
uint64_t unimpl_c(unsigned at, uint64_t *regs), resolve_import(module_t *m, const char *name); int hle_implements(const char *name), gate_obs_attached(int id), gate_obs_max(void); void stubs_report(void);
void gate_register(uint64_t ret, const char *kind, int arg, uint64_t at); const char *dm_main_build_id(void); uint8_t *dm_module_base(const char *name, uint64_t *size); uint64_t dm_guest_x18(void);

typedef void (*observer)(uint64_t *regs, int param);
static struct {
    uint64_t (*unimpl)(unsigned, uint64_t *), (*resolve)(module_t *, const char *), (*dispatch)(uint64_t, uint64_t *); int (*eos)(void), (*has)(const char *), (*present)(int), (*attached)(int), (*max)(void);
    void (*report)(void), (*set)(int, observer), (*reg)(uint64_t, const char *, int, uint64_t); const char *(*build)(void); uint8_t *(*base)(const char *, uint64_t *);
} t;
#define SIDE(of) (rust ? of : old_##of)

// The rest of the host
enum { NAMES = 3000, ENTRIES = 700, MODULES = 6 };
uint64_t unimpl_stubs[MAX_STUB]; struct dm_flags g_flag; module_t *g_mod; int g_nmod; static module_t mods[MODULES];
static char names[NAMES][32]; static hle_ent entries[ENTRIES]; static char functions[ENTRIES]; static int sdk, no_table; static uint64_t ticks = 1000;
static const char *const eos_names[] = {"EOS_Platform_GetNetworkStatus", "EOS_EResult_IsOperationComplete", "EOS_GetVersion", "EOS_NotAnExport", "EOS_", "EOS", "eos_Initialize"};
const void *plat_table(const char *name, unsigned long *size) { TRACE("<table %s>", name); *size = no_table ? 0 : sizeof entries; return no_table ? NULL : entries; }
int eos_sdk_in_modules(void) { TRACE("<sdk?>"); return sdk; }
void *vka_guest_import(const char *name) { TRACE("<vk %s>", name); return strncmp(name, "vk", 2) ? NULL : &functions[strlen(name)]; }
void *guest_sym(const char *name) { (void)name; abort(); }   // (the other services')
void guest_clock_read_wait(void) { TRACE("<clock wait>"); }
uint64_t guest_ticks_given(void) { TRACE("<ticks>"); return ticks += 7; }
void dm_guest_suspend_wait(void) { TRACE("<suspend?>"); }
void thr_svc_enter(uint64_t *regs, uint64_t at) { TRACE("<enter %llx %llx>", (unsigned long long)regs[1], (unsigned long long)at); }
void thr_svc_leave(void) { TRACE("<leave>"); }
void dm_spin_wait(uint64_t gate, uint64_t at) { TRACE("<spin %llx %llx>", (unsigned long long)gate, (unsigned long long)at); }
uint64_t svc_dispatch(int number, uint64_t *regs, uint64_t at) { TRACE("<svc %d %llx>", number, (unsigned long long)at); regs[number & 15] ^= 0x55; return regs[2] + (unsigned)number; }
void pn_clock_poll(uint64_t gate, uint64_t *regs, int is_svc, uint64_t at) { TRACE("<poll %llx %d %llx>", (unsigned long long)gate, is_svc, (unsigned long long)at); regs[9]++; }
static void watch(uint64_t *regs, int param) { TRACE("<watch %d>", param); regs[4] += (unsigned)param; }
static void other_watch(uint64_t *regs, int param) { TRACE("<other %d>", param); regs[5] = regs[6]; }

static void begin(int rust) {
    t.unimpl = SIDE(unimpl_c); t.resolve = SIDE(resolve_import); t.dispatch = SIDE(gate_dispatch); t.eos = SIDE(eos_standin_on); t.has = SIDE(hle_implements); t.present = SIDE(gate_obs_present);
    t.attached = SIDE(gate_obs_attached); t.max = SIDE(gate_obs_max); t.report = SIDE(stubs_report); t.set = SIDE(gate_obs_set); t.reg = SIDE(gate_register); t.build = SIDE(dm_main_build_id); t.base = SIDE(dm_module_base);
    static const char *const kinds[] = {"_ZN2nn%d", "vk%d", "f%d", "EOS_Unknown%d"};
    for (int i = 0; i < NAMES; i++) snprintf(names[i], sizeof names[i], kinds[i % 37 ? 0 : i % 4], i);
    for (int i = 0; i < ENTRIES; i++) entries[i] = (hle_ent){names[R(NAMES)], i % 50 ? (void *)&functions[i] : (void *)strtoul};   // some of them twice: the first is the one
    g_mod = mods;
    for (int i = 0; i < MODULES; i++) { snprintf(mods[i].name, sizeof mods[i].name, i == 2 || i == 4 ? "main" : "sub%d", i); mods[i].base = (uint8_t *)(uintptr_t)(0x1000u * (unsigned)(i + 1)); mods[i].size = 100u + (unsigned)i; snprintf(mods[i].build_id, 33, "%032X", i); }
}
// The stub's or function's place in this program, which is the same in both processes
static uint64_t resolved(uint64_t to) { return to - (uint64_t)(uintptr_t)unimpl_stubs; }

static void imports(int rust, const void *arg) {
    (void)arg; begin(rust); static char buffer[64]; int most = 0;
    TRACE("%d\n", t.eos()); sdk = 1; TRACE("%d\n", t.eos());
    for (int step = 0; step < 20000; step++) {
        const char *name = R(30) ? names[R(NAMES)] : PICK(eos_names);
        if (!R(3)) name = strcpy(buffer, name);   // the game's own buffer, which has another name the next time
        switch (R(8)) {
            case 0: case 1: case 2: { uint64_t to = resolved(t.resolve(name == buffer ? NULL : mods, name)); TRACE(" = %llx\n", (unsigned long long)to); if (to < sizeof unimpl_stubs && (int)(to / 8) >= most) most = (int)(to / 8) + 1; } break;
            case 3: TRACE(" has %d\n", t.has(name)); break;
            case 4: case 5: if (most) {
                uint64_t regs[9]; for (int i = 0; i < 9; i++) regs[i] = R(3) ? rnd() : 0;
                TRACE(" call = %llx\n", (unsigned long long)t.unimpl((unsigned)R(most), regs)); } break;
            case 6: if (!R(50)) { sdk = R(2); g_flag.imports = R(4) == 0; t.report(); } break;
            case 7: {
                uint64_t size = 77; char of[8]; snprintf(of, sizeof of, R(4) ? "sub%d" : "main", R(MODULES)); g_nmod = R(MODULES + 1);
                TRACE("%p", (void *)t.base(of, R(3) ? &size : NULL)); TRACE(" %llu '%s'\n", (unsigned long long)size, t.build()); } break;
        }
    }
    t.report(); CHECK(most > 1500, "only %d stubs", most);
}

static void no_imports(int rust, const void *arg) {   // a host without the table: every name is a stub, or the replay's
    (void)arg; begin(rust); no_table = 1;
    for (int i = 0; i < 200; i++) { TRACE(" %d", t.has(names[i])); TRACE(" %llx\n", (unsigned long long)resolved(t.resolve(mods, names[i]))); }
}

static void counted(int rust, const void *arg) {   // DM_HLECOUNT: a stub that counts, by the kind and name of what it calls
    begin(rust); env("DM_HLECOUNT", arg);
    for (int step = 0; step < 6000; step++) {
        const char *name = names[R(NAMES)]; uint64_t to = t.resolve(mods, name), function = to;
        if (strncmp(name, "vk", 2)) memcpy(&function, (const char *)(uintptr_t)to + 0x20, 8);
        TRACE("%s %llx\n", name, (unsigned long long)resolved(function));
    }
    pn_hz_count_flush();
    FILE *f = fopen(arg, "r"); CHECK(f, "no counts"); char line[128]; int lines = 0;
    while (fgets(line, sizeof line, f)) { lines++; TRACE("%s", line); }
    CHECK(lines > 1500, "only %d counts", lines);
}

// The game's x18: of a thread with slots and of one without. No Bionic here, so its place for them (word 2 of the thread's block) is lent for the calls
static void x18(int rust) {
    uint64_t (*volatile read)(void) = SIDE(dm_guest_x18); uint64_t with = 0, without;
#if defined(__aarch64__)
    static uint64_t slots[4]; for (int i = 0; i < 4; i++) slots[i] = rnd();
    void *volatile *block; __asm__ volatile("mrs %0, tpidr_el0" : "=r"(block));
    void *was = block[2]; block[2] = slots; with = read(); block[2] = NULL; without = read(); block[2] = was;
    CHECK(with == slots[0], "x18 %llx, not %llx", (unsigned long long)with, (unsigned long long)slots[0]);
#else
    without = read();
#endif
    TRACE("x18 %llx %llx\n", (unsigned long long)with, (unsigned long long)without);
}

static uint64_t home(uint64_t ret) { return ((ret >> 2) * 0x9E3779B97F4A7C15ull) >> (64 - GATE_BITS); }
static void gates(int rust, const void *arg) {
    (void)arg; begin(rust); x18(rust); enum { MOST = 8192 }; static uint64_t at[MOST]; int n = 0; uint64_t next = 0x4000100000ull;
    static const char *const kinds[] = {"svc", "cntpct", "cntvct", "obs", "spin"};
    for (int id = -2; id < OBS_MAX + 3; id++) TRACE("%d %d ", t.present(id), t.attached(id));
    TRACE("of %d\n", t.max());
    for (int step = 0; step < 24000 || n < MOST; step++) {
        if (n < MOST && R(2)) {   // the first ones all belong in the last place, so that they go on from the first
            do next += 4 * (1 + rnd() % 60); while (n < 5 && home(next) != (1u << GATE_BITS) - 1);
            const char *kind = PICK(kinds); int number = 1 + R(OBS_MAX - 1), param = R(200) - 60;   // (an observation gate's parameter can have its top bit set)
            int of = *kind == 'o' ? param * 256 + number : *kind == 'c' && kind[1] == 'n' ? R(29) : R(128);
            if (*kind == 'o' && number == OBS_PNK_TUNE) of = number;   // the tuning gate, which looks at the registers where a rule has the parameter
            at[n++] = next; t.reg(next, kind, of, rnd());
        }
        if (n) {
            uint64_t regs[31], sum = 0; for (int i = 0; i < 31; i++) regs[i] = rnd();
            uint64_t back = t.dispatch(at[R(8) ? R(n) : R(n < 5 ? n : 5)], regs); for (int i = 0; i < 31; i++) sum = sum * 31 + regs[i];
            TRACE(" = %llx, %llx\n", (unsigned long long)back, (unsigned long long)sum);
        }
        if (!R(20)) { int id = 1 + R(OBS_MAX - 1); t.set(id, R(4) ? R(2) ? watch : other_watch : NULL); }
        if (!R(20)) { int id = R(OBS_MAX + 6) - 3; TRACE("%d: %d %d\n", id, t.present(id), t.attached(id)); }
    }
}

enum { STUBS, GATES, TWICE, UNKNOWN, KIND, SET_0, SET_40, SET_BELOW, OBS_0, OBS_40, ENDS };
static const char *const why[ENDS] = {"FATAL stub overflow", "FATAL gate overflow", "FATAL gate registered twice 0x1230", "FATAL unknown gate at 0x1234", "FATAL unknown gate kind svcs",
    "FATAL observation gate number out of range 0", "FATAL observation gate number out of range 40", "FATAL observation gate number out of range -1", "FATAL observation gate number out of range 0",
    "FATAL observation gate number out of range 40"};
static void ends(int rust, const void *arg) {
    begin(rust); no_table = 1; uint64_t regs[31] = {0}; char name[16];
    t.reg(0x1230, "svc", 3, 9); TRACE("%llx\n", (unsigned long long)t.dispatch(0x1230, regs));
    switch (*(const int *)arg) {
        case STUBS: for (int i = 0; i <= MAX_STUB; i++) { snprintf(name, sizeof name, "n%d", i); TRACE("%llx\n", (unsigned long long)resolved(t.resolve(NULL, name))); } break;
        case GATES: for (unsigned i = 1; i <= 1u << (GATE_BITS - 2); i++) { TRACE("%u\n", i); t.reg(0x10000 + 4 * i, "spin", 0, 0); } break;
        case TWICE: t.reg(0x1230, "spin", 3, 9); break;
        case UNKNOWN: t.dispatch(0x1234, regs); break;
        case KIND: t.reg(0x2000, "svcs", 3, 9); break;
        case SET_0: t.set(0, watch); break;
        case SET_40: t.set(39, watch); t.set(40, watch); break;
        case SET_BELOW: t.set(-1, watch); break;
        case OBS_0: t.reg(0x2000, "obs", 0x500, 9); break;
        case OBS_40: t.reg(0x2000, "obs", 0x127, 9); t.reg(0x2004, "obs", 0x128, 9); break;
    }
    TRACE("still here\n"); _exit(0);
}

int main(void) {
    for (unsigned k = 0; k < 6; k++) {
        rng = 88172645463325252ull + k * 977; same_trace("imports", imports, NULL, "[dm] import ", 0); same_trace("gates", gates, NULL, "<other -", 0);
    }
    same_trace("a host without the table", no_imports, NULL, "<table swhle>", 0);
    char counts[] = "/tmp/hle_counts_XXXXXX"; int f = mkstemp(counts); if (f < 0) { perror("mkstemp"); return 2; }
    close(f); same_trace("DM_HLECOUNT", counted, counts, "STUB\t", 0); unlink(counts);
    for (int k = 0; k < ENDS; k++) same_trace(why[k], ends, &k, why[k], 1);
    return done("imports and gates");
}
