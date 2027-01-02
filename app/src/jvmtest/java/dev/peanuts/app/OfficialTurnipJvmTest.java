// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// OfficialTurnip pure-Java core tests against the real T14 fixture; prints "ok <n>" or exits 1.
package dev.peanuts.app;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.Map;

/** Covers all 14 Official Turnip manifest, selection, env-bucket, and lifecycle state rules. */
public final class OfficialTurnipJvmTest {
    private static int checks;

    private static void check(String what, boolean ok) {
        checks++;
        if (!ok) {
            System.out.println("FAIL: " + what);
            System.exit(1);
        }
    }

    private static void eq(String what, Object got, Object want) {
        checks++;
        if (!String.valueOf(got).equals(String.valueOf(want))) {
            System.out.println("FAIL: " + what + ": got=" + got + " want=" + want);
            System.exit(1);
        }
    }

    private static void fails(String what, Runnable action) {
        checks++;
        try {
            action.run();
        } catch (IllegalArgumentException expected) {
            return;
        }
        System.out.println("FAIL: expected IllegalArgumentException for " + what);
        System.exit(1);
    }

    private static String withUpdatedManifestSum(String sha256Txt, String newManifestJson) {
        String sum = OfficialTurnipManifest.sha256Hex(newManifestJson.getBytes(StandardCharsets.UTF_8));
        return sha256Txt.replaceFirst("(?m)^[0-9a-f]{64}  manifest\\.json$", sum + "  manifest.json");
    }

    public static void main(String[] args) throws Exception {
        if (args.length < 1) {
            System.out.println("usage: OfficialTurnipJvmTest <fixtureDir>");
            System.exit(2);
        }
        Path fixture = Paths.get(args[0]);
        String manifestJson = new String(Files.readAllBytes(fixture.resolve("manifest.json")), StandardCharsets.UTF_8);
        String sha256Txt = new String(Files.readAllBytes(fixture.resolve("SHA256.txt")), StandardCharsets.UTF_8);

        // 1. parses_real_t14_manifest_and_verifies_sha256
        String actualManifestSum = OfficialTurnipManifest.sha256Hex(manifestJson.getBytes(StandardCharsets.UTF_8));
        check("t14 manifest sha256 prefix", actualManifestSum.startsWith("825bd4c4"));
        OfficialTurnipManifest.Manifest t14 = OfficialTurnipManifest.parse(manifestJson, sha256Txt);
        eq("schemaVersion", t14.schemaVersion, 1);
        eq("packageVersion", t14.packageVersion, "T14");
        eq("driver count", t14.drivers.size(), 5);

        // 2. rejects_manifest_sha256_mismatch_and_bad_schema
        fails("manifest sha256 mismatch", () -> OfficialTurnipManifest.parse(manifestJson + " ", sha256Txt));
        String badSchemaJson = manifestJson.replace("\"schemaVersion\": 1", "\"schemaVersion\": 2");
        fails("bad schemaVersion", () -> OfficialTurnipManifest.parse(badSchemaJson, withUpdatedManifestSum(sha256Txt, badSchemaJson)));
        String truncSchemaJson = manifestJson.replace("\"schemaVersion\": 1", "\"schemaVersion\": 4294967297");
        fails("truncated schemaVersion", () -> OfficialTurnipManifest.parse(truncSchemaJson, withUpdatedManifestSum(sha256Txt, truncSchemaJson)));
        String truncContractJson = manifestJson.replaceFirst("\"peanutsContract\": 1", "\"peanutsContract\": 4294967297");
        fails("truncated peanutsContract", () -> OfficialTurnipManifest.parse(truncContractJson, withUpdatedManifestSum(sha256Txt, truncContractJson)));
        String truncMinApiJson = manifestJson.replaceFirst("\"minApi\": 34", "\"minApi\": 4294967296");
        fails("truncated minApi", () -> OfficialTurnipManifest.parse(truncMinApiJson, withUpdatedManifestSum(sha256Txt, truncMinApiJson)));

        // 3. rejects_zip_traversal_oversize_and_entry_hash_mismatch
        String traversalJson = manifestJson.replace("\"file\": \"Peanuts-T14-a6xx.zip\"", "\"file\": \"../evil.zip\"");
        fails("zip traversal", () -> OfficialTurnipManifest.parse(traversalJson, withUpdatedManifestSum(sha256Txt, traversalJson)));
        String colonNameJson = manifestJson.replace("\"file\": \"Peanuts-T14-a6xx.zip\"", "\"file\": \"evil:a.zip\"");
        fails("zip colon char", () -> OfficialTurnipManifest.parse(colonNameJson, withUpdatedManifestSum(sha256Txt, colonNameJson)));
        String ctrlNameJson = manifestJson.replace("\"file\": \"Peanuts-T14-a6xx.zip\"", "\"file\": \"evil\\u0007.zip\"");
        fails("zip control char", () -> OfficialTurnipManifest.parse(ctrlNameJson, withUpdatedManifestSum(sha256Txt, ctrlNameJson)));
        String oversizeJson = manifestJson.replace("\"sizeBytes\": 2669056", "\"sizeBytes\": 100000000");
        fails("zip oversize", () -> OfficialTurnipManifest.parse(oversizeJson, withUpdatedManifestSum(sha256Txt, oversizeJson)));
        String badZipHashJson = manifestJson.replace(
                "8d1fd7d43ac113678ae5dd822b83051cf57251348876a40dc0ee5579137f0029",
                "0000000000000000000000000000000000000000000000000000000000000000");
        fails("entry hash mismatch", () -> OfficialTurnipManifest.parse(badZipHashJson, withUpdatedManifestSum(sha256Txt, badZipHashJson)));

        // 4. eligibility_allows_adreno_6xx_7xx_8xx_blocks_mali_xclipse_powervr_unknown
        Map<String, String> qcomFacts = new LinkedHashMap<>();
        qcomFacts.put("gpu.vendor", "0x5143");
        Map<String, String> maliFacts = new LinkedHashMap<>();
        maliFacts.put("gpu.vendor", "0x13b5");
        check("adreno 650 eligible", OfficialTurnipSelect.isEligible(qcomFacts, "Adreno (TM) 650", 31));
        Map<String, String> decQcomFacts = new LinkedHashMap<>();
        decQcomFacts.put("gpu.vendor", "20803");
        check("decimal 20803 eligible", OfficialTurnipSelect.isEligible(decQcomFacts, "", 33));
        Map<String, String> badVendorFacts = new LinkedHashMap<>();
        badVendorFacts.put("gpu.vendor", "not-a-number");
        check("malformed vendor ineligible", !OfficialTurnipSelect.isEligible(badVendorFacts, "Adreno (TM) 740", 33));
        check("adreno 740 renderer fallback eligible", OfficialTurnipSelect.isEligible(Collections.emptyMap(), "Adreno (TM) 740", 33));
        check("adreno 830 eligible", OfficialTurnipSelect.isEligible(qcomFacts, "Adreno (TM) 830", 35));
        check("api 30 ineligible", !OfficialTurnipSelect.isEligible(qcomFacts, "Adreno (TM) 740", 30));
        check("mali ineligible", !OfficialTurnipSelect.isEligible(maliFacts, "Mali-G710", 34));
        check("xclipse ineligible", !OfficialTurnipSelect.isEligible(Collections.emptyMap(), "Samsung Xclipse 940", 34));
        check("powervr ineligible", !OfficialTurnipSelect.isEligible(Collections.emptyMap(), "PowerVR Rogue", 33));
        check("unknown ineligible", !OfficialTurnipSelect.isEligible(Collections.emptyMap(), "", 34));

        // 5. adreno_740_picks_a7xx_pgo_by_target_not_id
        eq("normalize 740", OfficialTurnipSelect.normalizeChip("Adreno (TM) 740", null), "740");
        eq("normalize 642L", OfficialTurnipSelect.normalizeChip(null, "Adreno 642L"), "642L");
        OfficialTurnipManifest.Entry a740 = OfficialTurnipSelect.pickVariant(t14, "740", 33, Collections.emptySet());
        check("740 found", a740 != null);
        eq("740 id", a740.id, "a7xx-pgo-pgo-use");
        eq("740 target", a740.target, "a7xx-pgo");
        eq("740 pgoMode", a740.pgoMode, "use");

        // 6. adreno_610_and_710_fall_back_to_universal
        eq("610 target", OfficialTurnipSelect.pickVariant(t14, "610", 33, Collections.emptySet()).target, "universal");
        eq("710 target", OfficialTurnipSelect.pickVariant(t14, "710", 33, Collections.emptySet()).target, "universal");

        // 7. adreno_830_picks_gen8_on_api34_and_universal_on_api33
        eq("830 api34", OfficialTurnipSelect.pickVariant(t14, "830", 34, Collections.emptySet()).target, "a8xx-gen8");
        eq("830 api33", OfficialTurnipSelect.pickVariant(t14, "830", 33, Collections.emptySet()).target, "universal");

        // 8. pgo_mode_gen_never_selected
        String genJson = manifestJson.replace("\"pgoMode\": \"use\"", "\"pgoMode\": \"gen\"");
        OfficialTurnipManifest.Manifest genManifest = OfficialTurnipManifest.parse(genJson, withUpdatedManifestSum(sha256Txt, genJson));
        eq("gen skipped to a7xx-opt", OfficialTurnipSelect.pickVariant(genManifest, "740", 33, Collections.emptySet()).target, "a7xx-opt");

        // 9. recommended_env_picks_narrowest_bucket_not_catch_all
        OfficialTurnipManifest.Entry a6xx = OfficialTurnipSelect.pickVariant(t14, "650", 33, Collections.emptySet());
        OfficialTurnipManifest.Entry a8xx = OfficialTurnipSelect.pickVariant(t14, "830", 34, Collections.emptySet());
        eq("650 narrow bucket LDC", OfficialTurnipSelect.resolveEnv(a6xx, "650").get("TU_UBO_SUBVEC4_LDC"), "0");
        eq("830 narrow bucket LDC", OfficialTurnipSelect.resolveEnv(a8xx, "830").get("TU_UBO_SUBVEC4_LDC"), "0");
        eq("618 smallGmem sysmem", OfficialTurnipSelect.resolveEnv(a6xx, "618").get("TU_DEBUG"), "noconform,sysmem");

        // 10. recommended_env_omits_tu_oq_wfi_when_wait_skip_supported
        check("740 omits TU_OQ_WFI", !OfficialTurnipSelect.resolveEnv(a740, "740").containsKey("TU_OQ_WFI"));
        check("650 omits TU_OQ_WFI", !OfficialTurnipSelect.resolveEnv(a6xx, "650").containsKey("TU_OQ_WFI"));
        check("830 omits TU_OQ_WFI", !OfficialTurnipSelect.resolveEnv(a8xx, "830").containsKey("TU_OQ_WFI"));

        // 11. state_demotes_after_two_failures_and_scopes_to_tag_and_target
        OfficialTurnipState state = new OfficialTurnipState();
        state.swapTo("official-turnip-T14-a7xx-pgo", "T14", "a7xx-pgo", "abc");
        check("first failure no demote", !state.markFailure("T14", "a7xx-pgo"));
        check("not demoted yet", !state.isDemoted("T14", "a7xx-pgo"));
        check("second failure demotes", state.markFailure("T14", "a7xx-pgo"));
        check("T14 a7xx-pgo demoted", state.isDemoted("T14", "a7xx-pgo"));
        check("T15 not blocked by T14", !state.isDemoted("T15", "a7xx-pgo"));
        eq("fallback after demote", OfficialTurnipSelect.pickVariant(t14, "740", 33, state.demotedTargetsFor("T14")).target, "a7xx-opt");

        // 12. update_prompt_respects_skip_tag_and_reprompts_on_next_tag
        check("T15 prompts", state.shouldPromptUpdate("T15", ""));
        check("T15 skipped silent", !state.shouldPromptUpdate("T15", "T15"));
        check("T16 reprompts", state.shouldPromptUpdate("T16", "T15"));
        check("same tag silent", !state.shouldPromptUpdate("T14", ""));
        check("older tag silent", !state.shouldPromptUpdate("T13", ""));

        // 13. swap_sets_previous_dir_rollback_restores_without_network
        state.swapTo("official-turnip-T15-a7xx-opt", "T15", "a7xx-opt", "def");
        eq("active after swap", state.activeDir, "official-turnip-T15-a7xx-opt");
        eq("previous after swap", state.previousDir, "official-turnip-T14-a7xx-pgo");
        eq("previousTag after swap", state.previousTag, "T14");
        eq("previousTarget after swap", state.previousTarget, "a7xx-pgo");
        eq("previousSha256 after swap", state.previousSha256, "abc");
        check("rollback succeeds", state.rollback());
        eq("active after rollback", state.activeDir, "official-turnip-T14-a7xx-pgo");
        eq("tag after rollback", state.tag, "T14");
        eq("target after rollback", state.target, "a7xx-pgo");
        eq("sha256 after rollback", state.sha256, "abc");
        eq("previousTarget after rollback", state.previousTarget, "a7xx-opt");
        eq("previousSha256 after rollback", state.previousSha256, "def");

        // 14. gc_blocked_until_clean_launch_and_no_game_process
        check("gc blocked before clean launch", !state.canGcOldDirs(false));
        state.markPending("0100152000022000", 1234L);
        state.markClean();
        check("gc blocked while game alive", !state.canGcOldDirs(true));
        check("gc allowed after clean launch and no game", state.canGcOldDirs(false));

        // 15. stale_pending_reconciled_on_mark_pending_and_reconcile_pending
        OfficialTurnipState crashState = new OfficialTurnipState();
        crashState.swapTo("official-turnip-T14-a7xx-pgo", "T14", "a7xx-pgo", "abc");
        crashState.markPending("0100152000022000", 100L);
        crashState.markPending("0100152000022000", 200L);
        eq("stale pending counted once", crashState.failCounts.get("T14:a7xx-pgo"), 1);
        check("not demoted after one stale pending", !crashState.isDemoted("T14", "a7xx-pgo"));
        check("reconcilePending demotes on second crash", crashState.reconcilePending());
        check("demoted after reconcilePending", crashState.isDemoted("T14", "a7xx-pgo"));
        eq("pendingTag cleared", crashState.pendingTag, "");
        eq("pendingTarget cleared", crashState.pendingTarget, "");
        check("second reconcilePending is no-op", !crashState.reconcilePending());

        // 16. ot06_ui_helpers_sanitize_visibility_and_selection
        String cleanTag = OfficialTurnipSelect.displayTag("T14_a7xx-pgo-use.zip");
        check("displayTag strips underscore", !cleanTag.contains("_"));
        check("displayTag strips pgo", !cleanTag.toLowerCase(java.util.Locale.ROOT).contains("pgo"));
        check("displayTag strips zip", !cleanTag.toLowerCase(java.util.Locale.ROOT).contains(".zip"));
        eq("displayTag keeps version", OfficialTurnipSelect.displayTag("T14"), "T14");
        check("card hidden when ineligible", !OfficialTurnipSelect.showOfficialCard(false, true, true, true));
        check("card hidden when remote checked and no variant", !OfficialTurnipSelect.showOfficialCard(true, true, false, false));
        check("card shown when installed even if no remote variant", OfficialTurnipSelect.showOfficialCard(true, true, false, true));
        check("card shown when eligible before remote check", OfficialTurnipSelect.showOfficialCard(true, false, false, false));
        check("official selection sentinel", OfficialTurnipSelect.isOfficialSelected(":official-turnip"));
        check("bare official-turnip not sentinel", !OfficialTurnipSelect.isOfficialSelected("official-turnip"));
        check("user dir not official sentinel", !OfficialTurnipSelect.isOfficialSelected("official-turnip-T14-a7xx-pgo"));

        // 17. stripped_gpu_name_falls_back_to_gles_renderer
        Map<String, String> strippedQcom = new LinkedHashMap<>();
        strippedQcom.put("gpu.vendor", "0x5143");
        strippedQcom.put("driver.info", "512.805.0");
        String thorRenderer = OfficialTurnipSelect.resolveRenderer(strippedQcom, "Adreno 740");
        check("thor stripped eligible", OfficialTurnipSelect.isEligible(strippedQcom, thorRenderer, 33));
        String thorChip = OfficialTurnipSelect.resolveChip(strippedQcom, "Adreno 740");
        eq("thor stripped chip", thorChip, "740");
        eq("thor stripped picks a7xx-pgo", OfficialTurnipSelect.pickVariant(t14, thorChip, 33, Collections.emptySet()).target, "a7xx-pgo");

        Map<String, String> emptyFacts = Collections.emptyMap();
        check("fresh launch adreno eligible", OfficialTurnipSelect.isEligible(emptyFacts, OfficialTurnipSelect.resolveRenderer(emptyFacts, "Adreno 740"), 33));
        eq("fresh launch adreno chip", OfficialTurnipSelect.resolveChip(emptyFacts, "Adreno 740"), "740");
        check("fresh launch mali ineligible", !OfficialTurnipSelect.isEligible(emptyFacts, OfficialTurnipSelect.resolveRenderer(emptyFacts, "Mali-G57"), 33));
        check("mali facts ineligible", !OfficialTurnipSelect.isEligible(maliFacts, OfficialTurnipSelect.resolveRenderer(maliFacts, "Mali-G57"), 33));
        eq("mali chip null", OfficialTurnipSelect.resolveChip(maliFacts, "Mali-G57"), null);

        Map<String, String> driverInfoAdreno = new LinkedHashMap<>();
        driverInfoAdreno.put("gpu.vendor", "0x5143");
        driverInfoAdreno.put("driver.info", "Qualcomm Technologies Adreno (TM) 740 512.805.0");
        eq("driver.info fallback when gl empty", OfficialTurnipSelect.resolveChip(driverInfoAdreno, ""), "740");

        // JSON state round-trip + bounds check
        OfficialTurnipState rt = OfficialTurnipState.fromJson(state.toJson());
        eq("rt activeDir", rt.activeDir, state.activeDir);
        eq("rt previousDir", rt.previousDir, state.previousDir);
        eq("rt target", rt.target, state.target);
        eq("rt previousTarget", rt.previousTarget, state.previousTarget);
        eq("rt sha256", rt.sha256, state.sha256);
        eq("rt previousSha256", rt.previousSha256, state.previousSha256);
        eq("rt activeCleanLaunches", rt.activeCleanLaunches, state.activeCleanLaunches);
        check("rt demoted preserved", rt.isDemoted("T14", "a7xx-pgo"));
        fails("activeCleanLaunches overflow", () -> OfficialTurnipState.fromJson("{\"activeCleanLaunches\":4294967297}"));

        System.out.println("ok " + checks);
    }
}
