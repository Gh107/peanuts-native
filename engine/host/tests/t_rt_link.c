// The Rust core (crates/rt-host: every runtime crate in one static library) links into a host test as into the Android host, and each part answers: rt-config's
// environment snapshot (an override read back), rt-gpu-hal's BCn format range, rt-memory's and rt-rendergraph's ABI versions, rt-scheduler's watchdog slice,
// rt-framegen's PE check (no image), rt-companion's host API table, rt-pso's answer to a null module, rt-texture's sRGB twin, rt-vk-backend before its init. Built and run by make rt-link (Makefile, RT_LINK).
#include <stdio.h>
#include <string.h>
#include "pn_core_host_api.h"
#include "pn_engine_config.h"
#include "pn_framegen.h"
#include "pn_gpu_hal.h"
#include "pn_memory.h"
#include "pn_pso.h"
#include "pn_rendergraph.h"
#include "pn_scheduler.h"
#include "pn_texture.h"
#include "pn_vk_backend.h"

static int fails;
#define CHECK(c) do { if (!(c)) { fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #c); fails++; } } while (0)

int main(void) {
    pn_rt_env_init();
    pn_rt_env_set_override("PN_TEST_RT_LINK", "7");
    const char *v = pn_rt_env_get("PN_TEST_RT_LINK");
    CHECK(v && strcmp(v, "7") == 0);
    CHECK(pn_bcn_is_nvn_format(0x41) && !pn_bcn_is_nvn_format(0));
    CHECK(pn_mem_abi_version() == PN_MEM_ABI_VERSION && pn_rg_abi_version() == ((PN_RG_ABI_MAJOR << 16) | PN_RG_ABI_MINOR));
    CHECK(pn_sched_watchdog_slice_ms(true, false) == PN_WATCHDOG_FAST_SLICE_MS && pn_sched_watchdog_slice_ms(false, false) == PN_WATCHDOG_IDLE_SLICE_MS);
    CHECK(pn_fg_validate_pe_bytes(NULL, 0) != PnPeStatus_Ok);
    CHECK(pn_core_host_api_v1().api_version == PN_CORE_HOST_API_VERSION_1);
    CHECK(pn_pso_dual_src(NULL, 0, NULL, 0, NULL, NULL, 0) == -1);
    CHECK(pn_tex_srgb_twin(37) == 43);   // R8G8B8A8_UNORM's sRGB view
    CHECK(pn_vkb_diag_begin() == 0);
    if (fails) return 1;
    printf("t_rt_link: ok (librt_host.a: all ten parts linked and answering)\n");
    return 0;
}
