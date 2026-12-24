// SPDX-License-Identifier: GPL-3.0-only
// rt-horizon's cheat VM against the C it was (old_cheat_vm.h): the same random programs, whole and damaged, run for three passes on the same memory, regions and keys,
// and the same registers, accesses in their order, verdicts, reasons, value words and ends from each. It also fails when an opcode, a reason or an end was never
// reached. Built and run by tests/test_cheat_vm_old_c.py.
#include <stdlib.h>
#include "old_cheat_vm.h"
#include "pn_horizon.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
static long failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

// The game's memory: 256 bytes seen at every address, but one address in eight fails. Each side has its own, and a hash of its accesses
typedef struct { uint8_t mem[256]; uint64_t accesses, hash; } game_t;
static game_t old_game, new_game;
static uint32_t closed;   // the regions without a base in this pass, a bit each
static uint64_t base_of(int m) { return m == 4 ? 0 : 0x100000000ull * (unsigned)(m > 4 ? 0 : m) + 0x40; }
static void saw(game_t *g, uint64_t a, uint64_t b, uint64_t c) { g->accesses++; g->hash = (((g->hash ^ a) * 0x100000001b3ull ^ b) * 0x100000001b3ull ^ c) * 0x100000001b3ull; }
static int fails_at(uint64_t addr) { return (addr * 0x9e3779b97f4a7c15ull) >> 61 == 0; }
static int game_read(game_t *g, uint64_t addr, uint64_t len, uint64_t *out) {
    saw(g, 1, addr, len);
    if (fails_at(addr)) return -1;
    uint64_t v = 0; for (unsigned i = 0; i < len; i++) v |= (uint64_t)g->mem[(addr + i) & 255] << (8 * i);
    *out = v; return 0;
}
static void game_write(game_t *g, uint64_t addr, uint64_t len, uint64_t val) {
    saw(g, 2 + len, addr, val);
    if (!fails_at(addr)) for (unsigned i = 0; i < len; i++) g->mem[(addr + i) & 255] = (uint8_t)(val >> (8 * i));
}
static int region_ready(cheat_t *c, int m) { (void)c; return !(closed >> m & 1); }
static uint64_t region_base(int m) { return base_of(m); }
static int cheat_read(cheat_t *c, uint64_t addr, uint64_t len, uint64_t *out) { (void)c; return game_read(&old_game, addr, len, out); }
static void cheat_write(cheat_t *c, uint64_t addr, uint64_t len, uint64_t val) { (void)c; game_write(&old_game, addr, len, val); }
static bool new_region(void *c, uint32_t m, uint64_t *base) { (void)c; if (closed >> m & 1) return false; *base = base_of((int)m); return true; }
static bool new_read(void *c, uint64_t addr, uint32_t len, uint64_t *out) { (void)c; return game_read(&new_game, addr, len, out) == 0; }
static void new_write(void *c, uint64_t addr, uint32_t len, uint64_t val) { (void)c; game_write(&new_game, addr, len, val); }

// ---------- programs ----------

static cheat_t prog;
static void put(uint32_t w) { if (prog.nins < INS_MAX) prog.ins[prog.nins++] = w; }
static uint32_t val32(void) {
    static const uint32_t v[] = {0, 1, 2, 3, 0xff, 0x100, 0xffff, 0x7fffffff, 0x80000000u, 0xffffffffu, 0x3f800000, 0x40490fdb, 0xbf000000u, 0x00000001, 0x7f800000};
    return R(3) ? v[R(sizeof v / sizeof *v)] : (uint32_t)rnd();
}
static uint32_t width(void) { return 1u << R(4); }
static void imm(uint32_t t) { put(val32()); if (t == 8) put(val32()); }
enum { LOOP_REG = 12 };   // the registers from here count loops, no other instruction of a whole program writes them
static uint32_t dst(void) { return R(LOOP_REG); }
static uint32_t cond_word(void) {   // the first word of a conditional, its other words after it
    uint32_t t = width(), c = 1 + R(6), o = R(6);
    switch (R(4)) {
        case 0: put(1u << 28 | t << 24 | R(6) << 20 | c << 16 | R(2) << 12 | R(16) << 8 | R(3)); put(R(300)); imm(t); break;
        case 1: put(8u << 28 | R(16)); break;
        case 2: put(0xC4000000u | R(2) << 20); put(R(9) ? 0 : 1); put(R(16)); break;
        default:
            put(0xC0000000u | t << 20 | c << 16 | R(16) << 12 | o << 8 | R(o < 2 ? 6 : 16) << 4 | R(16));
            if (o == 0 || o == 2) put(R(300)); else if (o == 4) imm(t);
    }
    return 0;
}
static void plain(void) {
    uint32_t t = width();
    switch (R(11)) {
        case 0: put(t << 24 | R(6) << 20 | R(16) << 16 | R(3)); put(R(300)); imm(t); break;
        case 1: put(4u << 28 | dst() << 16); put(R(3) ? 0 : val32()); put(val32()); break;
        case 2: put(5u << 28 | t << 24 | R(6) << 20 | dst() << 16 | R(4) << 12 | R(16) << 8 | R(3)); put(R(300)); break;
        case 3: put(6u << 28 | t << 24 | dst() << 16 | R(2) << 12 | R(2) << 8 | R(16) << 4); put(val32()); put(val32()); break;
        case 4: put(7u << 28 | t << 24 | dst() << 16 | R(5) << 12); put(val32()); break;
        case 5: case 6: { uint32_t i = R(2); put(9u << 28 | t << 24 | R(16) << 20 | dst() << 16 | R(16) << 12 | i << 8 | R(16) << 4); if (i) imm(t); } break;
        case 7: { uint32_t o = R(6); put(0xAu << 28 | t << 24 | R(16) << 20 | dst() << 16 | R(2) << 12 | o << 8 | R(o < 3 ? 16 : 6) << 4 | R(3)); if (o == 2 || o >= 4) put(R(300)); } break;
        case 8: put(0xC1000000u | dst() << 16 | dst() << 8 | R(5) << 4); break;
        case 9: put(0xC2000000u | R(5) << 20 | (R(65536) & ((1u << LOOP_REG) - 1))); break;
        default: put(0xC3000000u | (R(2) ? 0x80u : 0) << 4 | R(4) << 4 | dst()); break;
    }
}
static void block(int deep) {
    for (int n = 1 + (int)R(4); n > 0; n--) switch (deep < 3 ? R(5) : 4) {
        case 0: case 1:
            cond_word(); block(deep + 1);
            if (R(2)) { put(0x21000000); block(deep + 1); }
            if (R(8)) put(0x20000000);   // an open block now and then
            break;
        case 2: { uint32_t r = LOOP_REG + (uint32_t)deep; put(3u << 28 | r << 16); put(1 + R(4)); block(deep + 1); put(0x31000000 | r << 16); } break;
        default: plain(); break;
    }
}
static void damage(void) {
    for (int n = 1 + (int)R(3); n > 0 && prog.nins; n--) {
        int at = (int)R((unsigned)prog.nins);
        switch (R(4)) {
            case 0: prog.nins = at; break;
            case 1: prog.ins[at] = (uint32_t)rnd(); break;
            case 2: prog.ins[at] ^= 1u << R(32); break;
            default: prog.ins[at] = (R(2) ? 0xFu : 0xBu + R(5)) << 28 | R(16) << 24 | R(16) << 20; break;
        }
    }
}

// ---------- both sides ----------

enum { DONE, WAITS, RUNAWAY, LONE_ELSE, BAD_WORD, BAD_SKIP, ENDS };
static const char *const end_names[ENDS] = {"done", "waits", "runaway", "lone else", "bad word", "bad skip"};
static const char *const whys[] = {"truncated", "width", "condition", "operand", "arithmetic", "unsupported opcode"};
static long ends[ENDS], reasons[6], ops[0x1000], values, held, taken[3];

static int old_run(char *why) {
    char kill[160] = "";
    prog.broken = 0; prog.why[0] = 0; g_killed[0] = 0;
    int r = vm_run(&prog);
    snprintf(kill, sizeof kill, "%s", g_killed);
    snprintf(why, 80, "%s", prog.broken ? prog.why : "");
    if (!r) return DONE;
    if (strstr(kill, "runaway")) return RUNAWAY;
    if (strstr(kill, "mismatched else")) return LONE_ELSE;
    if (strstr(kill, "malformed")) return BAD_WORD;
    if (kill[0]) return -1;
    return prog.broken ? BAD_SKIP : WAITS;
}

static void verdicts(void) {
    char a[80] = "", b[80] = ""; PnCheatFault f = {0};
    prog.broken = 0; prog.why[0] = 0;
    int at = 0;
    while (at < prog.nins) { ins_t in; int len = ins_dec(&prog, prog.ins + at, prog.nins - at, &in); if (len <= 0) break; ops[in.op]++; at += len; }
    snprintf(a, sizeof a, "%s", prog.why);
    bool ok = pn_hz_cheat_check(prog.ins, (size_t)prog.nins, &f);
    if (!ok) snprintf(b, sizeof b, " (%s)", f.why);
    SAME(ok == !prog.broken && !strcmp(a, b) && (ok || (int)f.word == at), "verdict \"%s\" at %d, \"%s\" at %u", a, at, b, f.word);
    for (int i = 0; i < 6; i++) if (!ok && !strncmp(f.why, whys[i], strlen(whys[i]))) reasons[i]++;
    for (int k = 0; k <= prog.nins; k++) {
        int x = value_word(&prog, k), y = pn_hz_cheat_value_word(prog.ins, (size_t)prog.nins, (size_t)k);
        SAME(x == y, "word %d (%08x): value %d %d", k, k < prog.nins ? prog.ins[k] : 0, x, y); values += x;
    }
    int x = pn_holds(&prog), y = pn_hz_cheat_waits_on_keys(prog.ins, (size_t)prog.nins);
    SAME(x == y, "waits on keys %d %d", x, y); held += x;
}

static PnCheatVm vm;
static void runs(int *runaways) {
    static const PnCheatHost host = {NULL, new_region, new_read, new_write};
    for (int i = 0; i < 256; i++) old_game.mem[i] = R(3) ? (uint8_t)R(4) : (uint8_t)rnd();
    old_game.accesses = 0; old_game.hash = 0; new_game = old_game;
    for (int pass = 0; pass < 3; pass++) {
        closed = R(4) ? 0 : 1u << R(16);
        uint64_t keys = R(16) | (uint64_t)R(2) << 32;
        // the pass as cheats_pass had it
        g_held = keys; memset(g_reg, 0, sizeof g_reg); memset(g_saved, 0, sizeof g_saved);
        pn_hz_cheat_pass_begin(&vm, keys);
        static game_t game0; static uint64_t static0[256]; game0 = old_game; memcpy(static0, g_static, sizeof static0);
        char why[80]; g_cap = 20000;
        int a = old_run(why);
        if (a == RUNAWAY) {   // over the small limit: once more with the real one, for a few programs
            old_game = game0; memcpy(g_static, static0, sizeof static0); memset(g_reg, 0, sizeof g_reg); memset(g_saved, 0, sizeof g_saved);
            if (*runaways <= 0) return;   // both sides are where the pass began; the next program sets the memory anew
            --*runaways; g_cap = PN_CHEAT_STEP_CAP; a = old_run(why);
        }
        PnCheatFault f = {0}; char new_why[80] = "";
        PnCheatEnd e = pn_hz_cheat_run(&vm, &host, prog.ins, (size_t)prog.nins, &f);
        if (e == PnCheatEnd_BadWord || e == PnCheatEnd_BadSkip) snprintf(new_why, sizeof new_why, " (%s)", f.why);
        SAME(a == (int)e, "end %d %d", a, (int)e);
        SAME(!strcmp(why, new_why), "reason \"%s\" \"%s\"", why, new_why);
        if (a == BAD_WORD) { char k[160]; snprintf(k, sizeof k, "malformed instruction at word %u (%s)", f.word, f.why); SAME(!strcmp(k, g_killed), "\"%s\" \"%s\"", g_killed, k); }
        SAME(!memcmp(&old_game, &new_game, sizeof old_game), "accesses %llu %llu, or the memory after them", (unsigned long long)old_game.accesses, (unsigned long long)new_game.accesses);
        for (int i = 0; i < 16; i++) SAME(g_reg[i] == vm.reg[i] && g_saved[i] == vm.saved[i] && g_looptop[i] == vm.loop_top[i], "register %d: %llx %llx", i, (unsigned long long)g_reg[i], (unsigned long long)vm.reg[i]);
        SAME(!memcmp(g_static, vm.statics, sizeof g_static), "static registers");
        if (a >= 0) ends[a]++;
        taken[pass] += old_game.accesses != 0;
        if (R(4)) { g_keyold = g_held; pn_hz_cheat_pass_end(&vm); }
        SAME(g_keyold == vm.held_before, "last keys");
    }
}

int main(void) {
    int runaways = 6;
    for (long k = 0; k < 150000 && failed < 10; k++) {
        prog.nins = 0; block(0);
        if (!R(3)) damage();
        if (k % 20000 == 0) { prog.nins = 0; plain(); put(0x310F0000); }   // a loop end without its start, from 0
        verdicts(); runs(&runaways);
    }
    static const unsigned known[] = {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0xA, 0xC0, 0xC1, 0xC2, 0xC3, 0xC4};
    for (size_t i = 0; i < sizeof known / sizeof *known; i++) if (!ops[known[i]]) { printf("opcode %X never reached\n", known[i]); failed++; }
    for (int i = 0; i < ENDS; i++) { printf("%s %ld, ", end_names[i], ends[i]); if (!ends[i]) { printf("(never reached) "); failed++; } }
    for (int i = 0; i < 6; i++) { printf("%s %ld, ", whys[i], reasons[i]); if (!reasons[i]) { printf("(never reached) "); failed++; } }
    if (!values || !held || !taken[2]) { printf("(no value word, key or access) "); failed++; }
    printf("value words %ld, on keys %ld: %s\n", values, held, failed ? "DIFFERENT" : "the same");
    return failed != 0;
}
