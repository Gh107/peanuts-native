// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What the textures' compute passes use of the replay (generate.py): BCn encoded as ASTC, levels packed into block-linear storage
#include <sys/resource.h>
static VkPipelineCache vka_pso_cache(void) { return (VkPipelineCache)0x60; }
static int vka_pso_compile_enter(int in_frame, const _Atomic int *stop) { put(63); put((uint32_t)in_frame); return 0; }   // who waits for a turn is part of the sums
static void vka_pso_compile_leave(int tok) {}
#define pn_vkb_gate_enter(frame, heavy, stop) vka_pso_compile_enter(frame, (const _Atomic int *)(stop))   // the same question by its name since then
#define pn_vkb_gate_leave(tok) vka_pso_compile_leave(tok)
static void vka_pso_cache_note_made(uint64_t ns) {}
static uint64_t vka_fp_host(const char *who) { return 0; }
static int vka_hal_bcn_astc(void) { return 1; }
static void vka_dyn_invalidate(void) { put(60); }
static VkDescriptorSet vka_aux_desc_alloc(VkDescriptorSetLayout layout) {   // now and then a submission has none left
    static uint64_t n;
    return ++n % 41 == 0 ? VK_NULL_HANDLE : (VkDescriptorSet)(uintptr_t)(0x900000 + n);
}
static void vka_shadow_note_write(uint64_t addr, uint64_t n) { put(61); put64(addr); put64(n); }
static int vka_addr(uint64_t addr, uint64_t n, VkBuffer *buf, VkDeviceSize *off, VkDeviceSize *max) {
    uint64_t m = mix(addr >> 14);
    if (buf) *buf = (VkBuffer)(uintptr_t)(0x2000 + m % 3);
    if (off) *off = addr & 0xffffff;
    return (m >> 8 & 15) != 0;
}
static int vka_scratch(VkDeviceSize n, VkDeviceSize align, vka_span *s) {
    put(62);
    put64(n); put64(align);
    if (scratch_at + n + align > SCRATCH) scratch_at = 0;
    scratch_at = (scratch_at + align - 1) / align * align;
    *s = (vka_span){SCRATCH_BUFFER, scratch_at, scratch + scratch_at};
    scratch_at += n;
    return n % 89 != 5;
}
static uint64_t now_ns(void) { return 0; }
#ifdef NEW
// The CPU's write-back of levels waits for the GPU, which writes the scratch memory only then; steps: what was done in which order (cpu_write_back)
static char steps[64];
static int flush_ends = 1;
static void step(char what) { size_t n = strlen(steps); if (n < sizeof steps - 1) steps[n] = what; }
static int vka_rp_flush_wait(void) {
    step('w');
    for (size_t i = 0; i < scratch_at; i++) scratch[i] = (uint8_t)(i * 7 % 251);
    return flush_ends;
}
static void nvn_pool_use(int on) { step(on ? '(' : ')'); }
static void dm_guest_write_prepare(void *at, size_t n) { (void)at, (void)n; step('s'); }
#endif
