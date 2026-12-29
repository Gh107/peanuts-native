// The Rust core (crates/rt-host, one static library) links into a host test as into the Android host, and each part answers one call that needs no device (make rt-link)
#include <stdio.h>
#include <string.h>
#include "pn_core_host_api.h"
#include "pn_engine_config.h"
#include "pn_framegen.h"
#include "pn_gpu_hal.h"
#include "pn_horizon.h"
#include "pn_memory.h"
#include "pn_multiplayer.h"
#include "pn_nvn.h"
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
    CHECK(strcmp(pn_hal_backend_name(pn_hal_classify_backend(18, 0x5143, 0)), "TurnipAdreno") == 0);
    CHECK(pn_mem_abi_version() == PN_MEM_ABI_VERSION && pn_rg_abi_version() == ((PN_RG_ABI_MAJOR << 16) | PN_RG_ABI_MINOR));
    CHECK(pn_sched_watchdog_slice_ms(true, false) == PN_WATCHDOG_FAST_SLICE_MS && pn_sched_watchdog_slice_ms(false, false) == PN_WATCHDOG_IDLE_SLICE_MS);
    CHECK(pn_fg_validate_pe_bytes(NULL, 0) != PnPeStatus_Ok);
    CHECK(pn_core_host_api_v1().api_version == PN_CORE_HOST_API_VERSION_1);
    CHECK(!pn_pso_has_cap(NULL, 0, 1) && pn_hz_audren_effects((const uint8_t[64]){0}) == -1);
    CHECK(pn_tex_srgb_twin(37) == 43 && pn_bcn_is_nvn_format(0x41) && !pn_bcn_is_nvn_format(0));   // 37: R8G8B8A8_UNORM, 43 its sRGB view
    CHECK(pn_vkb_diag_begin() == 0 && pn_nvn_prog_owns(&(PnNvnProgram){.serial = 1}));
    CHECK(pn_mp_online_session() == 0 && !pn_mp_trust_is_legacy_provider("rustendo"));
    if (fails) return 1;
    printf("t_rt_link: ok (librt_host.a: all thirteen parts linked and answering)\n");
    return 0;
}
