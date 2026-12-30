// Write-protect dirty-page tracking for guest memory: crates/rt-memory/src/dirty/. Here are its switches, the host's hooks into it, and the names of code addresses
#include "nvn_dirty.h"
#include "../../host/dm.h"
#include "../../include/pn_rt_env.h"
#include <stdio.h>
#include <stdlib.h>
#if defined(__aarch64__) && defined(__linux__)
#include <sys/ucontext.h>
#endif
#ifdef __ANDROID__
enum { FAULT_RUN_KB = 128 };   // 128 KiB each way (256 KiB span) avoids 2 MiB collateral re-upload storms in packed texture pools
#else
enum { FAULT_RUN_KB = 1024 };
#endif
static int g_sites_ms;   // DM_DIRTY_FAULT_SITES=<ms> (diagnostic, restart; default 0 = off): which code writes into write-protected texture storage

__attribute__((weak)) int vka_dirty_chunk_skip(void) { return 0; }   // DM_DIRTY_CHUNK, answered by the Vulkan replay from its live controls and the HAL (vka_shadow.c); without it, off
static uint64_t number(const char *name, uint64_t otherwise) {
    const char *e = pn_env_get(name);
    return e ? strtoull(e, NULL, 0) : otherwise;
}
// In the fault signal: no lock, no allocation
static int on_fault(void *addr, int is_write, void *uc) {
    uint64_t pc = 0, lr = 0;
    if (!is_write) return 0;
#if defined(__aarch64__) && defined(__linux__) && !defined(__x86_64__)   // (not in a build as if for arm64 on an x86 host: its fault context has no arm64 registers)
    if (uc) {
        const ucontext_t *u = (const ucontext_t *)uc;
        pc = u->uc_mcontext.pc;
        lr = u->uc_mcontext.regs[30];
    }
#else
    (void)uc;
#endif
    return pn_mem_dirty_fault(addr, pc, lr);
}
void nvn_dirty_add_range(const void *mem, size_t size) {
    static int inited;
    if (!inited) {
        inited = 1;
        g_sites_ms = (int)number("DM_DIRTY_FAULT_SITES", 0);
        PnMemDirtySetup setup = {
            .block_kb = number("DM_DIRTY_BLOCK_KB", 64),
            .block_at = number("DM_DIRTY_BLOCK_AT", 8192),
            .fault_run_kb = number("DM_DIRTY_FAULT_RUN_KB", FAULT_RUN_KB),
            .fault_sites = g_sites_ms != 0,
            .skip_chunks = vka_dirty_chunk_skip,
        };
        pn_mem_dirty_start(&setup);
        dm_fault_explain_register(pn_mem_dirty_explain);
        dm_fault_hook_register(on_fault);
        dm_guest_write_prep_register(pn_mem_dirty_before_write);
    }
    pn_mem_dirty_add(mem, size);
}
static void name_address(uint64_t a, char *b, size_t n) {
    module_t *m = a ? module_of((const void *)(uintptr_t)a) : NULL;
    if (m) snprintf(b, n, "%s+%#llx", m->name, (unsigned long long)((const uint8_t *)(uintptr_t)a - m->base));
    else snprintf(b, n, "host %#llx", (unsigned long long)a);
}
void nvn_dirty_fault_sites_tick(void) {
    if (g_sites_ms) pn_mem_dirty_fault_sites((uint64_t)g_sites_ms, name_address);
}
