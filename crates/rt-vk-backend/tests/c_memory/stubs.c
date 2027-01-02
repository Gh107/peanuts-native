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
#include <sys/socket.h>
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
static int real_time;   // (a program whose threads run beside each other)
int clock_gettime(clockid_t id, struct timespec *t) {   // each look takes 100 us: a fault that waits for time to pass sees it pass
    if (real_time) return (int)syscall(SYS_clock_gettime, id, t);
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
#ifdef NEW
int vka_dirty_chunk_skip(void) { return 0; }   // memory/shadow/host.rs
#endif
int nvn_shader_pools_deferred(void) { return 0; }
int nvn_sparse_has(void) { return 0; }
static uint64_t sparse_maps = 1;
uint64_t nvn_sparse_gen(void) { return sparse_maps; }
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
static PnBackendDefaults defaults = {.pool_giveback_thread = true};   // Turnip's
const PnBackendDefaults *__wrap_vka_hal_defaults(void) { return &defaults; }
static PnLiveControls *live;
static int shadow_on, hung;
static uint64_t fence_last = 7;
int vka_init(void) { return 1; }
int vka_ok(void) { return 1; }
int vka_hung(void) { return hung; }
uint64_t vka_hang_ns(void) { return 6000000000; }
int vka_queue_idle(void) { EVENT("queue idle", 0ull); return !hung; }
uint64_t vka_fence_last(void) { return fence_last; }
static uint64_t (*gpu_done)(void);
uint64_t vka_done(void) { return gpu_done ? gpu_done() : fence_last; }
static void (*gpu_waits)(uint64_t fence);
int vka_wait_done(uint64_t f, uint64_t ns) { EVENT("wait for the GPU", f, ns); if (gpu_waits) gpu_waits(f); return !hung; }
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
void vka_shadow_sync_post(uint64_t f) { if (f != UINT64_MAX) EVENT("shadow sync", f); }   // (UINT64_MAX: before joins, which the C of BASE left out)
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
        char *at = strstr(out, " at 0x7");   // (where the driver likes: another place each time)
        if (at) *at = 0;
        if (strstr(out, "placed memory: protections from the ")) continue;   // (how often the text was read is no part of the sums: a cache is there to change it)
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
typedef struct { int fd; size_t size; void *map; size_t mapped; int placed; uint64_t name; int asked, own; } memory;   // placed: 1 over the guest's pages, 2 it was, and the range is reserved; asked: a placed map was; own: one buffer has it to itself
typedef struct { uint64_t name; VkDeviceSize size; memory *bound; VkDeviceSize at; } buffer;   // at: where in the memory it lies
static memory memories[4096]; static buffer buffers[4096]; static int nmemories, nbuffers; static _Atomic int live_memories, live_buffers;
static int takes_down = 1, fail_alloc, fail_buffer, fail_place, fail_map, fail_submit, forgets, odd_types, wants_more, page_ns;   // page_ns: what an allocation takes for each page
struct AHardwareBuffer { int fd; size_t size; };   // (its memory: one more memfd)
static memory *memory_of(VkDeviceMemory m) { for (int i = 0; i < nmemories; i++) if (memories[i].name == U(m) && memories[i].fd >= 0) return &memories[i]; wrong("memory %#llx is not there", (unsigned long long)U(m)); }
static buffer *buffer_of(VkBuffer b) { for (int i = 0; i < nbuffers; i++) if (buffers[i].name == U(b) && buffers[i].size) return &buffers[i]; wrong("buffer %#llx is not there", (unsigned long long)U(b)); }
static int fails(int one_in) { return one_in && !below((uint64_t)one_in); }
static void chained(const VkBaseInStructure *s) {   // what extends a call's structure, link by link
    for (; s; s = s->pNext) switch ((int)s->sType) {
    case VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO: EVENT("  flags", ((const VkMemoryAllocateFlagsInfo *)s)->flags, ((const VkMemoryAllocateFlagsInfo *)s)->deviceMask); break;
    case VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO: EVENT("  for", U(((const VkMemoryDedicatedAllocateInfo *)s)->image), U(((const VkMemoryDedicatedAllocateInfo *)s)->buffer)); break;
    case VK_STRUCTURE_TYPE_EXPORT_MEMORY_ALLOCATE_INFO: EVENT("  exported", ((const VkExportMemoryAllocateInfo *)s)->handleTypes); break;
    case VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_BUFFER_CREATE_INFO: EVENT("  external", ((const VkExternalMemoryBufferCreateInfo *)s)->handleTypes); break;
    case VK_STRUCTURE_TYPE_IMPORT_ANDROID_HARDWARE_BUFFER_INFO_ANDROID: EVENT("  imported", U(((const VkImportAndroidHardwareBufferInfoANDROID *)s)->buffer) != 0); break;
    default: wrong("an unexpected structure %d", (int)s->sType);
    }
}
// A driver may give a destroyed buffer's handle to the next one at once, maybe on another thread before vkDestroyBuffer has returned
static int names_again; static _Atomic uint64_t freed_name;
static VkResult create_buffer(VkDevice d, const VkBufferCreateInfo *i, const VkAllocationCallbacks *a, VkBuffer *b) {
    (void)a;
    EVENT("vkCreateBuffer", U(d), i->sType, i->flags, i->size, i->usage, i->sharingMode);
    chained(i->pNext);
    if (fails(fail_buffer)) return VK_ERROR_OUT_OF_HOST_MEMORY;
    if (nbuffers == 4096) wrong("too many buffers");
    uint64_t again = names_again ? atomic_exchange(&freed_name, 0) : 0;
    buffers[nbuffers] = (buffer){again ? again : (handles += 16), i->size, NULL, 0};
    *b = (VkBuffer)(uintptr_t)buffers[nbuffers++].name, live_buffers++;
    return VK_SUCCESS;
}
static void destroy_buffer(VkDevice d, VkBuffer b, const VkAllocationCallbacks *a) { (void)a; EVENT("vkDestroyBuffer", U(d), U(b)); 
    if (!b) return;
    buffer_of(b)->size = 0, live_buffers--;
    if (names_again) atomic_store(&freed_name, U(b)), nanosleep(&(struct timespec){0, 2000000}, NULL);
}
static void requirements(VkDevice d, VkBuffer b, VkMemoryRequirements *r) {
    EVENT("vkGetBufferMemoryRequirements", U(d), U(b));
    *r = (VkMemoryRequirements){buffer_of(b)->size + (fails(wants_more) ? PAGE * (1 + below(4)) : 0), PAGE, fails(odd_types) ? 0xF7 : 0xFF};
}
static VkResult allocate(VkDevice d, const VkMemoryAllocateInfo *i, const VkAllocationCallbacks *a, VkDeviceMemory *m) {
    (void)a;
    const VkBaseInStructure *next = i->pNext;
    EVENT("vkAllocateMemory", U(d), i->sType, next ? next->sType : 0, i->allocationSize, i->memoryTypeIndex);
    chained(next);
    if (fails(fail_alloc)) return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    if (nmemories == 4096) wrong("too many memories");
    if (page_ns) nanosleep(&(struct timespec){0, (long)(i->allocationSize / PAGE * page_ns)}, NULL);
    memory *n = &memories[nmemories++];
    const AHardwareBuffer *import = next && next->sType == VK_STRUCTURE_TYPE_IMPORT_ANDROID_HARDWARE_BUFFER_INFO_ANDROID ? ((const VkImportAndroidHardwareBufferInfoANDROID *)next)->buffer : NULL;
    *n = (memory){import ? dup(import->fd) : memfd_create("memory", MFD_CLOEXEC), i->allocationSize, NULL, 0, 0, handles += 16};
    if (n->fd < 0 || (!import && ftruncate(n->fd, (off_t)n->size))) wrong("no memfd: %s", strerror(errno));
    for (const VkBaseInStructure *x = next; x; x = x->pNext) n->own |= x->sType == VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO;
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
static VkResult bind_memory(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize o) { EVENT("vkBindBufferMemory", U(d), U(b), U(m), o); 
    buffer *g = buffer_of(b);
    g->bound = memory_of(m), g->at = o;
    if (o % PAGE || o + g->size > g->bound->size) wrong("buffer %#llx of %#llx bytes at %#llx of a memory of %#zx", U(b), (unsigned long long)g->size, (unsigned long long)o, g->bound->size);
    for (int i = 0; i < nbuffers; i++) {   // nobody else's bytes, but for a buffer that another thread is about to destroy
        volatile buffer *x = &buffers[i];
        for (int ms = 0; x != g && x->size && x->bound == g->bound && (g->bound->own || (x->at < o + g->size && o < x->at + x->size)); ms++) {
            if (!names_again || ms == 200) wrong("buffers %#llx and %#llx have the same bytes", (unsigned long long)x->name, U(b));
            nanosleep(&(struct timespec){0, 1000000}, NULL);
        }
    }
    return VK_SUCCESS;
}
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
    size_t n = i->size == VK_WHOLE_SIZE ? g->size : i->size;
    if (!g->asked++ && fails(fail_place)) {   // once for each memory: refused, refused with the range already gone, or mapped somewhere else
        uint64_t how = below(3);
        if (how == 1) syscall(SYS_munmap, p->pPlacedAddress, n);
        if (how < 2) return VK_ERROR_MEMORY_MAP_FAILED;
        *at = g->map = (void *)syscall(SYS_mmap, NULL, n, PROT_READ | PROT_WRITE, MAP_SHARED, g->fd, 0), g->mapped = n, g->placed = 1;
        return VK_SUCCESS;
    }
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
// Memory as a file: the driver's own, or an AHardwareBuffer's
static void external(VkPhysicalDevice d, const VkPhysicalDeviceExternalBufferInfo *i, VkExternalBufferProperties *p) { (void)d; EVENT("external", i->usage, i->handleType); p->externalMemoryProperties.externalMemoryFeatures = i->handleType == VK_EXTERNAL_MEMORY_HANDLE_TYPE_ANDROID_HARDWARE_BUFFER_BIT_ANDROID ? VK_EXTERNAL_MEMORY_FEATURE_IMPORTABLE_BIT : VK_EXTERNAL_MEMORY_FEATURE_EXPORTABLE_BIT; }
static VkResult memory_fd(VkDevice d, const VkMemoryGetFdInfoKHR *i, int *fd) {
    EVENT("vkGetMemoryFd", U(d), U(i->memory), i->handleType);
    if (fails(fail_map)) return VK_ERROR_TOO_MANY_OBJECTS;
    *fd = fcntl(memory_of(i->memory)->fd, F_DUPFD_CLOEXEC, 0);
    return VK_SUCCESS;
}
static int hardware_buffers;
int AHardwareBuffer_allocate(const AHardwareBuffer_Desc *d, AHardwareBuffer **b) {
    const uint64_t gpu_data = 1 << 24 | 1 << 10;   // the NDK's number, and the one of the header this was built with (crates/desktop-host/include)
    EVENT("AHardwareBuffer_allocate", d->width, d->height, d->layers, d->format, d->usage & ~gpu_data, (d->usage & gpu_data) != 0);
    if (fails(fail_alloc)) return -1;
    *b = malloc(sizeof **b), **b = (AHardwareBuffer){memfd_create("ahb", MFD_CLOEXEC), d->width}, hardware_buffers++;
    return ftruncate((*b)->fd, (off_t)d->width);
}
void AHardwareBuffer_release(AHardwareBuffer *b) { EVENT("AHardwareBuffer_release", b->size); close(b->fd), free(b), hardware_buffers--; }
int AHardwareBuffer_sendHandleToUnixSocket(const AHardwareBuffer *b, int to) {
    char data = 1, control[CMSG_SPACE(sizeof(int))] = {0};
    struct iovec io = {&data, 1};
    struct msghdr m = {.msg_iov = &io, .msg_iovlen = 1, .msg_control = control, .msg_controllen = sizeof control};
    struct cmsghdr *c = CMSG_FIRSTHDR(&m);
    c->cmsg_level = SOL_SOCKET, c->cmsg_type = SCM_RIGHTS, c->cmsg_len = CMSG_LEN(sizeof(int)), memcpy(CMSG_DATA(c), &b->fd, sizeof(int));
    return sendmsg(to, &m, 0) == 1 ? 0 : -1;
}
static VkResult ahb_properties(VkDevice d, const AHardwareBuffer *b, VkAndroidHardwareBufferPropertiesANDROID *p) { EVENT("AHB properties", U(d), b->size); p->allocationSize = b->size, p->memoryTypeBits = 0xFE; return VK_SUCCESS; }

// A queue that does what a command buffer says when it is handed over
static struct { memory *from, *to; size_t n; uint32_t fill; off_t at, to_at; } command[4]; static int ncommands;
static VkResult create_pool(VkDevice d, const VkCommandPoolCreateInfo *i, const VkAllocationCallbacks *a, VkCommandPool *p) { (void)a; EVENT("vkCreateCommandPool", U(d), i->flags, i->queueFamilyIndex); *p = (VkCommandPool)0x51; return VK_SUCCESS; }
static VkResult create_cmd(VkDevice d, const VkCommandBufferAllocateInfo *i, VkCommandBuffer *c) { EVENT("vkAllocateCommandBuffers", U(d), U(i->commandPool), i->level, i->commandBufferCount); *c = (VkCommandBuffer)0x52; return VK_SUCCESS; }
static VkResult create_fence(VkDevice d, const VkFenceCreateInfo *i, const VkAllocationCallbacks *a, VkFence *f) { (void)a; EVENT("vkCreateFence", U(d), i->flags); *f = (VkFence)0x53; return VK_SUCCESS; }
static void destroy_fence(VkDevice d, VkFence f, const VkAllocationCallbacks *a) { (void)a; EVENT("vkDestroyFence", U(d), U(f)); }
static VkResult reset_cmd(VkCommandBuffer c, VkCommandBufferResetFlags f) { EVENT("vkResetCommandBuffer", U(c), f); ncommands = 0; return VK_SUCCESS; }
static VkResult begin_cmd(VkCommandBuffer c, const VkCommandBufferBeginInfo *i) { EVENT("vkBeginCommandBuffer", U(c), i->flags); return VK_SUCCESS; }
static VkResult end_cmd(VkCommandBuffer c) { EVENT("vkEndCommandBuffer", U(c)); return VK_SUCCESS; }
static void fill(VkCommandBuffer c, VkBuffer b, VkDeviceSize at, VkDeviceSize n, uint32_t v) { EVENT("vkCmdFillBuffer", U(c), U(b), at, n, v); command[ncommands].from = NULL, command[ncommands].to = buffer_of(b)->bound, command[ncommands].to_at = (off_t)buffer_of(b)->at, command[ncommands].n = n, command[ncommands++].fill = v; }
static void copy(VkCommandBuffer c, VkBuffer a, VkBuffer b, uint32_t n, const VkBufferCopy *r) { EVENT("vkCmdCopyBuffer", U(c), U(a), U(b), n, r->srcOffset, r->dstOffset, r->size); command[ncommands].from = buffer_of(a)->bound, command[ncommands].to = buffer_of(b)->bound, command[ncommands].at = (off_t)buffer_of(a)->at, command[ncommands].to_at = (off_t)buffer_of(b)->at, command[ncommands++].n = r->size; }
static void barrier(VkCommandBuffer c, VkPipelineStageFlags from, VkPipelineStageFlags to, VkDependencyFlags f, uint32_t n, const VkMemoryBarrier *m, uint32_t nb, const VkBufferMemoryBarrier *b, uint32_t ni, const VkImageMemoryBarrier *i) {
    (void)b, (void)i;
    EVENT("vkCmdPipelineBarrier", U(c), from, to, f, n, m->srcAccessMask, m->dstAccessMask, nb + ni);
}
static VkResult submit(VkQueue q, uint32_t n, const VkSubmitInfo *i, VkFence f) {
    EVENT("vkQueueSubmit", U(q), n, i->commandBufferCount, U(i->pCommandBuffers[0]), U(f));
    if (!pthread_mutex_trylock(&V.qmu)) wrong("the queue's lock is not held");
    if (fails(fail_submit)) return VK_ERROR_DEVICE_LOST;
    if (forgets) ncommands = 0;   // (as if the memory of the GPU were another one)
    for (int k = 0; k < ncommands; k++) for (size_t at = 0; at < command[k].n; at += 4) {
        uint32_t v = command[k].fill;
        if ((command[k].from && pread(command[k].from->fd, &v, 4, command[k].at + (off_t)at) != 4) || pwrite(command[k].to->fd, &v, 4, command[k].to_at + (off_t)at) != 4) wrong("a command: %s", strerror(errno));
    }
    return VK_SUCCESS;
}
static VkResult reset_fences(VkDevice d, uint32_t n, const VkFence *f) { EVENT("vkResetFences", U(d), n, U(*f)); return VK_SUCCESS; }
static VkResult wait_fences(VkDevice d, uint32_t n, const VkFence *f, VkBool32 all, uint64_t ns) { EVENT("vkWaitForFences", U(d), n, U(*f), all, ns); return VK_SUCCESS; }
static PFN_vkVoidFunction proc(VkDevice d, const char *name) {
    (void)d;
#define PROC(f) if (!strcmp(name, #f)) return (PFN_vkVoidFunction)vk.f;
    PROC(vkCreateCommandPool) PROC(vkAllocateCommandBuffers) PROC(vkCreateFence) PROC(vkDestroyFence) PROC(vkResetCommandBuffer) PROC(vkBeginCommandBuffer) PROC(vkEndCommandBuffer)
    PROC(vkCmdFillBuffer) PROC(vkCmdCopyBuffer) PROC(vkCmdPipelineBarrier) PROC(vkQueueSubmit) PROC(vkResetFences) PROC(vkWaitForFences)
#undef PROC
    if (!strcmp(name, "vkGetAndroidHardwareBufferPropertiesANDROID")) return (PFN_vkVoidFunction)ahb_properties;
    wrong("the driver is asked for %s", name);
}
static VkDeviceAddress address(VkDevice d, const VkBufferDeviceAddressInfo *i) { EVENT("vkGetBufferDeviceAddress", U(d), U(i->buffer)); return U(i->buffer) << 24; }
uint32_t vka_mem_type(uint32_t bits, VkMemoryPropertyFlags want, VkMemoryPropertyFlags avoid) {
    for (uint32_t i = 0; i < V.memp.memoryTypeCount; i++) if (bits >> i & 1 && (V.memp.memoryTypes[i].propertyFlags & want) == want && !(V.memp.memoryTypes[i].propertyFlags & avoid)) return i;
    return UINT32_MAX;
}
static void driver(void) {
    vk.vkCreateBuffer = create_buffer, vk.vkDestroyBuffer = destroy_buffer, vk.vkGetBufferMemoryRequirements = requirements, vk.vkAllocateMemory = allocate, vk.vkFreeMemory = free_memory;
    vk.vkBindBufferMemory = bind_memory, vk.vkMapMemory = map_memory, vk.vkUnmapMemory = unmap_memory, vk.vkMapMemory2KHR = map_placed, vk.vkUnmapMemory2KHR = unmap_placed_;
    vk.vkGetBufferDeviceAddress = address, vk.vkGetDeviceProcAddr = proc, vk.vkGetMemoryFdKHR = memory_fd, vk.vkGetPhysicalDeviceExternalBufferProperties = external;
    vk.vkCreateCommandPool = create_pool, vk.vkAllocateCommandBuffers = create_cmd, vk.vkCreateFence = create_fence, vk.vkDestroyFence = destroy_fence, vk.vkResetCommandBuffer = reset_cmd;
    vk.vkBeginCommandBuffer = begin_cmd, vk.vkEndCommandBuffer = end_cmd, vk.vkCmdFillBuffer = fill, vk.vkCmdCopyBuffer = copy, vk.vkCmdPipelineBarrier = barrier;
    vk.vkQueueSubmit = submit, vk.vkResetFences = reset_fences, vk.vkWaitForFences = wait_fences;
    V.dev = (VkDevice)0x77, V.placed = V.placed_range = V.unmap_reserve = V.bda = 1, V.placed_align = PAGE, V.max_alloc = 1ull << 30, V.guest_type = 3;
    V.memp.memoryTypeCount = 8;
    for (int i = 0; i < 8; i++) V.memp.memoryTypes[i].propertyFlags = i == 3 ? 0xF : 1;
}
