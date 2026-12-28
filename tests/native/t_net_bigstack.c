// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The socket calls that wait (hle_net.c) as a game reaches them: from a guest stack, through the stubs the hooks register and the real big-stack entry (rt-scheduler big_stack.rs). While they wait,
// the entry has the game's registers, without which a garbage collector's stop cannot count the thread as stopped (hle_thread.c nat_ctx_ok). arm64 only (engine/host/tests/Makefile ARM64_T)
#include "../../engine/host/hle_net.c"
#include <sys/mman.h>

enum { STACK = 256 << 10 };
static uint8_t *g_stack;   // the game's thread's
int dm_guest_as_contains(uintptr_t a) { return a - (uintptr_t)g_stack < STACK; }
int dm_bigstack_guest_ctx(uintptr_t cur_sp, uint64_t *sp_out, uint64_t *fp_out, uint64_t *lr_out, uint64_t x19_28[10]);

static int waits, known, fails;
void dm_thread_native_wait(int entering) {   // where a stop looks at a thread that waits
    if (!entering) return;
    uint64_t sp = 0, fp, lr, x[10];
    waits++;
    known += dm_bigstack_guest_ctx((uintptr_t)__builtin_frame_address(0), &sp, &fp, &lr, x) && dm_guest_as_contains(sp);
}
void dm_guest_sleep_ns(int64_t ns) { nanosleep(&(struct timespec){ns / 1000000000, ns % 1000000000}, NULL); }
void *guest_sym(const char *name) { (void)name; return NULL; }

static void check(int ok, const char *what) {
    ok = ok && waits && known == waits;
    printf("%s: %s (%d waits, the game's registers known in %d)\n", ok ? "ok" : "FAIL", what, waits, known);
    fails += !ok; waits = known = 0;
}
static void *writes(void *fd) { dm_guest_sleep_ns(50000000); h_sk_EventFdWrite(*(int *)fd, 3); return NULL; }
static void *game(void *arg) {
    (void)arg;
    int (*poll_)(void *, unsigned long, int) = (int (*)(void *, unsigned long, int))(uintptr_t)h_sk_Poll_bs;
    int (*select_)(int, void *, void *, void *, void *) = (int (*)(int, void *, void *, void *, void *))(uintptr_t)h_sk_Select_bs;
    int (*read_)(int, uint64_t *) = (int (*)(int, uint64_t *))(uintptr_t)h_sk_EventFdRead_bs;
    int fd = h_sk_EventFd(0, 0);
    PnPollFd p = {fd, PN_SK_POLLIN, 0}, none = {-1, PN_SK_POLLIN, 0};
    check(poll_(&p, 1, 30) == 0, "Poll of an eventfd");
    check(poll_(&none, 1, 30) == 0, "Poll with nothing to wait on");
    uint64_t set[16] = {0}; int64_t tv[2] = {0, 30000};
    set[fd >> 6] = 1ull << (fd & 63);
    check(select_(1024, set, NULL, NULL, tv) == 0, "Select");
    pthread_t t; uint64_t v = 0;
    pthread_create(&t, NULL, writes, &fd);
    check(read_(fd, &v) == 0 && v == 3, "EventFdRead until another thread writes");
    pthread_join(t, NULL);
    return NULL;
}
int main(void) {
    pthread_t t; pthread_attr_t a;
    g_stack = mmap(NULL, STACK, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    pthread_attr_init(&a);
    if (pthread_attr_setstack(&a, g_stack, STACK) || pthread_create(&t, &a, game, NULL)) return 2;
    pthread_join(t, NULL);
    printf("net bigstack: %d failed\n", fails);
    return fails != 0;
}
