// Shader-code pools: the switches, and what a use of one places. The table and its rules: crates/rt-nvn/src/shader_pools.rs
#include "nvn_internal.h"
__attribute__((weak)) int dm_gfx_fileback_line(char *b, size_t n) { (void)b; (void)n; return 0; }   // vka_mem.c: the file-backed pools' totals (0: none moved)
_Static_assert(SHK_N == PN_NVN_SHP_KINDS, "the kinds of use are the Rust table's");
static int g_place; static pthread_once_t g_once = PTHREAD_ONCE_INIT;
static void setup(void) {
    const char *e = pn_env_get("DM_VK_PLACE_SHADER_POOLS"); g_place = e && *e && atoi(e) != 0;   // 0 by default: the GPU never reads shader code
    e = pn_env_get("DM_VK_SHPOOL_LOG"); pn_nvn_shp_setup(g_place, e && atoi(e) > 0);
}
int nvn_shader_pools_deferred(void) { pthread_once(&g_once, setup); return !g_place; }   // vka_mem.c fb_kinds: shader-code pools stay unplaced for their address (the file-backed shader kind pays off)
void shp_add(const pool_t *o, uint64_t gen) { pthread_once(&g_once, setup); pn_nvn_shp_add(o, (uint64_t)(uintptr_t)o->mem, o->size, o->flags, gen); }
static __thread PnNvnShpAnswer t_shp[PN_NVN_SHP_ANSWERS];
int nvn_shader_code_readable(uint64_t a, uint64_t n) { return pn_nvn_shp_holds(t_shp, a, n) && !dm_guest_unmapped((uintptr_t)a, n); }   // (the host reads program code there on the CPU: keys_hash, vka_shader.c shdump)
int shp_skip(int k, uint64_t a, uint64_t n) { return pn_nvn_shp_use(t_shp, k, a, n, NULL) == PnNvnShpUse_Address; }   // a program-address use: nothing is placed for it
int shp_data(int k, uint64_t a, uint64_t n) { return pn_nvn_shp_use(t_shp, k, a, n, NULL) == PnNvnShpUse_Data; }   // a data use the caller places for
// A command recorded with an address (crates/rt-nvn/src/record/): with the table on, a data use in a shader-code pool is placed
void shp_bind_slow(int k, uint64_t a, uint64_t n) {
    PnNvnShpRange r;
    if (pn_nvn_shp_use(t_shp, k, a, n, &r) == PnNvnShpUse_Data) gpb_pool_need((const void *)(uintptr_t)r.at, r.size, "a command naming an address in a shader-code pool");
}
void shp_report(uint64_t presents) {
    if (!(presents == 60 || presents == 300 || (presents && presents % 1800 == 0))) return;
    { char fb[420]; if (dm_gfx_fileback_line(fb, sizeof fb)) LOG("[nvn] file-backed pools at present %llu: %s", (unsigned long long)presents, fb); }   // (DM_MEM_FILEBACK; the per-pool lines stop at 8, then every 64th)
    pn_nvn_shp_report(presents);
}
