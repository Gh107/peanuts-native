// Unreal's texture pool raise (crates/rt-horizon/src/ue_cvar.rs, dm_ue_cvar_tick) over the variables the rewriter names in main's fixups (packer/ue_cvar.py;
// packer/tests/test_ue_cvar.py tests the search): the values the host raises, keeps and leaves, a main without the variable, and the library's tick taken over a weak one
#include "../../include/pn_horizon.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

__attribute__((weak)) void dm_ue_cvar_tick(void) { assert(!"the weak tick, as nvn_present.c has one"); }
static int writes;
static void prepare(void *p, size_t n) { (void)p; assert(n == 4); writes++; }
static int read_mem(uint64_t a, void *out, size_t n) { memcpy(out, (void *)(uintptr_t)a, n); return 0; }

static void check(int which) {
    static uint64_t image[0x30000 / 8]; uint8_t *base = (uint8_t *)image;
    PnUeCvar vars[3] = {{"t.MaxFPS", 0x20100}, {"r.Streaming.LimitPoolSizeToVRAM", 0x20200}, {"r.Streaming.PoolSize", 0x205c8}};
    int32_t vals[2] = {200, 200};
    *(uintptr_t *)(base + vars[2].off + 0x10) = (uintptr_t)vals;
    setenv("DM_UE_TEXTURE_POOL", which == 2 ? "0" : "1000", 1);
    dm_ue_cvar_tick(); assert(vals[0] == 200 && writes == 0);          // no main yet
    pn_hz_ue_cvar_main(base, vars, which == 1 ? 2 : 3, 0, 0, read_mem, prepare);   // 1: the rewriter found no such variable (not registered, or registered twice)
    dm_ue_cvar_tick();
    if (which) { assert(vals[0] == 200 && vals[1] == 200 && writes == 0); return; }
    assert(vals[0] == 1000 && vals[1] == 1000 && writes == 2);
    dm_ue_cvar_tick(); assert(writes == 2);                            // already raised
    vals[0] = vals[1] = 200; dm_ue_cvar_tick(); assert(vals[0] == 1000 && writes == 4);   // the game set its device profile again
    vals[0] = 2000; vals[1] = -1; dm_ue_cvar_tick(); assert(vals[0] == 2000 && vals[1] == -1 && writes == 4);   // a larger pool and no pool size stay
}

int main(void) {
    // Each process starts the one-time lookup with fresh state
    for (int i = 0; i < 3; i++) {
        pid_t p = fork(); assert(p >= 0);
        if (!p) { check(i); _exit(0); }
        int status; assert(waitpid(p, &status, 0) == p); assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    }
    puts("Unreal console variables: named by the rewriter, the texture pool raised, kept and left as set, a missing variable left alone");
}
