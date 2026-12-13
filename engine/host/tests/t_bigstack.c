// Big-stack entry (hle_bigstack.c, hle.h HLE_FORCE_BIG): a take-over called on a small guest stack runs on the thread's host stack with its register arguments intact, and dm_bigstack_caller
// gives back the game's call site both after a switch and straight through off the guest block (the audio Start / Stop / Close log it, PR #721), and a take-over with a 9th and 10th
// integer argument gets them from the caller's stack on either path (glTexImage2D / glTexSubImage2D have nine)   // PEANUTS
#include "../hle.h"
#include <stdio.h>
#include <string.h>   // PEANUTS: memset
#include <sys/mman.h>

static uintptr_t g_lo, g_hi;   // the fake guest stack: 16 KB above a guard page
int dm_guest_as_contains(uintptr_t a) { return a >= g_lo && a < g_hi; }

static uintptr_t g_fp;
static void *g_site;
// 64 KB of locals: four times the fake guest stack, so running on it would fault in the guard page
HLE_FORCE_BIG("_ZN4test5probeEmmd", "unit test", uint64_t, probe, uint64_t a, uint64_t b, double d) {
    volatile char big[64 << 10];
    big[0] = 1; big[sizeof big - 1] = 2;
    g_fp = (uintptr_t)__builtin_frame_address(0);
    g_site = dm_bigstack_caller(__builtin_return_address(0));
    return a * 3 + b + (uint64_t)d + (uint64_t)(big[0] + big[sizeof big - 1]);
}

// call_on(a, b, d, top, fn): calls fn(a, b, d) with sp = top (0: on this stack); _call_on_site is the return address the call leaves, the "game's call site"
uint64_t call_on(uint64_t a, uint64_t b, double d, uintptr_t top, const void *fn);
extern const char call_on_site[];
__asm__(".text\n.p2align 2\n.globl " PLAT_ASM_SYM(call_on) "\n" PLAT_ASM_SYM(call_on) ":\n"   // PEANUTS: PLAT_ASM_SYM, so the test also builds for ELF (Android, Linux arm64)
        "    stp x29, x30, [sp, #-16]!\n    mov x29, sp\n"
        "    cbz x2, 1f\n    mov sp, x2\n"
        "1:  blr x3\n"
        ".globl " PLAT_ASM_SYM(call_on_site) "\n" PLAT_ASM_SYM(call_on_site) ":\n"
        "    mov sp, x29\n    ldp x29, x30, [sp], #16\n    ret\n");

// PEANUTS begin: a take-over with ten integer arguments, the last two passed on the caller's stack (AAPCS64), as a GL wrapper of glTexImage2D gets them
static uint64_t g_args[10];
HLE_FORCE_BIG("_ZN4test7probe10Emmmmmmmmmm", "unit test", uint64_t, probe10, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3, uint64_t a4, uint64_t a5, uint64_t a6, uint64_t a7,
              uint64_t a8, uint64_t a9) {
    volatile char big[64 << 10];   // as probe: running on the fake guest stack would fault in its guard page
    big[0] = 1; big[sizeof big - 1] = 2;
    uint64_t v[10] = {a0, a1, a2, a3, a4, a5, a6, a7, a8, a9};
    for (int i = 0; i < 10; i++) g_args[i] = v[i];
    g_fp = (uintptr_t)__builtin_frame_address(0);
    return (uint64_t)(big[0] + big[sizeof big - 1]);
}
// call_on10(a, top, fn): fn(a[0], ..., a[9]) with sp = top (0: on this stack); a[8] and a[9] go in the two stack slots the call leaves at sp
uint64_t call_on10(const uint64_t *a, uintptr_t top, const void *fn);
__asm__(".text\n.p2align 2\n.globl " PLAT_ASM_SYM(call_on10) "\n" PLAT_ASM_SYM(call_on10) ":\n"
        "    stp x29, x30, [sp, #-16]!\n    mov x29, sp\n    mov x9, x0\n    mov x16, x2\n"
        "    cbz x1, 1f\n    mov sp, x1\n"
        "1:  sub sp, sp, #16\n    ldp x10, x11, [x9, #64]\n    stp x10, x11, [sp]\n"
        "    ldp x0, x1, [x9]\n    ldp x2, x3, [x9, #16]\n    ldp x4, x5, [x9, #32]\n    ldp x6, x7, [x9, #48]\n"
        "    blr x16\n"
        "    mov sp, x29\n    ldp x29, x30, [sp], #16\n    ret\n");
static int args_are(const uint64_t *a) { for (int i = 0; i < 10; i++) if (g_args[i] != a[i]) return 0; return 1; }
// PEANUTS end

// PEANUTS(upstream-candidate) begin: dm_bigstack_guest_ctx recovers guest sp, fp, lr and callee-saved x19..x28 across the host-stack switch
int dm_bigstack_guest_ctx(uintptr_t cur_sp, uint64_t *sp_out, uint64_t *fp_out, uint64_t *lr_out, uint64_t x19_28[10]);
static int g_ctx_ok;
static uint64_t g_ctx_sp, g_ctx_fp, g_ctx_lr, g_ctx_x[10];
HLE_FORCE_BIG("_ZN4test8probeCtxEv", "unit test", uint64_t, probe_ctx, void) {
    // Clobber x19..x28 in this frame so only the copy saved by dm_bigstack_enter still holds the guest values
    register uint64_t r19 __asm__("x19") = 1, r20 __asm__("x20") = 2, r21 __asm__("x21") = 3, r22 __asm__("x22") = 4;
    register uint64_t r23 __asm__("x23") = 5, r24 __asm__("x24") = 6, r25 __asm__("x25") = 7, r26 __asm__("x26") = 8;
    register uint64_t r27 __asm__("x27") = 9, r28 __asm__("x28") = 10;
    __asm__ volatile("" : "+r"(r19), "+r"(r20), "+r"(r21), "+r"(r22), "+r"(r23), "+r"(r24), "+r"(r25), "+r"(r26), "+r"(r27), "+r"(r28));
    g_ctx_ok = dm_bigstack_guest_ctx((uintptr_t)__builtin_frame_address(0), &g_ctx_sp, &g_ctx_fp, &g_ctx_lr, g_ctx_x);
    return r19 + r20 + r21 + r22 + r23 + r24 + r25 + r26 + r27 + r28;
}
// call_ctx(x19_28_in, top, fn, out_sp, out_fp): loads x19..x28 from x19_28_in, switches sp to top, records sp/fp and calls fn
uint64_t call_ctx(const uint64_t x19_28[10], uintptr_t top, const void *fn, uint64_t *out_sp, uint64_t *out_fp);
extern const char call_ctx_site[];
__asm__(".text\n.p2align 2\n.globl " PLAT_ASM_SYM(call_ctx) "\n" PLAT_ASM_SYM(call_ctx) ":\n"
        "    stp x29, x30, [sp, #-96]!\n    mov x29, sp\n"
        "    stp x19, x20, [sp, #16]\n    stp x21, x22, [sp, #32]\n"
        "    stp x23, x24, [sp, #48]\n    stp x25, x26, [sp, #64]\n"
        "    stp x27, x28, [sp, #80]\n"
        "    mov x9, x0\n    mov x10, x1\n    mov x16, x2\n    mov x11, x3\n    mov x12, x4\n"
        "    ldp x19, x20, [x9, #0]\n    ldp x21, x22, [x9, #16]\n"
        "    ldp x23, x24, [x9, #32]\n    ldp x25, x26, [x9, #48]\n"
        "    ldp x27, x28, [x9, #64]\n"
        "    cbz x10, 1f\n    mov sp, x10\n"
        "1:  mov x13, sp\n    str x13, [x11]\n    str x29, [x12]\n"
        "    blr x16\n"
        ".globl " PLAT_ASM_SYM(call_ctx_site) "\n" PLAT_ASM_SYM(call_ctx_site) ":\n"
        "    mov sp, x29\n"
        "    ldp x19, x20, [sp, #16]\n    ldp x21, x22, [sp, #32]\n"
        "    ldp x23, x24, [sp, #48]\n    ldp x25, x26, [sp, #64]\n"
        "    ldp x27, x28, [sp, #80]\n"
        "    ldp x29, x30, [sp], #96\n    ret\n");
// PEANUTS(upstream-candidate) end

static int checks, fails;
#define CHECK(c, msg) do { checks++; if (!(c)) { fails++; fprintf(stderr, "FAIL: %s\n", msg); } } while (0)

int main(void) {
    size_t guard = 16384, size = 16384;
    uint8_t *m = mmap(NULL, guard + size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (m == MAP_FAILED) { perror("mmap"); return 1; }
    mprotect(m, guard, PROT_NONE);
    g_lo = (uintptr_t)m; g_hi = (uintptr_t)m + guard + size;

    // on the guest stack: switched to the host stack, arguments kept, call site given back
    uint64_t r = call_on(5, 7, 2.0, g_hi, probe_bs);
    CHECK(r == 5 * 3 + 7 + 2 + 3, "arguments carried over through the switch");
    CHECK(g_fp && !dm_guest_as_contains(g_fp), "the implementation ran off the guest stack");
    CHECK(g_site == (void *)call_on_site, "dm_bigstack_caller gives the call site back after a switch");

    // a second call on the same thread reuses the thread's host stack
    g_site = NULL; r = call_on(1, 1, 1.0, g_hi, probe_bs);
    CHECK(r == 3 + 1 + 1 + 3 && g_site == (void *)call_on_site, "second switched call");

    // off the guest block: jumped to straight, the return address is already the caller's
    g_site = NULL; r = call_on(2, 0, 0.0, 0, probe_bs);
    CHECK(r == 6 + 3, "arguments on the direct path");
    CHECK(g_site == (void *)call_on_site, "dm_bigstack_caller passes the call site through on the direct path");

    // PEANUTS begin: stack-passed arguments, through the switch and on the direct path
    const uint64_t a10[10] = {11, 22, 33, 44, 55, 66, 77, 88, 0x9999999999999999ull, 0xaaaaaaaaaaaaaaaaull};
    memset(g_args, 0, sizeof g_args); g_fp = 0;
    r = call_on10(a10, g_hi, probe10_bs);
    CHECK(r == 3 && args_are(a10), "a 9th and 10th integer argument carried over through the switch");
    CHECK(g_fp && !dm_guest_as_contains(g_fp), "the ten-argument implementation ran off the guest stack");
    memset(g_args, 0, sizeof g_args);
    r = call_on10(a10, 0, probe10_bs);
    CHECK(r == 3 && args_are(a10), "a 9th and 10th integer argument on the direct path");
    // PEANUTS end

    // PEANUTS(upstream-candidate) begin: guest context recovery across the big-stack switch
    const uint64_t regs_in[10] = {
        0x1900000019ull, 0x2000000020ull, 0x2100000021ull, 0x2200000022ull, 0x2300000023ull,
        0x2400000024ull, 0x2500000025ull, 0x2600000026ull, 0x2700000027ull, 0x2800000028ull
    };
    uint64_t exp_sp = 0, exp_fp = 0;
    g_ctx_ok = 0; memset(g_ctx_x, 0, sizeof g_ctx_x);
    r = call_ctx(regs_in, g_hi, probe_ctx_bs, &exp_sp, &exp_fp);
    int regs_match = 1;
    for (int i = 0; i < 10; i++) if (g_ctx_x[i] != regs_in[i]) regs_match = 0;
    CHECK(r == 55 && g_ctx_ok == 1 && g_ctx_sp == exp_sp && g_ctx_fp == exp_fp && g_ctx_lr == (uint64_t)(uintptr_t)call_ctx_site && regs_match,
          "dm_bigstack_guest_ctx recovers guest sp, fp, lr and x19..x28 after a host-stack switch");
    g_ctx_ok = -1;
    r = call_ctx(regs_in, 0, probe_ctx_bs, &exp_sp, &exp_fp);
    CHECK(r == 55 && g_ctx_ok == 0, "dm_bigstack_guest_ctx returns 0 on the direct path");
    // PEANUTS(upstream-candidate) end

    printf("big-stack entry: %d/%d checks %s\n", checks - fails, checks, fails ? "✗" : "✓");
    return fails != 0;
}
