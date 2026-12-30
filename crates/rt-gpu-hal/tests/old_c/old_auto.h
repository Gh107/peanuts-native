// SPDX-License-Identifier: GPL-3.0-only
// engine/gfx/vk_android/vka_auto.h as it was before crates/rt-gpu-hal/src/auto_defaults.rs, for compare_auto.c only
// Automatic defaults by driver: the DM_VK_* switches whose unset value depends on what the driver reports, never on its name. The value comes from the HAL's
// typed per-backend defaults (rt-gpu-hal PnBackendDefaults, vka_hal_defaults()); the call sites read the same fields, and this table restates those that differ from
// the general default, so that vka_dev.c can print one line per switch that Auto set at device creation:
//   [auto] KEY=value because driver_id=<n> (<driver name as reported>)[, <what else it keys on>]
// The switch is left out when it is set (env.txt, the launcher's Advanced page, Extra environment). A digest or an issue log then shows which defaults this driver took.
// packer/tests/test_auto_defaults.py checks that every rule names its driver (the fourth argument), that its switch is one the host or rt-config reads, and that its
// peanuts-docs/reference/advanced_settings.tsv row says so in its `default` text. app/README.md "Custom GPU drivers" (Per-driver defaults) lists them. Header only, no Vulkan headers: engine/host/tests/t_android_auto.c tests it.
#ifndef VKA_AUTO_H
#define VKA_AUTO_H
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#include "pn_gpu_hal.h"

// PEANUTS: the Qualcomm driver version as Qualcomm writes it (512.676.53), for the log. Whether a version is "before 512.800" is the HAL's (qcom_driver_before_512_800)
static inline void vka_qcom_version(unsigned driver_version, char *b, size_t n) {
    snprintf(b, n, "%u.%u.%u", driver_version >> 22, driver_version >> 12 & 0x3ff, driver_version & 0xfff);
}

typedef struct {
    int driver_id;              // VkPhysicalDeviceDriverProperties.driverID, for the log line only
    const PnBackendDefaults *d; // the HAL's defaults for this driver (vka_hal_defaults())
    int mesh_ext;               // the device lists VK_EXT_mesh_shader
    int memu;                   // NVN2 mesh draws through compute (V.memu)
    int vin_dyn_ext;            // the device has vertex input dynamic state (before DM_VK_VIN_DYN)
    int prof_one_lane;          // the profile's subgroup_one_lane keys (DM_GAME_NSUBGROUP_ONE_LANE)
    int prof_prepass_cut;       // the profile's mesh_prepass_cut rows (DM_GAME_NMESH_PREPASS_CUT)
    int prof_push_desc_off;     // the profile's push_desc_qcom_old off (DM_GAME_PUSH_DESC_QCOM_OLD_OFF); PEANUTS
    int scaled_missing;         // USCALED/SSCALED vertex formats reported without VERTEX_BUFFER (vka_dev.c)
} vka_auto_in;
typedef struct { const char *key, *why; char val[8]; } vka_auto_rule;   // why: NULL or what else the rule keys on, besides the driver

// The rules that hold for in, in a fixed order; returns how many (at most max). The fourth argument names the driver the default is for (test_auto_defaults.py)
static inline int vka_auto_rules(const vka_auto_in *in, vka_auto_rule *o, int max) {
    const PnBackendDefaults *d = in->d;
    int n = 0;
    if (!d) return 0;
#define VKA_AUTO_ADD(c, k, v, who, w) do { (void)(who); if ((c) && n < max) { o[n].key = (k); o[n].why = (w); snprintf(o[n].val, sizeof o[n].val, "%d", (int)(v)); n++; } } while (0)
    VKA_AUTO_ADD(d->mesh_through_compute && in->mesh_ext, "DM_VK_MESH", 0, "Qualcomm", "mesh draws through compute");   // vka_dev.c mesh_qcom
    VKA_AUTO_ADD(d->vin_dyn_off && in->vin_dyn_ext, "DM_VK_VIN_DYN", 0, "Qualcomm", "driver version before 512.800");   // vka_dev.c
    VKA_AUTO_ADD(d->prewarm_threads == 0, "DM_VK_PREWARM", 0, "Qualcomm", "driver version before 512.800");             // vka_pso.c prewarm
    VKA_AUTO_ADD(!d->dyn_filter, "DM_VK_DYN_FILTER", 0, "Qualcomm", d->prewarm_threads == 0 ? "driver version before 512.800" : NULL);   // vka_draw.c; PEANUTS(upstream-candidate)
    VKA_AUTO_ADD(d->depth_only_blend, "DM_VK_DEPTH_ONLY_BLEND", 1, "Qualcomm", "driver version before 512.800");        // rt-vk-backend pipeline/describe.rs, vka_zonly.h (PEANUTS)
    VKA_AUTO_ADD(d->desc_lock, "DM_VK_DESC_LOCK", 1, "Qualcomm", d->prewarm_threads == 0 ? "driver version before 512.800" : NULL);   // vka_dev.c desc_lock_install (PEANUTS)
    VKA_AUTO_ADD(d->pso_single_slot, "DM_VK_PSO_SLOTS", 1, "Turnip", NULL);                            // rt-vk-backend pipeline/gate.rs
    VKA_AUTO_ADD(d->present_gate_wait_ms > 0, "DM_VK_PRESENT_GATE_WAIT", d->present_gate_wait_ms, "Turnip", NULL);      // vka_present.c
    VKA_AUTO_ADD(d->present_queue, "DM_VK_PRESENT_QUEUE", 1, "Turnip", NULL);                                                // vka_dev.c, vka_present.c
    VKA_AUTO_ADD(d->zshare_big_color, "DM_VK_ZSHARE_MAX_MB", 0, "Turnip", NULL);                                          // vka_tex.c, vka_zshare.h vkz_max
    VKA_AUTO_ADD(d->fsr3_wave, "DM_VK_FSR3_WAVE", 1, "Turnip", NULL);                                                     // vka_fsr3.c
    VKA_AUTO_ADD(!d->subgroup_gs, "DM_VK_SUBGROUP_GS", 0, "Turnip", NULL);                                                // rt-pso module/subgroups.rs
    VKA_AUTO_ADD(d->shuffle_lds, "DM_VK_SHUFFLE_LDS", 1, "Turnip", NULL);                                                 // rt-pso module/subgroups.rs
    VKA_AUTO_ADD(d->quad_shfl, "DM_VK_QUAD_SHFL", 1, "Turnip", NULL);                                                     // rt-pso module/chain.rs quad shuffles (PEANUTS)
    VKA_AUTO_ADD(d->cs_warm, "DM_VK_CS_WARM", 1, "Turnip", NULL);                                                         // rt-vk-backend compute_warm.rs (PEANUTS)
    VKA_AUTO_ADD(d->push_delta, "DM_VK_PUSH_DELTA", 1, "Turnip", NULL);                                                   // vka_draw.c partial pushes (PEANUTS: #503); Qualcomm too
    VKA_AUTO_ADD(d->one_lane_profile && in->prof_one_lane, "DM_VK_ONE_LANE", 1, "Qualcomm", "the profile's subgroup_one_lane");   // rt-pso module/chain.rs one_lane_forced
    VKA_AUTO_ADD(d->gs_fill, "DM_VK_GS_FILL", 1, "Qualcomm", NULL);                                                       // rt-pso module/chain.rs gs_fill
    VKA_AUTO_ADD(!d->img_decl, "DM_VK_IMG_DECL", 0, "Qualcomm", "driver version before 512.800");                         // vka_shader.c, rt-pso/src/img_decl.rs (PEANUTS)
    VKA_AUTO_ADD(d->vin_scaled_cvt || in->scaled_missing > 0, "DM_VK_VIN_SCALED_CVT", 1, "Qualcomm", in->scaled_missing > 0 ? "scaled vertex formats missing VERTEX_BUFFER" : "driver version before 512.800");   // vka_dev.c, rt-vk-backend vin_format.rs (PEANUTS)
    VKA_AUTO_ADD(!d->subgroup_pin, "DM_VK_SUBGROUP_PIN", 0, "Qualcomm", "driver version before 512.800");                 // rt-pso module/subgroups.rs
    VKA_AUTO_ADD(d->mesh_prepass_skip && !in->memu && in->prof_prepass_cut, "DM_VK_MESH_PREPASS_SKIP", 1, "Qualcomm", "the profile's mesh_prepass_cut, mesh shaders on");   // vka_draw.c mesh_cut
    VKA_AUTO_ADD(d->push_desc_profile_off && in->prof_push_desc_off, "DM_VK_PUSH_DESC", 0, "Qualcomm", "driver version before 512.800, the profile's push_desc_qcom_old off");   // rt-vk-backend pipeline/layouts.rs; PEANUTS
#undef VKA_AUTO_ADD
    return n;
}

// The log line for one rule (no prefix, no newline); name is the driver's name as reported, printed only
static inline void vka_auto_line(char *b, size_t n, const vka_auto_rule *r, int driver_id, const char *name) {
    snprintf(b, n, "[auto] %s=%s because driver_id=%d (%s)%s%s", r->key, r->val, driver_id, name && *name ? name : "?", r->why ? ", " : "", r->why ? r->why : "");
}
#endif
