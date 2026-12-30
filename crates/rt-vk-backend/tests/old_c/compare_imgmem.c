// SPDX-License-Identifier: GPL-3.0-only
// The replay's image memory in Rust (src/texture/imgmem_plan/allocator.rs) against the C it was (archive/c-reference). Both get the same random images, failures and
// trims, one after the other as they share the spare allocations, and must call the driver alike and give the same memory, results and statistics.
// Left out is what the Rust changed on purpose: memory made for one image (from 4 MiB on, where the C always made it so) is no longer another's, so no driver here
// asks for that at these sizes, and how such an allocation was asked for is not compared. tests/native/imgmem.c checks the new rule.
#include <stdio.h>
#include <stdlib.h>
#define vka_imem_set_next_kind old_set_next_kind
#define vka_imem_bind old_bind
#define vka_imem_bind_zero old_bind_zero
#define vka_imem_bind_fam old_bind_fam
#define vka_imem_fam_use old_fam_use
#define vka_imem_zbytes old_zbytes
#define vka_imem_zbytes_nolock old_zbytes_nolock
#define vka_imem_zowned old_zowned
#define vka_imem_free old_free
#define vka_imem_trim old_trim
#define vka_imem_stats old_stats
#define vka_imem_allocations old_allocations
#define PN_HAS_RT_GPU_HAL 1
#include "vka.h"
void old_free(vka_imem *);
#include "../../../../archive/c-reference/engine/gfx/vk_android/vka_imgmem.c"
#undef vka_imem_set_next_kind
#undef vka_imem_bind
#undef vka_imem_bind_zero
#undef vka_imem_bind_fam
#undef vka_imem_fam_use
#undef vka_imem_zbytes
#undef vka_imem_zbytes_nolock
#undef vka_imem_zowned
#undef vka_imem_free
#undef vka_imem_trim
#undef vka_imem_stats
#undef vka_imem_allocations
void vka_imem_set_next_kind(uint8_t);
VkResult vka_imem_bind(VkImage, uint32_t, const VkMemoryRequirements *, vka_imem *);
VkResult vka_imem_bind_zero(VkImage, uint32_t, const VkMemoryRequirements *, const void *, uint32_t, vka_imem *, int *);
VkResult vka_imem_bind_fam(VkImage, uint32_t, const VkMemoryRequirements *, uint64_t, const void *, uint32_t, vka_imem *, int *, uint64_t *);
int vka_imem_fam_use(const vka_imem *, VkBuffer *, uint64_t *);
uint64_t vka_imem_zbytes(void);
uint64_t vka_imem_zbytes_nolock(void);
void vka_imem_zowned(void);
void vka_imem_free(vka_imem *);
void vka_imem_trim(int);
void vka_imem_stats(char *, size_t);
uint64_t vka_imem_allocations(void);

#define STEPS 200000
#define IMAGES 600
enum { ALLOC = 1, FREE, BIND, BUFFER, NO_BUFFER, BIND_BUFFER, SMALL, BIG, ZERO, FAMILY, USE, GIVE, TRIM, STATS, KINDS };
static const char *const names[] = {"", "vkAllocateMemory", "vkFreeMemory", "vkBindImageMemory", "vkCreateBuffer", "vkDestroyBuffer", "vkBindBufferMemory",
    "small image", "large image", "zero-shared image", "family image", "family use", "free", "trim", "stats"};
typedef struct { uint64_t kind, v[7]; } event;
static event *log_[2];
static size_t count[2], cap[2], seen[KINDS], failed[KINDS], blocks;
static int who, faults;
static uint64_t serial, rs, drv;
static uint64_t next(uint64_t *s) { *s ^= *s << 13; *s ^= *s >> 7; *s ^= *s << 17; return *s >> 7; }
#define N(n) (next(&rs) % (n))
#define FAULT(n) (faults && next(&drv) % (n) == 0)
static void note(uint64_t kind, const uint64_t *v, size_t n) {
    if (count[who] == cap[who]) {
        cap[who] = cap[who] ? cap[who] * 2 : 1 << 16;
        if (!(log_[who] = realloc(log_[who], cap[who] * sizeof(event)))) abort();
    }
    event *e = &log_[who][count[who]++];
    memset(e, 0, sizeof *e);
    e->kind = kind;
    memcpy(e->v, v, n * sizeof *v);
}
#define NOTE(kind, ...) note(kind, (uint64_t[]){__VA_ARGS__}, sizeof((uint64_t[]){__VA_ARGS__}) / 8)
#define H(h) ((uint64_t)(uintptr_t)(h))

static VkResult allocate(VkDevice d, const VkMemoryAllocateInfo *a, const VkAllocationCallbacks *cb, VkDeviceMemory *m) {
    VkResult r = FAULT(40) ? VK_ERROR_OUT_OF_DEVICE_MEMORY : VK_SUCCESS;
    if (!r) *m = (VkDeviceMemory)(uintptr_t)++serial;
    if (!who) blocks += !r && !a->pNext && a->allocationSize == block_size();
    NOTE(ALLOC, (uint64_t)r, a->allocationSize, a->memoryTypeIndex, a->allocationSize < VKA_IMEM_MAX && a->pNext);
    return r;
}
static void release(VkDevice d, VkDeviceMemory m, const VkAllocationCallbacks *cb) { NOTE(FREE, H(m)); }
static VkResult bind_image(VkDevice d, VkImage img, VkDeviceMemory m, VkDeviceSize off) {
    VkResult r = FAULT(40) ? VK_ERROR_OUT_OF_DEVICE_MEMORY : VK_SUCCESS;
    NOTE(BIND, (uint64_t)r, H(img), H(m), off);
    return r;
}
static VkResult create_buffer(VkDevice d, const VkBufferCreateInfo *i, const VkAllocationCallbacks *cb, VkBuffer *b) {
    VkResult r = FAULT(10) ? VK_ERROR_OUT_OF_DEVICE_MEMORY : VK_SUCCESS;
    if (!r) *b = (VkBuffer)(uintptr_t)++serial;
    NOTE(BUFFER, (uint64_t)r, i->size, i->usage);
    return r;
}
static void destroy_buffer(VkDevice d, VkBuffer b, const VkAllocationCallbacks *cb) { NOTE(NO_BUFFER, H(b)); }
static void buffer_needs(VkDevice d, VkBuffer b, VkMemoryRequirements *r) { *r = (VkMemoryRequirements){FAULT(10) ? UINT64_MAX : 256, 256, FAULT(10) ? 0 : ~0u}; }
static VkResult bind_buffer(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize off) {
    VkResult r = FAULT(10) ? VK_ERROR_OUT_OF_DEVICE_MEMORY : VK_SUCCESS;
    NOTE(BIND_BUFFER, (uint64_t)r, H(b), H(m), off);
    return r;
}
// An image's handle says what the driver wants for it: 1 in 16 its own memory, 1 in 16 rather its own
static void image_needs(VkDevice d, const VkImageMemoryRequirementsInfo2 *i, VkMemoryRequirements2 *out) {
    VkMemoryDedicatedRequirements *want = out->pNext;
    want->requiresDedicatedAllocation = H(i->image) % 16 == 1;
    want->prefersDedicatedAllocation = H(i->image) % 16 <= 2 && H(i->image) % 16;
}
static void unused(void) { abort(); }

typedef struct {
    void (*set_next_kind)(uint8_t);
    VkResult (*bind)(VkImage, uint32_t, const VkMemoryRequirements *, vka_imem *);
    VkResult (*bind_zero)(VkImage, uint32_t, const VkMemoryRequirements *, const void *, uint32_t, vka_imem *, int *);
    VkResult (*bind_fam)(VkImage, uint32_t, const VkMemoryRequirements *, uint64_t, const void *, uint32_t, vka_imem *, int *, uint64_t *);
    int (*fam_use)(const vka_imem *, VkBuffer *, uint64_t *);
    uint64_t (*zbytes)(void), (*zbytes_nolock)(void);
    void (*zowned)(void), (*free)(vka_imem *), (*trim)(int), (*stats)(char *, size_t);
    uint64_t (*allocations)(void);
} side;
#define SIDE(p) {p##set_next_kind, p##bind, p##bind_zero, p##bind_fam, p##fam_use, p##zbytes, p##zbytes_nolock, p##zowned, p##free, p##trim, p##stats, p##allocations}
static const side sides[] = {SIDE(old_), SIDE(vka_imem_)};
static char (*lines[2])[1024];
static size_t nlines;

static void memory(uint64_t kind, VkResult r, const vka_imem *m, uint64_t more) {
    NOTE(kind, (uint64_t)(uint32_t)r | (uint64_t)(m->blk != NULL) << 32 | (uint64_t)m->z << 40 | (uint64_t)m->fam << 48, H(m->dm), m->off, m->size, m->units, more);
    if (!who) { seen[kind]++; failed[kind] += r != 0; }
}
static void run(void) {
    const side *s = &sides[who];
    static vka_imem images[IMAGES];
    memset(images, 0, sizeof images);
    rs = 88172645463325252ull; drv = 0x9e3779b97f4a7c15ull; serial = 0; nlines = 0;
    for (long step = 0; step < STEPS; step++) {
        faults = step / 1000 % 2;
        vka_imem *m = &images[N(IMAGES)];
        VkImage img = (VkImage)(uintptr_t)(16 * (step + 1) + N(16));
        uint32_t type = (uint32_t)N(3);
        uint64_t most = N(2) ? VKA_IMEM_MAX - 1 : 1u << (8 + N(14));   // each number drawn by itself: C leaves the order within one expression open
        VkMemoryRequirements need = {.memoryTypeBits = ~0u};
        need.size = 1 + N(most);
        need.alignment = 1u << N(17);
        uint64_t what = N(100), key = N(24), grew = 0;
        int fresh = 0;
        if (m->dm) {
            if (m->fam && N(2)) {
                VkBuffer b; uint64_t n;
                int use = s->fam_use(m, &b, &n);
                NOTE(USE, (uint64_t)use, H(b), n);
                if (!who) seen[USE]++;
            }
            s->free(m);
            NOTE(GIVE, H(m->dm), (uint64_t)(m->blk != NULL));
            if (!who) seen[GIVE]++;
        } else if (what < 60) {
            s->set_next_kind((uint8_t)N(4));
            memory(SMALL, s->bind(img, type, &need, m), m, 0);
        } else if (what < 72) {   // sizes that come again, and any
            need.size = (4 + (N(3) ? N(4) * 2 : N(60))) << 20;
            memory(BIG, s->bind((VkImage)(uintptr_t)(H(img) & ~15ull), type, &need, m), m, 0);
        } else if (what < 85) {   // one size and type for a key, as for one create info
            need.size = (key + 1) * 70000;
            VkResult r = s->bind_zero(img, (uint32_t)key % 3, &need, &key, N(50) ? sizeof key : PN_MEM_ZSHARE_KEY_MAX + 1, m, &fresh);
            memory(ZERO, r, m, (uint64_t)fresh);
        } else {
            uint64_t whole = N(2) << 20;
            uint32_t klen = N(50) ? sizeof key : PN_MEM_IF_KEY_MAX + 1;
            VkResult r = s->bind_fam(img, (uint32_t)key % 3, &need, whole, &key, klen, m, &fresh, &grew);
            memory(FAMILY, r, m, grew << 1 | (uint64_t)fresh);
        }
        if (!N(400)) { s->trim((int)N(2)); NOTE(TRIM, 0); if (!who) seen[TRIM]++; }
        if (step >= 1000 && !N(400)) s->zowned();   // before the first zero-shared image the C did not count it
        if (step % 200 == 199) {
            NOTE(STATS, s->zbytes(), s->zbytes_nolock(), s->allocations());
            s->stats(lines[who][nlines++], sizeof lines[0][0]);
        }
        if (step % 5000 == 4999)   // now and then nothing is left
            for (int i = 0; i < IMAGES; i++) s->free(&images[i]);
    }
    for (int i = 0; i < IMAGES; i++) s->free(&images[i]);
    s->trim(1);
    NOTE(STATS, s->zbytes(), s->zbytes_nolock(), s->allocations());
}

int main(void) {
    PnVkbTexHost host;
    PnVkbTexDevice device = {0};
    for (size_t i = 0; i < sizeof host; i += sizeof(PnVkbFn)) memcpy((char *)&host + i, &(PnVkbFn){unused}, sizeof(PnVkbFn));
    for (size_t i = 0; i < sizeof device.fns; i += sizeof(PnVkbFn)) memcpy((char *)&device.fns + i, &(PnVkbFn){unused}, sizeof(PnVkbFn));
    device.fns.allocate_memory = (PnVkbFn)(vk.vkAllocateMemory = allocate);
    device.fns.free_memory = (PnVkbFn)(vk.vkFreeMemory = release);
    device.fns.bind_image_memory = (PnVkbFn)(vk.vkBindImageMemory = bind_image);
    device.fns.create_buffer = (PnVkbFn)(vk.vkCreateBuffer = create_buffer);
    device.fns.destroy_buffer = (PnVkbFn)(vk.vkDestroyBuffer = destroy_buffer);
    device.fns.buffer_requirements = (PnVkbFn)(vk.vkGetBufferMemoryRequirements = buffer_needs);
    device.fns.bind_buffer_memory = (PnVkbFn)(vk.vkBindBufferMemory = bind_buffer);
    vk.vkGetImageMemoryRequirements2 = image_needs;
    V.max_alloc = UINT64_MAX;
    if (!pn_vkb_tex_init(&host, &device)) abort();
    pn_vkb_imgmem_device(V.max_alloc, (PnVkbFn)image_needs);
    for (who = 0; who < 2; who++) {
        if (!(lines[who] = calloc(STEPS / 200, sizeof *lines[who]))) abort();
        run();
    }
    size_t n = count[0] < count[1] ? count[0] : count[1], i = 0;
    while (i < n && !memcmp(&log_[0][i], &log_[1][i], sizeof(event))) i++;
    if (i < n || count[0] != count[1]) {
        printf("DIFF at event %zu of %zu and %zu\n", i, count[0], count[1]);
        for (size_t j = i < 3 ? 0 : i - 3; j <= i; j++)
            for (int w = 0; w < 2; w++) if (j < count[w]) {
                const event *e = &log_[w][j];
                printf("%s %s:", w ? "Rust" : "C   ", names[e->kind]);
                for (int k = 0; k < 7; k++) printf(" %llx", (unsigned long long)e->v[k]);
                puts("");
            }
        return 1;
    }
    for (i = 0; i < nlines; i++) if (strcmp(lines[0][i], lines[1][i])) { printf("DIFF: statistics\nC    %s\nRust %s\n", lines[0][i], lines[1][i]); return 1; }
    for (int k = SMALL; k < STATS; k++) {
        printf("%s: %zu, %zu failed\n", names[k], seen[k], failed[k]);
        if (!seen[k] || (k <= FAMILY && !failed[k])) { puts("never reached"); return 1; }
    }
    if (blocks < 100) { printf("%zu blocks: too few\n", blocks); return 1; }
    printf("%zu blocks, %zu events and %zu lines of statistics alike\n%s\n", blocks, count[0], nlines, lines[0][nlines - 1]);
    return 0;
}
