package dev.peanuts.app;

import dev.peanuts.build.PnkStore;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * Pure-JVM tests for generic .pnk performance presets, runtime.toml rule precedence,
 * profile column round-tripping through PnkStore.overlayIndex -> Profile.parse, and
 * ResScale overlay-less performance fallback. Prints "ok" or throws.
 */
public final class PnkPerfPresetsJvmTest {
    private static void check(boolean cond, String msg) {
        if (!cond) throw new AssertionError(msg);
    }

    private static void writeFile(File dir, String rel, String content) throws Exception {
        File f = new File(dir, rel);
        File p = f.getParentFile();
        if (p != null) Files.createDirectories(p.toPath());
        Files.write(f.toPath(), content.getBytes(StandardCharsets.UTF_8));
    }

    public static void main(String[] args) throws Exception {
        testAllowlistAndDriverRulePrecedence();
        testOverlayIndexRoundTripAndMultiActionRecommend();
        testTier2SceneArgAndSecurityGating();
        testResScaleFallback();
        System.out.println("ok");
    }

    private static void testAllowlistAndDriverRulePrecedence() {
        for (String key : Arrays.asList(
                "DM_VK_PUSH_DELTA",
                "DM_VK_TS_GAIN",
                "DM_RES_SCALE",
                "DM_FPS_LIMIT",
                "DM_VK_POOL_BLOCKS",
                "DM_VK_EVENT_WAIT",
                "DM_VK_NDSR_INPUT",
                "DM_VK_PLACE_PART_MB",
                "DM_VK_PRESENT_SGSR",
                "DM_VK_INSTANCE",
                "DM_VK_CUBE_EVERY",
                "DM_VK_VEGETATION",
                "DM_VK_GIDENT",
                "DM_VK_LIGHT_ATLAS_PREFETCH")) {
            check(PnkStore.RUNTIME_LEGACY_ENV_ALLOWLIST.contains(key),
                    "allowlist missing verified key: " + key);
        }
        check(!PnkStore.RUNTIME_LEGACY_ENV_ALLOWLIST.contains("DM_VK_BIND_REUSE"), "a kit must not turn on a switch that makes shadows flicker");

        // Inline when/actions syntax with conflicting stale [legacy_env].
        String tomlInline = ""
                + "format = \"pnk-runtime/1\"\n"
                + "[policies.host]\n"
                + "ram_saver = \"on\"\n"
                + "[legacy_env]\n"
                + "DM_VK_OCCLUSION = \"0\"\n"
                + "DM_VK_PUSH_DELTA = \"0\"\n"
                + "DM_FPS_LIMIT = \"60\"\n"
                + "DM_MEM_FILEBACK = \"0\"\n"
                + "DM_VK_TS_GAIN = \"53\"\n"
                + "DM_VK_POOL_BLOCKS = \"0\"\n"
                + "DM_RES_SCALE = \"0.75\"\n"
                + "DM_SAVE = \"/evil\"\n"
                + "[[driver_rules]]\n"
                + "when = { any = true }\n"
                + "actions = [\n"
                + "  { kind = \"setting\", key = \"res_preset\", value = \"performance\" },\n"
                + "  { kind = \"setting\", key = \"fps_cap\", value = \"30\" },\n"
                + "  { kind = \"setting\", key = \"upscaler\", value = \"sgsr1\" },\n"
                + "  { kind = \"option\", name = \"DM_VK_OCCLUSION\", value = \"on\" },\n"
                + "  { kind = \"option\", name = \"DM_VK_PUSH_DELTA\", value = \"on\" },\n"
                + "  { kind = \"option\", name = \"DM_UNLISTED_EVIL\", value = \"on\" }\n"
                + "]\n"
                + "[[driver_rules]]\n"
                + "when = { driver_id = 18 }\n"
                + "actions = [{ kind = \"option\", name = \"DM_VK_POOL_BLOCKS\", value = \"on\" }]\n"
                + "[[driver_rules]]\n"
                + "when = { any = true, driver_id = 18 }\n"
                + "actions = [{ kind = \"setting\", key = \"fps_cap\", value = \"20\" }]\n";

        List<String> lines = PnkStore.parseRuntimeEnvLines(tomlInline, Collections.emptySet());
        check(lines.contains("DM_VK_OCCLUSION=1"), "driver_rule must override stale DM_VK_OCCLUSION=0: " + lines);
        check(!lines.contains("DM_VK_OCCLUSION=0"), "stale DM_VK_OCCLUSION=0 must not be emitted: " + lines);
        check(lines.contains("DM_VK_PUSH_DELTA=1"), "driver_rule must emit DM_VK_PUSH_DELTA=1: " + lines);
        check(lines.contains("DM_FPS_LIMIT=30"), "driver_rule must override stale DM_FPS_LIMIT=60: " + lines);
        check(!lines.contains("DM_FPS_LIMIT=60"), "stale DM_FPS_LIMIT=60 must not be emitted: " + lines);
        check(!lines.contains("DM_FPS_LIMIT=20"), "conditional rule must not apply unconditionally: " + lines);
        check(lines.contains("DM_VK_PRESENT_SGSR=1"), "upscaler=sgsr1 must emit DM_VK_PRESENT_SGSR=1: " + lines);
        check(lines.contains("DM_MEM_FILEBACK=1"), "policy ram_saver must beat stale DM_MEM_FILEBACK=0: " + lines);
        check(!lines.contains("DM_MEM_FILEBACK=0"), "stale DM_MEM_FILEBACK=0 must not be emitted: " + lines);
        check(lines.contains("DM_VK_TS_GAIN=53"), "allowlisted DM_VK_TS_GAIN emitted: " + lines);
        check(lines.contains("DM_VK_POOL_BLOCKS=1"), "RAM saver takes precedence over legacy pool settings: " + lines);
        check(lines.contains("DM_RES_SCALE=0.75"), "allowlisted DM_RES_SCALE emitted: " + lines);
        for (String l : lines) {
            check(!l.startsWith("DM_SAVE="), "DM_SAVE must never be emitted: " + l);
            check(!l.startsWith("DM_UNLISTED_EVIL="), "unlisted option must never be emitted: " + l);
        }

        // User alreadySet overrides ALWAYS win over driver_rules, policies, and legacy_env.
        Set<String> userSet = new HashSet<>(Arrays.asList("DM_VK_OCCLUSION", "DM_FPS_LIMIT", "DM_VK_PUSH_DELTA"));
        List<String> overridden = PnkStore.parseRuntimeEnvLines(tomlInline, userSet, true);
        check(overridden.contains("DM_VK_POOL_BLOCKS=0"), "without RAM saver the conditional driver rule must leave legacy_env alone: " + overridden);
        for (String l : overridden) {
            check(!l.startsWith("DM_VK_OCCLUSION="), "user override must block DM_VK_OCCLUSION: " + l);
            check(!l.startsWith("DM_FPS_LIMIT="), "user override must block DM_FPS_LIMIT: " + l);
            check(!l.startsWith("DM_VK_PUSH_DELTA="), "user override must block DM_VK_PUSH_DELTA: " + l);
            check(!l.startsWith("DM_MEM_FILEBACK="), "ramSaverExplicit must suppress DM_MEM_FILEBACK: " + l);
        }
        check(overridden.contains("DM_VK_PRESENT_SGSR=1"), "unrelated driver_rule still emitted: " + overridden);

        // Pretty TOML sub-table syntax ([driver_rules.when] + [[driver_rules.actions]]) and legacy set_option/set_policy.
        String tomlPretty = ""
                + "format = \"pnk-runtime/1\"\n"
                + "[legacy_env]\n"
                + "DM_VK_OCCLUSION = \"0\"\n"
                + "[[driver_rules]]\n"
                + "set_option = \"DM_VK_PUSH_DELTA=on\"\n"
                + "set_policy = \"fps_cap=30\"\n"
                + "[driver_rules.when]\n"
                + "any = true\n"
                + "raw_terms = []\n"
                + "[[driver_rules.actions]]\n"
                + "kind = \"option\"\n"
                + "name = \"DM_VK_OCCLUSION\"\n"
                + "value = \"on\"\n"
                + "[[driver_rules.actions]]\n"
                + "kind = \"setting\"\n"
                + "key = \"upscaler\"\n"
                + "value = \"sgsr1\"\n";
        List<String> prettyLines = PnkStore.parseRuntimeEnvLines(tomlPretty, Collections.emptySet());
        check(prettyLines.contains("DM_VK_OCCLUSION=1"), "pretty driver_rule DM_VK_OCCLUSION=1: " + prettyLines);
        check(prettyLines.contains("DM_VK_PUSH_DELTA=1"), "pretty set_option DM_VK_PUSH_DELTA=1: " + prettyLines);
        check(prettyLines.contains("DM_FPS_LIMIT=30"), "pretty set_policy DM_FPS_LIMIT=30: " + prettyLines);
        check(prettyLines.contains("DM_VK_PRESENT_SGSR=1"), "pretty setting upscaler=sgsr1: " + prettyLines);

        // A row of several options, as pnk-profile writes it: the prefix is gone from the first one only.
        String tomlOptions = ""
                + "[[driver_rules]]\n"
                + "when = { any = true }\n"
                + "set_option = \"DM_VK_PUSH_DELTA=on option.DM_VK_OCCLUSION=on\"\n";
        List<String> optionLines = PnkStore.parseRuntimeEnvLines(tomlOptions, Collections.emptySet());
        check(optionLines.contains("DM_VK_PUSH_DELTA=1") && optionLines.contains("DM_VK_OCCLUSION=1"), "both options of one row: " + optionLines);

        // Verify [[driver_rules]] after [legacy_env] does not leak into [legacy_env].
        String tomlOrder = ""
                + "[legacy_env]\n"
                + "DM_VK_TS_GAIN = \"100\"\n"
                + "[[driver_rules]]\n"
                + "when = { any = false }\n"
                + "set_option = \"DM_VK_OCCLUSION=on\"\n";
        List<String> orderLines = PnkStore.parseRuntimeEnvLines(tomlOrder, Collections.emptySet());
        check(orderLines.equals(List.of("DM_VK_TS_GAIN=100")), "disabled rule must emit nothing: " + orderLines);

        // Regression (Audit 23A MAJOR #2): nested sub-table under [driver_rules.when] fails closed.
        String tomlNestedWhen = ""
                + "[[driver_rules]]\n"
                + "set_option = \"DM_VK_OCCLUSION=on\"\n"
                + "[driver_rules.when]\n"
                + "any = true\n"
                + "[driver_rules.when.extra]\n"
                + "foo = \"bar\"\n";
        check(PnkStore.parseRuntimeEnvLines(tomlNestedWhen, Collections.emptySet()).isEmpty(),
                "nested [driver_rules.when.extra] must fail closed");

        String tomlNestedWhenArr = ""
                + "[[driver_rules]]\n"
                + "set_option = \"DM_VK_OCCLUSION=on\"\n"
                + "[driver_rules.when]\n"
                + "any = true\n"
                + "[[driver_rules.when.terms]]\n"
                + "key = \"driver.id\"\n";
        check(PnkStore.parseRuntimeEnvLines(tomlNestedWhenArr, Collections.emptySet()).isEmpty(),
                "nested [[driver_rules.when.terms]] must fail closed");

        // Regression (Audit 23A MINOR #1): multiline nested brackets/braces must not stop early.
        String tomlNestedInline = ""
                + "[[driver_rules]]\n"
                + "when = {\n"
                + "  features = { a = 1 },\n"
                + "  any = true\n"
                + "}\n"
                + "set_option = \"DM_VK_OCCLUSION=on\"\n";
        check(PnkStore.parseRuntimeEnvLines(tomlNestedInline, Collections.emptySet()).isEmpty(),
                "nested inline when table with features must not apply unconditionally");

        // Regression (Audit 23A MINOR #2): non-array raw_terms fails closed.
        String tomlBadRawTerms = ""
                + "[[driver_rules]]\n"
                + "when = { any = true, raw_terms = \"driver.id=18\" }\n"
                + "set_option = \"DM_VK_OCCLUSION=on\"\n";
        check(PnkStore.parseRuntimeEnvLines(tomlBadRawTerms, Collections.emptySet()).isEmpty(),
                "non-array raw_terms must fail closed");

        // Regression (Audit 23A MINOR #4): quoted "true" must not satisfy boolean when.any.
        String tomlQuotedAny = ""
                + "[[driver_rules]]\n"
                + "when = { any = \"true\" }\n"
                + "set_option = \"DM_VK_OCCLUSION=on\"\n";
        check(PnkStore.parseRuntimeEnvLines(tomlQuotedAny, Collections.emptySet()).isEmpty(),
                "quoted string \"true\" must not satisfy when.any");

        // Regression (Audit 23A MINOR #3): keys inside [[...]] never leak into root section.
        String tomlRootLeak = ""
                + "[[driver_rules]]\n"
                + "when = { any = false }\n"
                + "DM_VK_OCCLUSION = \"1\"\n";
        check(PnkStore.parseRuntimeEnvLines(tomlRootLeak, Collections.emptySet()).isEmpty(),
                "keys inside [[...]] must not leak into root section");
    }

    private static void testOverlayIndexRoundTripAndMultiActionRecommend() throws Exception {
        Path tmp = Files.createTempDirectory("pnk-perf-presets-");
        File pnkRoot = tmp.toFile();
        String id = "0400AAAA00001000";
        File kitDir = PnkStore.kitDir(pnkRoot, id);
        writeFile(kitDir, ".installed.json",
                "{\"title_id\":\"" + id + "\",\"id\":\"peanuts/generic\",\"name\":\"Generic Adventure\",\"version\":\"1.0.0\","
                + "\"tier\":\"official\",\"tier_level\":0,\"signature_state\":\"verified\",\"engine_baseline\":4,"
                + "\"compat_status\":\"playable\"}");
        writeFile(kitDir, "profile/game.tsv",
                "title_id\t0x" + id + "\n"
                + "name\tGeneric Adventure\n"
                + "status\tplayable\n"
                + "fps_limit\t60\n"
                + "graphics_scale\t1920x1080\t0\thandheld\n"
                + "graphics_scale\t1280x720\t2\thandheld\n"
                + "skip_layers\taabbccdd00112233,445566778899aabb\n"
                + "scene_scale_palette\tPack/Bootup.pack.zs\tSceneParam\t0.75,0.5\n"
                + "scene_output\t1920x1080\t1920x1080\tmeasured\n"
                + "scene_output\t1280x720\t1280x720\tmeasured\n"
                + "res_preset\tquality\t1920x1080\tdefault\tQuality\n"
                + "res_preset\tmedium\t1920x1080\tfixed:720\tBalanced\n"
                + "res_preset\tperformance\t1280x720\tfixed:540\tPerformance\n"
                + "res_preset_from\told-perf\tperformance\n"
                + "res_preset_from\tquality\tmedium\n"
                + "res_preset_from\tghost\tnope\n"
                + "scene_scale\t540p\t0.46875\tfixed\tFixed 0.46875\n"
                + "scene_scale\t720p-min\t0.6667\tfloor\tAt least 720p\n"
                + "scene_arg\thalf\t0.5\t-scale={s}\tHalf scale\n"
                + "option\tDM_VK_OCCLUSION\tOcclusion\tEnable GPU occlusion.\trestart\n"
                + "option\tDM_VK_PUSH_DELTA\tPush delta\tDelta push descriptors.\trestart\n"
                + "recommend\tany\tres_preset=performance\tfps_cap=30\tupscaler=sgsr1\toption.DM_VK_OCCLUSION=on\toption.DM_VK_PUSH_DELTA=on\tskip_layers=on\n");

        String table = PnkStore.overlayIndex(pnkRoot, "", row -> !Profile.parse(row).isEmpty());
        List<Profile> parsed = Profile.parse(table);
        check(parsed.size() == 1, "expected 1 parsed profile, got " + parsed.size());
        Profile p = parsed.get(0);

        check("aabbccdd00112233,445566778899aabb".equals(p.skipLayers), "skipLayers: " + p.skipLayers);
        check("old-perf=performance".equals(p.presetFrom), "presetFrom: " + p.presetFrom);

        List<SceneRes.Preset> scenes = SceneRes.presets(p);
        check(scenes.size() == 3, "expected 3 scenes (2 scale + 1 trusted arg), got " + scenes);
        check("540p".equals(scenes.get(0).name) && "fixed".equals(scenes.get(0).mode)
                && Math.abs(scenes.get(0).scale - 0.46875) < 1e-6, "scene 0: " + scenes.get(0));
        check("720p-min".equals(scenes.get(1).name) && "floor".equals(scenes.get(1).mode), "scene 1: " + scenes.get(1));
        check(scenes.get(2).arg() && "-scale=0.5".equals(scenes.get(2).args), "scene 2: " + scenes.get(2).args);

        List<ResPresets.Preset> presets = ResPresets.presets(p);
        check(presets.size() == 3, "expected 3 presets, got " + presets);
        check("quality".equals(presets.get(0).id) && !presets.get(0).overlay(), "quality preset: " + presets.get(0));
        check("medium".equals(presets.get(1).id) && presets.get(1).height == 720 && presets.get(1).measured,
                "medium preset: " + presets.get(1));
        check("performance".equals(presets.get(2).id) && presets.get(2).height == 540
                && presets.get(2).outW == 1280 && presets.get(2).outH == 720, "performance preset: " + presets.get(2));

        List<Recommend.Row> recs = Recommend.parse(p.recommend);
        check(recs.size() == 1, "multi-action recommend row must survive overlayIndex: " + p.recommend);
        Map<String, String> vals = Recommend.values(recs, Collections.emptyMap());
        check("performance".equals(vals.get("res_preset")), "rec res_preset: " + vals);
        check("30".equals(vals.get("fps_cap")), "rec fps_cap: " + vals);
        check("sgsr1".equals(vals.get("upscaler")), "rec upscaler: " + vals);
        check("on".equals(vals.get("option.DM_VK_OCCLUSION")), "rec option.DM_VK_OCCLUSION: " + vals);
        check("on".equals(vals.get("option.DM_VK_PUSH_DELTA")), "rec option.DM_VK_PUSH_DELTA: " + vals);
        check("on".equals(vals.get("skip_layers")), "rec skip_layers: " + vals);
        PnkStore.deleteQuietly(pnkRoot);
    }

    private static void testTier2SceneArgAndSecurityGating() throws Exception {
        Path tmp = Files.createTempDirectory("pnk-perf-t2-");
        File pnkRoot = tmp.toFile();
        String id = "0400BBBB00002000";
        File kitDir = PnkStore.kitDir(pnkRoot, id);
        writeFile(kitDir, ".installed.json",
                "{\"title_id\":\"" + id + "\",\"id\":\"local/unsigned\",\"name\":\"Unsigned Adventure\",\"version\":\"1.0.0\","
                + "\"tier\":\"local_unsigned\",\"tier_level\":2,\"signature_state\":\"unsigned\",\"engine_baseline\":4,"
                + "\"compat_status\":\"playable\"}");
        writeFile(kitDir, "profile/game.tsv",
                "title_id\t0x" + id + "\n"
                + "name\tUnsigned Adventure\n"
                + "status\tplayable\n"
                + "graphics_scale\t1920x1080\t0\thandheld\n"
                + "graphics_scale\t1280x720\t2\thandheld\n"
                + "scene_scale_palette\tPack/Bootup.pack.zs\tSceneParam\t0.75,0.5\n"
                + "scene_output\t1280x720\t1280x720\tmeasured\n"
                + "res_preset\tperformance\t1280x720\tfixed:540\tPerformance\n"
                + "scene_scale\t540p\t0.46875\tfixed\tFixed 0.46875\n"
                + "scene_arg\tevil\t0.5\t-bad={s}\tEvil arg\n"
                + "skip_layers\tdeadbeef00112233\n"
                + "recommend\tany\tres_preset=performance\tupscaler=sgsr1\n");

        String table = PnkStore.overlayIndex(pnkRoot, "", row -> !Profile.parse(row).isEmpty());
        Profile p = Profile.parse(table).get(0);
        check(ResPresets.presets(p).size() == 1 && "performance".equals(ResPresets.presets(p).get(0).id),
                "unsigned kit keeps safe res_preset: " + p.presets);
        check(p.resolutionEnv("1280x720").equals(java.util.List.of("DM_GRAPHICS_SCALE=2", "DM_OPMODE=0")),
                "unsigned kit keeps graphics_scale: " + p.resolutionEnv("1280x720"));
        List<SceneRes.Preset> scenes = SceneRes.presets(p);
        check(scenes.size() == 1 && !scenes.get(0).arg() && "540p".equals(scenes.get(0).name),
                "unsigned kit must drop scene_arg while keeping safe scene_scale: " + scenes);
        check(p.skipLayers.isEmpty(), "unsigned kit must not set skip_layers");
        Map<String, String> vals = Recommend.values(Recommend.parse(p.recommend), Collections.emptyMap());
        check("performance".equals(vals.get("res_preset")) && "sgsr1".equals(vals.get("upscaler")),
                "unsigned kit keeps safe multi-action recommend: " + vals);
        PnkStore.deleteQuietly(pnkRoot);
    }

    private static void testResScaleFallback() throws Exception {
        Path tmp = Files.createTempDirectory("pnk-resscale-fb-");
        File packNoOverlay = tmp.resolve("pack_no_ov").toFile();
        File packWithOverlay = tmp.resolve("pack_with_ov").toFile();
        Files.createDirectories(packNoOverlay.toPath());
        Files.createDirectories(new File(packWithOverlay, "scene_res/performance").toPath());

        ResPresets.Preset perf540 = new ResPresets.Preset("performance", "Performance", "1280x720", "fixed", 540, 1280, 720, true);
        ResPresets.Preset perf540At1080 = new ResPresets.Preset("performance", "Performance", "1920x1080", "fixed", 540, 1920, 1080, true);
        ResPresets.Preset med720 = new ResPresets.Preset("medium", "Balanced", "1920x1080", "fixed", 720, 1920, 1080, true);
        ResPresets.Preset quality = new ResPresets.Preset("quality", "Quality", "1920x1080", "default", 0, 1920, 1080, true);
        ResPresets.Preset win720Default = new ResPresets.Preset("performance", "Performance", "1280x720", "default", 0, 0, 0, false);
        ResPresets.Preset win1080Default = new ResPresets.Preset("quality", "Quality", "1920x1080", "default", 0, 1920, 1080, true);

        Map<String, String> noRows = Collections.emptyMap();
        Map<String, String> withRows = Map.of("performance", "scene_res/performance");

        // No overlay present: compares target height against preset.outH (defaulting to 1080), never panel height.
        check("0.5".equals(ResScale.fallbackValue(perf540At1080, true, packNoOverlay, noRows, false, ResScale.ONE)),
                "540p target with outH=1080 -> 0.5 regardless of panel height");
        check("0.75".equals(ResScale.fallbackValue(perf540, true, packNoOverlay, noRows, false, ResScale.ONE)),
                "540p target with outH=720 -> 0.75");
        check("0.75".equals(ResScale.fallbackValue(med720, true, packNoOverlay, noRows, false, ResScale.ONE)),
                "720p target with outH=1080 -> 0.75");

        // Window-only presets without window_fn/graphics_scale handler.
        check("0.75".equals(ResScale.fallbackValue(win720Default, false, packNoOverlay, noRows, false, ResScale.ONE)),
                "720p default preset without resolution handler (outH unset -> 1080) -> 0.75");
        check(ResScale.fallbackValue(win1080Default, false, packNoOverlay, noRows, false, ResScale.ONE) == null,
                "1080p default preset with outH=1080 must return null (even on a 1440p panel)");
        check(ResScale.fallbackValue(win720Default, true, packNoOverlay, noRows, false, ResScale.ONE) == null,
                "default preset with profile resolution handler -> null");

        // Near-native / default preset -> no fallback.
        check(ResScale.fallbackValue(quality, true, packNoOverlay, noRows, false, ResScale.ONE) == null,
                "quality default preset -> null");

        // Overlay present -> no double scaling.
        check(ResScale.fallbackValue(perf540, true, packWithOverlay, withRows, false, ResScale.ONE) == null,
                "overlay present must suppress fallback");

        // Explicit user per-game or global ResScale -> always wins.
        check(ResScale.fallbackValue(perf540, true, packNoOverlay, noRows, true, ResScale.ONE) == null,
                "explicit user ResScale must suppress fallback");
        check(ResScale.fallbackValue(perf540, true, packNoOverlay, noRows, false, 3) == null,
                "explicit global ResScale must suppress fallback");

        PnkStore.deleteQuietly(tmp.toFile());
    }
}
