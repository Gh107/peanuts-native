// SPDX-License-Identifier: GPL-3.0-only
// The big-stack entry as it was in C (engine/host/hle_bigstack.c), kept as the reference of compare_big_stack.c, which gives what it needs of the host's headers.
// The host uses crates/rt-scheduler/src/big_stack.rs, which holds the reasons for it.
#define BS_SIZE (512u << 10)
#define BS_GUARD 16384u
static pthread_key_t g_bs_key;
static pthread_once_t g_bs_once = PTHREAD_ONCE_INIT;
static _Atomic int g_bs_ready;   // set once g_bs_key is created
static void bs_free(void *top) { if (top) munmap((uint8_t *)top - BS_SIZE - BS_GUARD, BS_SIZE + BS_GUARD); }
static void bs_init(void) { if (pthread_key_create(&g_bs_key, bs_free)) die("big stack pthread_key_create"); atomic_store(&g_bs_ready, 1); }

// sp inside the guest address block -> the top of this thread's host stack (16-byte aligned); otherwise 0 (no switch)
uintptr_t dm_bigstack_top(uintptr_t sp);
uintptr_t dm_bigstack_top(uintptr_t sp) {
    if (!dm_guest_as_contains(sp)) return 0;
    pthread_once(&g_bs_once, bs_init);
    uint8_t *top = pthread_getspecific(g_bs_key);
    if (!top) {
        uint8_t *m = mmap(NULL, BS_SIZE + BS_GUARD, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
        if (m == MAP_FAILED) { LOG("[RED] big stack mapping failed, staying on the guest stack this time"); return 0; }
        mprotect(m, BS_GUARD, PROT_NONE);   // guard page: running off the host stack itself crashes here instead of quietly corrupting another mapping
        top = m + BS_GUARD + BS_SIZE;
        pthread_setspecific(g_bs_key, top);
    }
    return (uintptr_t)top;
}

// x16 = implementation. Frame (on the original stack, 0xa0 bytes): +0x00 x0-x8, x16, +0x50 d0-d7, +0x90 x29 / x30. After the switch the original sp and the game's return address are stored at the new stack top; the sp is restored when the implementation returns
__asm__(
    ".text\n"
    ".p2align 2\n"
    ".globl " PLAT_ASM_SYM(dm_bigstack_enter) "\n"
    PLAT_ASM_HIDDEN " " PLAT_ASM_SYM(dm_bigstack_enter) "\n"
    PLAT_ASM_SYM(dm_bigstack_enter) ":\n"
    "    sub sp, sp, #0xa0\n"
    "    stp x29, x30, [sp, #0x90]\n"
    "    add x29, sp, #0x90\n"
    "    stp x0, x1, [sp, #0x00]\n"
    "    stp x2, x3, [sp, #0x10]\n"
    "    stp x4, x5, [sp, #0x20]\n"
    "    stp x6, x7, [sp, #0x30]\n"
    "    stp x8, x16, [sp, #0x40]\n"
    "    stp d0, d1, [sp, #0x50]\n"
    "    stp d2, d3, [sp, #0x60]\n"
    "    stp d4, d5, [sp, #0x70]\n"
    "    stp d6, d7, [sp, #0x80]\n"
    "    mov x0, sp\n"
    "    bl " PLAT_ASM_SYM(dm_bigstack_top) "\n"
    "    mov x17, x0\n"
    "    ldp x0, x1, [sp, #0x00]\n"
    "    ldp x2, x3, [sp, #0x10]\n"
    "    ldp x4, x5, [sp, #0x20]\n"
    "    ldp x6, x7, [sp, #0x30]\n"
    "    ldp x8, x16, [sp, #0x40]\n"
    "    ldp d0, d1, [sp, #0x50]\n"
    "    ldp d2, d3, [sp, #0x60]\n"
    "    ldp d4, d5, [sp, #0x70]\n"
    "    ldp d6, d7, [sp, #0x80]\n"
    "    cbz x17, 1f\n"
    "    mov x9, sp\n"
    "    ldr x10, [x9, #0x98]\n"
    "    mov sp, x17\n"
    "    stp x9, x10, [sp, #-16]!\n"
    // save guest callee-saved x19..x28 on the host stack so a pause inside a native wait (GetThreadContext3) reports valid guest roots
    "    stp x19, x20, [sp, #-16]!\n"
    "    stp x21, x22, [sp, #-16]!\n"
    "    stp x23, x24, [sp, #-16]!\n"
    "    stp x25, x26, [sp, #-16]!\n"
    "    stp x27, x28, [sp, #-16]!\n"

    "    ldp x11, x12, [x9, #0xa0]\n"   // the caller's first two stack slots (its sp before the entry's frame), below the saved sp / return address
    "    stp x11, x12, [sp, #-16]!\n"
    "    blr x16\n"
    ".globl " PLAT_ASM_SYM(dm_bigstack_ret) "\n"
    PLAT_ASM_HIDDEN " " PLAT_ASM_SYM(dm_bigstack_ret) "\n"
    PLAT_ASM_SYM(dm_bigstack_ret) ":\n"
    "    ldr x9, [sp, #96]\n"   // the saved guest frame, above the 2 copied arg slots and saved x19..x28
    "    mov sp, x9\n"
    "    ldp x29, x30, [sp, #0x90]\n"
    "    add sp, sp, #0xa0\n"
    "    ret\n"
    "1:\n"
    "    ldp x29, x30, [sp, #0x90]\n"
    "    add sp, sp, #0xa0\n"
    "    br x16\n");

// The return address inside an implementation that came through the switch is _dm_bigstack_ret; the game's own is in the slot the entry stored below this thread's host stack top. Only the outermost
// take-over of a thread switches (a nested one already runs off the guest block and is jumped to directly), so that slot belongs to the call in progress
void *dm_bigstack_caller(void *ra) {
    extern const char dm_bigstack_ret[];
    void **top = ra == (void *)dm_bigstack_ret ? pthread_getspecific(g_bs_key) : NULL;   // set: a switch happened on this thread
    return top ? top[-1] : ra;
}

// if cur_sp lies on this thread's switched host big stack, recover the guest sp, fp, lr and x19..x28 captured at entry (for GetThreadContext3 during a native wait)
int dm_bigstack_guest_ctx(uintptr_t cur_sp, uint64_t *sp_out, uint64_t *fp_out, uint64_t *lr_out, uint64_t x19_28[10]) {
    if (!atomic_load(&g_bs_ready)) return 0;
    const uint64_t *top = pthread_getspecific(g_bs_key);
    if (!top) return 0;
    uintptr_t hi = (uintptr_t)top, lo = hi - BS_SIZE;
    if (cur_sp < lo || cur_sp >= hi) return 0;
    uint64_t frame = top[-2];
    *sp_out = frame + 0xa0;
    *fp_out = *(const uint64_t *)(uintptr_t)(frame + 0x90);
    *lr_out = top[-1];
    x19_28[0] = top[-4]; x19_28[1] = top[-3];
    x19_28[2] = top[-6]; x19_28[3] = top[-5];
    x19_28[4] = top[-8]; x19_28[5] = top[-7];
    x19_28[6] = top[-10]; x19_28[7] = top[-9];
    x19_28[8] = top[-12]; x19_28[9] = top[-11];
    return 1;
}
