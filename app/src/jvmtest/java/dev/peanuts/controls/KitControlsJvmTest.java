// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.controls;

import dev.peanuts.controls.KitControlsModel.ApplyMode;
import dev.peanuts.controls.KitControlsModel.Bind;
import dev.peanuts.controls.KitControlsModel.ChoiceOption;
import dev.peanuts.controls.KitControlsModel.Control;
import dev.peanuts.controls.KitControlsModel.DeviceFacts;
import dev.peanuts.controls.KitControlsModel.DeviceRule;
import dev.peanuts.controls.KitControlsModel.DeviceTier;
import dev.peanuts.controls.KitControlsModel.GpuBackend;
import dev.peanuts.controls.KitControlsModel.Group;
import dev.peanuts.controls.KitControlsModel.Kind;
import dev.peanuts.controls.KitControlsModel.KitParamEncoding;
import dev.peanuts.controls.KitControlsModel.PresetOption;
import dev.peanuts.controls.KitControlsModel.ResolvedControl;
import dev.peanuts.controls.KitControlsModel.ResolvedState;
import dev.peanuts.controls.KitControlsModel.RulePredicate;
import dev.peanuts.controls.KitControlsModel.SliderFormat;
import dev.peanuts.controls.KitControlsModel.Source;
import dev.peanuts.controls.KitControlsModel.Value;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** Pure-JVM unit tests for {@link KitControlsModel}. */
public final class KitControlsJvmTest {
    private static int passed;

    private static void check(boolean cond, String msg) {
        if (!cond) throw new AssertionError("FAIL: " + msg);
    }

    private static void expectThrows(Runnable r, String needle) {
        try {
            r.run();
        } catch (RuntimeException e) {
            if (e.getMessage() != null && e.getMessage().contains(needle)) return;
            throw new AssertionError("expected error containing '" + needle + "', got: " + e.getMessage());
        }
        throw new AssertionError("expected exception containing '" + needle + "'");
    }

    private static Map<String, Value> mapOf(Object... kv) {
        Map<String, Value> m = new LinkedHashMap<>();
        for (int i = 0; i < kv.length; i += 2) {
            m.put((String) kv[i], (Value) kv[i + 1]);
        }
        return m;
    }

    private static List<Control> pilotControls() {
        Map<String, Long> aoMap = new LinkedHashMap<>();
        aoMap.put("off", 0L);
        aoMap.put("balanced", 1L);
        aoMap.put("high", 2L);

        Control foliage = new Control.Builder("foliage_full", Kind.TOGGLE, "Full vegetation")
            .description("Draws full grass and foliage density.")
            .group(Group.PERFORMANCE)
            .defaultValue(Value.ofBool(true))
            .toggleLabels("Reduced", "Full")
            .bind(Bind.liveKey("DM_VK_VEGETATION"))
            .order(10)
            .build();

        Control resPct = new Control.Builder("res_pct", Kind.SLIDER, "Resolution floor")
            .group(Group.PICTURE)
            .sliderInt(50, 100, 5)
            .defaultValue(Value.ofInt(100))
            .unit("%")
            .format(SliderFormat.PERCENT)
            .bind(Bind.kitParam(2, KitParamEncoding.U32, null))
            .order(20)
            .build();

        Control shadowBias = new Control.Builder("shadow_bias", Kind.SLIDER, "Shadow bias")
            .group(Group.PICTURE)
            .sliderFloat(0.0, 2.0, 0.25)
            .defaultValue(Value.ofFloat(1.0))
            .unit("x")
            .bind(Bind.kitParam(0, KitParamEncoding.F32, null))
            .order(30)
            .build();

        Control ao = new Control.Builder("ao_quality", Kind.CHOICE, "Ambient occlusion")
            .group(Group.PERFORMANCE)
            .defaultValue(Value.ofStr("balanced"))
            .addChoice(new ChoiceOption(Value.ofStr("off"), "Off", null))
            .addChoice(new ChoiceOption(Value.ofStr("balanced"), "Balanced", null))
            .addChoice(new ChoiceOption(Value.ofStr("high"), "High", null))
            .bind(Bind.kitParam(1, KitParamEncoding.ENUM_U32, aoMap))
            .order(40)
            .build();

        Control fps = new Control.Builder("fps_target", Kind.CHOICE, "Frame rate")
            .group(Group.PERFORMANCE)
            .apply(ApplyMode.RESTART)
            .defaultValue(Value.ofStr("30"))
            .addChoice(new ChoiceOption(Value.ofStr("20"), "20 fps", null))
            .addChoice(new ChoiceOption(Value.ofStr("30"), "30 fps", null))
            .addChoice(new ChoiceOption(Value.ofStr("60"), "60 fps", null))
            .bind(Bind.policy("pacing.fps_limit"))
            .order(5)
            .build();

        Control wide = new Control.Builder("wide_aspect", Kind.TOGGLE, "Widescreen")
            .group(Group.PICTURE)
            .apply(ApplyMode.RESTART)
            .defaultValue(Value.ofBool(false))
            .bind(Bind.patchOption("oot_wide", "v1"))
            .build();

        Control hud = new Control.Builder("hud_density", Kind.CHOICE, "Companion density")
            .group(Group.GAME)
            .defaultValue(Value.ofStr("normal"))
            .addChoice(new ChoiceOption(Value.ofStr("compact"), "Compact", null))
            .addChoice(new ChoiceOption(Value.ofStr("normal"), "Normal", null))
            .bind(Bind.companionFlag("hud.density", "@kit"))
            .build();

        Control preset = new Control.Builder("perf_mode", Kind.PRESET, "Tuning preset")
            .group(Group.PERFORMANCE)
            .defaultValue(Value.ofStr("balanced"))
            .addPreset(new PresetOption("battery", "Battery", null, mapOf(
                "foliage_full", Value.ofBool(false),
                "ao_quality", Value.ofStr("off"),
                "res_pct", Value.ofInt(75)
            )))
            .addPreset(new PresetOption("balanced", "Balanced", null, mapOf(
                "foliage_full", Value.ofBool(true),
                "ao_quality", Value.ofStr("balanced"),
                "res_pct", Value.ofInt(100)
            )))
            .order(0)
            .build();

        return Arrays.asList(foliage, resPct, shadowBias, ao, fps, wide, hud, preset);
    }

    private static List<DeviceRule> pilotRules() {
        DeviceRule lowMem = new DeviceRule(
            "low_mem_safe",
            new RulePredicate.Builder().tiers(DeviceTier.LOW_MEM.code).build(),
            "system",
            mapOf("fps_target", Value.ofStr("20"), "ao_quality", Value.ofStr("off"), "foliage_full", Value.ofBool(false)),
            "Keep headroom on low memory phones."
        );
        DeviceRule a7xx = new DeviceRule(
            "adreno_7xx_turnip",
            new RulePredicate.Builder()
                .backends(GpuBackend.TURNIP_ADRENO.code)
                .gpuVendor(0x5143)
                .gpuDeviceMask("0x43000000/0xff000000")
                .ramGbRange(8, null)
                .vkApiMin((1L << 22) | (3L << 12))
                .requireFeature("dynamic_rendering")
                .build(),
            "official_turnip",
            mapOf("fps_target", Value.ofStr("60"), "ao_quality", Value.ofStr("balanced")),
            "Verified baseline for Adreno 7xx."
        );
        return Arrays.asList(lowMem, a7xx);
    }

    private static void testPrecedenceAndDeviceRules() {
        KitControlsModel m = new KitControlsModel(pilotControls(), pilotRules(), 0);
        DeviceFacts a740 = new DeviceFacts(
            GpuBackend.TURNIP_ADRENO.code,
            DeviceTier.HIGH_END.code,
            true,
            0x5143,
            0x43050a01L,
            18,
            24,
            (1L << 22) | (3L << 12),
            12,
            120,
            34,
            KitControlsModel.FEATURE_DYNAMIC_RENDERING
        );

        Map<String, String> env = Collections.singletonMap("DM_VK_VEGETATION", "0");
        ResolvedState st = m.resolve(a740, null, null, env);
        check("official_turnip".equals(st.recommendDriver), "official turnip rec");
        check(st.matchedRuleIds.equals(Collections.singletonList("adreno_7xx_turnip")), "matched rule");
        check(st.get("fps_target").source == Source.DEVICE_RULE, "fps device rule");
        check("60".equals(st.get("fps_target").effectiveValue.asString()), "fps 60");
        check(st.get("fps_target").restartRequired, "fps restart");
        check(st.get("res_pct").source == Source.KIT_DEFAULT, "res kit default");
        check(st.get("foliage_full").source == Source.ENV_LOCKED, "env locked");
        check(KitControlsModel.ENV_LOCKED_REASON.equals(st.get("foliage_full").lockedReason), "env note");
        check(m.userOverrides().isEmpty(), "device rules must never write overrides");

        // Unknown facts match only unconditional rules.
        ResolvedState unk = m.resolve(DeviceFacts.unknown(), null, null, null);
        check(unk.matchedRuleIds.isEmpty(), "unknown facts match none");
        check(unk.recommendDriver == null, "unknown recommend driver null");

        // Quick menu includes live controls by default and excludes restart controls.
        List<ResolvedControl> qm = st.quickMenuControls();
        check(qm.stream().noneMatch(r -> r.control.id.equals("fps_target")), "restart not in quick menu");
        check(qm.stream().anyMatch(r -> r.control.id.equals("res_pct")), "live slider in quick menu");

        // Tier 2 ignores recommend_driver.
        KitControlsModel m2 = new KitControlsModel(pilotControls(), pilotRules(), 2);
        ResolvedState st2 = m2.resolve(a740, null, null, null);
        check(st2.recommendDriver == null, "tier 2 ignores recommend_driver");
        check("60".equals(st2.get("fps_target").effectiveValue.asString()), "tier 2 keeps set values");
        passed++;
    }

    private static void testPresetsDirtyAndReset() {
        KitControlsModel m = new KitControlsModel(pilotControls(), pilotRules(), 0);
        DeviceFacts a740 = new DeviceFacts(
            GpuBackend.TURNIP_ADRENO.code,
            DeviceTier.HIGH_END.code,
            false,
            0x5143,
            0x43050a01L,
            18,
            24,
            (1L << 22) | (3L << 12),
            12,
            120,
            34,
            KitControlsModel.FEATURE_DYNAMIC_RENDERING
        );

        check(!m.isDirty(), "initially clean");
        m.applyPreset("perf_mode", "battery");
        check(m.isDirty(), "dirty after preset");
        ResolvedState st = m.resolve(a740, null, null, null);
        check("battery".equals(m.presetDisplayValue("perf_mode", st)), "preset matches battery");
        check(st.get("ao_quality").isModified(), "ao modified");
        check(st.get("ao_quality").changedFromRecommended, "ao changed from rec");

        // Tweaking one member switches preset display to Custom.
        m.setOverride("res_pct", Value.ofInt(80));
        ResolvedState st2 = m.resolve(a740, null, null, null);
        check(KitControlsModel.PRESET_CUSTOM.equals(m.presetDisplayValue("perf_mode", st2)), "preset flips to Custom");

        // Reset single control.
        check(m.resetControl("res_pct"), "reset res_pct");
        check(!m.userOverrides().containsKey("res_pct"), "res_pct removed");

        // Reset all to recommended clears only recommended controls (ao_quality), leaves unrelated (foliage_full, wide_aspect).
        m.setOverride("wide_aspect", Value.ofBool(true));
        ResolvedState st3 = m.resolve(a740, null, null, null);
        int cleared = m.resetAllToRecommended(st3);
        check(cleared == 1, "expected 1 cleared, got " + cleared);
        check(m.userOverrides().containsKey("foliage_full"), "unrecommended override preserved");
        check(m.userOverrides().containsKey("wide_aspect"), "unrelated override preserved");
        check(!m.userOverrides().containsKey("ao_quality"), "recommended override cleared");
        passed++;
    }

    private static void testPersistenceAndChoiceReordering() {
        KitControlsModel m = new KitControlsModel(pilotControls(), pilotRules(), 0);
        m.setOverride("foliage_full", Value.ofBool(false));
        m.setOverride("res_pct", Value.ofInt(85));
        m.setOverride("shadow_bias", Value.ofFloat(1.25));
        m.setOverride("ao_quality", Value.ofStr("high"));

        String json = m.overridesToJson();
        check(json.equals("{\"ao_quality\":\"high\",\"foliage_full\":false,\"res_pct\":85,\"shadow_bias\":1.25}"), "json: " + json);

        // Reordered choice options still resolve by canonical value.
        List<Control> reordered = new ArrayList<>(pilotControls());
        for (int i = 0; i < reordered.size(); i++) {
            if (reordered.get(i).id.equals("ao_quality")) {
                Map<String, Long> aoMap = new LinkedHashMap<>();
                aoMap.put("high", 2L);
                aoMap.put("balanced", 1L);
                aoMap.put("off", 0L);
                reordered.set(i, new Control.Builder("ao_quality", Kind.CHOICE, "Ambient occlusion")
                    .group(Group.PERFORMANCE)
                    .defaultValue(Value.ofStr("balanced"))
                    .addChoice(new ChoiceOption(Value.ofStr("high"), "High", null))
                    .addChoice(new ChoiceOption(Value.ofStr("off"), "Off", null))
                    .addChoice(new ChoiceOption(Value.ofStr("balanced"), "Balanced", null))
                    .bind(Bind.kitParam(1, KitParamEncoding.ENUM_U32, aoMap))
                    .build());
            }
        }
        KitControlsModel m2 = new KitControlsModel(reordered, pilotRules(), 0);
        m2.loadOverridesJson(json);
        check(!m2.isDirty(), "loaded overrides start clean");
        check("high".equals(m2.userOverrides().get("ao_quality").asString()), "canonical choice preserved");
        check(m2.userOverrides().get("res_pct").asLong() == 85, "int preserved");
        check(m2.userOverrides().get("shadow_bias").asDouble() == 1.25, "float preserved");

        String kv = m2.overridesToKeyValue();
        KitControlsModel m3 = new KitControlsModel(reordered, pilotRules(), 0);
        m3.loadOverridesKeyValue(kv);
        check(m3.overridesToJson().equals(json), "kv roundtrip matches json");
        passed++;
    }

    private static void testValidationRejectsInvalidDefinitions() {
        // Forbidden live key.
        expectThrows(() -> new KitControlsModel(Collections.singletonList(
            new Control.Builder("bad_key", Kind.TOGGLE, "Bad")
                .defaultValue(Value.ofBool(false))
                .bind(Bind.liveKey("DM_VK_TEST_HANG"))
                .build()
        ), Collections.emptyList(), 0), "disallowed_live_key");

        // Forbidden policy.
        expectThrows(() -> new KitControlsModel(Collections.singletonList(
            new Control.Builder("bad_pol", Kind.TOGGLE, "Bad")
                .apply(ApplyMode.RESTART)
                .defaultValue(Value.ofBool(false))
                .bind(Bind.policy("memory.app_pool"))
                .build()
        ), Collections.emptyList(), 0), "disallowed_policy");

        // Apply mismatch.
        expectThrows(() -> new KitControlsModel(Collections.singletonList(
            new Control.Builder("bad_apply", Kind.TOGGLE, "Bad")
                .apply(ApplyMode.LIVE)
                .defaultValue(Value.ofBool(false))
                .bind(Bind.policy("pacing.fps_hold"))
                .build()
        ), Collections.emptyList(), 0), "invalid_apply_mode");

        // Duplicate kit_param slot.
        expectThrows(() -> new KitControlsModel(Arrays.asList(
            new Control.Builder("s1", Kind.TOGGLE, "S1")
                .defaultValue(Value.ofBool(false))
                .bind(Bind.kitParam(3, KitParamEncoding.BOOL, null))
                .build(),
            new Control.Builder("s2", Kind.TOGGLE, "S2")
                .defaultValue(Value.ofBool(false))
                .bind(Bind.kitParam(3, KitParamEncoding.BOOL, null))
                .build()
        ), Collections.emptyList(), 0), "duplicate_kit_param_slot");

        // Incompatible kit_param encoding.
        expectThrows(() -> new KitControlsModel(Collections.singletonList(
            new Control.Builder("bad_enc", Kind.TOGGLE, "Bad")
                .defaultValue(Value.ofBool(false))
                .bind(Bind.kitParam(0, KitParamEncoding.F32, null))
                .build()
        ), Collections.emptyList(), 0), "invalid_kit_param_encoding");

        // Unaligned slider default.
        expectThrows(() -> new KitControlsModel(Collections.singletonList(
            new Control.Builder("bad_sl", Kind.SLIDER, "Bad")
                .sliderInt(0, 10, 2)
                .defaultValue(Value.ofInt(3))
                .bind(Bind.kitParam(0, KitParamEncoding.U32, null))
                .build()
        ), Collections.emptyList(), 0), "default_out_of_range");

        // Nested preset.
        expectThrows(() -> new KitControlsModel(Arrays.asList(
            new Control.Builder("p1", Kind.PRESET, "P1")
                .defaultValue(Value.ofStr("a"))
                .addPreset(new PresetOption("a", "A", null, mapOf("p2", Value.ofStr("x"))))
                .addPreset(new PresetOption("b", "B", null, mapOf("p2", Value.ofStr("y"))))
                .build(),
            new Control.Builder("p2", Kind.PRESET, "P2")
                .defaultValue(Value.ofStr("x"))
                .addPreset(new PresetOption("x", "X", null, mapOf("t", Value.ofBool(true))))
                .addPreset(new PresetOption("y", "Y", null, mapOf("t", Value.ofBool(false))))
                .build(),
            new Control.Builder("t", Kind.TOGGLE, "T")
                .defaultValue(Value.ofBool(false))
                .bind(Bind.liveKey("DM_RUMBLE"))
                .build()
        ), Collections.emptyList(), 0), "invalid_preset_target");

        // Tier 1 denies official_turnip.
        expectThrows(() -> new KitControlsModel(pilotControls(), pilotRules(), 1), "trust_tier_denied");

        // Bad gpu_device_mask.
        expectThrows(() -> new KitControlsModel(pilotControls(), Collections.singletonList(
            new DeviceRule(
                "bad_mask",
                new RulePredicate.Builder().gpuDeviceMask("0x43050000/0xff000000").build(),
                null,
                Collections.emptyMap(),
                null
            )
        ), 0), "invalid_device_mask");

        // Too many controls (33).
        List<Control> many = new ArrayList<>();
        for (int i = 0; i <= KitControlsModel.MAX_KIT_CONTROLS; i++) {
            many.add(new Control.Builder("c_" + i, Kind.TOGGLE, "C " + i)
                .defaultValue(Value.ofBool(false))
                .bind(Bind.liveKey("DM_RUMBLE"))
                .build());
        }
        expectThrows(() -> new KitControlsModel(many, Collections.emptyList(), 0), "too_many_controls");

        // Reserved ID.
        expectThrows(() -> new KitControlsModel(Collections.singletonList(
            new Control.Builder("custom", Kind.TOGGLE, "Custom")
                .defaultValue(Value.ofBool(false))
                .bind(Bind.liveKey("DM_RUMBLE"))
                .build()
        ), Collections.emptyList(), 0), "invalid_control_id");

        // Bad slider step alignment via setOverride.
        KitControlsModel m = new KitControlsModel(pilotControls(), pilotRules(), 0);
        expectThrows(() -> m.setOverride("res_pct", Value.ofInt(83)), "default_out_of_range");
        passed++;
    }

    private static void testAtomicPresetValidationParityAndSerializationSafety() {
        // Atomic applyPreset: if second member is readOnly, first member must NOT be written and dirty stays false.
        Control a = new Control.Builder("ctrl_a", Kind.TOGGLE, "A")
            .defaultValue(Value.ofBool(false))
            .bind(Bind.liveKey("DM_RUMBLE"))
            .build();
        Control b = new Control.Builder("ctrl_b", Kind.TOGGLE, "B")
            .defaultValue(Value.ofBool(false))
            .bind(Bind.liveKey("DM_MOTION"))
            .readOnly("locked")
            .build();
        Control p = new Control.Builder("p_atomic", Kind.PRESET, "Atomic")
            .defaultValue(Value.ofStr("off"))
            .addPreset(new PresetOption("off", "Off", null, mapOf("ctrl_a", Value.ofBool(false))))
            .addPreset(new PresetOption("both", "Both", null, mapOf("ctrl_a", Value.ofBool(true), "ctrl_b", Value.ofBool(true))))
            .build();
        KitControlsModel atomic = new KitControlsModel(Arrays.asList(a, b, p), Collections.emptyList(), 0);
        expectThrows(() -> atomic.applyPreset("p_atomic", "both"), "read-only");
        check(!atomic.isDirty(), "atomic applyPreset must leave dirty false on failure");
        check(atomic.userOverrides().isEmpty(), "atomic applyPreset must leave overrides empty on failure");

        // Inverted driver_version range rejected.
        expectThrows(() -> new KitControlsModel(pilotControls(), Collections.singletonList(
            new DeviceRule("inv_drv", new RulePredicate.Builder().driverVersionRange(20L, 10L).build(), null, Collections.emptyMap(), null)
        ), 0), "invalid_rule_range");

        // Empty backends / driverIds / tiers rejected.
        expectThrows(() -> new KitControlsModel(pilotControls(), Collections.singletonList(
            new DeviceRule("empty_be", new RulePredicate.Builder().backends().build(), null, Collections.emptyMap(), null)
        ), 0), "invalid_rule_predicate");
        expectThrows(() -> new KitControlsModel(pilotControls(), Collections.singletonList(
            new DeviceRule("empty_drv", new RulePredicate.Builder().driverIds().build(), null, Collections.emptyMap(), null)
        ), 0), "invalid_rule_predicate");
        expectThrows(() -> new KitControlsModel(pilotControls(), Collections.singletonList(
            new DeviceRule("empty_tier", new RulePredicate.Builder().tiers().build(), null, Collections.emptyMap(), null)
        ), 0), "invalid_rule_predicate");

        // Unknown capability rejected.
        expectThrows(() -> new KitControlsModel(Collections.singletonList(
            new Control.Builder("bad_cap", Kind.TOGGLE, "Cap")
                .capability("not_a_real_cap")
                .defaultValue(Value.ofBool(false))
                .bind(Bind.liveKey("DM_RUMBLE"))
                .build()
        ), Collections.emptyList(), 0), "missing_capability");

        // Option description > MAX_DESC_BYTES rejected.
        StringBuilder longDesc = new StringBuilder();
        for (int i = 0; i < KitControlsModel.MAX_DESC_BYTES + 1; i++) longDesc.append('d');
        expectThrows(() -> new KitControlsModel(Collections.singletonList(
            new Control.Builder("ch_desc", Kind.CHOICE, "Choice")
                .defaultValue(Value.ofStr("a"))
                .addChoice(new ChoiceOption(Value.ofStr("a"), "A", longDesc.toString()))
                .addChoice(new ChoiceOption(Value.ofStr("b"), "B", null))
                .bind(Bind.liveKey("DM_OPMODE"))
                .build()
        ), Collections.emptyList(), 0), "note_too_long");

        // FlatJson rejects raw control char (incl. NUL), signed unicode escapes, and oversized payloads.
        KitControlsModel m = new KitControlsModel(pilotControls(), pilotRules(), 0);
        expectThrows(() -> m.loadOverridesJson("{\"ao_quality\":\"hi\u0000gh\"}"), "control char");
        expectThrows(() -> m.loadOverridesJson("{\"ao_quality\":\"hi\ng\"}"), "control char");
        expectThrows(() -> m.loadOverridesJson("{\"ao_quality\":\"\\u+041\"}"), "bad \\u hex");
        expectThrows(() -> m.loadOverridesJson("{\"ao_quality\":\"\\u-041\"}"), "bad \\u hex");
        // Valid escaped newline in JSON is accepted (not a raw control char) and ignored if not a valid option.
        m.loadOverridesJson("{\"ao_quality\":\"hi\\n\"}");
        check(m.userOverrides().isEmpty(), "invalid option value ignored");
        StringBuilder huge = new StringBuilder(KitControlsModel.MAX_PERSIST_BYTES + 16);
        huge.append("{\"ao_quality\":\"");
        for (int i = 0; i < KitControlsModel.MAX_PERSIST_BYTES + 1; i++) huge.append('x');
        huge.append("\"}");
        expectThrows(() -> m.loadOverridesJson(huge.toString()), "size limit");

        // loadOverridesKeyValue rejects duplicate keys and handles escaped strings.
        expectThrows(() -> m.loadOverridesKeyValue("ao_quality=s:off\nao_quality=s:high\n"), "duplicate key");
        passed++;
    }

    public static void main(String[] args) {
        testPrecedenceAndDeviceRules();
        testPresetsDirtyAndReset();
        testPersistenceAndChoiceReordering();
        testValidationRejectsInvalidDefinitions();
        testAtomicPresetValidationParityAndSerializationSafety();
        System.out.println("ok " + passed + " tests");
    }
}
