// Automatic defaults by driver (engine/gfx/vk_android/vka_auto.h): which switches Auto sets on Qualcomm's driver, an old Qualcomm driver and Turnip, that the profile- and
// feature-dependent ones need their condition, and the "[auto]" log line's form
#include <stdio.h>
#include <string.h>
#include "../../gfx/vk_android/vka_auto.h"

// The HAL's defaults for the drivers below, as crates/rt-gpu-hal defaults.rs gives them (its table test checks them against the driver); this test checks the
// rules and the log line built on them
enum { VKA_DRV_QCOM = 8, VKA_DRV_TURNIP = 18 };
static PnBackendDefaults hal_turnip(void) {
    return (PnBackendDefaults){.version = PN_BACKEND_DEFAULTS_VERSION, .subgroup_pin = true, .shuffle_lds = true, .quad_shfl = true, .img_decl = true, .prewarm_threads = 4,
                               .prewarm_startup = true, .pso_single_slot = true, .cs_warm = true, .dyn_filter = true, .push_delta = true, .d16_depth_split = true, .oq_sysmem = true,
                               .turnip_debug_env = true, .present_queue = true, .present_gate_wait_ms = 30, .zshare_big_color = true, .fsr3_wave = true, .ds_clear_pass = true, .chunk_draws_default = 150, .chunk_pass_default = 150};
}
static PnBackendDefaults hal_qcom(int old) {
    return (PnBackendDefaults){.version = PN_BACKEND_DEFAULTS_VERSION, .qcom_old = old, .subgroup_pin = !old, .subgroup_gs = true, .one_lane_profile = true, .gs_fill = true, .img_decl = !old,
                               .prewarm_threads = old ? 0 : 4, .prewarm_startup = !old, .push_desc_profile_off = old, .depth_only_blend = old, .dyn_filter = !old,
                               .push_delta = true, .mesh_prepass_skip = true, .desc_lock = old, .mesh_through_compute = true, .vin_dyn_off = old, .vin_scaled_cvt = old,
                               .scaled_formats_missing = old, .chunk_draws_default = 150, .chunk_pass_default = PN_QCOM_CHUNK_PASS_DRAWS};
}
static PnBackendDefaults hal_other(void) {
    return (PnBackendDefaults){.version = PN_BACKEND_DEFAULTS_VERSION, .subgroup_pin = true, .subgroup_gs = true, .img_decl = true, .prewarm_threads = 4, .prewarm_startup = true,
                               .dyn_filter = true, .chunk_draws_default = 150, .chunk_pass_default = 600};
}

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static const char *val(const vka_auto_rule *r, int n, const char *key) {
    for (int i = 0; i < n; i++) if (!strcmp(r[i].key, key)) return r[i].val;
    return NULL;
}

int main(void) {
    vka_auto_rule r[16]; int n;
    PnBackendDefaults tu = hal_turnip(), qn = hal_qcom(0), qo = hal_qcom(1), other = hal_other();
    const char *v;
    char b0[256];   // push_desc_qcom_old line

    // Turnip: the Turnip rules only
    n = vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_TURNIP, .d = &tu, .mesh_ext = 1, .vin_dyn_ext = 1, .prof_one_lane = 1, .prof_prepass_cut = 1, .prof_push_desc_off = 1}, r, 16);   // PEANUTS: push_desc_qcom_old
    CHECK((v = val(r, n, "DM_VK_PSO_SLOTS")) && !strcmp(v, "1"), "Turnip: one compile slot");
    CHECK((v = val(r, n, "DM_VK_PRESENT_GATE_WAIT")) && !strcmp(v, "30") && val(r, n, "DM_VK_PRESENT_QUEUE"), "Turnip: 30 ms present gate wait, a queue for presents alone");
    CHECK((v = val(r, n, "DM_VK_ZSHARE_MAX_MB")) && !strcmp(v, "0"), "Turnip: no color zero-share limit");
    CHECK((v = val(r, n, "DM_VK_FSR3_WAVE")) && !strcmp(v, "1"), "Turnip: FSR 3.1 quad shuffles");
    CHECK((v = val(r, n, "DM_VK_SUBGROUP_GS")) && !strcmp(v, "0"), "Turnip: one-lane geometry subgroups");
    CHECK((v = val(r, n, "DM_VK_SHUFFLE_LDS")) && !strcmp(v, "1"), "Turnip: shuffles through workgroup memory");
    CHECK((v = val(r, n, "DM_VK_QUAD_SHFL")) && !strcmp(v, "1"), "Turnip: quad shuffles as quad operations");
    CHECK((v = val(r, n, "DM_VK_CS_WARM")) && !strcmp(v, "1"), "Turnip: the compute warm-up");
    CHECK(!val(r, n, "DM_VK_MESH") && !val(r, n, "DM_VK_GS_FILL") && !val(r, n, "DM_VK_ONE_LANE") && !val(r, n, "DM_VK_PREWARM") && !val(r, n, "DM_VK_DYN_FILTER") && !val(r, n, "DM_VK_SUBGROUP_PIN"),   // DM_VK_SUBGROUP_PIN
          "Turnip: no Qualcomm rule");
    CHECK(!val(r, n, "DM_VK_DEPTH_ONLY_BLEND"), "Turnip: draws that write no colour drawn as asked");   // DM_VK_DEPTH_ONLY_BLEND
    CHECK((v = val(r, n, "DM_VK_PUSH_DELTA")) && !strcmp(v, "1"), "Turnip: partial pushes");   // #503
    CHECK(!val(r, n, "DM_VK_PUSH_DESC"), "Turnip: push descriptors stay on with the profile's push_desc_qcom_old off");
    CHECK(!val(r, n, "DM_VK_DESC_LOCK"), "Turnip: descriptor writes not serialized");   // DM_VK_DESC_LOCK
    CHECK(n == 10, "Turnip: 10 rules, got %d", n);   // 10 (DM_VK_PRESENT_QUEUE, DM_VK_QUAD_SHFL, DM_VK_CS_WARM, DM_VK_PUSH_DELTA)

    // Qualcomm's driver (512.800 or later), mesh draws through compute, profile with every key
    n = vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_QCOM, .d = &qn, .mesh_ext = 1, .memu = 1, .vin_dyn_ext = 1, .prof_one_lane = 2, .prof_prepass_cut = 3, .prof_push_desc_off = 1}, r, 16);   // PEANUTS: push_desc_qcom_old
    CHECK((v = val(r, n, "DM_VK_MESH")) && !strcmp(v, "0"), "Qualcomm: mesh extension off");
    CHECK((v = val(r, n, "DM_VK_GS_FILL")) && !strcmp(v, "1"), "Qualcomm: GS fill");
    CHECK(!val(r, n, "DM_VK_DEPTH_ONLY_BLEND"), "Qualcomm 512.800 or later: draws that write no colour drawn as asked");   // DM_VK_DEPTH_ONLY_BLEND before 512.800 only
    CHECK((v = val(r, n, "DM_VK_ONE_LANE")) && !strcmp(v, "1"), "Qualcomm: profile's one-lane shaders");
    CHECK(!val(r, n, "DM_VK_MESH_PREPASS_SKIP"), "Qualcomm through compute: the prepass cut does not apply");
    CHECK(!val(r, n, "DM_VK_PUSH_DESC"), "Qualcomm 512.800+: push descriptors stay on with the profile's push_desc_qcom_old off");
    CHECK(!val(r, n, "DM_VK_DESC_LOCK"), "Qualcomm 512.800+: descriptor writes not serialized");   // DM_VK_DESC_LOCK
    CHECK(!val(r, n, "DM_VK_PREWARM") && !val(r, n, "DM_VK_VIN_DYN") && !val(r, n, "DM_VK_DYN_FILTER") && !val(r, n, "DM_VK_PSO_SLOTS") && !val(r, n, "DM_VK_CS_WARM") && !val(r, n, "DM_VK_QUAD_SHFL"), "Qualcomm 512.800+: no old-driver or Turnip rule");   // DM_VK_DYN_FILTER, DM_VK_CS_WARM, DM_VK_QUAD_SHFL
    // ... with its mesh shaders (DM_VK_MESH=1): the prepass cut is on
    n = vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_QCOM, .d = &qn, .mesh_ext = 1, .prof_prepass_cut = 3}, r, 16);
    CHECK((v = val(r, n, "DM_VK_MESH_PREPASS_SKIP")) && !strcmp(v, "1"), "Qualcomm with mesh shaders: prepass cut");
    // ... a profile without those keys and a device without the mesh extension: GS fill and partial pushes (PEANUTS: #503)
    n = vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_QCOM, .d = &qn, .memu = 1}, r, 16);
    CHECK(n == 2 && val(r, n, "DM_VK_GS_FILL") && (v = val(r, n, "DM_VK_PUSH_DELTA")) && !strcmp(v, "1"), "Qualcomm 512.800+, no mesh extension, empty profile: GS fill and push delta only (%d)", n);   // PEANUTS: #503, DM_VK_IMG_DECL, DM_VK_VIN_SCALED_CVT
    CHECK(!val(r, n, "DM_VK_SUBGROUP_PIN") && !val(r, n, "DM_VK_IMG_DECL") && !val(r, n, "DM_VK_VIN_SCALED_CVT"), "Qualcomm 512.800+: subgroup pin, img_decl on, scaled probe clean");   // PEANUTS
    n = vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_QCOM, .d = &qn, .memu = 1, .scaled_missing = 6}, r, 16);
    CHECK(n == 3 && (v = val(r, n, "DM_VK_VIN_SCALED_CVT")) && !strcmp(v, "1") && strstr(r[n - 1].why, "VERTEX_BUFFER"), "Qualcomm 512.800+ with missing scaled formats: converts in vertex shader");

    // Qualcomm before 512.800: prewarm off, vertex input in the pipeline (only where the device has the dynamic state)
    n = vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_QCOM, .d = &qo, .vin_dyn_ext = 1, .memu = 1}, r, 16);
    CHECK((v = val(r, n, "DM_VK_PREWARM")) && !strcmp(v, "0"), "old Qualcomm: no prewarm");
    CHECK((v = val(r, n, "DM_VK_VIN_DYN")) && !strcmp(v, "0"), "old Qualcomm: vertex input dynamic state off");
    CHECK((v = val(r, n, "DM_VK_DYN_FILTER")) && !strcmp(v, "0"), "old Qualcomm: dynamic state filter off");   // PEANUTS(upstream-candidate)
    CHECK((v = val(r, n, "DM_VK_DEPTH_ONLY_BLEND")) && !strcmp(v, "1"), "old Qualcomm: draws that write no colour blend their targets");   // PEANUTS
    CHECK((v = val(r, n, "DM_VK_DESC_LOCK")) && !strcmp(v, "1"), "old Qualcomm: descriptor writes one thread at a time, whatever the profile");   // PEANUTS: DM_VK_DESC_LOCK
    CHECK((v = val(r, n, "DM_VK_SUBGROUP_PIN")) && !strcmp(v, "0"), "old Qualcomm: subgroup sizes not pinned (libllvm-qgl crashes on pinned compute shaders before 512.800)");   // PEANUTS
    n = vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_QCOM, .d = &qo, .memu = 1}, r, 16);
    CHECK(!val(r, n, "DM_VK_VIN_DYN"), "old Qualcomm without the extension: nothing to turn off");
    // push descriptors off for layouts only with the profile's push_desc_qcom_old off (#888); a profile without it keeps them on, as before the switch
    CHECK(!val(r, n, "DM_VK_PUSH_DESC"), "old Qualcomm, profile without push_desc_qcom_old: push descriptors stay on");
    CHECK(n == 9 && (v = val(r, n, "DM_VK_DEPTH_ONLY_BLEND")) && !strcmp(v, "1") && val(r, n, "DM_VK_DESC_LOCK"), "old Qualcomm, empty profile: 9 rules with the depth-only blend and the descriptor lock, got %d", n);   // DM_VK_DEPTH_ONLY_BLEND, DM_VK_DESC_LOCK (prewarm, dynamic filter, depth-only blend, descriptor lock, GS fill, declared image formats off, scaled vertex formats converted, no subgroup pinning, push delta)
    int n0 = n;
    n = vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_QCOM, .d = &qo, .memu = 1, .prof_push_desc_off = 1}, r, 16);
    CHECK((v = val(r, n, "DM_VK_PUSH_DESC")) && !strcmp(v, "0") && n == n0 + 1, "old Qualcomm, push_desc_qcom_old off: push descriptors off for layouts (%d rules, %d without)", n, n0);
    CHECK(n == 10 && val(r, n, "DM_VK_DEPTH_ONLY_BLEND") && val(r, n, "DM_VK_DESC_LOCK"), "old Qualcomm, push_desc_qcom_old off: the depth-only blend and the descriptor lock as well, 10 rules, got %d", n);   // DM_VK_DEPTH_ONLY_BLEND does not depend on the key
    vka_auto_line(b0, sizeof b0, &r[n - 1], VKA_DRV_QCOM, "");
    CHECK(!strcmp(b0, "[auto] DM_VK_PUSH_DESC=0 because driver_id=8 (?), driver version before 512.800, the profile's push_desc_qcom_old off"), "push_desc line: %s", b0);

    // PEANUTS begin: which versions are "Qualcomm before 512.800" is the HAL's (crates/rt-gpu-hal defaults_tests.rs qcom_driver_age_boundaries); the version as written:
    vka_qcom_version(0x802fa029u, b0, sizeof b0);
    CHECK(!strcmp(b0, "512.762.41"), "version as written: %s", b0);
    n = vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_QCOM, .d = &qo, .memu = 1}, r, 16);
    for (int i = 0; i < n; i++) if (!strcmp(r[i].key, "DM_VK_DESC_LOCK")) vka_auto_line(b0, sizeof b0, &r[i], VKA_DRV_QCOM, "Qualcomm Technologies Inc. Adreno Vulkan Driver");
    CHECK(!strcmp(b0, "[auto] DM_VK_DESC_LOCK=1 because driver_id=8 (Qualcomm Technologies Inc. Adreno Vulkan Driver), driver version before 512.800"), "descriptor lock line: %s", b0);
    n = vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_QCOM, .d = &qn, .memu = 1}, r, 16);
    CHECK(!val(r, n, "DM_VK_DESC_LOCK"), "512.863: no descriptor lock");

    // Another driver (Mali, 9): nothing; the cap on the output is kept
    CHECK(vka_auto_rules(&(vka_auto_in){.driver_id = 9, .d = &other, .mesh_ext = 1, .vin_dyn_ext = 1, .prof_one_lane = 1, .prof_prepass_cut = 1, .prof_push_desc_off = 1}, r, 16) == 0, "other driver: no rule");   // PEANUTS: push_desc_qcom_old
    CHECK(vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_TURNIP, .d = &tu}, r, 2) == 2, "at most max rules");
    CHECK(vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_TURNIP}, r, 16) == 0, "no HAL defaults: no rule");

    // The line
    char b[256];
    n = vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_TURNIP, .d = &tu}, r, 16);
    vka_auto_line(b, sizeof b, &r[0], VKA_DRV_TURNIP, "turnip Mesa driver");
    CHECK(!strcmp(b, "[auto] DM_VK_PSO_SLOTS=1 because driver_id=18 (turnip Mesa driver)"), "line: %s", b);
    n = vka_auto_rules(&(vka_auto_in){.driver_id = VKA_DRV_QCOM, .d = &qo, .memu = 1}, r, 16);
    vka_auto_line(b, sizeof b, &r[0], VKA_DRV_QCOM, "");
    CHECK(!strcmp(b, "[auto] DM_VK_PREWARM=0 because driver_id=8 (?), driver version before 512.800"), "line with a reason, no name: %s", b);

    printf("t_android_auto: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
