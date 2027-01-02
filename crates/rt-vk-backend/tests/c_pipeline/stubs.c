// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What vka_pso.c uses of the replay beyond rt-pso/tests/c_shader/stubs.c (generate.py): a driver that notes every layout and pipeline with all
// it is made from, refuses some, and keeps what it made in its pipeline caches.
#include "vka_tf.h"
#include "vka_memu.h"
#include <dlfcn.h>
#include <sched.h>
#include <semaphore.h>
#include <sys/syscall.h>
#include <sys/mman.h>
#include <fcntl.h>
#include <dirent.h>
#include <sys/stat.h>

static struct PnLiveControls live;
static int has_live, classic, depth_zero, guest_fp;
static const char *str_tag;
struct PnLiveControls *vka_rt_live(void) { return has_live ? &live : NULL; }
int vka_rt_auto_key_set(const char *key) { (void)key; return 0; }
void vka_rt_config_init(uint32_t baseline, uint64_t holds) { (void)baseline; (void)holds; }
int vka_init(void) { return 1; }
int vka_classic_rp(void) { return classic; }
int vka_depth_zero(void) { return depth_zero; }
const char *vka_driver_tag(void) { return str_tag; }
int vka_fp_guest(void) { return guest_fp; }
uint64_t vka_fp_host(const char *who) { (void)who; return 0; }
static vka_backend_class_t backend;
vka_backend_class_t vka_hal_backend(void) { return backend; }
static uint32_t avail_mb = 8192, total_mb = 16384;
static int hanging;   // with HANGS (generate.py --hangs)
static int layers = -1, missed_parts, layer_stages;   // with LAYERS (generate.py --layers): the way a vertex shader gets to its layer (DM_VK_VS_LAYER), the draws whose shader parts were not there, and the pipelines with a geometry shader for it
static int unknown, nkept_parts, in_play, walks, skipped, again[2];   // with UNKNOWN (generate.py --unknown): the parts the shards of the run before hold, and how many of them are compiled again in the preparing step and after it
static uint64_t kept_parts[8192];
static int unkept, unkept_said, steps_begun, step_seen;   // with UNKEPT (generate.py --unkept): 1 the driver's caches never hold a part, 2 they do; what the preparing step said of it, and what the launcher saw of the step
static int slow_way, vertex_parts, way_said;   // with SLOW (generate.py --slow-parts): 1 a pre-rasterization part takes 4 s and anything else 40 ms, 2 all that has a vertex shader takes 4 s; the parts made in play, and what was said of it (1 parts, 2 whole, 4 as in an earlier run)
static int swings, hangs, skips_at;   // with `naps`: memory and heat go up and down with the time, the driver hangs in some compiles, the player presses Play anyway at the n-th one
static uint64_t second(void) { return still / 1000000000; }
uint8_t vka_hal_live_thermal(void) { return swings && second() % 5 == 2 ? VKA_THERMAL_HOT : 0; }
static void at_work(void);
uint32_t vka_hal_mem_avail_mb(void) { at_work(); return swings == 2 && second() % 97 > 90 ? 900 : avail_mb; }
// What the process holds, for the C and for Rust: /proc/self/status
static int status_file(void) {
    static const int more[] = {0, 100, 700, 2000, 300, 2600, 50, 0};
    char line[64];
    int f = memfd_create("status", 0), n = snprintf(line, sizeof line, "VmRSS: 5 kB\nRssAnon: %d kB\n", (1000 + (swings ? more[second() / 3 % 8] : 0)) * 1024);
    if (write(f, line, (size_t)n) != n) abort();
    lseek(f, 0, SEEK_SET);
    return f;
}
static FILE *opens(const char *path, const char *how) { return strcmp(path, "/proc/self/status") ? fopen(path, how) : fdopen(status_file(), "r"); }
int open64(const char *path, int flags, ...) {
    va_list a;
    va_start(a, flags);
    int mode = va_arg(a, int);
    va_end(a);
    return strcmp(path, "/proc/self/status") ? (int)syscall(SYS_openat, AT_FDCWD, path, flags | O_LARGEFILE, mode) : status_file();
}
uint64_t stub_total_mb(void) { return total_mb; }
#ifdef NEW   // what the Rust calls itself (diag/host/replay_pipelines.rs)
uint64_t pn_mem_total_mb_cached(void) { return total_mb; }
void vka_pso_prepare_launch(void);
void gpb_pso_line(char *out, size_t n);
void gpb_create_stats(uint64_t *lib, uint64_t *pso);
void gpb_create_ns(uint64_t *lib_ns, uint64_t *pso_ns);
void gpb_hybrid_stats(uint64_t *draws, uint64_t *made, uint64_t *none);
void vka_pso_frame_waits(uint64_t *kept_ns, uint64_t *skips, uint64_t *fill_ns);
#define VKA_STUB_SLOT(f) if (!strcmp(name, #f)) return (void *)&vk.f;
void *vka_fn_slot(const char *name) { VKA_INSTANCE_FNS(VKA_STUB_SLOT) VKA_DEVICE_FNS(VKA_STUB_SLOT) return NULL; }
void vka_pso_facts(uint32_t *out, uint8_t uuid[16], const unsigned char **seed, size_t *seed_len) {
    out[0] = (V.gpl ? 1u : 0) | (V.cache_ctl ? 2u : 0) | (V.depth_clamp ? 4u : 0) | (V.fb_loop ? 8u : 0) | (V.astc_4x4 ? 16u : 0) | (V.divisor ? 32u : 0) | (V.xfb ? 64u : 0) | (V.memu ? 128u : 0) | (V.push_desc ? 256u : 0) | (V.vin_dyn ? 512u : 0) | (DM_GAME_PUSH_DESC_QCOM_OLD_OFF ? 1024u : 0);
    out[1] = V.max_push; out[2] = V.max_vin_bindings; out[3] = DM_GAME_DEPTH_MODE;
    out[4] = V.props.vendorID; out[5] = V.props.deviceID; out[6] = V.props.driverVersion; out[7] = V.props.limits.maxComputeSharedMemorySize;
    memcpy(uuid, V.props.pipelineCacheUUID, 16); *seed = dm_vk_prewarm_seed; *seed_len = dm_vk_prewarm_seed_len;
}
void pn_vkb_pool_ready(void) {}
uint64_t pn_vkb_pool_set(void) { return pool_slots ? 7001u : 0u; }
uint32_t pn_vkb_pool_slots(uint32_t binding) { (void)binding; return pool_slots; }
uint32_t pn_vkb_pool_reads_flags(void) { return pool_flags; }
uint64_t pn_vkb_pool_layout(void) { return pool_slots ? 7001u : 0u; }
uint64_t pn_vkb_pool_reads_layout(void) { return pool_flags ? 7002u : 0u; }
#endif
int vka_hal_bcn_astc(void) { return 0; }
int vka_is_ndve_key(uint64_t key) { return key % 53 == 0; }
int vka_memu_vs_feeds(vka_shader *vs, vka_shader *fs) { return !fs || (vs->key ^ fs->key) % 3 != 0; }
vka_shader *vka_memu_by_key(uint64_t key) {   // a mesh shader's vertex form: the shader itself, as far as a pipeline goes
    static vka_shader *forms[64];
    vka_shader *s = vka_shader_memu_key(key) ? vka_shader_by_key(key ^ VKA_MEMU_KEY_VS) : NULL;
    if (!s || !s->e || s->e->stage != DMSH_VK_STAGE_MS) return NULL;
    for (int i = 0; i < 64; i++) {
        if (forms[i] && forms[i]->key != key) continue;
        if (!forms[i]) { forms[i] = malloc(sizeof *s); *forms[i] = *s; forms[i]->key = key; forms[i]->memu = 2; }
        return forms[i];
    }
    return NULL;
}
int plat_maps_count(int *max) { *max = 65530; return 1000; }
const unsigned char *dm_vk_prewarm_seed;   // (no seed)
size_t dm_vk_prewarm_seed_len;
void crash_set_wait_dump(void (*fn)(void)) { (void)fn; }
void crash_set_compile_note(void (*fn)(int sig, uint64_t pc, uint64_t lr)) { (void)fn; }
void dm_fault_hook_register(int (*fn)(void *addr, int is_write, void *uc)) { (void)fn; }
static PFN_vkVoidFunction VKAPI_CALL device_function(VkDevice d, const char *name) { (void)d; (void)name; return NULL; }
#define vka_bindless_layout stub_bindless_layout
#define vka_pfb_layout stub_pfb_layout
VkDescriptorSetLayout vka_bindless_layout(void) { return pool_slots ? (VkDescriptorSetLayout)(uintptr_t)7001 : VK_NULL_HANDLE; }
VkDescriptorSetLayout vka_pfb_layout(void) { return pool_flags ? (VkDescriptorSetLayout)(uintptr_t)7002 : VK_NULL_HANDLE; }
VkRenderPass vka_rp_compat(const VkFormat *cf, uint32_t n, VkFormat df, VkFormat sf, uint32_t samples) {
    ALONE;
    uint64_t was = sum;
    sum = 0xcbf29ce484222325;
    put(cf, n * sizeof *cf); put64(df); put64(sf); put64(samples);
    uint64_t pass = sum | 1;
    sum = was;
    return (VkRenderPass)(uintptr_t)pass;
}

// The threads of vka_pso.c and of Rust are real ones of which one runs at a time: a new one is kept until the main thread waits or sleeps, then they run one after another,
// each until it waits for work; one that sleeps lets the others run meanwhile, or with `yields` the main thread too (it may be what it waits for). The thread that saves the pipeline cache is not among them: it only waits for work, which
// nothing here gives it. With `unbound` all of them run at once. With `timed` it does not start (a save is made where it is asked for), and time passes in the driver's compiler alone, for the C and for Rust
static struct { void *(*f)(void *); void *p; sem_t go, back; int active, over; pthread_t id; } threads[1024];
static int nthreads, saver, yields, naps;   // naps: a sleep takes its time
#ifdef NEW
void __real_pn_vkb_cache_start(void);
void __wrap_pn_vkb_cache_start(void) { saver = 1; __real_pn_vkb_cache_start(); saver = 0; }
#endif
static __thread int me = -1;   // which of them this is, -1: the main thread, -2: the saving thread
#define OWN(f) ((__typeof__(&f))dlsym(RTLD_NEXT, #f))
int clock_gettime(clockid_t id, struct timespec *t) {
    static __typeof__(&clock_gettime) own;
    if (timed && id == CLOCK_MONOTONIC) { t->tv_sec = (time_t)(still / 1000000000); t->tv_nsec = (long)(still % 1000000000); return 0; }
    if (!own) own = OWN(clock_gettime);
    return own(id, t);
}
static void *in_turn(void *p) {
    me = (int)(intptr_t)p;
    sem_wait(&threads[me].go);
    threads[me].f(threads[me].p);
    threads[me].over = 1;
    sem_post(&threads[me].back);
    return NULL;
}
static void *saves_only(void *p) {
    void *(*f)(void *) = ((void **)p)[0], *of = ((void **)p)[1];
    free(p);
    me = -2;
    return f(of);
}
static void run_thread(int i) {
    if (threads[i].active || threads[i].over) return;
    threads[i].active = 1;
    sem_post(&threads[i].go);
    sem_wait(&threads[i].back);
    threads[i].active = 0;
}
int pthread_create(pthread_t *t, const pthread_attr_t *a, void *(*f)(void *), void *p) {
    if (unbound) return OWN(pthread_create)(t, a, f, p);
    if (saver) {
        if (timed) return EAGAIN;
        void **both = malloc(2 * sizeof *both);
        both[0] = (void *)f; both[1] = p;
        return OWN(pthread_create)(t, a, saves_only, both);
    }
    int i = nthreads++;
    threads[i].f = f; threads[i].p = p;
    sem_init(&threads[i].go, 0, 0); sem_init(&threads[i].back, 0, 0);
    int r = OWN(pthread_create)(t, a, in_turn, (void *)(intptr_t)i);
    threads[i].id = *t;
    size_t stack = 0;
    if (a) pthread_attr_getstacksize(a, &stack);
    if (stack == 512 << 10) run_thread(i);   // one that asks the driver (parts_cache.rs patiently): it has answered when it is waited for, but with HANGS
    return r;
}
static int run_threads(void) {
    if (unbound) { sched_yield(); return 0; }
    for (int i = 0; i < nthreads; i++) run_thread(i);
    return 0;
}
static void turn_over(void) {   // this thread has nothing to do
    if (me < 0) { run_threads(); return; }
    sem_post(&threads[me].back);
    sem_wait(&threads[me].go);
}
static int slept(uint64_t ns) {
    if (naps) still += ns;
    if (yields) turn_over(); else run_threads();
    return 0;
}
static void at_work(void) { if (unkept && !in_play && me >= 0) slept(10000000); }   // the preparing step looks while its threads are at work: between two programs, not with the driver held
static int joined(pthread_t t) {
    if (!yields) return run_threads();
    for (int i = 0; i < nthreads; i++) while (pthread_equal(threads[i].id, t) && !threads[i].over) run_threads();
    return 0;
}
int pthread_join(pthread_t t, void **r) {   // Rust's
    if (!unbound) for (int i = 0; i < nthreads; i++) while (pthread_equal(threads[i].id, t) && !threads[i].over) run_threads();
    return OWN(pthread_join)(t, r);
}
static int later(pthread_t *t, void *(*f)(void *), void *p, const char *name) {   // (the old saving thread: never run)
    if (!strcmp(name, "saver_main")) { *t = 0; return timed ? EAGAIN : 0; }
    return pthread_create(t, NULL, f, p);
}
static int waits(pthread_cond_t *c, pthread_mutex_t *m, const char *what) {
    if (unbound) return pthread_cond_wait(c, m);
    pthread_mutex_unlock(m);
    if (strcmp(what, "&g_busy_cv") && strcmp(what, "&g_lib_cv")) turn_over();
    else run_threads();   // for what another one makes
    pthread_mutex_lock(m);
    return 0;
}
long syscall(long number, ...) {   // Rust's locks and waits: a wait ends after a turn of the others and looks again
    long a[6];
    va_list all;
    va_start(all, number);
    for (int i = 0; i < 6; i++) a[i] = va_arg(all, long);
    va_end(all);
    int op = (int)a[1] & 0x7f;
    if (number == SYS_futex && !unbound && me != -2 && (op == 0 || op == 9)) {
        if (__atomic_load_n((uint32_t *)a[0], __ATOMIC_SEQ_CST) == (uint32_t)a[2]) turn_over();
        const struct timespec *end = (const void *)a[3];
        if (hanging && op == 9 && end && __atomic_load_n((uint32_t *)a[0], __ATOMIC_SEQ_CST) == (uint32_t)a[2]) {   // (what it waits for may never come)
            uint64_t t = (uint64_t)end->tv_sec * 1000000000 + (uint64_t)end->tv_nsec;
            if (still < t) still = t;
            errno = ETIMEDOUT;
            return -1;
        }
        return 0;
    }
    return OWN(syscall)(number, a[0], a[1], a[2], a[3], a[4], a[5]);
}
int nanosleep(const struct timespec *t, struct timespec *left) { return unbound ? OWN(nanosleep)(t, left) : slept((uint64_t)t->tv_sec * 1000000000 + (uint64_t)t->tv_nsec); }
int clock_nanosleep(clockid_t id, int flags, const struct timespec *t, struct timespec *left) { return unbound ? OWN(clock_nanosleep)(id, flags, t, left) : slept((uint64_t)t->tv_sec * 1000000000 + (uint64_t)t->tv_nsec); }
static void VKAPI_CALL device_properties(VkPhysicalDevice d, VkPhysicalDeviceProperties2 *p) {
    (void)d;
    p->properties = V.props;
    for (VkBaseOutStructure *s = p->pNext; s; s = s->pNext) if (s->sType == VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TRANSFORM_FEEDBACK_PROPERTIES_EXT) {
        VkPhysicalDeviceTransformFeedbackPropertiesEXT *t = (void *)s;
        t->maxTransformFeedbackBuffers = 4; t->maxTransformFeedbackBufferDataStride = 512; t->maxTransformFeedbackBufferSize = 1u << 30;
    }
}

static uint64_t of(const void *p, size_t n) {   // a check sum on its own
    uint64_t was = sum;
    sum = 0xcbf29ce484222325;
    put(p, n);
    uint64_t s = sum;
    sum = was;
    return s;
}
static VkResult answer(uint64_t what, uint64_t *handle) {   // the driver refuses by what it is asked, not by when
    int refused = layers < 0 && what % 37 == 0;
    *handle = refused ? 0 : ++handles;
    return refused ? VK_ERROR_UNKNOWN : VK_SUCCESS;
}
// A driver knows a pipeline in its cache by its shaders' words and what its layout holds, whatever their handles are now. The check sums have the handles: what is made in
// which order counts there
static uint64_t set_words[4096], layout_words[4096];
static uint64_t what_it_is(const uint64_t *words, uint64_t handle) { return handle && (layers >= 0 || unknown || hanging) ? words[handle % 4096] : handle; }
static VkResult VKAPI_CALL make_set_layout(VkDevice d, const VkDescriptorSetLayoutCreateInfo *ci, const VkAllocationCallbacks *a, VkDescriptorSetLayout *out) {
    ALONE;
    (void)d; (void)a;
    uint64_t was = sum;
    sum = 0xcbf29ce484222325;
    put64(ci->flags); put64(ci->pNext != NULL);
    for (uint32_t i = 0; i < ci->bindingCount; i++) {
        const VkDescriptorSetLayoutBinding *b = &ci->pBindings[i];
        put64(b->binding); put64(b->descriptorType); put64(b->descriptorCount); put64(b->stageFlags); put64(b->pImmutableSamplers != NULL);
    }
    uint64_t what = sum, h;
    sum = was;
    VkResult r = answer(what, &h);
    *out = (VkDescriptorSetLayout)(uintptr_t)h;
    set_words[h % 4096] = what;
    said("set layout %llu: %u bindings %016llx", (unsigned long long)h, ci->bindingCount, (unsigned long long)what);
    return r;
}
static VkResult VKAPI_CALL make_layout(VkDevice d, const VkPipelineLayoutCreateInfo *ci, const VkAllocationCallbacks *a, VkPipelineLayout *out) {
    ALONE;
    (void)d; (void)a;
    uint64_t was = sum;
    sum = 0xcbf29ce484222325;
    put64(ci->flags); put64(ci->pNext != NULL);
    for (uint32_t i = 1; i < ci->setLayoutCount; i++) put64((uint64_t)(uintptr_t)ci->pSetLayouts[i]);
    for (uint32_t i = 0; i < ci->pushConstantRangeCount; i++) { put64(ci->pPushConstantRanges[i].stageFlags); put64(ci->pPushConstantRanges[i].offset); put64(ci->pPushConstantRanges[i].size); }
    uint64_t what = sum + what_it_is(set_words, (uint64_t)(uintptr_t)ci->pSetLayouts[0]) * 31, h;
    sum = was;
    VkResult r = answer(what, &h);
    *out = (VkPipelineLayout)(uintptr_t)h;
    layout_words[h % 4096] = what;
    said("layout %llu: %u sets, the first %llu, %u push ranges %016llx", (unsigned long long)h, ci->setLayoutCount, (unsigned long long)(uintptr_t)ci->pSetLayouts[0], ci->pushConstantRangeCount,
         (unsigned long long)what);
    return r;
}
static void VKAPI_CALL drop_layout(VkDevice d, VkPipelineLayout l, const VkAllocationCallbacks *a) { (void)d; (void)a; said("layout %llu gone", (unsigned long long)(uintptr_t)l); }

// A pipeline cache: the sums of the pipelines made with it, after the header of its device
typedef struct { uint8_t head[32]; uint32_t n; uint64_t made[4096]; } cache;
static int cache_grows, cache_refuses;   // how often a cache has grown while it is read; 1 none is made with data, 2 none at all, 3 none takes what another one holds
// Today's first save leaves a file that holds the driver's cache already (rt-vk-backend/tests/cache_warm.rs); the old C wrote it. So that both write it, and fail to in the same
// folders, the file gets a tail as soon as it is read, and loses it at the end if nothing was written
enum { TAIL = 4096 };
static off_t tailed;
static void tail(int on) {
#ifdef NEW
    const char *path = pn_vkb_cache_path();
    struct stat s;
    if (stat(path, &s)) return;
    if (on && !tailed) { tailed = s.st_size; truncate(path, tailed + TAIL); }
    if (!on && tailed && s.st_size == tailed + TAIL) truncate(path, tailed);
#endif
}
static VkResult VKAPI_CALL make_cache(VkDevice d, const VkPipelineCacheCreateInfo *ci, const VkAllocationCallbacks *a, VkPipelineCache *out) {
    ALONE;
    (void)d; (void)a;
    if (cache_refuses == 2 || (cache_refuses == 1 && ci->initialDataSize)) { said("no cache of %zu bytes", ci->initialDataSize); *out = VK_NULL_HANDLE; return VK_ERROR_OUT_OF_DEVICE_MEMORY; }
    cache *c = calloc(1, sizeof *c);
    uint32_t head[4] = {32, VK_PIPELINE_CACHE_HEADER_VERSION_ONE, V.props.vendorID, V.props.deviceID};
    memcpy(c->head, head, sizeof head); memcpy(c->head + 16, V.props.pipelineCacheUUID, 16);
    if (ci->initialDataSize > 32) { c->n = (uint32_t)((ci->initialDataSize - 32) / 8); memcpy(c->made, (const uint8_t *)ci->pInitialData + 32, c->n * 8); }
    *out = (VkPipelineCache)c;
    if (ci->initialDataSize) tail(1);
    said("cache of %zu bytes %016llx, flags %#x", ci->initialDataSize, (unsigned long long)of(ci->pInitialData, ci->initialDataSize), ci->flags);
    return VK_SUCCESS;
}
static VkPipelineCache kept_caches[8];   // with HANGS: a compile hangs with each of these, and the driver keeps them to itself (keeps_cache)
static int keeps_cache, nkept;
static bool kept_to_itself(VkPipelineCache c) { for (int i = 0; i < nkept; i++) if (kept_caches[i] == c) return true; return false; }
static void VKAPI_CALL drop_cache(VkDevice d, VkPipelineCache c, const VkAllocationCallbacks *a) { if (kept_to_itself(c)) abort(); (void)d; (void)a; said("cache of %u gone", c ? ((cache *)c)->n : 0); free(c); }
static VkResult VKAPI_CALL cache_data(VkDevice d, VkPipelineCache pc, size_t *n, void *out) {
    while (kept_to_itself(pc)) turn_over();
    ALONE;
    (void)d;
    const cache *c = (const cache *)pc;
    size_t all = unkept == 1 ? 52 : 32 + 8 * (size_t)c->n + (unkept && c->n ? 1024 : 0);
    if (!out) { *n = all; return VK_SUCCESS; }
    if (*n < all || cache_grows-- > 0) return VK_INCOMPLETE;
    memset(out, 0, all); memcpy(out, c->head, 32); if (unkept != 1) memcpy((uint8_t *)out + 32, c->made, 8 * (size_t)c->n);
    *n = all;
    return VK_SUCCESS;
}
static int in_cache(cache *c, uint64_t what, int add) {
    for (uint32_t i = 0; c && i < c->n; i++) if (c->made[i] == what) return 1;
    if (c && add && c->n < 4096) c->made[c->n++] = what;
    return 0;
}

static VkResult VKAPI_CALL merge_caches(VkDevice d, VkPipelineCache to, uint32_t n, const VkPipelineCache *from) {
    (void)d;
    for (uint32_t i = 0; i < n; i++) for (uint32_t j = 0; j < ((const cache *)from[i])->n; j++) in_cache((cache *)to, ((const cache *)from[i])->made[j], 1);
    said("%u caches merged, %u in it", n, ((const cache *)to)->n);
    return cache_refuses == 3 ? VK_ERROR_OUT_OF_DEVICE_MEMORY : VK_SUCCESS;
}

static void put_next(const void *next) {   // the structures chained to a create info, those that say something
    for (const VkBaseInStructure *s = next; s; s = s->pNext) {
        if (s->sType == VK_STRUCTURE_TYPE_PIPELINE_CREATION_FEEDBACK_CREATE_INFO) continue;   // (asked for, not made from: a cache-only try goes without)
        put64(s->sType);
        if (s->sType == VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO) {
            const VkPipelineRenderingCreateInfo *r = (const void *)s;
            put(r->pColorAttachmentFormats, r->colorAttachmentCount * sizeof(VkFormat)); put64(r->viewMask); put64(r->depthAttachmentFormat); put64(r->stencilAttachmentFormat);
        } else if (s->sType == VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_DIVISOR_STATE_CREATE_INFO) {
            const VkPipelineVertexInputDivisorStateCreateInfo *v = (const void *)s;
            put(v->pVertexBindingDivisors, v->vertexBindingDivisorCount * sizeof *v->pVertexBindingDivisors);
        } else if (s->sType == VK_STRUCTURE_TYPE_PIPELINE_TESSELLATION_DOMAIN_ORIGIN_STATE_CREATE_INFO) put64(((const VkPipelineTessellationDomainOriginStateCreateInfo *)s)->domainOrigin);
        else if (s->sType == VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_LIBRARY_CREATE_INFO_EXT) put64(((const VkGraphicsPipelineLibraryCreateInfoEXT *)s)->flags);
        else if (s->sType == VK_STRUCTURE_TYPE_PIPELINE_LIBRARY_CREATE_INFO_KHR) {
            const VkPipelineLibraryCreateInfoKHR *l = (const void *)s;
            put(l->pLibraries, l->libraryCount * sizeof *l->pLibraries);
        } else if (s->sType == VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_REQUIRED_SUBGROUP_SIZE_CREATE_INFO) put64(((const VkPipelineShaderStageRequiredSubgroupSizeCreateInfo *)s)->requiredSubgroupSize);
    }
}
static void put_stage(const VkPipelineShaderStageCreateInfo *s) {
    put_next(s->pNext); put64(s->flags); put64(s->stage); put64(what_it_is(module_words, (uint64_t)(uintptr_t)s->module)); put(s->pName, strlen(s->pName));
    const VkSpecializationInfo *i = s->pSpecializationInfo;
    if (i) { for (uint32_t k = 0; k < i->mapEntryCount; k++) { put64(i->pMapEntries[k].constantID); put64(i->pMapEntries[k].offset); put64(i->pMapEntries[k].size); } put(i->pData, i->dataSize); }
}
static uint64_t graphics_sum(const VkGraphicsPipelineCreateInfo *g) {
    uint64_t was = sum;
    sum = 0xcbf29ce484222325;
    put_next(g->pNext); put64(g->flags & ~VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT);
    for (uint32_t i = 0; i < g->stageCount; i++) put_stage(&g->pStages[i]);
    if (g->pVertexInputState) {
        const VkPipelineVertexInputStateCreateInfo *v = g->pVertexInputState;
        put_next(v->pNext); put(v->pVertexBindingDescriptions, v->vertexBindingDescriptionCount * sizeof *v->pVertexBindingDescriptions);
        put64(v->vertexBindingDescriptionCount); put(v->pVertexAttributeDescriptions, v->vertexAttributeDescriptionCount * sizeof *v->pVertexAttributeDescriptions);
    }
    if (g->pInputAssemblyState) { put64(g->pInputAssemblyState->topology); put64(g->pInputAssemblyState->primitiveRestartEnable); }
    if (g->pTessellationState) { put_next(g->pTessellationState->pNext); put64(g->pTessellationState->patchControlPoints); }
    if (g->pViewportState) { put64(g->pViewportState->viewportCount); put64(g->pViewportState->scissorCount); }
    if (g->pRasterizationState) put((const uint8_t *)g->pRasterizationState + 16, sizeof *g->pRasterizationState - 16 - 4);
    if (g->pMultisampleState) {
        const VkPipelineMultisampleStateCreateInfo *m = g->pMultisampleState;
        put64(m->rasterizationSamples); put64(m->sampleShadingEnable); put64(m->pSampleMask != NULL); put64(m->alphaToCoverageEnable); put64(m->alphaToOneEnable);
    }
    if (g->pDepthStencilState) put((const uint8_t *)g->pDepthStencilState + 16, sizeof *g->pDepthStencilState - 16);
    if (g->pColorBlendState) {
        const VkPipelineColorBlendStateCreateInfo *b = g->pColorBlendState;
        put64(b->logicOpEnable); put64(b->logicOp); put(b->pAttachments, b->attachmentCount * sizeof *b->pAttachments); put(b->blendConstants, sizeof b->blendConstants);
    }
    if (g->pDynamicState) put(g->pDynamicState->pDynamicStates, g->pDynamicState->dynamicStateCount * sizeof(VkDynamicState));
    put64(what_it_is(layout_words, (uint64_t)(uintptr_t)g->layout)); put64((uint64_t)(uintptr_t)g->renderPass); put64(g->subpass);
    uint64_t what = sum;
    sum = was;
    return what;
}
static int deadly, refuses_pre;   // the driver ends the process on some shaders, or 2: the first time it meets each of them; it refuses every pre-rasterization library, or 2: every one with dynamic rendering's structure
static uint32_t at_, run_;
static int careful, careful_made;   // with CAREFUL (generate.py --careful): 1 the driver ends the process only in pipelines it optimizes, 2 in the others too
static int stopped_steps, left_to_prepare, made_parts, given_up;   // with HANGS: what the preparing step said
static void heard(const char *line) {
    careful_made += strstr(line, "careful pipeline, without") != NULL;
    missed_parts += strstr(line, "shader parts: not in the cache for") != NULL;
    walks += strstr(line, "is not in the index") != NULL;
    way_said |= strstr(line, "this driver keeps making parts") ? 1 : strstr(line, "from here on a pipeline whose parts") ? 2 : strstr(line, "was quicker with whole pipelines") ? 4 : 0;
    unkept_said += strstr(line, "the driver keeps nothing of the parts") != NULL;
    steps_begun += strstr(line, "preparing shaders: the shader parts of ") != NULL;
    stopped_steps += strstr(line, "preparing shaders: stopped at") != NULL;
    const char *of = strstr(line, "preparing shaders: the shader parts of ");
    if (hanging && strstr(line, "(gpl disabled)")) hanging = 2;   // the driver refused every part: nothing is kept then
    const char *done = strstr(line, "preparing shaders: done, ");
    if (done) sscanf(done, "preparing shaders: done, %*d programs in %*f s (%d", &made_parts);
    if (of) sscanf(of, "preparing shaders: the shader parts of %*d programs (%d of the profile", &left_to_prepare);
}
static void meets(const VkPipelineShaderStageCreateInfo *s, uint32_t n, VkFlags flags) {
    if (flags & VK_PIPELINE_CREATE_DISABLE_OPTIMIZATION_BIT) for (uint32_t i = 0; i < n; i++) if (s[i].pSpecializationInfo || leaves_constants[(uintptr_t)s[i].module % 4096]) {
        printf("%u.%d a careful pipeline leaves a constant of stage %#x to the driver (%s)\n", at_, run_, s[i].stage, s[i].pSpecializationInfo ? "asked for" : "in its module");
        fflush(stdout);
        _exit(1);
    }
    if (!deadly || (flags & VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT) || (careful == 1 && (flags & VK_PIPELINE_CREATE_DISABLE_OPTIMIZATION_BIT))) return;
    for (uint32_t i = 0; i < n; i++) if (module_words[(uintptr_t)s[i].module % 4096] % 23 == 5) {
        if (deadly == 2) {
            char met[256];
            snprintf(met, sizeof met, "%s/met-%016llx", str_temp, (unsigned long long)module_words[(uintptr_t)s[i].module % 4096]);
            if (!access(met, F_OK)) continue;
            FILE *f = fopen(met, "w");
            if (!f) continue;   // (a folder that takes no file: nothing would remember it)
            fclose(f);
        }
        tail(0);   // (the next run finds the file as this one did)
        said("the driver ends the process in module %llu", (unsigned long long)(uintptr_t)s[i].module);
        if (careful) printf("%u.%d died\n", at_, run_);
        else if (unbound) printf("%u.%d ended\n", at_, run_);
        else printf("%u.%d %lu %016llx\n", at_, run_, events, (unsigned long long)sum);
        fflush(stdout);
        _exit(0);
    }
}
static int refused_part(const VkGraphicsPipelineCreateInfo *ci) {
    int pre = 0, rendering = 0;
    for (const VkBaseInStructure *s = ci->pNext; s; s = s->pNext) {
        if (s->sType == VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_LIBRARY_CREATE_INFO_EXT) pre = ((const VkGraphicsPipelineLibraryCreateInfoEXT *)s)->flags == VK_GRAPHICS_PIPELINE_LIBRARY_PRE_RASTERIZATION_SHADERS_BIT_EXT;
        if (s->sType == VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO) rendering = 1;
    }
    return pre && (refuses_pre == 1 || (refuses_pre == 2 && rendering));
}
static __thread int slow_one;
static void is_slow(const VkGraphicsPipelineCreateInfo *ci) {
    int part = 0, vertex = 0;
    for (const VkBaseInStructure *s = ci->pNext; s; s = s->pNext) if (s->sType == VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_LIBRARY_CREATE_INFO_EXT) part = 1;
    for (uint32_t i = 0; i < ci->stageCount; i++) vertex |= ci->pStages[i].stage == VK_SHADER_STAGE_VERTEX_BIT;
    slow_one = slow_way && vertex && in_play && (part || slow_way == 2);
    vertex_parts += slow_one && part && !(ci->flags & VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT);
}
static VkResult made(const char *kind, uint64_t what, VkPipelineCache pc, VkFlags flags, const void *next, VkPipeline *out) {
    uint64_t h = 0;
    int only = (flags & VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT) != 0, had = in_cache((cache *)pc, what, !only);
    VkResult r = only && !had ? VK_PIPELINE_COMPILE_REQUIRED : answer(what, &h);
    static const uint32_t ms[] = {3, 12, 40, 55, 120, 700, 1400, 4500};
    if (timed) still += (had ? 1 : only ? 2 : slow_one ? 4000 : layers >= 0 ? 40 : ms[what / 37 % 8]) * 1000000ull;   // (whole ones: the C added them up as fractions)
    for (const VkBaseInStructure *s = next; s; s = s->pNext) if (s->sType == VK_STRUCTURE_TYPE_PIPELINE_CREATION_FEEDBACK_CREATE_INFO) {
        const VkPipelineCreationFeedbackCreateInfo *f = (const void *)s;
        f->pPipelineCreationFeedback->flags = VK_PIPELINE_CREATION_FEEDBACK_VALID_BIT | (had ? VK_PIPELINE_CREATION_FEEDBACK_APPLICATION_PIPELINE_CACHE_HIT_BIT : 0);
    }
    for (int i = 0; !only && !r && i < nkept_parts; i++) if (kept_parts[i] == what) { again[in_play]++; break; }
    *out = (VkPipeline)(uintptr_t)h;
    said("%s pipeline %llu: %016llx flags %#x: %d", kind, (unsigned long long)h, (unsigned long long)what, flags, r);
    return r;
}
static void takes_time(uint64_t salt) {   // unbound: a compile lets the other threads run meanwhile
    struct timespec t = {0, (long)(salt / 16 % 13) * 20000};
    if (unbound) nanosleep(&t, NULL);
}
void nxhost_prewarm_skip(void);
int64_t nxhost_prewarm_progress(void);
static void long_compile(uint64_t what, VkPipelineCache pc, VkFlags flags) {   // in the preparing step: the other threads go on meanwhile
    static int compiles;
    step_seen |= unkept && steps_begun && nxhost_prewarm_progress() > 0;
    if (flags & VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT) return;
    if (skips_at && ++compiles == skips_at) nxhost_prewarm_skip();
    char name[16] = "";
    if (hangs && me >= 0) pthread_getname_np(pthread_self(), name, sizeof name);
    if (!strncmp(name, "vk-psoprep", 10) && what % 29 == 3) {   // (with HANGS it never comes back)
        given_up++;
        if (hanging && keeps_cache && nkept < 8) kept_caches[nkept++] = pc;
        for (int i = 0; i < 4 || hanging; i++) { if (i < 4) still += 40000000000ull; turn_over(); }
    }
}
static VkResult VKAPI_CALL make_graphics(VkDevice d, VkPipelineCache pc, uint32_t n, const VkGraphicsPipelineCreateInfo *ci, const VkAllocationCallbacks *a, VkPipeline *out) {
    takes_time((uintptr_t)out ^ (uintptr_t)pc);
    ALONE;
    (void)d; (void)n; (void)a;
    meets(ci->pStages, ci->stageCount, ci->flags);
    static int tries;
    if (unknown && run_ == 1 && at_ % 3 == 1 && !in_play && ci->flags & VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT && ++tries == 12) { skipped = 1; nxhost_prewarm_skip(); }
    for (uint32_t i = 0; i < ci->stageCount; i++) layer_stages += ci->pStages[i].stage == VK_SHADER_STAGE_GEOMETRY_BIT;
    long_compile(graphics_sum(ci), pc, ci->flags);
    is_slow(ci);
    if (refused_part(ci)) { *out = VK_NULL_HANDLE; said("graphics part %016llx flags %#x refused", (unsigned long long)graphics_sum(ci), ci->flags); return VK_ERROR_UNKNOWN; }
    return made("graphics", graphics_sum(ci), pc, ci->flags, ci->pNext, out);
}
static VkResult VKAPI_CALL make_compute(VkDevice d, VkPipelineCache pc, uint32_t n, const VkComputePipelineCreateInfo *ci, const VkAllocationCallbacks *a, VkPipeline *out) {
    takes_time((uintptr_t)out ^ (uintptr_t)pc);
    ALONE;
    (void)d; (void)n; (void)a;
    meets(&ci->stage, 1, ci->flags);
    uint64_t was = sum;
    sum = 0xcbf29ce484222325;
    put_next(ci->pNext); put_stage(&ci->stage); put64((uint64_t)(uintptr_t)ci->layout);
    uint64_t what = sum;
    sum = was;
    return made("compute", what, pc, ci->flags, ci->pNext, out);
}
static void VKAPI_CALL drop_pipeline(VkDevice d, VkPipeline p, const VkAllocationCallbacks *a) { (void)d; (void)a; said("pipeline %llu gone", (unsigned long long)(uintptr_t)p); }
static void VKAPI_CALL format_properties(VkPhysicalDevice d, VkFormat f, VkFormatProperties *out) { (void)d; *out = (VkFormatProperties){.optimalTilingFeatures = f % 5 ? VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BLEND_BIT : 0}; }
