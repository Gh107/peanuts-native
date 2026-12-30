#pragma once
// macOS (MoltenVK) desktop lane: the Linux / Bionic calls the replay's C makes, on Darwin.
// Included from desktop_compat.h, which build.rs force-includes into every C unit, before
// any other system header. Linux builds never include this file.
#if !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#if !defined(_XOPEN_SOURCE)
#define _XOPEN_SOURCE 700   // <ucontext.h> refuses to declare its types without it
#endif
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdint.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>   // (before the syscall macro below: it declares syscall)
#include <os/clock.h>
#include <os/os_sync_wait_on_address.h>

// Threads: Darwin names only the calling thread, and has no gettid.
#define pthread_setname_np(thread, name) pthread_setname_np(name)
static inline int gettid(void) {
    uint64_t t = 0;
    pthread_threadid_np(NULL, &t);
    return (int)t;
}
int getpagesize(void);   // in <unistd.h>, hidden by _XOPEN_SOURCE

// CPU affinity: Darwin has none; the caller's failure path runs.
typedef struct { uint64_t bits; } cpu_set_t;
#define CPU_ZERO(s) ((s)->bits = 0)
#define CPU_SET(c, s) ((s)->bits |= (uint64_t)1 << (c))
#define CPU_ISSET(c, s) (((s)->bits >> (c)) & 1)
static inline int sched_setaffinity(int pid, size_t n, const cpu_set_t *s) {
    (void)pid; (void)n; (void)s;
    errno = ENOSYS;
    return -1;
}

// Files: 64-bit offsets are the default; the write-back and cache hints are advisory.
typedef off_t off64_t;
#define SYNC_FILE_RANGE_WAIT_BEFORE 1
#define SYNC_FILE_RANGE_WRITE 2
#define SYNC_FILE_RANGE_WAIT_AFTER 4
static inline int sync_file_range(int fd, off64_t off, off64_t n, unsigned flags) {
    (void)fd; (void)off; (void)n; (void)flags;
    return 0;
}
#define POSIX_FADV_DONTNEED 4
static inline int posix_fadvise(int fd, off_t off, off_t n, int advice) {
    (void)fd; (void)off; (void)n; (void)advice;
    return 0;
}
static inline int fallocate(int fd, int mode, off_t off, off_t n) {
    (void)fd; (void)mode; (void)off; (void)n;
    errno = EOPNOTSUPP;
    return -1;
}

// Sockets: no atomic close-on-exec flags (the desktop host never execs).
#define SOCK_CLOEXEC 0
#define MSG_CMSG_CLOEXEC 0

// Memory: no "fixed but never replace". As 0 the address is a hint: the callers (rt-vk-backend diag/host/frame_replay.rs
// map_region) check the address they got and unmap a mapping placed elsewhere.
#define MAP_FIXED_NOREPLACE 0

// Raw system calls: the replay's C calls syscall() for mmap, munmap, mprotect and mremap (vka_mem.c,
// vka_fileback.h: its own calls stay out of the protection marks of vka_mem.c's mmap overrides,
// which are not built on macOS) and for futex (vka_enc.c). Darwin's syscall() is deprecated and
// returns an int, so each call goes to a typed function by its number's name instead.
#define syscall(nr, ...) pn_darwin_sys_##nr(__VA_ARGS__)
static inline long pn_darwin_mmap(uintptr_t a, size_t n, int prot, int flags, int fd, off_t off) {
    void *p = mmap((void *)a, n, prot, flags, fd, off);
    return p == MAP_FAILED ? -1 : (long)(intptr_t)p;
}
#define pn_darwin_sys___NR_mmap(a, n, prot, flags, fd, off) \
    pn_darwin_mmap((uintptr_t)(a), (size_t)(n), (int)(prot), (int)(flags), (int)(fd), (off_t)(off))
#define pn_darwin_sys___NR_munmap(a, n) ((long)munmap((void *)(uintptr_t)(a), (size_t)(n)))
#define pn_darwin_sys___NR_mprotect(a, n, prot) ((long)mprotect((void *)(uintptr_t)(a), (size_t)(n), (int)(prot)))
// No mremap on Darwin: it fails, and vkfb_move's failure path puts the bytes back
#define MREMAP_MAYMOVE 1
#define MREMAP_FIXED 2
#define pn_darwin_sys___NR_mremap(...) (errno = ENOSYS, -1L)
// futex (only the private wait with a timeout and the private wake): os_sync_wait_on_address, macOS 14.4+
#define SYS_futex SYS_futex
static inline long pn_darwin_futex(uint32_t *addr, int op, uint32_t val, const struct timespec *t) {
    if ((op & 0x7f) == 1)   // FUTEX_WAKE
        return os_sync_wake_by_address_any(addr, 4, OS_SYNC_WAKE_BY_ADDRESS_NONE) < 0 && errno == ENOENT ? 0 : 1;
    uint64_t ns = t ? (uint64_t)t->tv_sec * 1000000000ull + (uint64_t)t->tv_nsec : 0;
    int r = ns ? os_sync_wait_on_address_with_timeout(addr, val, 4, OS_SYNC_WAIT_ON_ADDRESS_NONE, OS_CLOCK_MACH_ABSOLUTE_TIME, ns)
               : os_sync_wait_on_address(addr, val, 4, OS_SYNC_WAIT_ON_ADDRESS_NONE);
    return r < 0 ? -1 : 0;   // the futex call's 0 / -1 with errno (ETIMEDOUT), not the waiter count
}
#define pn_darwin_sys_SYS_futex(addr, op, val, t, ...) pn_darwin_futex((uint32_t *)(addr), (op), (uint32_t)(val), (t))
