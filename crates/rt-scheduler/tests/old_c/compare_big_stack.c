// SPDX-License-Identifier: GPL-3.0-only
// The big-stack entry under random calls, from 64 threads with a small guest stack each: built once with the C it was (-DOLD_C) and once with
// librt_host.a, the program prints the same line (tests/test_big_stack_old_c.py). arm64 only.
#include <pthread.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>

#ifdef __APPLE__
#define SYM "_"
#define PLAT_ASM_HIDDEN ".private_extern"
#else
#define SYM ""
#define PLAT_ASM_HIDDEN ".hidden"
#endif
#define PLAT_ASM_SYM(s) SYM #s
#define LOG(...) (fprintf(stderr, __VA_ARGS__), fputc('\n', stderr))
#define die(...) (LOG(__VA_ARGS__), abort())

enum { CALLS = 5000, ROUNDS = 8, AT_ONCE = 8, THREADS = ROUNDS * AT_ONCE, GUARD_BYTES = 16384, STACK_BYTES = 16384 };

static __thread uintptr_t g_low, g_high;   // this thread's guest stack
int dm_guest_as_contains(uintptr_t a) { return a >= g_low && a < g_high; }

#ifdef OLD_C
#include "old_big_stack.h"
#else
void *dm_bigstack_caller(void *ra);
int dm_bigstack_guest_ctx(uintptr_t sp, uint64_t *sp_out, uint64_t *fp_out, uint64_t *lr_out, uint64_t x19_28[10]);
#endif

typedef struct {
    uint64_t x[9];        // 0: x0-x8 (x8: where a result goes, &through_x8)
    double d[8];          // 72: d0-d7
    uint64_t slots[2];    // 136: the caller's stack slots
    uint64_t saved[10];   // 152: x19-x28
    uint64_t sp, fn;      // 232: the stack to call on (0: this one), the implementation
    uint64_t result[2];   // 248: x0, x1 after the call
    uint64_t kept[10];    // 264: x19-x28 after it
    uint64_t sp_after;    // 344
    uint64_t fp;          // 352: x29 at the call
    uint64_t through_x8;  // x0, as the implementation had it
} call_t;
_Static_assert(offsetof(call_t, fp) == 352, "call_t is what enter reads");

// The game's side: every register of the call, the two slots at sp, and dm_bigstack_enter as a stub reaches it
void enter(call_t *c);
extern const char enter_site[];
__asm__(".text\n.p2align 2\n.globl " SYM "enter\n" SYM "enter:\n"
        "    stp x29, x30, [sp, #-112]!\n    mov x29, sp\n"
        "    stp x19, x20, [sp, #16]\n    stp x21, x22, [sp, #32]\n    stp x23, x24, [sp, #48]\n"
        "    stp x25, x26, [sp, #64]\n    stp x27, x28, [sp, #80]\n    str x0, [sp, #96]\n    mov x9, x0\n"
        "    ldp x19, x20, [x9, #152]\n    ldp x21, x22, [x9, #168]\n    ldp x23, x24, [x9, #184]\n"
        "    ldp x25, x26, [x9, #200]\n    ldp x27, x28, [x9, #216]\n"
        "    ldp x10, x16, [x9, #232]\n    cbz x10, 1f\n    mov sp, x10\n"
        "1:  str x29, [x9, #352]\n    ldp x11, x12, [x9, #136]\n    stp x11, x12, [sp, #-16]!\n"
        "    ldp d0, d1, [x9, #72]\n    ldp d2, d3, [x9, #88]\n    ldp d4, d5, [x9, #104]\n    ldp d6, d7, [x9, #120]\n"
        "    ldp x0, x1, [x9]\n    ldp x2, x3, [x9, #16]\n    ldp x4, x5, [x9, #32]\n    ldp x6, x7, [x9, #48]\n    ldr x8, [x9, #64]\n"
        "    bl " SYM "dm_bigstack_enter\n"
        ".globl " SYM "enter_site\n" SYM "enter_site:\n"
        "    ldr x9, [x29, #96]\n    stp x0, x1, [x9, #248]\n"
        "    stp x19, x20, [x9, #264]\n    stp x21, x22, [x9, #280]\n    stp x23, x24, [x9, #296]\n"
        "    stp x25, x26, [x9, #312]\n    stp x27, x28, [x9, #328]\n    mov x10, sp\n    str x10, [x9, #344]\n    mov sp, x29\n"
        "    ldp x19, x20, [sp, #16]\n    ldp x21, x22, [sp, #32]\n    ldp x23, x24, [sp, #48]\n"
        "    ldp x25, x26, [sp, #64]\n    ldp x27, x28, [sp, #80]\n    ldp x29, x30, [sp], #112\n    ret\n");

// The implementation's first instruction, before the compiler can use x8 for something else
extern const char received[];
__asm__(".text\n.p2align 2\n.globl " SYM "received\n" SYM "received:\n    str x0, [x8]\n    b " SYM "implementation\n");

static __thread uint64_t g_hash;
static __thread uintptr_t g_first;   // the implementation's frame at the thread's first switched call
static __thread call_t *g_call;
static __thread int g_nested;
static void add(uint64_t v) { g_hash = (g_hash ^ v) * 0x100000001b3ull; g_hash ^= g_hash >> 29; }

typedef struct { uint64_t a, b; } pair_t;
pair_t implementation(uint64_t x0, uint64_t x1, uint64_t x2, uint64_t x3, uint64_t x4, uint64_t x5, uint64_t x6, uint64_t x7,
                                                       double d0, double d1, double d2, double d3, double d4, double d5, double d6, double d7,
                                                       uint64_t slot0, uint64_t slot1) {
    void *ra = __builtin_return_address(0);
    uintptr_t frame = (uintptr_t)__builtin_frame_address(0);
    const uint64_t whole[10] = {x0, x1, x2, x3, x4, x5, x6, x7, slot0, slot1};
    const double floating[8] = {d0, d1, d2, d3, d4, d5, d6, d7};
    for (int i = 0; i < 10; i++) add(whole[i]);
    for (int i = 0; i < 8; i++) { uint64_t bits; memcpy(&bits, &floating[i], 8); add(bits); }
    add(dm_guest_as_contains(frame));
    add(dm_bigstack_caller(ra) == (void *)enter_site);
    add(dm_bigstack_caller((void *)0x1234) == (void *)0x1234);
    uint64_t sp, fp, lr, x[10];
    int known = dm_bigstack_guest_ctx(frame, &sp, &fp, &lr, x);
    add(known);
    if (known) {
        add(sp == g_call->sp - 16); add(lr == (uint64_t)(uintptr_t)enter_site); add(fp == g_call->fp);
        for (int i = 0; i < 10; i++) add(x[i]);
    }
    add(dm_bigstack_guest_ctx(g_low, &sp, &fp, &lr, x));
    if (g_call->sp) {
        if (!g_first) g_first = frame;
        add(g_first - frame);
    }
    if (!g_nested && (x0 & 1)) {   // a take-over inside one: it stays where it is
        call_t *outer = g_call, inner = *outer;
        inner.x[0] = x0 >> 1; inner.x[8] = (uint64_t)(uintptr_t)&inner.through_x8; inner.sp = 0;
        g_nested = 1; g_call = &inner; enter(&inner); g_call = outer; g_nested = 0;
        add(inner.result[0]); add(inner.through_x8);
        add(dm_bigstack_caller(ra) == (void *)enter_site);
    }
    return (pair_t){x0 * 3 + slot1, x1 ^ slot0};
}

static uint64_t next(uint64_t *s) { *s ^= *s << 13; *s ^= *s >> 7; *s ^= *s << 17; return *s; }
static uint64_t g_hashes[THREADS];
static uintptr_t g_frames[THREADS];
static void *guest_thread(void *arg) {
    size_t id = (size_t)(uintptr_t)arg;
    uint64_t seed = 0x9e3779b97f4a7c15ull * (id + 1), sp, fp, lr, x[10];
    uint8_t *m = mmap(NULL, GUARD_BYTES + STACK_BYTES, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (m == MAP_FAILED || mprotect(m, GUARD_BYTES, PROT_NONE)) die("no guest stack");
    g_low = (uintptr_t)m; g_high = g_low + GUARD_BYTES + STACK_BYTES;
    add(dm_bigstack_guest_ctx((uintptr_t)&seed, &sp, &fp, &lr, x));   // before the first switch
    for (int n = 0; n < CALLS; n++) {
        call_t c = {.fn = (uint64_t)(uintptr_t)received};
        for (int i = 0; i < 8; i++) c.x[i] = next(&seed);
        c.x[8] = (uint64_t)(uintptr_t)&c.through_x8;
        for (int i = 0; i < 8; i++) c.d[i] = (double)(int64_t)next(&seed);
        for (int i = 0; i < 2; i++) c.slots[i] = next(&seed);
        for (int i = 0; i < 10; i++) c.saved[i] = next(&seed);
        if (next(&seed) % 4) c.sp = g_high - 16 * (next(&seed) % 8);
        g_call = &c; enter(&c);
        add(c.result[0]); add(c.result[1]);
        if (c.through_x8 != c.x[0]) die("x8 lost");
        if (memcmp(c.kept, c.saved, sizeof c.kept)) die("x19-x28 lost");
        if (c.sp && c.sp_after != c.sp - 16) die("sp lost");
    }
    g_hashes[id] = g_hash; g_frames[id] = g_first;
    munmap(m, GUARD_BYTES + STACK_BYTES);
    return NULL;
}

int main(void) {
    pthread_t t[AT_ONCE];
    for (size_t r = 0; r < ROUNDS; r++) {
        for (size_t i = 0; i < AT_ONCE; i++) if (pthread_create(&t[i], NULL, guest_thread, (void *)(uintptr_t)(r * AT_ONCE + i))) die("no thread");
        for (size_t i = 0; i < AT_ONCE; i++) pthread_join(t[i], NULL);
    }
    uint64_t all = 0;
    for (int i = 0; i < THREADS; i++) all = all * 31 + g_hashes[i];
    int given_back = 0;   // host stacks of the last threads that went with them: msync fails where nothing is mapped
    for (int i = THREADS - AT_ONCE; i < THREADS; i++) given_back += msync((void *)(g_frames[i] & ~(uintptr_t)16383), 1, MS_ASYNC) != 0;
    printf("%016llx, %d of %d stacks given back\n", (unsigned long long)all, given_back, AT_ONCE);
    return 0;
}
