// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What vka_mem.c needs around it, on Linux and without a GPU (generate.py): a guest address space, the host's fault hooks, and a Vulkan driver whose memory is real:
// each VkDeviceMemory is a memfd, so what is placed over the guest's pages, copied and taken away again can be looked at from both sides
#include <dlfcn.h>
#include <errno.h>
#include <execinfo.h>
#include <fcntl.h>
#include <pthread.h>
#include <setjmp.h>
#include <signal.h>
#include <stdarg.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <ucontext.h>
#include <unistd.h>
#include <android/hardware_buffer.h>
#include "vka.h"
#include "../nvn/nvn_dirty.h"

// ---------- What is made of it: a check sum of every Vulkan call, answer and log line ----------
static uint64_t sum = 0xcbf29ce484222325, events;
static int loud;
static pthread_mutex_t sum_mu = PTHREAD_MUTEX_INITIALIZER;
static void put(uint64_t w) { sum = (sum ^ w) * 0x100000001b3; sum ^= sum >> 32; }
static __attribute__((unused)) void event(const char *what, int n, ...) {
    va_list a;
    va_start(a, n);
    pthread_mutex_lock(&sum_mu);
    events++;
    for (const char *s = what; *s; s++) put((uint8_t)*s);
    if (loud) printf("  %s", what);
    for (int i = 0; i < n; i++) { uint64_t v = va_arg(a, uint64_t); put(v); if (loud) printf(" %#llx", (unsigned long long)v); }
    if (loud) puts("");
    pthread_mutex_unlock(&sum_mu);
    va_end(a);
}
#define N_(a, b, c, d, e, f, g, h, n, ...) n
#define EVENT(what, ...) event(what, N_(__VA_ARGS__, 8, 7, 6, 5, 4, 3, 2, 1), __VA_ARGS__)
#define U(x) ((uint64_t)(uintptr_t)(x))
static _Noreturn void wrong(const char *format, ...) {
    va_list a;
    va_start(a, format);
    vprintf(format, a);
    va_end(a);
    puts("");
    fflush(stdout);
    _exit(7);
}

// ---------- Numbers and time ----------
static uint64_t seed;
static uint64_t next(void) { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; return seed * 0x2545F4914F6CDD1D >> 11; }
static uint64_t below(uint64_t n) { return next() % n; }
static _Atomic uint64_t clock_ns = 1000000000000;
int clock_gettime(clockid_t id, struct timespec *t) {   // each look takes 100 us: a fault that waits for time to pass sees it pass
    (void)id;
    uint64_t now = atomic_fetch_add(&clock_ns, 100000);
    *t = (struct timespec){(time_t)(now / 1000000000), (long)(now % 1000000000)};
    return 0;
}

// The RAM of the device, whatever this machine has (crates/rt-memory reads it)
static long ram_mb = 8192;
static int open_as(const char *path, int flags, mode_t mode) {
    if (!strcmp(path, "/proc/meminfo")) {
        int fd = memfd_create("meminfo", MFD_CLOEXEC);
        dprintf(fd, "MemTotal: %ld kB\nMemFree: %ld kB\nMemAvailable: %ld kB\n", ram_mb * 1024, ram_mb * 512, ram_mb * 512);
        lseek(fd, 0, SEEK_SET);
        return fd;
    }
    return (int)syscall(SYS_openat, AT_FDCWD, path, flags, mode);
}
int open(const char *path, int flags, ...) { va_list a; va_start(a, flags); mode_t m = va_arg(a, int); va_end(a); return open_as(path, flags, m); }
int open64(const char *path, int flags, ...) { va_list a; va_start(a, flags); mode_t m = va_arg(a, int); va_end(a); return open_as(path, flags, m); }

// ---------- The guest's address space and the host around it ----------
enum { PAGE = 4096 };
static uint8_t *const GUEST = (uint8_t *)0x100000000000;
static const size_t GUEST_SIZE = 768ull << 20;
static int (*fault_hook[8])(void *, int, void *); static int nfault;
static void (*write_prep[8])(void *, size_t); static int nprep;
static _Atomic uint64_t faults;
void dm_fault_hook_register(int (*f)(void *, int, void *)) { fault_hook[nfault++] = f; }
void dm_guest_write_prep_register(void (*f)(void *, size_t)) { write_prep[nprep++] = f; }
void dm_fault_explain_register(void (*f)(void *)) { (void)f; }
void dm_guest_write_prepare(void *at, size_t n) { for (int i = 0; i < nprep; i++) write_prep[i](at, n); }
static _Thread_local sigjmp_buf *volatile may_fault;
static void on_signal(int sig, siginfo_t *info, void *uc) {
    int e = errno, is_write = ((ucontext_t *)uc)->uc_mcontext.gregs[REG_ERR] >> 1 & 1;
    atomic_fetch_add(&faults, 1);
    for (int i = 0; i < nfault; i++) if (fault_hook[i](info->si_addr, is_write, uc)) { errno = e; return; }
    if (may_fault) siglongjmp(*may_fault, 1);
    void *trace[24];
    fflush(stdout), backtrace_symbols_fd(trace, backtrace(trace, 24), 1);
    wrong("signal %d at %p (%s)", sig, info->si_addr, is_write ? "a write" : "a read");
}
void svc_guest_range(uint8_t **base, size_t *size) { *base = GUEST; *size = GUEST_SIZE; }
uint64_t dm_guest_unmapped(uintptr_t a, size_t n) { (void)a, (void)n; return 0; }
module_t *module_of(const void *p) { (void)p; return NULL; }
int nvn_shader_pools_deferred(void) { return 0; }
int nvn_sparse_has(void) { return 0; }
uint64_t nvn_sparse_gen(void) { return 1; }
uint64_t nvn_sparse_run(uint64_t a, uint64_t n, uint64_t *p) { (void)a, (void)n, (void)p; return 0; }
int nvn_sparse_runs(uint64_t *a, uint64_t *b, uint64_t *p, int max) { (void)a, (void)b, (void)p, (void)max; return 0; }
int plat_maps_count(int *max) { *max = 65530; return 1000; }
void plat_mem_name_guest(void *p, size_t n) { (void)p, (void)n; }
int plat_mem_read(uint64_t a, void *out, size_t n) { (void)a, (void)out, (void)n; return -1; }

// ---------- The replay around it ----------
dm_game_profile_t g_profile;
vka_dev V;
vka_fns vk;
uint32_t g_diag;
_Thread_local int vka_scr_up;
static struct PnEngineConfig cfg;
static PnLiveControls *live;
static int shadow_on, hung;
static uint64_t fence_last = 7;
int vka_init(void) { return 1; }
int vka_ok(void) { return 1; }
int vka_hung(void) { return hung; }
uint64_t vka_hang_ns(void) { return 6000000000; }
int vka_queue_idle(void) { EVENT("queue idle", 0ull); return !hung; }
uint64_t vka_fence_last(void) { return fence_last; }
int vka_wait_done(uint64_t f, uint64_t ns) { EVENT("wait for the GPU", f, ns); return !hung; }
void vka_after(uint64_t f, void (*done)(void *), void *arg) { EVENT("after", f); done(arg); }
void vka_enc_sync(void) {}
VkCommandBuffer vka_up_begin(void) { return NULL; }
void vka_up_end(void) {}
void vka_up_flush(void) { EVENT("upload flush", 0ull); }
void vka_mem_grew(uint64_t n) { EVENT("grew", n); }
void vka_tex_drop_pool(const void *p) { EVENT("drop pool", U(p)); }
void vka_tex_join_mem(uint64_t *avail, uint64_t *reserve, int *pressed) { *avail = 4096ull << 20; *reserve = 512ull << 20; *pressed = 0; }
int vks_timeline(void) { return 0; }
int vks_buf_bind(VkBuffer b, VkDeviceSize at, VkDeviceSize n, VkDeviceMemory m, VkDeviceSize o) { (void)b, (void)at, (void)n, (void)m, (void)o; return 0; }
const struct PnEngineConfig *vka_rt_cfg(void) { return &cfg; }
struct PnLiveControls *vka_rt_live(void) { return live; }
size_t vka_rt_live_str(uint32_t id, char *out, size_t cap) { (void)id; if (cap) *out = 0; return 0; }
const char *vka_rt_str(uint32_t id) { (void)id; return NULL; }
int vka_rt_red_repeat(void) { return 1; }
int vka_shadow_on(void) { return shadow_on; }
void vka_shadow_note_read(uint64_t a, uint64_t n) { EVENT("shadow read", a, n); }
void vka_shadow_note_read_all(void) { EVENT("shadow read all", 0ull); }
void vka_shadow_sync_post(uint64_t f) { EVENT("shadow sync", f); }
static uint64_t handles = 0x1000;
int vka_shadow_alloc(uintptr_t lo, uintptr_t hi, VkBuffer *b, VkDeviceMemory *m, VkDeviceAddress *a, uint8_t **at) {
    EVENT("shadow alloc", lo, hi);
    if (!below(12)) return 0;
    *b = (VkBuffer)(uintptr_t)(handles += 16), *m = (VkDeviceMemory)(uintptr_t)(handles += 16), *a = handles << 20, *at = (uint8_t *)(uintptr_t)handles;
    return 1;
}
void vka_shadow_free_seg(uintptr_t lo, uintptr_t hi, VkBuffer b, VkDeviceMemory m, uint8_t *at, int waited) { EVENT("shadow free", lo, hi, U(b), U(m), U(at), waited); }

// The log, the C's and the Rust's: all that goes to stderr, a step at a time. A time is no part of the sums
static int log_fd; static off_t log_read;
static void log_begin(void) { log_fd = memfd_create("log", MFD_CLOEXEC); fcntl(log_fd, F_SETFL, O_APPEND); dup2(log_fd, 2); }
static void log_lines(void) {
    static char text[1 << 16];
    ssize_t n = pread(log_fd, text, sizeof text - 1, log_read);
    if (n <= 0) return;
    text[n] = 0, log_read += n;
    for (char *l = text, *end; (end = strchr(l, '\n')); l = end + 1) {
        *end = 0;
        char out[2048];
        size_t k = 0;
        for (const char *s = l; *s && k < sizeof out - 1;) {
            const char *e = s;
            while ((*e >= '0' && *e <= '9') || (*e == '.' && e > s)) e++;
            if (e > s && !strncmp(e, " ms", 3)) { out[k++] = '?', s = e; continue; }
            do out[k++] = *s++; while (s < e && k < sizeof out - 1);
        }
        out[k] = 0;
        event(out, 0);
    }
}

// ---------- A thread of the game's that writes in the middle of it all ----------
// Told by the driver, between two of its calls, to write a word of its own; it may have to wait until the pages are writable again. No write may get lost (inputs.c check)
static _Atomic uint64_t *intruder_at; static _Atomic uint64_t intruder_asked, intruder_wrote;
static void *intruder(void *arg) {
    (void)arg;
    for (uint64_t n = 0;; sched_yield()) if (atomic_load(&intruder_asked) != n) atomic_store(intruder_at, ++n), atomic_store(&intruder_wrote, n);
    return NULL;
}
static void intrude(void) {
    if (!intruder_at) return;
    atomic_fetch_add(&intruder_asked, 1);
    for (int i = 0; i < 200 && atomic_load(&intruder_wrote) != atomic_load(&intruder_asked); i++) sched_yield();   // (it wrote, or it waits)
}

// ---------- The driver ----------
// Each memory is a memfd; `takes_down`: vkFreeMemory unmaps the placed range, as Adreno's does, else it leaves it reserved
typedef struct { int fd; size_t size; void *map; size_t mapped; int placed; uint64_t name; } memory;   // placed: 1 over the guest's pages, 2 it was, and the range is reserved
typedef struct { uint64_t name; VkDeviceSize size; memory *bound; } buffer;
static memory memories[4096]; static buffer buffers[4096]; static int nmemories, nbuffers, live_memories, live_buffers;
static int takes_down = 1, fail_alloc, fail_buffer, fail_place, fail_map, odd_types, wants_more;
static memory *memory_of(VkDeviceMemory m) { for (int i = 0; i < nmemories; i++) if (memories[i].name == U(m) && memories[i].fd >= 0) return &memories[i]; wrong("memory %#llx is not there", (unsigned long long)U(m)); }
static buffer *buffer_of(VkBuffer b) { for (int i = 0; i < nbuffers; i++) if (buffers[i].name == U(b) && buffers[i].size) return &buffers[i]; wrong("buffer %#llx is not there", (unsigned long long)U(b)); }
static int fails(int one_in) { return one_in && !below((uint64_t)one_in); }
static VkResult create_buffer(VkDevice d, const VkBufferCreateInfo *i, const VkAllocationCallbacks *a, VkBuffer *b) {
    (void)a;
    EVENT("vkCreateBuffer", U(d), i->sType, i->flags, i->size, i->usage, i->sharingMode);
    if (fails(fail_buffer)) return VK_ERROR_OUT_OF_HOST_MEMORY;
    if (nbuffers == 4096) wrong("too many buffers");
    buffers[nbuffers] = (buffer){handles += 16, i->size, NULL};
    *b = (VkBuffer)(uintptr_t)buffers[nbuffers++].name, live_buffers++;
    return VK_SUCCESS;
}
static void destroy_buffer(VkDevice d, VkBuffer b, const VkAllocationCallbacks *a) { (void)a; EVENT("vkDestroyBuffer", U(d), U(b)); if (b) buffer_of(b)->size = 0, live_buffers--; }
static void requirements(VkDevice d, VkBuffer b, VkMemoryRequirements *r) {
    EVENT("vkGetBufferMemoryRequirements", U(d), U(b));
    *r = (VkMemoryRequirements){buffer_of(b)->size + (fails(wants_more) ? PAGE * (1 + below(4)) : 0), PAGE, fails(odd_types) ? 0xF7 : 0xFF};
}
static VkResult allocate(VkDevice d, const VkMemoryAllocateInfo *i, const VkAllocationCallbacks *a, VkDeviceMemory *m) {
    (void)a;
    const VkBaseInStructure *next = i->pNext;
    EVENT("vkAllocateMemory", U(d), i->sType, next ? next->sType : 0, i->allocationSize, i->memoryTypeIndex);
    if (fails(fail_alloc)) return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    if (nmemories == 4096) wrong("too many memories");
    memory *n = &memories[nmemories++];
    *n = (memory){memfd_create("memory", MFD_CLOEXEC), i->allocationSize, NULL, 0, 0, handles += 16};
    if (n->fd < 0 || ftruncate(n->fd, (off_t)n->size)) wrong("no memfd: %s", strerror(errno));
    *m = (VkDeviceMemory)(uintptr_t)n->name, live_memories++;
    return VK_SUCCESS;
}
static void raw_unmap(memory *m, int reserve) {
    if (!m->map) return;
    if (reserve) { if (syscall(SYS_mmap, m->map, m->mapped, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_FIXED, -1, 0) == -1) wrong("reserve: %s", strerror(errno)); }
    else syscall(SYS_munmap, m->map, m->mapped), m->map = NULL;
}
static void free_memory(VkDevice d, VkDeviceMemory m, const VkAllocationCallbacks *a) {
    (void)a;
    EVENT("vkFreeMemory", U(d), U(m));
    if (!m) return;
    memory *g = memory_of(m);
    if (g->placed == 1) wrong("memory %#llx is freed while it is mapped over the guest's pages", (unsigned long long)g->name);
    if (g->map && (!g->placed || takes_down)) raw_unmap(g, 0);   // (else the range stays reserved, and the host's pages go over it)
    close(g->fd), g->fd = -1, live_memories--;
}
static VkResult bind_memory(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize o) { EVENT("vkBindBufferMemory", U(d), U(b), U(m), o); buffer_of(b)->bound = memory_of(m); return VK_SUCCESS; }
static VkResult map_memory(VkDevice d, VkDeviceMemory m, VkDeviceSize o, VkDeviceSize n, VkMemoryMapFlags f, void **at) {
    EVENT("vkMapMemory", U(d), U(m), o, n, f);
    memory *g = memory_of(m);
    if (g->map && g->placed != 2) wrong("memory %#llx is mapped twice", (unsigned long long)g->name);
    if (fails(fail_map)) { *at = NULL; return VK_ERROR_MEMORY_MAP_FAILED; }
    long r = syscall(SYS_mmap, NULL, g->size, PROT_READ | PROT_WRITE, MAP_SHARED, g->fd, 0);
    if (r == -1) wrong("map: %s", strerror(errno));
    *at = g->map = (void *)r, g->mapped = g->size, g->placed = 0;
    intrude();
    return VK_SUCCESS;
}
static void unmap_memory(VkDevice d, VkDeviceMemory m) {
    intrude();
    EVENT("vkUnmapMemory", U(d), U(m));
    memory *g = memory_of(m);
    if (!g->map || g->placed) wrong("memory %#llx is not mapped where the driver likes", (unsigned long long)g->name);
    raw_unmap(g, 0);
}
static VkResult map_placed(VkDevice d, const VkMemoryMapInfoKHR *i, void **at) {
    const VkMemoryMapPlacedInfoEXT *p = i->pNext;
    intrude();
    EVENT("vkMapMemory2", U(d), U(i->memory), i->flags, i->offset, i->size, U(p->pPlacedAddress));
    memory *g = memory_of(i->memory);
    if (g->map && g->placed != 2) wrong("memory %#llx is mapped twice", (unsigned long long)g->name);
    if (fails(fail_place)) { if (below(2)) return VK_ERROR_MEMORY_MAP_FAILED; g->map = NULL, g->placed = 0; return VK_ERROR_MEMORY_MAP_FAILED; }
    size_t n = i->size == VK_WHOLE_SIZE ? g->size : i->size;
    if (syscall(SYS_mmap, p->pPlacedAddress, n, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_FIXED, g->fd, 0) == -1) wrong("placed map: %s", strerror(errno));
    *at = g->map = p->pPlacedAddress, g->mapped = n, g->placed = 1;
    return VK_SUCCESS;
}
static VkResult unmap_placed_(VkDevice d, const VkMemoryUnmapInfoKHR *i) {
    EVENT("vkUnmapMemory2", U(d), U(i->memory), i->flags);
    intrude();
    memory *g = memory_of(i->memory);
    if (g->placed != 1) wrong("memory %#llx is not placed", (unsigned long long)g->name);
    raw_unmap(g, 1), g->placed = 2;
    return VK_SUCCESS;
}
static VkDeviceAddress address(VkDevice d, const VkBufferDeviceAddressInfo *i) { EVENT("vkGetBufferDeviceAddress", U(d), U(i->buffer)); return U(i->buffer) << 24; }
uint32_t vka_mem_type(uint32_t bits, VkMemoryPropertyFlags want, VkMemoryPropertyFlags avoid) { (void)avoid; return want ? bits & 1 ? 0 : UINT32_MAX : 1; }
static void driver(void) {
    vk.vkCreateBuffer = create_buffer, vk.vkDestroyBuffer = destroy_buffer, vk.vkGetBufferMemoryRequirements = requirements, vk.vkAllocateMemory = allocate, vk.vkFreeMemory = free_memory;
    vk.vkBindBufferMemory = bind_memory, vk.vkMapMemory = map_memory, vk.vkUnmapMemory = unmap_memory, vk.vkMapMemory2KHR = map_placed, vk.vkUnmapMemory2KHR = unmap_placed_;
    vk.vkGetBufferDeviceAddress = address;
    V.dev = (VkDevice)0x77, V.placed = V.placed_range = V.unmap_reserve = V.bda = 1, V.placed_align = PAGE, V.max_alloc = 1ull << 30, V.guest_type = 3;
    V.memp.memoryTypeCount = 8;
    for (int i = 0; i < 8; i++) V.memp.memoryTypes[i].propertyFlags = i == 3 ? 0xF : 1;
}
// (no such driver here)
int AHardwareBuffer_allocate(const AHardwareBuffer_Desc *d, AHardwareBuffer **b) { (void)d, (void)b; return -1; }
void AHardwareBuffer_release(AHardwareBuffer *b) { (void)b; }
int AHardwareBuffer_sendHandleToUnixSocket(const AHardwareBuffer *b, int fd) { (void)b, (void)fd; return -1; }
