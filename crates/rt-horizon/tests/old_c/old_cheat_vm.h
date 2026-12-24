// SPDX-License-Identifier: GPL-3.0-only
// The cheat VM of engine/host/hle_cheats.c as it was in C, with what it needs of that file: a cheat's words and verdict, and stand-ins that record a kill, a wait and
// every access (compare_cheat_vm.c has the memory). compare_cheat_vm.c checks crates/rt-horizon/src/cheat_vm.rs against it.
#pragma once
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdarg.h>
static int g_cap;   // 4000000 there; compare_cheat_vm.c first looks with a small one whether a program runs away
#define VM_STEP_CAP g_cap
#define INS_MAX 64
typedef struct { uint32_t ins[INS_MAX]; int nins; uint8_t broken; char why[80]; } cheat_t;
static int g_dry;
static uint64_t g_reg[16], g_saved[16], g_held, g_keyold, g_looptop[16], g_static[256];
static char g_killed[160];
static void cheat_kill(cheat_t *c, const char *fmt, ...) { (void)c; va_list ap; va_start(ap, fmt); vsnprintf(g_killed, sizeof g_killed, fmt, ap); va_end(ap); }
static int region_ready(cheat_t *c, int m);
static uint64_t region_base(int m);
static int cheat_read(cheat_t *c, uint64_t addr, uint64_t len, uint64_t *out);
static void cheat_write(cheat_t *c, uint64_t addr, uint64_t len, uint64_t val);

// ---------- decode: one decoder for both the load verdict and the run ----------

// The Atmosphère opcode of the instruction starting at *p: a nibble, extended by the second and third nibble for the
// 0xC / 0xF forms (register conditionals; pause / resume / debug log), the way the reference DecodeNextOpcode does it
static unsigned op_kind(uint32_t w) {
    unsigned op = w >> 28;
    if (op >= 0xC) op = (op << 4) | ((w >> 24) & 0xF);
    if (op >= 0xF0) op = (op << 4) | ((w >> 20) & 0xF);
    return op;
}

// Conditional begins (1 / 8 / C0 / C4): when a failed conditional is skipped, its whole nested block must be walked to its
// own end / else, so each of these increases the depth counter
static int op_cond_begin(unsigned op) { return op == 1 || op == 8 || op == 0xC0 || op == 0xC4; }

// The reason of the last decode failure (UNSUP / ins_unsupported), for the run's own message. A dry run never marks the
// cheat (a preview must leave it as it was: the decoder runs under the dry flag only from vm_run / vm_skip, and a
// failure there is described, not recorded), so the reason lives here rather than only in c->why
static char g_dec_why[48];

// Unsupported opcode, with the reference's own opcode name in the menu label ("unsupported opcode FFF", "… FF0")
static int ins_unsupported(cheat_t *c, const uint32_t *p) {
    snprintf(g_dec_why, sizeof g_dec_why, "unsupported opcode %X", op_kind(p[0]));
    if (!g_dry) { snprintf(c->why, sizeof c->why, " (%s)", g_dec_why); c->broken = 1; }
    return 0;
}

// One unsupported verdict, of the reasons the reference can still decode but the host does not run
#define UNSUP(c, what) { snprintf(g_dec_why, sizeof g_dec_why, "%s", what); if (!g_dry) { snprintf((c)->why, sizeof (c)->why, " (%s)", what); (c)->broken = 1; } return 0; }

// The instruction the way the run and the load verdict must both see it: fields from the reference's decode, one place.
// rel = the 40-bit (36-bit for A / C0) relative address, val = the static value / a loop's iterations / the key mask;
// s = the source register (A) or the compared register (C0), o = the offset type (A) or the operand type (C0)
typedef struct {
    unsigned op, len, t, m, r, x, c, flags, s, o;
    uint64_t rel, val;
} ins_t;

// The width nibble every sized form shares: 1, 2, 4 or 8 bytes
static int width_ok(unsigned t) { return t == 1 || t == 2 || t == 4 || t == 8; }

// The width's mask for conditions, arithmetic results and immediates (the reference truncates to the width)
static uint64_t width_mask(unsigned t) { return t == 8 ? UINT64_MAX : (1ull << (8 * t)) - 1; }

// Decode the instruction at p (n words left) or 0 when it cannot run here (c->why: why). Mirrors the reference
// DecodeNextOpcode field by field, so the run never miscounts a word; outside what the host implements
// (opcodes 0..A, C0..C4 with the reference's value widths and its six comparisons) the verdict is unsupported. The
// memory-type nybble is never a verdict: every value selects a base (region_base), as the reference's
// GetCheatProcessAddress has a base for each (5..F share main's)
static int ins_dec(cheat_t *c, const uint32_t *p, int n, ins_t *o) {
    unsigned t;
    if (n <= 0) UNSUP(c, "truncated");
    memset(o, 0, sizeof *o);
    uint32_t w = p[0];
    o->op = op_kind(w); o->len = 1;
    switch (o->op) {
        case 0: {   // 0TMR00AA AAAAAAAA VVVVVVVV (VVVVVVVV): store the value at memory base + rel + reg[r]
                    // (the reference adds the offset register unconditionally: all registers start at 0)
            if ((t = (w >> 24) & 0xF, !width_ok(t))) UNSUP(c, "width");
            o->m = (w >> 20) & 0xF;
            o->t = t; o->r = (w >> 16) & 0xF;
            if (n < 2) UNSUP(c, "truncated");
            o->rel = ((uint64_t)(w & 0xFF) << 32) | p[1];
            o->len = 3;
            if (o->t == 8) {   // a width-8 value comes in the reference's word order: first dword high, second low
                if (n < 4) UNSUP(c, "truncated");
                o->val = ((uint64_t)p[2] << 32) | p[3]; o->len = 4;
            } else o->val = p[2];
        } break;
        case 1: {   // 1TMCXrAA AAAAAAAA VVVVVVVV (VVVVVVVV): compare memory at base + rel (+ reg[x] for X=1) with the value
            if ((t = (w >> 24) & 0xF, !width_ok(t))) UNSUP(c, "width");
            o->m = (w >> 20) & 0xF;
            o->t = t; o->c = (w >> 16) & 0xF;
            if (o->c < 1 || o->c > 6) UNSUP(c, "condition");   // only the six comparisons run
            o->flags = ((w >> 12) & 0xF) != 0;                 // X, taken as a boolean like the reference does
            o->x = (w >> 8) & 0xF;
            if (n < 2) UNSUP(c, "truncated");
            o->rel = ((uint64_t)(w & 0xFF) << 32) | p[1];
            o->len = 3;
            if (o->t == 8) {
                if (n < 4) UNSUP(c, "truncated");
                o->val = ((uint64_t)p[2] << 32) | p[3]; o->len = 4;
            } else o->val = p[2];
        } break;
        case 2:     // 2X000000: end of a conditional, else for X = 1 (the reference reads it as an else flag)
            o->flags = ((w >> 24) & 0xF) == 1;
            break;
        case 3: {   // 300R0000 VVVVVVVV starts (the reference's Loop, reg r counted), 310R0000 ends (the same r again;
                    // any X but 0 at nibble 1 is the end form, the way DecodeNextOpcode reads start_loop == 0)
            o->flags = ((w >> 24) & 0xF) != 0;
            o->r = (w >> 16) & 0xF;
            if (!o->flags) {
                if (n < 2) UNSUP(c, "truncated");
                o->val = p[1]; o->len = 2;
            }
        } break;
        case 4: {   // 400R0000 VVVVVVVV VVVVVVVV: reg[r] = the 64-bit value
            if (n < 3) UNSUP(c, "truncated");
            o->r = (w >> 16) & 0xF;
            o->val = ((uint64_t)p[1] << 32) | p[2]; o->len = 3;
        } break;
        case 5: {   // 5TMR00AA / 5T0R10AA / 5T0R2SAA / 5TMR3SAA AAAAAAAA: reg[r] = the width bytes of one address
            if ((t = (w >> 24) & 0xF, !width_ok(t))) UNSUP(c, "width");
            o->t = t; o->m = (w >> 20) & 0xF; o->r = (w >> 16) & 0xF;
            o->flags = (w >> 12) & 0xF; o->x = (w >> 8) & 0xF;   // flags: 0 fixed, 1 reg[r] + rel, 2 reg[x] + rel, 3 region + reg[x] + rel
            if (o->flags > 3) UNSUP(c, "operand");
            if (n < 2) UNSUP(c, "truncated");
            o->rel = ((uint64_t)(w & 0xFF) << 32) | p[1]; o->len = 2;
        } break;
        case 6: {   // 6T0RIor0 VVVVVVVV VVVVVVVV: the value at reg[r] (+ reg[x] for o=1), reg[r] + width for I=1
            if ((t = (w >> 24) & 0xF, !width_ok(t))) UNSUP(c, "width");
            if (n < 3) UNSUP(c, "truncated");
            o->t = t; o->r = (w >> 16) & 0xF;
            o->flags = (((w >> 12) & 0xF) != 0) | (((w >> 8) & 0xF) != 0) << 1;   // 1 = increment reg[r], 2 = add reg[x]
            o->x = (w >> 4) & 0xF;
            o->val = ((uint64_t)p[1] << 32) | p[2]; o->len = 3;
        } break;
        case 7: {   // 7T0RC000 VVVVVVVV: reg[r] performs the width arithmetic with the value
            if ((t = (w >> 24) & 0xF, !width_ok(t))) UNSUP(c, "width");
            if ((o->c = (w >> 12) & 0xF) > 4) UNSUP(c, "arithmetic");   // the five legacy operations
            o->t = t; o->r = (w >> 16) & 0xF;
            if (n < 2) UNSUP(c, "truncated");
            o->val = p[1]; o->len = 2;
        } break;
        case 8:     // 8kkkkkkk: a 28-bit mask, every key of it held on any controller (the reference ORs the held keys of
                    // the handheld and players 1..8; dm_cheats_keys ORs every input source the same way). The DM_BTN_*
                    // bit order (nn::hid::NpadButton), the sticks' directions on 16..23 (dm_input.h); the Joy-Cons' SL / SR
                    // on 24..27 can never be held here, no input source of this host reports them, so such a mask is never met
            o->val = w & 0x0FFFFFFFu;
            break;
        case 9: {   // 9TCRSIs0 (VVVVVVVV (VVVVVVVV)): reg[r] = reg[s] op operand, the operand reg[x] or, for I != 0, an
                    // immediate of T bytes (the low T bytes of one word; two words, high first, for T = 8); C the math
                    // type (0..9 integer, 10..13 float); the result is truncated to T bytes at run time
            if ((t = (w >> 24) & 0xF, !width_ok(t))) UNSUP(c, "width");
            o->t = t; o->c = (w >> 20) & 0xF; o->r = (w >> 16) & 0xF; o->s = (w >> 12) & 0xF;
            o->flags = ((w >> 8) & 0xF) != 0; o->x = (w >> 4) & 0xF;
            if (o->flags) {
                if (n < (t == 8 ? 3 : 2)) UNSUP(c, "truncated");
                o->val = t == 8 ? ((uint64_t)p[1] << 32) | p[2] : p[1] & width_mask(t); o->len = t == 8 ? 3 : 2;
            }
        } break;
        case 0xA: { // ATSRIOxa (aaaaaaaa): store reg[s] (width T) at an address from reg[r] and the offset type O:
                    // 0 reg[r], 1 reg[r] + reg[x], 2 reg[r] + a, 3 region x + reg[r], 4 region x + a, 5 region x + reg[r] + a;
                    // I (flags) adds the width to reg[r] afterwards
            if ((t = (w >> 24) & 0xF, !width_ok(t))) UNSUP(c, "width");
            o->t = t; o->s = (w >> 20) & 0xF; o->r = (w >> 16) & 0xF;
            o->flags = ((w >> 12) & 0xF) != 0; o->o = (w >> 8) & 0xF; o->x = (w >> 4) & 0xF;
            if (o->o > 5) UNSUP(c, "operand");
            if (o->o >= 3) o->m = o->x;
            if (o->o == 2 || o->o == 4 || o->o == 5) {
                if (n < 2) UNSUP(c, "truncated");
                o->rel = ((uint64_t)(w & 0xF) << 32) | p[1]; o->len = 2;
            }
        } break;
        case 0xC0: {   // C0TcSX..: compare reg[s] (width T) with operand X under condition c, a conditional block like 1:
                       // 0 memory region M + a, 1 region M + reg[r], 2 reg[R] + a, 3 reg[R] + reg[r], 4 a static value,
                       // 5 another register
            if ((t = (w >> 20) & 0xF, !width_ok(t))) UNSUP(c, "width");
            o->t = t; o->c = (w >> 16) & 0xF;
            if (o->c < 1 || o->c > 6) UNSUP(c, "condition");
            o->s = (w >> 12) & 0xF; o->o = (w >> 8) & 0xF;
            switch (o->o) {
                case 0: case 1:
                    o->m = (w >> 4) & 0xF;
                    if (o->o == 1) { o->x = w & 0xF; break; }
                    if (n < 2) UNSUP(c, "truncated");
                    o->rel = ((uint64_t)(w & 0xF) << 32) | p[1]; o->len = 2;
                    break;
                case 2:
                    o->r = (w >> 4) & 0xF;
                    if (n < 2) UNSUP(c, "truncated");
                    o->rel = ((uint64_t)(w & 0xF) << 32) | p[1]; o->len = 2;
                    break;
                case 3: o->r = (w >> 4) & 0xF; o->x = w & 0xF; break;
                case 4:
                    if (n < (t == 8 ? 3 : 2)) UNSUP(c, "truncated");
                    o->val = t == 8 ? ((uint64_t)p[1] << 32) | p[2] : p[1]; o->len = t == 8 ? 3 : 2;
                    break;
                case 5: o->x = (w >> 4) & 0xF; break;
                default: UNSUP(c, "operand");
            }
        } break;
        case 0xC1:  // C10D0Sx0: the operation x (c) between reg[d] (r) and saved[s]: 0 reg[d] = saved[s], 1 saved[d] = reg[s],
                    // 2 saved[d] = 0, 3 reg[d] = 0 (any other x restores, the reference's default)
            o->r = (w >> 16) & 0xF; o->s = (w >> 8) & 0xF; o->c = (w >> 4) & 0xF;
            break;
        case 0xC2:  // C2x0XXXX: the C1 operation x (c) on every register i whose bit of the 16-bit mask (val) is set, reg[i] <-> saved[i]
            o->c = (w >> 20) & 0xF; o->val = w & 0xFFFF;
            break;
        case 0xC4: {   // C4r00000 kkkkkkkk kkkkkkkk: a 64-bit key mask (high word first). r != 0 (flags): auto-repeat, met
                       // while every key is held like 8; r = 0: met only on the pass where the mask became fully held
            if (n < 3) UNSUP(c, "truncated");
            o->flags = ((w >> 20) & 0xF) != 0;
            o->val = ((uint64_t)p[1] << 32) | p[2]; o->len = 3;
        } break;
        case 0xC3:  // C3000XXx: static register XX: 0x00..0x7F read into reg[x], 0x80..0xFF written from reg[x]
            o->x = (w >> 4) & 0xFF; o->r = w & 0xF;
            break;
        default:    // B, C5..CF, F... (pause / resume, the debug log) and any unknown form
            return ins_unsupported(c, p);
    }
    if (o->len > (unsigned)n) UNSUP(c, "truncated");   // the cheat's words end in the middle of an instruction
    return (int)o->len;
}

// Skipping a failed / finished conditional the reference's way: walk nested begins and ends (each counted once at its
// decode), and a not-taken if also meets its else at the same depth as the skip's end (the else block is skipped too)
static int vm_skip(cheat_t *c, const uint32_t *ins, int nins, int *pidx, int *pdepth, int is_if) {
    int desired = *pdepth - 1;
    while (*pdepth > desired && *pidx < nins) {
        ins_t in;
        int len = ins_dec(c, ins + *pidx, nins - *pidx, &in);
        if (len <= 0) return -1;      // validated before the first pass; keep the walk safe anyway
        if (op_cond_begin(in.op)) (*pdepth)++;
        else if (in.op == 2) {
            if (!in.flags) (*pdepth)--;
            else if (is_if && *pdepth - 1 == desired) { *pidx += len; return 0; }   // an else of a not-taken if: stop there
        }
        *pidx += len;
    }
    return 0;
}

// The float operations of opcode 9 (c = 10 add, 11 sub, 12 mul, 13 div) on the bit patterns of the two operands, the
// way the reference's bit_casts have them: T = 4 single precision on the low 32 bits of each operand, T = 8 double, any
// other width 0. Plain IEEE arithmetic (the build has no fast-math): a NaN, an infinity (a division by 0 traps nowhere)
// (the pass runs on the game's presenting thread, so a game that sets FPCR flush-to-zero or another rounding mode sees its own settings in these results, where dmnt in its own process would not: rare, and no game is known to)
// or a denormal comes out bit for bit as the Switch's own FPU gives it
static uint64_t float_math(unsigned c, unsigned t, uint64_t a, uint64_t b) {
    if (t == 4) {
        uint32_t ua = (uint32_t)a, ub = (uint32_t)b, ur; float x, y, r;
        memcpy(&x, &ua, 4); memcpy(&y, &ub, 4);
        r = c == 10 ? x + y : c == 11 ? x - y : c == 12 ? x * y : x / y;
        memcpy(&ur, &r, 4);
        return ur;
    }
    if (t == 8) {
        uint64_t ur; double x, y, r;
        memcpy(&x, &a, 8); memcpy(&y, &b, 8);
        r = c == 10 ? x + y : c == 11 ? x - y : c == 12 ? x * y : x / y;
        memcpy(&ur, &r, 8);
        return ur;
    }
    return 0;
}

// The six comparisons in the reference's number order (opcodes 1 and C0, both unsigned): 1 >, 2 >=, 3 <, 4 <=, 5 ==, 6 !=
static int cond_met(unsigned cond, uint64_t got, uint64_t want) {
    return cond == 1 ? got > want : cond == 2 ? got >= want : cond == 3 ? got < want :
           cond == 4 ? got <= want : cond == 5 ? got == want : got != want;
}

// One pass of cheat c; the VM state is whatever the caller reset. Returns -1 when the cheat killed itself (its
// word-boundary verdicts already marked it broken at load; a skip over a shuffled word could still fail here)
static int vm_run(cheat_t *c) {
    const uint32_t *ins = c->ins; int nins = c->nins;
    int idx = 0, depth = 0;   // like the reference Execute: one instruction pointer, one conditional depth
    long steps = 0;
    memset(g_looptop, 0, sizeof g_looptop);   // loop tops index this cheat's own words (see their declaration); the registers stay
    while (idx < nins) {
        if (++steps > VM_STEP_CAP) { cheat_kill(c, "over %d instructions in one pass: runaway loop", VM_STEP_CAP); return -1; }
        ins_t in;
        int len = ins_dec(c, ins + idx, nins - idx, &in);
        if (len <= 0) { cheat_kill(c, "malformed instruction at word %d (%s)", idx, g_dec_why); return -1; }
        switch (in.op) {
            case 0: {   // static store: base + rel + reg[r] (the bounds check is the span check inside cheat_write)
                if (!region_ready(c, in.m)) return -1;
                cheat_write(c, region_base(in.m) + in.rel + g_reg[in.r], in.t, in.val & width_mask(in.t));
            } break;
            case 8: case 0xC4: case 1: {   // key-press conditionals (8, C4) / memory conditional (1): depth counted like the reference, before the verdict
                depth++;
                int met = 1;
                if (in.op == 8) {
                    met = (g_held & in.val) == in.val;   // every key of the mask held (the keys of this pass)
                } else if (in.op == 0xC4) {
                    // Every key of the 64-bit mask held now; without auto-repeat, only if the mask was not fully held at
                    // the end of the last pass (the reference's one s_keyold, which no C4 of the pass changes: two C4s
                    // of the same mask both fire on that pass). An empty mask without auto-repeat is never met: the old
                    // keys always hold all of nothing, as they do in the reference
                    int now = (g_held & in.val) == in.val;
                    met = in.flags ? now : now && (g_keyold & in.val) != in.val;
                } else {
                    if (!region_ready(c, in.m)) return -1;   // the conditional reads the region it names
                    // The reference reads into a zeroed value and compares whatever is there afterwards: a failed read
                    // (counted by cheat_read) compares against 0, as peanuts-docs/reference/cheats.md has it ("opcodes 1 and C0
                    // compare against 0")
                    uint64_t src = 0;
                    cheat_read(c, region_base(in.m) + in.rel + (in.flags ? g_reg[in.x] : 0), in.t, &src);
                    met = cond_met(in.c, src & width_mask(in.t), in.val & width_mask(in.t));
                }
                if (!met) { idx += len; if (vm_skip(c, ins, nins, &idx, &depth, 1)) return -1; continue; }   // block (else too) skipped
            } break;
            case 0xC0: {   // register conditional: reg[s] against memory, a static value or another register, a block like 1's;
                           // a memory operand that cannot be read stays 0 (the reference's zeroed value), the failure counted
                depth++;
                uint64_t want = 0, got = g_reg[in.s] & width_mask(in.t);
                switch (in.o) {
                    case 0: if (!region_ready(c, in.m)) return -1; cheat_read(c, region_base(in.m) + in.rel, in.t, &want); break;
                    case 1: if (!region_ready(c, in.m)) return -1; cheat_read(c, region_base(in.m) + g_reg[in.x], in.t, &want); break;
                    case 2: cheat_read(c, g_reg[in.r] + in.rel, in.t, &want); break;
                    case 3: cheat_read(c, g_reg[in.r] + g_reg[in.x], in.t, &want); break;
                    case 4: want = in.val; break;
                    default: want = g_reg[in.x]; break;
                }
                if (!cond_met(in.c, got, want & width_mask(in.t))) { idx += len; if (vm_skip(c, ins, nins, &idx, &depth, 1)) return -1; continue; }
            } break;
            case 2:   // end / else of a conditional: an else skips its block, a plain end closes the block
                if (in.flags) {   // an else: skip its block like the reference. An else at depth 0 is mismatched: the
                                  // reference aborts the whole of dmnt there (SkipConditionalBlock's R_ABORT_UNLESS on
                                  // the depth), which no host can copy; turning that one cheat off for the session is
                                  // the lenient choice, and the one file error the host keeps as a kill
                    if (depth == 0) { cheat_kill(c, "mismatched else at conditional depth 0"); return -1; }
                    idx += len; if (vm_skip(c, ins, nins, &idx, &depth, 0)) return -1; continue;
                }
                if (depth > 0) depth--;   // a plain end (a no-op at depth 0, the reference's own gracious assumption)
                break;
            case 3:   // loop: start (counter set, jump-back point kept), end (decrement, jump back until it reaches 0)
                if (!in.flags) { g_reg[in.r] = in.val; g_looptop[in.r] = idx + 2; idx += (int)in.len; continue; }
                g_reg[in.r]--;
                if (g_reg[in.r]) { idx = (int)g_looptop[in.r]; continue; }
                break;
            case 4:   // register = static 64-bit value
                g_reg[in.r] = in.val;
                break;
            case 5: {   // register = the width bytes of one address (fixed, by register, or region + register, the reference's four forms)
                uint64_t addr, v0 = 0;
                switch (in.flags) {
                    case 0: if (!region_ready(c, in.m)) return -1; addr = region_base(in.m) + in.rel; break;
                    case 1: addr = g_reg[in.r] + in.rel; break;
                    case 2: addr = g_reg[in.x] + in.rel; break;
                    default: if (!region_ready(c, in.m)) return -1; addr = region_base(in.m) + g_reg[in.x] + in.rel; break;
                }
                // The reference reads the T bytes straight into the register's storage (little-endian): a load narrower
                // than 8 bytes replaces the low T bytes and keeps the upper ones, it does not zero-extend
                // (peanuts-docs/reference/cheats.md, opcode 5). A failed read leaves the register as it was (counted by cheat_read)
                if (cheat_read(c, addr, in.t, &v0) == 0) g_reg[in.r] = (g_reg[in.r] & ~width_mask(in.t)) | (v0 & width_mask(in.t));
            } break;
            case 6: {   // store the value at reg[r] (+ reg[x] for o=1); reg[r] gains the width for I=1, like the reference
                cheat_write(c, g_reg[in.r] + (in.flags & 2 ? g_reg[in.x] : 0), in.t, in.val & width_mask(in.t));
                if (in.flags & 1) g_reg[in.r] += in.t;
            } break;
            case 7: {   // register arithmetic the reference's order: the full dword (its u64 zero-extension) goes into
                        // the operation and only the result is truncated to the width, as its ((u8)(reg - 0x100)) does
                        // (masking the operand to the width first happens to give the same add / sub / mul, but there
                        // is no reason to rely on that). The shift counts are masked to 63 bits, aarch64's LSLV / LSRV
                uint64_t v = in.val, r = g_reg[in.r];
                switch (in.c) {
                    case 0: r += v; break;   // 0 add
                    case 1: r -= v; break;   // 1 sub
                    case 2: r *= v; break;   // 2 mul
                    case 3: r <<= (v & 63); break;   // 3 lsl
                    case 4: r >>= (v & 63); break;   // 4 lsr
                }
                g_reg[in.r] = r & width_mask(in.t);
            } break;
            case 9: {   // register arithmetic: reg[r] = reg[s] op (reg[x] or the immediate), the full 64-bit operands into the
                        // operation (the immediate already cut to T bytes, zero-extended, as the reference's GetVmInt gives
                        // it) and only the result truncated to the width; an unknown math type stores 0 (the reference's
                        // res_val stays 0). The shift counts are masked to 63 bits: the reference's C++ shift of a 64-bit
                        // value is undefined past 63, and the Switch's own core, where it compiles to LSLV / LSRV, takes
                        // the count modulo 64, as opcode 7 does here
                uint64_t a = g_reg[in.s], b = in.flags ? in.val : g_reg[in.x], r;
                switch (in.c) {
                    case 0: r = a + b; break;           // 0 add
                    case 1: r = a - b; break;           // 1 sub
                    case 2: r = a * b; break;           // 2 mul
                    case 3: r = a << (b & 63); break;   // 3 lsl
                    case 4: r = a >> (b & 63); break;   // 4 lsr
                    case 5: r = a & b; break;           // 5 and
                    case 6: r = a | b; break;           // 6 or
                    case 7: r = ~a; break;              // 7 not (the operand is ignored)
                    case 8: r = a ^ b; break;           // 8 xor
                    case 9: r = a; break;               // 9 move
                    case 10: case 11: case 12: case 13: r = float_math(in.c, in.t, a, b); break;   // float add / sub / mul / div
                    default: r = 0; break;              // 14, 15: no operation defined, the reference stores 0
                }
                g_reg[in.r] = r & width_mask(in.t);
            } break;
            case 0xC1:   // save / restore one register: 0 restore reg[r] from saved[s], 1 save reg[s] into saved[r], 2 clear saved[r], 3 clear reg[r]
                switch (in.c) {
                    case 1: g_saved[in.r] = g_reg[in.s]; break;
                    case 2: g_saved[in.r] = 0; break;
                    case 3: g_reg[in.r] = 0; break;
                    default: g_reg[in.r] = g_saved[in.s]; break;   // 0, and the reference's default for any other x
                }
                break;
            case 0xC2:   // the same operation on every register of the 16-bit mask, each with its own saved slot
                for (unsigned i = 0; i < 16; i++) {
                    if (!(in.val & (1u << i))) continue;
                    if (in.c == 1) g_saved[i] = g_reg[i]; else if (in.c == 2) g_saved[i] = 0; else if (in.c == 3) g_reg[i] = 0; else g_reg[i] = g_saved[i];
                }
                break;
            case 0xA: {   // store register: reg[s] (width) at the address of the offset type, reg[r] += width for I=1
                uint64_t addr;
                switch (in.o) {
                    case 0: addr = g_reg[in.r]; break;
                    case 1: addr = g_reg[in.r] + g_reg[in.x]; break;
                    case 2: addr = g_reg[in.r] + in.rel; break;
                    case 3: if (!region_ready(c, in.m)) return -1; addr = region_base(in.m) + g_reg[in.r]; break;
                    case 4: if (!region_ready(c, in.m)) return -1; addr = region_base(in.m) + in.rel; break;
                    default: if (!region_ready(c, in.m)) return -1; addr = region_base(in.m) + g_reg[in.r] + in.rel; break;
                }
                cheat_write(c, addr, in.t, g_reg[in.s] & width_mask(in.t));
                if (in.flags) g_reg[in.r] += in.t;
            } break;
            case 0xC3:   // static registers: 0x00..0x7F are read into a register, 0x80..0xFF written from one
                if (in.x < 0x80) g_reg[in.r] = g_static[in.x]; else g_static[in.x] = g_reg[in.r];
                break;
            default:
                cheat_kill(c, "instruction the VM does not run reached it");   // cannot happen: validation turned the cheat off
                return -1;
        }
        idx += len;
    }
    return 0;
}

// Is program word k of a cheat a value field of its instruction (the value of 0 / 1 / 4 / 6 / 7, 9's immediate, C0's static value)?
// Decodes with a scratch cheat, so the cheat itself is never touched
static int value_word(const cheat_t *c, int k) {
    static cheat_t probe;   // the decoder's scratch (it writes why / broken on a failure); callers hold g_lock
    for (int a = 0; a < c->nins;) {
        ins_t in;
        int len = ins_dec(&probe, c->ins + a, c->nins - a, &in);
        if (len <= 0) return 0;
        int first = in.op == 0 || in.op == 1 ? a + 2 : in.op == 4 || in.op == 6 || in.op == 7 ? a + 1 : (in.op == 0xC0 && in.o == 4) || (in.op == 9 && in.flags) ? a + 1 : -1;
        if (first >= 0 && k >= first && k < a + len) return 1;
        a += len;
    }
    return 0;
}

// (engine/peanuts/peanuts_cheats.inc)
// Does the cheat wait on a button (opcode 8 or C4 anywhere in its program)? Decoded with a scratch cheat, so the cheat itself is never touched
static int pn_holds(const cheat_t *c) {
    static cheat_t probe;   // the decoder's scratch (it writes why / broken on a failure); callers hold g_lock
    for (int a = 0; a < c->nins;) {
        ins_t in;
        int len = ins_dec(&probe, c->ins + a, c->nins - a, &in);
        if (len <= 0) return 0;
        if (in.op == 8 || in.op == 0xC4) return 1;
        a += len;
    }
    return 0;
}
