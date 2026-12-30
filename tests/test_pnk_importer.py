"""PnkNative, PnkImporter, PnkStore and the kit's capability sheet: .pnk build kits on the phone. The JVM part reads the JSON the Rust library answers for made-up kits
(crates/android-pack-jni/examples/pnk_ops_json.rs); it is skipped without a JDK and cargo."""

from __future__ import annotations

import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PNK_NATIVE_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkNative.java"
PNK_IMPORTER_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkImporter.java"
PNK_STORE_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkStore.java"
KITS_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/Kits.java"
PNK_SHEET_JAVA = ROOT / "app/src/main/java/dev/peanuts/ui/KitAsk.java"
KIT_IMPORT_UI_JAVA = ROOT / "app/src/main/java/dev/peanuts/ui/KitImportUi.java"
KIT_FILE_JAVA = ROOT / "app/src/main/java/dev/peanuts/ui/KitFile.java"
GAME_SHEET_JAVA = ROOT / "app/src/main/java/dev/peanuts/ui/GameSheet.java"

ANDROID_CONTEXT_JAVA = r"""package android.content;

import java.io.File;

public class Context {
    private final File filesDir;
    private final File cacheDir;

    public Context(File filesDir, File cacheDir) {
        this.filesDir = filesDir;
        this.cacheDir = cacheDir;
    }

    public File getFilesDir() { return filesDir; }
    public File getCacheDir() { return cacheDir; }
}
"""

ORG_JSON_EXCEPTION = r"""package org.json;

public class JSONException extends RuntimeException {
    private static final long serialVersionUID = 1L;
    public JSONException(String message) { super(message); }
}
"""

ORG_JSON_SHIM = r"""package org.json;

final class JsonParser {
    private final String s;
    private int i;

    JsonParser(String s) { this.s = s; }

    Object parseValue() {
        skipWs();
        if (i >= s.length()) throw new JSONException("Unexpected end of JSON");
        char c = s.charAt(i);
        if (c == '{') return parseObject();
        if (c == '[') return parseArray();
        if (c == '"') return parseString();
        if (c == 't' && s.startsWith("true", i)) { i += 4; return Boolean.TRUE; }
        if (c == 'f' && s.startsWith("false", i)) { i += 5; return Boolean.FALSE; }
        if (c == 'n' && s.startsWith("null", i)) { i += 4; return JSONObject.NULL; }
        if (c == '-' || (c >= '0' && c <= '9')) return parseNumber();
        throw new JSONException("Unexpected char '" + c + "' at " + i);
    }

    private JSONObject parseObject() {
        expect('{');
        JSONObject obj = new JSONObject();
        skipWs();
        if (peek('}')) { i++; return obj; }
        while (true) {
            skipWs();
            String key = parseString();
            skipWs();
            expect(':');
            Object val = parseValue();
            obj.putRaw(key, val);
            skipWs();
            if (peek(',')) { i++; continue; }
            if (peek('}')) { i++; break; }
            throw new JSONException("Expected ',' or '}' at " + i);
        }
        return obj;
    }

    private JSONArray parseArray() {
        expect('[');
        JSONArray arr = new JSONArray();
        skipWs();
        if (peek(']')) { i++; return arr; }
        while (true) {
            arr.putRaw(parseValue());
            skipWs();
            if (peek(',')) { i++; continue; }
            if (peek(']')) { i++; break; }
            throw new JSONException("Expected ',' or ']' at " + i);
        }
        return arr;
    }

    private String parseString() {
        expect('"');
        StringBuilder sb = new StringBuilder();
        while (i < s.length()) {
            char c = s.charAt(i++);
            if (c == '"') return sb.toString();
            if (c == '\\') {
                if (i >= s.length()) throw new JSONException("Unterminated escape");
                char e = s.charAt(i++);
                switch (e) {
                    case '"': sb.append('"'); break;
                    case '\\': sb.append('\\'); break;
                    case '/': sb.append('/'); break;
                    case 'b': sb.append('\b'); break;
                    case 'f': sb.append('\f'); break;
                    case 'n': sb.append('\n'); break;
                    case 'r': sb.append('\r'); break;
                    case 't': sb.append('\t'); break;
                    case 'u':
                        if (i + 4 > s.length()) throw new JSONException("Bad unicode escape");
                        sb.append((char) Integer.parseInt(s.substring(i, i + 4), 16));
                        i += 4;
                        break;
                    default: throw new JSONException("Bad escape \\" + e);
                }
            } else {
                sb.append(c);
            }
        }
        throw new JSONException("Unterminated string");
    }

    private Number parseNumber() {
        int start = i;
        if (s.charAt(i) == '-') i++;
        while (i < s.length() && Character.isDigit(s.charAt(i))) i++;
        boolean isFloat = false;
        if (i < s.length() && s.charAt(i) == '.') {
            isFloat = true;
            i++;
            while (i < s.length() && Character.isDigit(s.charAt(i))) i++;
        }
        if (i < s.length() && (s.charAt(i) == 'e' || s.charAt(i) == 'E')) {
            isFloat = true;
            i++;
            if (i < s.length() && (s.charAt(i) == '+' || s.charAt(i) == '-')) i++;
            while (i < s.length() && Character.isDigit(s.charAt(i))) i++;
        }
        String raw = s.substring(start, i);
        return isFloat ? Double.valueOf(raw) : Long.valueOf(raw);
    }

    private void skipWs() {
        while (i < s.length() && Character.isWhitespace(s.charAt(i))) i++;
    }

    private boolean peek(char c) {
        return i < s.length() && s.charAt(i) == c;
    }

    private void expect(char c) {
        if (i >= s.length() || s.charAt(i) != c) {
            throw new JSONException("Expected '" + c + "' at " + i);
        }
        i++;
    }
}
"""

ORG_JSON_OBJECT_JAVA = r"""package org.json;

import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.Map;

public class JSONObject {
    public static final Object NULL = new Object();
    private final Map<String, Object> map = new LinkedHashMap<>();

    public JSONObject() {}

    public JSONObject(String source) {
        Object parsed = new JsonParser(source).parseValue();
        if (!(parsed instanceof JSONObject)) throw new JSONException("Not a JSONObject");
        this.map.putAll(((JSONObject) parsed).map);
    }

    void putRaw(String k, Object v) { map.put(k, v); }

    public JSONObject put(String k, Object v) {
        map.put(k, v == null ? NULL : v);
        return this;
    }

    public boolean has(String k) { return map.containsKey(k); }
    public boolean isNull(String k) { return !map.containsKey(k) || map.get(k) == NULL; }
    public Iterator<String> keys() { return map.keySet().iterator(); }

    public String getString(String k) {
        Object v = map.get(k);
        if (v == null || v == NULL) throw new JSONException("Missing string: " + k);
        return String.valueOf(v);
    }

    public String optString(String k, String fallback) {
        Object v = map.get(k);
        if (v == null || v == NULL) return fallback;
        return String.valueOf(v);
    }

    public int getInt(String k) {
        Object v = map.get(k);
        if (!(v instanceof Number)) throw new JSONException("Missing int: " + k);
        return ((Number) v).intValue();
    }

    public int optInt(String k, int fallback) {
        Object v = map.get(k);
        return v instanceof Number ? ((Number) v).intValue() : fallback;
    }

    public long optLong(String k, long fallback) {
        Object v = map.get(k);
        return v instanceof Number ? ((Number) v).longValue() : fallback;
    }

    public boolean optBoolean(String k, boolean fallback) {
        Object v = map.get(k);
        return v instanceof Boolean ? (Boolean) v : fallback;
    }

    public JSONObject getJSONObject(String k) {
        Object v = map.get(k);
        if (!(v instanceof JSONObject)) throw new JSONException("Missing object: " + k);
        return (JSONObject) v;
    }

    public JSONObject optJSONObject(String k) {
        Object v = map.get(k);
        return v instanceof JSONObject ? (JSONObject) v : null;
    }

    public JSONArray optJSONArray(String k) {
        Object v = map.get(k);
        return v instanceof JSONArray ? (JSONArray) v : null;
    }

    @Override public String toString() {
        StringBuilder sb = new StringBuilder("{");
        boolean first = true;
        for (Map.Entry<String, Object> e : map.entrySet()) {
            if (!first) sb.append(',');
            first = false;
            sb.append('"').append(escape(e.getKey())).append("\":");
            appendVal(sb, e.getValue());
        }
        return sb.append('}').toString();
    }

    static void appendVal(StringBuilder sb, Object v) {
        if (v == null || v == NULL) sb.append("null");
        else if (v instanceof String) sb.append('"').append(escape((String) v)).append('"');
        else sb.append(v);
    }

    private static String escape(String s) {
        return s.replace("\\", "\\\\").replace("\"", "\\\"").replace("\n", "\\n").replace("\r", "\\r");
    }
}
"""

ORG_JSON_ARRAY_JAVA = r"""package org.json;

import java.util.ArrayList;
import java.util.List;

public class JSONArray {
    private final List<Object> items = new ArrayList<>();

    void putRaw(Object v) { items.add(v); }
    public int length() { return items.size(); }

    public String getString(int idx) {
        Object v = items.get(idx);
        if (v == null || v == JSONObject.NULL) throw new JSONException("Null at " + idx);
        return String.valueOf(v);
    }

    public JSONObject getJSONObject(int idx) {
        Object v = items.get(idx);
        if (!(v instanceof JSONObject)) throw new JSONException("Not object at " + idx);
        return (JSONObject) v;
    }

    @Override public String toString() {
        StringBuilder sb = new StringBuilder("[");
        for (int i = 0; i < items.size(); i++) {
            if (i > 0) sb.append(',');
            JSONObject.appendVal(sb, items.get(i));
        }
        return sb.append(']').toString();
    }
}
"""

JVM_TEST_JAVA = r"""package dev.peanuts.build;

import android.content.Context;

import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

public final class PnkImporterJvmTest {
    /** A table of a kit as PnkStore.tables hands it out (games/<title ID>/<name> in a zip), null when it is not there */
    private static String tableOf(File pnkRoot, File cache, String id, String name) throws IOException {
        try (java.util.zip.ZipInputStream z = new java.util.zip.ZipInputStream(PnkStore.tables(pnkRoot, cache, id))) {
            for (java.util.zip.ZipEntry e; (e = z.getNextEntry()) != null; ) if (e.getName().equals("games/" + id + "/" + name)) return new String(z.readAllBytes(), StandardCharsets.UTF_8);
        }
        return null;
    }

    private static void check(boolean cond, String msg) {
        if (!cond) throw new AssertionError(msg);
    }

    private static String read(Path dir, String name) throws Exception {
        return Files.readString(dir.resolve(name), StandardCharsets.UTF_8);
    }

    public static void main(String[] args) throws Exception {
        if (args.length == 2 && "--shaders-only".equals(args[0])) {
            Path workDir = Path.of(args[1]);
            Files.createDirectories(workDir);
            runPnkV1ShaderLayoutTests(workDir);
            System.out.println("ok");
            return;
        }
        if (args.length == 2 && "--guest-vulkan-only".equals(args[0])) {
            Path workDir = Path.of(args[1]);
            Files.createDirectories(workDir);
            runGuestVulkanOverlayTests(workDir);
            System.out.println("ok");
            return;
        }
        if (args.length == 2 && "--fps-rates-only".equals(args[0])) {
            Path workDir = Path.of(args[1]);
            Files.createDirectories(workDir);
            runFpsRatesOverlayTests(workDir);
            System.out.println("ok");
            return;
        }
        Path opsDir = Path.of(args[0]);
        Path workDir = opsDir.getParent().resolve("store_work");
        Files.createDirectories(workDir);

        // 1. PnkNative safely returns structured JSON error when native library is absent.
        String unavailable = PnkNative.probeKit("missing.pnk");
        try {
            PnkImporter.parseProbeJson(unavailable);
            throw new AssertionError("Expected native_unavailable error");
        } catch (PnkImporter.PnkException expected) {
            check("native_unavailable".equals(expected.code), "unexpected code: " + expected.code);
        }

        // 2. Parse live Tier 0 (Official) probe JSON from pnk::ops.
        PnkImporter.ProbeResult t0 = PnkImporter.parseProbeJson(read(opsDir, "probe_tier0.json"));
        check(t0.tier == PnkImporter.Tier.OFFICIAL, "expected OFFICIAL");
        check(!t0.requiresTier2OptIn(), "Tier 0 must not require opt-in");
        check("verified".equals(t0.signatureState), "expected verified sig");
        check(!t0.delegatedByRoot && t0.delegationRole == null, "probe_tier0 is not delegated");
        check(t0.verifiedKeyIds.size() == 1, "expected 1 verified key");
        check(t0.engineBaseline == 4, "expected engine_baseline=4");
        check(t0.isWithinBaselineWindow(0, 4), "baseline 4 within [0..4]");
        check(t0.baselineStatus == PnkImporter.BaselineStatus.IN_WINDOW_WITH_HOLDS, "expected IN_WINDOW_WITH_HOLDS");
        check(t0.hasHolds() && t0.engineHolds.size() == 1, "expected 1 hold");
        check("gpu.tex_dead_sweep_v2".equals(t0.engineHolds.get(0).gate), "unexpected hold gate");
        check(t0.capabilities.runtimeTuning == PnkImporter.CapabilityState.AUTO_ALLOWED, "Tier 0 runtimeTuning");
        check(t0.capabilities.contentRecipes == PnkImporter.CapabilityState.AUTO_ALLOWED, "Tier 0 contentRecipes");
        check(t0.modules.containsKey("profile") && t0.modules.containsKey("seeds"), "expected profile & seeds modules");

        // 2b. Parse delegated_by_root (both string root ID from pnk::ops and boolean true) + 21-arg constructor compat.
        String t0Raw = read(opsDir, "probe_tier0.json");
        String delStrJson = t0Raw
                .replace("\"delegated_by_root\":null", "\"delegated_by_root\":\"10ba682c8ad13513\"")
                .replace("\"delegation_role\":null", "\"delegation_role\":\"trusted_ci\"");
        PnkImporter.ProbeResult delStr = PnkImporter.parseProbeJson(delStrJson);
        check(delStr.delegatedByRoot, "string root key ID must set delegatedByRoot=true");
        check("trusted_ci".equals(delStr.delegationRole), "expected delegation_role=trusted_ci");
        check("10ba682c8ad13513".equals(delStr.rootKeyId), "string root key ID must be kept as rootKeyId");

        String delBoolJson = t0Raw
                .replace("\"delegated_by_root\":null", "\"delegated_by_root\":true")
                .replace("\"delegation_role\":null", "\"delegation_role\":\"release_bot\"");
        PnkImporter.ProbeResult delBool = PnkImporter.parseProbeJson(delBoolJson);
        check(delBool.delegatedByRoot, "boolean true must set delegatedByRoot=true");
        check("release_bot".equals(delBool.delegationRole), "expected delegation_role=release_bot");
        check(delBool.rootKeyId == null, "boolean delegated_by_root names no root key");

        String delFalseJson = t0Raw.replace("\"delegated_by_root\":null", "\"delegated_by_root\":false");
        check(!PnkImporter.parseProbeJson(delFalseJson).delegatedByRoot, "boolean false must set delegatedByRoot=false");

        for (String falsy : new String[] {"\"\"", "\"   \"", "\"false\"", "\" FALSE \"", "\"0\"", "\" 0 \"", "\"null\"", "\" NULL \""}) {
            String falsyJson = t0Raw
                    .replace("\"delegated_by_root\":null", "\"delegated_by_root\":" + falsy)
                    .replace("\"delegation_role\":null", "\"delegation_role\":\"stale_role\"");
            PnkImporter.ProbeResult falsyRes = PnkImporter.parseProbeJson(falsyJson);
            check(!falsyRes.delegatedByRoot && falsyRes.delegationRole == null,
                    "falsy delegated_by_root " + falsy + " must clear both delegatedByRoot and delegationRole");
        }
        String trimmedRoleJson = t0Raw
                .replace("\"delegated_by_root\":null", "\"delegated_by_root\":\" 10ba682c8ad13513 \"")
                .replace("\"delegation_role\":null", "\"delegation_role\":\"  trusted_ci  \"");
        PnkImporter.ProbeResult trimmedRole = PnkImporter.parseProbeJson(trimmedRoleJson);
        check(trimmedRole.delegatedByRoot && "trusted_ci".equals(trimmedRole.delegationRole),
                "delegation_role must be trimmed");

        PnkImporter.ProbeResult legacy21 = new PnkImporter.ProbeResult(
                t0.id, t0.titleId, t0.name, t0.version, t0.summary, t0.authors, t0.license,
                t0.engineBaseline, t0.engineHolds, t0.baselineStatusRaw, t0.baselineStatus,
                t0.signatureState, t0.tier, t0.verifiedKeyIds, t0.capabilities, t0.modules,
                t0.compatStatus, t0.compatConfidence, t0.hasRuntimeProfile, t0.hasPatches, t0.hasAnchors);
        check(!legacy21.delegatedByRoot && legacy21.delegationRole == null && legacy21.missing.isEmpty(), "21-arg ctor defaults delegated fields");

        // 3. Parse live Tier 1 (TrustedCreator) probe JSON.
        PnkImporter.ProbeResult t1 = PnkImporter.parseProbeJson(read(opsDir, "probe_tier1.json"));
        check(t1.tier == PnkImporter.Tier.TRUSTED_CREATOR, "expected TRUSTED_CREATOR");
        check(!t1.requiresTier2OptIn(), "Tier 1 must not require opt-in");
        check(t1.capabilities.rawCodeCuts == PnkImporter.CapabilityState.NOTICE_REQUIRED, "Tier 1 rawCodeCuts");
        check(t1.capabilities.allowRawCodeCuts, "Tier 1 allowRawCodeCuts");

        // 4. Parse live Tier 2 (LocalUnsigned) probe JSON.
        PnkImporter.ProbeResult t2 = PnkImporter.parseProbeJson(read(opsDir, "probe_tier2.json"));
        check(t2.tier == PnkImporter.Tier.LOCAL_UNSIGNED, "expected LOCAL_UNSIGNED");
        check(t2.requiresTier2OptIn(), "Tier 2 must require explicit opt-in");
        check("unsigned".equals(t2.signatureState), "expected unsigned");
        check(t2.capabilities.runtimeTuning == PnkImporter.CapabilityState.NOTICE_REQUIRED, "Tier 2 runtimeTuning");
        check(t2.capabilities.rawCodeCuts == PnkImporter.CapabilityState.OPT_IN_OFF_BY_DEFAULT, "Tier 2 rawCodeCuts");
        check(!t2.capabilities.allowRawCodeCuts && t2.capabilities.rawCodeCutsRequireOptIn, "Tier 2 raw cut gate");
        check(t2.capabilities.contentRecipes == PnkImporter.CapabilityState.AUTO_ALLOWED, "Tier 2 contentRecipes");

        // 5. Strict Java-side allowTier2 enforcement before native call + native error_json parsing.
        String t2Json = read(opsDir, "probe_tier2.json");
        String t0Json = read(opsDir, "probe_tier0.json");
        String instT2Blocked = read(opsDir, "install_tier2_blocked.json");
        String instT2Ok = read(opsDir, "install_tier2_ok.json");
        String instT0Ok = read(opsDir, "install_tier0_ok.json");
        AtomicInteger installCalls = new AtomicInteger();

        PnkImporter importer = new PnkImporter(new PnkImporter.Backend() {
            @Override public String probeKit(String pnkPath) {
                return pnkPath.contains("tier0") ? t0Json : t2Json;
            }
            @Override public String installKit(String pnkPath, String destDir, boolean allowTier2) {
                installCalls.incrementAndGet();
                if (pnkPath.contains("tier0")) return instT0Ok;
                return allowTier2 ? instT2Ok : instT2Blocked;
            }
            @Override public String compileProfile(String rt, String out) {
                return "";
            }
            @Override public String diffKitImpact(String pnkPath, String cur) {
                return "";
            }
        });

        try {
            importer.installKit(new File("tier2.pnk"), new File("dest"), false);
            throw new AssertionError("Expected tier_gate exception");
        } catch (PnkImporter.PnkException expected) {
            check("tier_gate".equals(expected.code), "expected tier_gate, got " + expected.code);
            check(installCalls.get() == 0, "native installKit must not be invoked when Java gate blocks Tier 2");
        }

        // Native tier_gate error_json must also parse cleanly.
        try {
            PnkImporter.parseInstallJson(instT2Blocked);
            throw new AssertionError("Expected native tier_gate parse exception");
        } catch (PnkImporter.PnkException expected) {
            check("tier_gate".equals(expected.code), "expected native tier_gate");
        }

        // Tier 0 installs cleanly with allowTier2=false.
        PnkImporter.InstallResult r0 = importer.installKit(new File("tier0.pnk"), new File("dest0"), false);
        check(r0.tier == PnkImporter.Tier.OFFICIAL && r0.profileBinBytes > 0, "Tier 0 install");

        // Tier 2 installs cleanly when allowTier2=true.
        PnkImporter.InstallResult r2 = importer.installKit(t2, new File("tier2.pnk"), new File("dest2"), true);
        check(r2.tier == PnkImporter.Tier.LOCAL_UNSIGNED && r2.extractedFiles == 3, "Tier 2 install");

        // 6. Diff results (fresh_install, play_only, rebuild_code) & CompileResult.
        PnkImporter.DiffResult dFresh = PnkImporter.parseDiffJson(read(opsDir, "diff_fresh.json"));
        check(dFresh.action == PnkImporter.DiffAction.FRESH_INSTALL && dFresh.action.requiresRebuild(), "fresh_install");
        PnkImporter.DiffResult dPlay = PnkImporter.parseDiffJson(read(opsDir, "diff_play.json"));
        check(dPlay.action == PnkImporter.DiffAction.PLAY_ONLY && !dPlay.action.requiresRebuild(), "play_only");
        check("1.0.0".equals(dPlay.installedVersion) && "1.0.1".equals(dPlay.candidateVersion), "play versions");
        PnkImporter.DiffResult dCode = PnkImporter.parseDiffJson(read(opsDir, "diff_code.json"));
        check(dCode.action == PnkImporter.DiffAction.REBUILD_CODE && dCode.action.requiresRebuild(), "rebuild_code");
        check(!dCode.changes.isEmpty(), "expected module changes");

        PnkImporter.CompileResult comp = PnkImporter.parseCompileJson(read(opsDir, "compile.json"));
        check("0100000000010000".equals(comp.titleId), "compile title_id");
        check("nintendo_sead_v1".equals(comp.enginePreset), "compile preset");
        check(comp.bytesWritten > 0 && comp.engineBaseline == 4, "compile bytes/baseline");

        // 7. PnkStore filename validation & strict .pnk-only checks.
        check(PnkStore.isRejectedRawProfileName("foo.bin"), "reject foo.bin");
        check(PnkStore.isRejectedRawProfileName("foo.profile.bin"), "reject foo.profile.bin");
        check(PnkStore.isRejectedRawProfileName("FOO.BIN"), "reject FOO.BIN");
        check(!PnkStore.isRejectedRawProfileName("game.pnk"), "do not reject game.pnk");
        check(!PnkStore.isRejectedRawProfileName(null), "null filename is not rejected raw bin");
        check(PnkStore.isPnkFileName("game.pnk") && PnkStore.isPnkFileName("GAME.PNK"), "accept .pnk");
        check(!PnkStore.isPnkFileName("kit.zip") && !PnkStore.isPnkFileName("profile.bin"), "reject non-.pnk");

        // 8. PnkStore title ID validation and path traversal prevention.
        check(PnkStore.isValidTitleId("0100abcdef123456"), "valid lowercase hex");
        check("0100ABCDEF123456".equals(PnkStore.requireTitleId("0100abcdef123456")), "uppercase normalize");
        for (String badId : new String[] {null, "", "0100", "../0100000000010000", "010000000001000Z", "0100/00000010000"}) {
            boolean threw = false;
            try { PnkStore.requireTitleId(badId); } catch (IllegalArgumentException expected) { threw = true; }
            check(threw, "expected IllegalArgumentException for bad titleId: " + badId);
        }

        // 9. PnkStore.stageStream bounded copy, empty rejection, and overflow cleanup.
        File stageDir = workDir.resolve("stage").toFile();
        File stagedOk = new File(stageDir, "ok.pnk");
        PnkStore.stageStream(new ByteArrayInputStream(new byte[] {1, 2, 3, 4}), stagedOk, 8);
        check(stagedOk.isFile() && stagedOk.length() == 4, "stageStream valid file");

        File stagedOver = new File(stageDir, "over.pnk");
        boolean overThrew = false;
        try {
            PnkStore.stageStream(new ByteArrayInputStream(new byte[16]), stagedOver, 8);
        } catch (IOException expected) {
            overThrew = true;
        }
        check(overThrew && !stagedOver.exists(), "stageStream overflow must throw and clean destFile");

        File stagedEmpty = new File(stageDir, "empty.pnk");
        boolean emptyThrew = false;
        try {
            PnkStore.stageStream(new ByteArrayInputStream(new byte[0]), stagedEmpty, 8);
        } catch (IOException expected) {
            emptyThrew = true;
        }
        check(emptyThrew && !stagedEmpty.exists(), "stageStream empty must throw and clean destFile");

        // 10. PnkStore install metadata, profileBinOf, listInstalled, remove, and Context helpers.
        File filesRoot = workDir.resolve("files").toFile();
        File cacheRoot = workDir.resolve("cache").toFile();
        Context ctx = new Context(filesRoot, cacheRoot);
        check(PnkStore.dir(ctx).equals(new File(filesRoot, "peanuts/pnk")), "Context dir helper");
        check(PnkStore.stagingDir(ctx).equals(new File(cacheRoot, "pnk-stage")), "Context stagingDir helper");

        File pnkRoot = PnkStore.dir(ctx);
        String idA = "0100AAAA00001000";
        File kdA = PnkStore.kitDir(pnkRoot, idA.toLowerCase(java.util.Locale.ROOT));
        File profDirA = new File(kdA, "profile");
        Files.createDirectories(profDirA.toPath());
        File profFileA = new File(profDirA, "profile.bin");
        Files.write(profFileA.toPath(), new byte[] {'R', 'P', 'N', 'P', 1, 0, 0, 0});

        PnkImporter.ProbeResult probeA = new PnkImporter.ProbeResult(
                "peanuts/" + idA, idA, "Alpha\tGame\r\nTest", "1.2.0", null,
                Collections.emptyList(), "GPL-3.0-only", 4, Collections.emptyList(),
                "in_window", PnkImporter.BaselineStatus.IN_WINDOW, "verified",
                PnkImporter.Tier.OFFICIAL, Collections.singletonList("10ba682c8ad13513"),
                t0.capabilities, Collections.emptyMap(), "playable", "device-verified",
                true, false, false, true, "trusted_ci", Collections.emptyList());
        PnkImporter.InstallResult instA = new PnkImporter.InstallResult(
                probeA.id, idA, "1.2.0", PnkImporter.Tier.OFFICIAL, 2,
                profFileA.getPath(), 8, 4);
        PnkStore.recordInstall(ctx, probeA, instA);

        PnkStore.InstalledKit metaA = PnkStore.installedMeta(ctx, idA);
        check(metaA != null && "1.2.0".equals(metaA.version) && "playable".equals(metaA.compatStatus), "installedMeta");
        check(profFileA.getCanonicalFile().equals(PnkStore.profileBinOf(ctx, idA).getCanonicalFile()), "profileBinOf");

        // Second kit without playable compatStatus -> bring-up, plus fallback profile.bin path check.
        String idB = "0100BBBB00002000";
        File kdB = PnkStore.kitDir(pnkRoot, idB);
        Files.createDirectories(kdB.toPath());
        File profFileB = new File(kdB, "profile.bin");
        Files.write(profFileB.toPath(), new byte[] {'R', 'P', 'N', 'P', 1, 0, 0, 0});
        PnkImporter.ProbeResult probeB = new PnkImporter.ProbeResult(
                "peanuts/" + idB, idB, "Beta Game", "0.9.0", null,
                Collections.emptyList(), "GPL-3.0-only", 4, Collections.emptyList(),
                "in_window", PnkImporter.BaselineStatus.IN_WINDOW, "unsigned",
                PnkImporter.Tier.LOCAL_UNSIGNED, Collections.emptyList(),
                t2.capabilities, Collections.emptyMap(), "ingame", "experimental",
                true, false, false);
        PnkImporter.InstallResult instB = new PnkImporter.InstallResult(
                probeB.id, idB, "0.9.0", PnkImporter.Tier.LOCAL_UNSIGNED, 1, null, 8, 4);
        PnkStore.recordInstall(pnkRoot, probeB, instB);
        check(profFileB.getCanonicalFile().equals(PnkStore.profileBinOf(pnkRoot, idB).getCanonicalFile()), "fallback profile.bin");

        // Corrupt entry in another title dir must be skipped cleanly by listInstalled & installedMeta.
        File corruptDir = new File(pnkRoot, "0100CCCC00003000");
        Files.createDirectories(corruptDir.toPath());
        Files.writeString(new File(corruptDir, ".installed.json").toPath(), "{broken json", StandardCharsets.UTF_8);
        check(PnkStore.installedMeta(pnkRoot, "0100CCCC00003000") == null, "corrupt meta returns null");

        // Traversal attempt in profile_bin_path must be refused by profileBinOf.
        File outsideBin = workDir.resolve("outside.bin").toFile();
        Files.write(outsideBin.toPath(), new byte[] {1, 2, 3, 4});
        File escDir = new File(pnkRoot, "0100DDDD00004000");
        Files.createDirectories(escDir.toPath());
        Files.writeString(new File(escDir, ".installed.json").toPath(),
                "{\"title_id\":\"0100DDDD00004000\",\"id\":\"x\",\"version\":\"1.0\",\"tier\":\"official\",\"profile_bin_path\":\""
                        + outsideBin.getAbsolutePath().replace("\\", "\\\\") + "\"}",
                StandardCharsets.UTF_8);
        check(PnkStore.profileBinOf(pnkRoot, "0100DDDD00004000") == null, "profileBinOf must refuse files outside kitDir");
        PnkStore.remove(pnkRoot, "0100DDDD00004000");

        List<PnkStore.InstalledKit> list = PnkStore.listInstalled(ctx);
        check(list.size() == 2 && idA.equals(list.get(0).titleId) && idB.equals(list.get(1).titleId), "listInstalled");

        // 11. PnkStore.overlayIndex matches column width, supersedes matching APK rows while preserving shader total, sanitizes names, sets status & empty CODE_COLUMN.
        String[] apkCols = new String[58];
        Arrays.fill(apkCols, "");
        apkCols[0] = "0100000000010000";
        apkCols[1] = "Existing Game";
        apkCols[2] = "12";
        apkCols[4] = "0";
        apkCols[6] = "playable";
        String[] dupCols = new String[58];
        Arrays.fill(dupCols, "");
        dupCols[0] = idA;
        dupCols[1] = "APK Alpha";
        dupCols[2] = "5";
        dupCols[4] = "0";
        dupCols[6] = "playable";
        String apkTable = String.join("\t", apkCols) + "\n" + String.join("\t", dupCols);

        String merged = PnkStore.overlayIndex(pnkRoot, apkTable, row -> true);
        String[] rows = merged.split("\n", -1);
        check(rows.length == 3, "expected 3 rows (2 APK + 1 added Beta), got " + rows.length);
        check(rows[0].equals(String.join("\t", apkCols)), "unmatched APK row unchanged");
        String[] supA = rows[1].split("\t", -1);
        check(idA.equals(supA[0]) && "Alpha Game  Test".equals(supA[1]) && "5".equals(supA[2]), "superseded row keeps positive shader count and updates name: " + rows[1]);
        check(supA[48].isEmpty(), "superseded CODE_COLUMN 48 empty");
        String[] betaCols = rows[2].split("\t", -1);
        check(betaCols.length == 58, "expected 58 columns, got " + betaCols.length);
        check(idB.equals(betaCols[0]) && "Beta Game".equals(betaCols[1]) && "0".equals(betaCols[2]), "Beta cols 0..2");
        check("unknown".equals(betaCols[3]), "Beta shaderInputs unknown (not empty): " + betaCols[3]);
        check("bring-up".equals(betaCols[6]), "Beta status bring-up");
        check(betaCols[48].isEmpty(), "CODE_COLUMN 48 empty");

        // Overlay when idA is NOT in apkTable checks name sanitization and playable status.
        String mergedAlpha = PnkStore.overlayIndex(pnkRoot, String.join("\t", apkCols), row -> true);
        String[] alphaRows = mergedAlpha.split("\n", -1);
        check(alphaRows.length == 3, "expected 3 rows when idA not in APK table");
        String[] alphaCols = alphaRows[1].split("\t", -1);
        check(alphaCols.length == 58, "Alpha 58 cols");
        check("Alpha Game  Test".equals(alphaCols[1]), "sanitized name without tabs/newlines: " + alphaCols[1]);
        check("unknown".equals(alphaCols[3]), "Alpha shaderInputs unknown (not empty): " + alphaCols[3]);
        check("playable".equals(alphaCols[6]), "Alpha status playable");
        check(alphaCols[48].isEmpty(), "Alpha CODE_COLUMN 48 empty");

        check(PnkStore.overlayIndex(pnkRoot, String.join("\t", apkCols), row -> !row.startsWith(idB)).split("\n", -1).length == 2,
                "a row the launcher's reader refuses is left out, the others stay");
        // Remove kit cleanly.
        check(PnkStore.remove(ctx, idA) && !kdA.exists(), "remove kit A");
        check(PnkStore.installedMeta(ctx, idA) == null, "removed kit meta is null");

        // 12. Byte/ZIP sniffing: PnkStore.isRawProfileMagic & PnkStore.isPnkArchive.
        File rawMagicFile = workDir.resolve("mystery_raw").toFile();
        Files.write(rawMagicFile.toPath(), new byte[] {'R', 'P', 'N', 'P', 1, 0, 0, 0});
        check(PnkStore.isRawProfileMagic(rawMagicFile), "isRawProfileMagic detects the host's profile.bin");
        File kitProfile = workDir.resolve("kit_profile").toFile();
        Files.write(kitProfile.toPath(), new byte[] {'P', 'N', 'K', 'P', 'R', 'O', 'F', 1, 0, 0});
        check(PnkStore.isRawProfileMagic(kitProfile), "isRawProfileMagic detects a kit's compiled profile.bin");
        check(!PnkStore.isPnkArchive(rawMagicFile), "a profile.bin is not a .pnk archive");

        File pnkZipFile = workDir.resolve("mystery_pnk").toFile();
        try (ZipOutputStream zos = new ZipOutputStream(Files.newOutputStream(pnkZipFile.toPath()))) {
            zos.putNextEntry(new ZipEntry("kit.toml"));
            zos.write("schema_version = 1\n".getBytes(StandardCharsets.UTF_8));
            zos.closeEntry();
        }
        check(!PnkStore.isRawProfileMagic(pnkZipFile), "a .pnk is not a profile.bin");
        check(PnkStore.isPnkArchive(pnkZipFile), "isPnkArchive detects ZIP with kit.toml");

        File plainZipFile = workDir.resolve("legacy_kit.bin").toFile();
        try (ZipOutputStream zos = new ZipOutputStream(Files.newOutputStream(plainZipFile.toPath()))) {
            zos.putNextEntry(new ZipEntry("kit.tsv"));
            zos.write("kit\n".getBytes(StandardCharsets.UTF_8));
            zos.closeEntry();
        }
        check(!PnkStore.isPnkArchive(plainZipFile), "ZIP without kit.toml must not sniff as .pnk");

        // 13. PnkStore.buildsColumnOf and overlayIndex col 4 population + placeForPack materialization & .py gates.
        File kdC = PnkStore.kitDir(pnkRoot, idA);
        File profDirC = new File(kdC, "profile");
        File shadersDirC = new File(kdC, "shaders/base");
        File seedsDirC = new File(kdC, "seeds");
        Files.createDirectories(profDirC.toPath());
        Files.createDirectories(shadersDirC.toPath());
        Files.createDirectories(seedsDirC.toPath());
        Files.writeString(new File(profDirC, "game.tsv").toPath(),
                "title_id\t0x" + idA + "\nprogram_id\t0x" + idA + "\nname\tAlpha Game\nstatus\tplayable\n"
                + "romfs_marker\tData/alpha.bin\nmem_reserve\t0x100000000\nmem_alias\t0x10000000\n"
                + "build\t0\t1.0.0\tmain=1111222233334444\n"
                + "build\tv458752\t-\tmain=aaaabbbbccccdddd\n",
                StandardCharsets.UTF_8);
        Files.writeString(new File(shadersDirC, "shader_seen.tsv").toPath(), "0123456789abcdef\n");
        Files.writeString(new File(shadersDirC, "shader_pairs.tsv").toPath(), "");
        Files.writeString(new File(shadersDirC, "shader_map.tsv").toPath(), "s0\n", StandardCharsets.UTF_8);
        Files.write(new File(seedsDirC, "vk_prewarm.bin").toPath(), new byte[] {9, 8, 7});
        Files.write(new File(profDirC, "profile.bin").toPath(), new byte[] {'R', 'P', 'N', 'P', 1});
        PnkStore.recordInstall(pnkRoot, probeA, instA);

        String buildsCol = PnkStore.buildsColumnOf(kdC);
        check("0 @1.0.0 main=1111222233334444;458752 main=aaaabbbbccccdddd".equals(buildsCol),
                "buildsColumnOf format mismatch: " + buildsCol);
        String overlayWithBuilds = PnkStore.overlayIndex(pnkRoot, String.join("\t", apkCols), row -> true);
        String[] overlayRows = overlayWithBuilds.split("\n", -1);
        check(overlayRows.length == 3, "overlayWithBuilds rows");
        String[] alphaWithBuilds = overlayRows[1].split("\t", -1);
        check(buildsCol.equals(alphaWithBuilds[4]), "row[4] carries buildsColumnOf: " + alphaWithBuilds[4]);

        // The APK's folder of game A (its patches.py and patches.tsv, an older shader table), and kit A (signed, tier 0) placed over it. The format's
        // shader module is shaders/<set>/ (pnk-format KNOWN_MODULES): its tables reach the game's folder; the kit's compiled profile.bin and .toml files do not
        File packRepo = workDir.resolve("pack_repo").toFile();
        File apkGameDir = new File(packRepo, "games/" + idA);
        Files.createDirectories(apkGameDir.toPath());
        Files.writeString(new File(apkGameDir, "patches.py").toPath(), "# apk patches\n", StandardCharsets.UTF_8);
        Files.writeString(new File(apkGameDir, "patches.tsv").toPath(), "apk_patch\n", StandardCharsets.UTF_8);
        Files.writeString(new File(apkGameDir, "shader_map.tsv").toPath(), "old_s0\n", StandardCharsets.UTF_8);
        Files.writeString(new File(shadersDirC, "shader_pairs.tsv").toPath(), "p0\n", StandardCharsets.UTF_8);
        Files.writeString(new File(profDirC, "runtime.toml").toPath(), "format = 1\n", StandardCharsets.UTF_8);

        PnkStore.placeForPack(pnkRoot, packRepo, idA, false);
        check(new File(apkGameDir, "patches.py").isFile(), "APK patches.py must be preserved");
        check("apk_patch\n".equals(Files.readString(new File(apkGameDir, "patches.tsv").toPath(), StandardCharsets.UTF_8)), "the APK's patches.tsv stays when the kit has none");
        check(new File(apkGameDir, "shader_seen.tsv").isFile() && new File(apkGameDir, "shader_pairs.tsv").isFile(),
                "selected keys and empty pairs are placed");
        check("s0\n".equals(Files.readString(new File(apkGameDir, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)),
                "the kit's shaders/<set>/ tables replace the game's");
        check(new File(apkGameDir, "shader_pairs.tsv").isFile(), "every table of the shader set is placed");
        check(new File(apkGameDir, "vk_prewarm.bin").isFile(), "seeds/*.bin copied to game root");
        check(!new File(apkGameDir, "profile.bin").exists() && !new File(apkGameDir, "runtime.toml").exists(), "the kit's compiled profile.bin and .toml files are not placed");
        check(!new File(apkGameDir, ".installed.json").exists(), ".installed.json must not be copied to pack repo");
        File baseA = new File(packRepo, "games/" + idA + ".pnk-base");
        check("old_s0\n".equals(Files.readString(new File(baseA, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)), "the folder before the kit is kept as its base");
        String placedGameTsv = Files.readString(new File(apkGameDir, "game.tsv").toPath(), StandardCharsets.UTF_8);
        check(placedGameTsv.contains("modules\t"), "game.tsv without modules gets default modules row");

        // Every placing starts from the base: a table the kit no longer has is gone from the game's folder too
        Files.delete(new File(shadersDirC, "shader_pairs.tsv").toPath());
        PnkStore.placeForPack(pnkRoot, packRepo, idA, false);
        check(!new File(apkGameDir, "shader_pairs.tsv").exists(), "a table the kit dropped is dropped");
        check("s0\n".equals(Files.readString(new File(apkGameDir, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)), "placed again from the base");

        // Two shader sets: refused, the folder as it was
        File secondSet = new File(kdC, "shaders/other");
        Files.createDirectories(secondSet.toPath());
        Files.writeString(new File(secondSet, "shader_map.tsv").toPath(), "s1\n", StandardCharsets.UTF_8);
        boolean twoSets = false;
        try { PnkStore.placeForPack(pnkRoot, packRepo, idA, false); } catch (IOException expected) { twoSets = true; }
        check(twoSets && "s0\n".equals(Files.readString(new File(apkGameDir, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)), "a kit with two shader sets is refused");
        PnkStore.deleteQuietly(secondSet);

        // The kit removed: the next build's unplace puts the APK's folder back and drops the base
        PnkStore.unplace(packRepo, idA, false);
        check("old_s0\n".equals(Files.readString(new File(apkGameDir, "shader_map.tsv").toPath(), StandardCharsets.UTF_8))
                && !new File(apkGameDir, "game.tsv").exists() && !new File(apkGameDir, "vk_prewarm.bin").exists() && !baseA.exists(),
                "unplace: the game's folder as the APK has it");
        PnkStore.unplace(packRepo, idA, false);   // nothing placed: nothing happens
        check(new File(apkGameDir, "patches.py").isFile(), "unplace without a base changes nothing");

        // #2063: a kit that is not signed may bring the app's own patches.tsv only. Kit B is tier 2
        check(PnkStore.patchesProblem(2, "x\n".getBytes(StandardCharsets.UTF_8), "") != null, "tier 2: patch tables where the app has none are refused");
        check(PnkStore.patchesProblem(0, "x\n".getBytes(StandardCharsets.UTF_8), "") == null, "a signed kit may bring patch tables");
        check(PnkStore.patchesProblem(2, null, "") == null, "a kit without patch tables is data only");
        File existingB = new File(packRepo, "games/" + idB);
        Files.createDirectories(existingB.toPath());
        Files.writeString(new File(existingB, "patches.tsv").toPath(), "apk_b\n", StandardCharsets.UTF_8);
        File kitPatchesB = new File(kdB, "profile/patches.tsv");
        Files.createDirectories(kitPatchesB.getParentFile().toPath());
        Files.writeString(kitPatchesB.toPath(), "evil\n", StandardCharsets.UTF_8);
        boolean refused = false;
        try { PnkStore.placeForPack(pnkRoot, packRepo, idB, true); } catch (IOException expected) { refused = expected.getMessage().contains("patches.tsv"); }
        check(refused && "apk_b\n".equals(Files.readString(new File(existingB, "patches.tsv").toPath(), StandardCharsets.UTF_8)),
                "an unsigned kit's own patches.tsv is refused and the app's stays");
        Files.writeString(kitPatchesB.toPath(), "apk_b\n", StandardCharsets.UTF_8);
        PnkStore.placeForPack(pnkRoot, packRepo, idB, true);
        check("apk_b\n".equals(Files.readString(new File(existingB, "patches.tsv").toPath(), StandardCharsets.UTF_8)), "the app's own patches.tsv byte for byte passes");
        Files.delete(kitPatchesB.toPath());
        File stray = new File(kdB, "shaders/base/patches.tsv");
        Files.createDirectories(stray.getParentFile().toPath());
        Files.writeString(stray.toPath(), "evil\n", StandardCharsets.UTF_8);
        boolean strayRefused = false;
        try { PnkStore.placeForPack(pnkRoot, packRepo, idB, true); } catch (IOException expected) { strayRefused = true; }
        check(strayRefused, "patch tables outside the profile are refused");
        PnkStore.deleteQuietly(new File(kdB, "shaders"));
        File strayPnk = workDir.resolve("stray.pnk").toFile();
        try (ZipOutputStream zos = new ZipOutputStream(Files.newOutputStream(strayPnk.toPath()))) {
            zos.putNextEntry(new ZipEntry("shaders/base/patches.tsv"));
            zos.write("evil\n".getBytes(StandardCharsets.UTF_8));
            zos.closeEntry();
        }
        boolean strayZip = false;
        try { PnkStore.kitPatchesOf(strayPnk); } catch (IOException expected) { strayZip = true; }
        check(strayZip, "kitPatchesOf refuses patch tables outside the profile of a .pnk file");

        // Runtime-only .pnk overlay for an already-supported game (idB with pre-existing APK tables & no game.tsv in .pnk) must keep base tables.
        PnkStore.deleteQuietly(existingB);
        Files.createDirectories(existingB.toPath());
        Files.writeString(new File(existingB, "shader_map.tsv").toPath(), "base_b\n", StandardCharsets.UTF_8);
        Files.writeString(new File(existingB, "game.tsv").toPath(), "title_id\t0x" + idB + "\nname\tBase B\n", StandardCharsets.UTF_8);
        PnkStore.placeForPack(pnkRoot, packRepo, idB, true);
        check("base_b\n".equals(Files.readString(new File(existingB, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)),
                "runtime-only .pnk must keep existing shader_map.tsv");
        check(Files.readString(new File(existingB, "game.tsv").toPath(), StandardCharsets.UTF_8).contains("name\tBase B"),
                "runtime-only .pnk must keep existing game.tsv");

        // Synthesized game.tsv for a brand-new unsupported game (idB without pre-existing directory).
        PnkStore.deleteQuietly(existingB);
        PnkStore.placeForPack(pnkRoot, packRepo, idB, true);
        String synthTsv = Files.readString(new File(existingB, "game.tsv").toPath(), StandardCharsets.UTF_8);
        check(synthTsv.contains("title_id\t0x" + idB) && synthTsv.contains("modules\tmain"),
                "synthesized game.tsv: " + synthTsv);

        // A run that stopped between its two moves left only <id>.pnk.bak: the next one takes it back, empty files included.
        File bakDir = new File(packRepo, "games/" + idB + ".pnk.bak");
        PnkStore.deleteQuietly(existingB);
        Files.createDirectories(bakDir.toPath());
        Files.writeString(new File(bakDir, "patches.py").toPath(), "# kept\n", StandardCharsets.UTF_8);
        Files.write(new File(bakDir, "empty.tsv").toPath(), new byte[0]);
        PnkStore.placeForPack(pnkRoot, packRepo, idB, true);
        check(new File(existingB, "patches.py").isFile() && new File(existingB, "empty.tsv").isFile() && !bakDir.exists(),
                "an interrupted run's backup is the game's folder again, its empty files kept");

        PnkStore.placeForPack(pnkRoot, packRepo, idA, false);   // kit A placed again, for the checks of its game.tsv after this program
        // Strict .py refusal inside kitDir must throw and leave apkGameDir untouched.
        Files.writeString(new File(shadersDirC, "evil.py").toPath(), "print('pwn')\n", StandardCharsets.UTF_8);
        boolean pyRejected = false;
        try {
            PnkStore.placeForPack(pnkRoot, packRepo, idA, false);
        } catch (IOException expected) {
            pyRejected = true;
        }
        check(pyRejected, "placeForPack must reject any .py inside kitDir");
        check(new File(apkGameDir, "patches.py").isFile(), "existing pack repo preserved when .py rejected");
        check(!new File(packRepo, "games/" + idA + ".pnk.tmp").exists(), "no .pnk.tmp left behind");

        // #2063 for game.tsv: a kit that is not signed changes no row that changes the game's code or writes into its memory (PnkStore.CODE_KEYS)
        String baseTsv = "title_id\t" + idB + "\nname\tBeta\nstatus\tbring-up\nfps_steps\t0 0x10 1 2 0x20\n";
        byte[] baseBytes = baseTsv.getBytes(StandardCharsets.UTF_8);
        check(PnkStore.gameTsvProblem(2, (baseTsv + "window_fn\t0 0x100 0x200 1280 720\n").getBytes(StandardCharsets.UTF_8), baseBytes, idB) != null,
                "tier 2: a window_fn row the base lacks is refused");
        check(PnkStore.gameTsvProblem(2, ("title_id\t0x" + idB + "\nname\tBeta, the kit's\nfps_steps\t 0 0x10 1 2 0x20 \ngpu_timestamps\tsegment\n").getBytes(StandardCharsets.UTF_8), baseBytes, idB) == null,
                "tier 2: an fps_steps row equal to the base's passes, and other keys change freely");
        check(PnkStore.gameTsvProblem(2, "name\tBeta\n".getBytes(StandardCharsets.UTF_8), baseBytes, idB) != null, "tier 2: dropping the base's fps_steps row is a change too");
        byte[] worded = (baseTsv + "code_word\t00112233445566778899aabbccddeeff\t0x10\t00000001\t00000002\n").getBytes(StandardCharsets.UTF_8);
        check(PnkStore.gameTsvProblem(2, baseBytes, worded, idB) == null, "tier 2: a kit from before the app's code_word rows passes, a start takes them from the app");
        check(PnkStore.gameTsvProblem(2, worded, worded, idB) == null, "tier 2: the same code_word rows pass");
        check(PnkStore.gameTsvProblem(2, worded, baseBytes, idB) != null, "tier 2: a code_word row the app lacks is refused");
        check(PnkStore.gameTsvProblem(0, (baseTsv + "window_fn\t0 0x100 0x200 1280 720\n").getBytes(StandardCharsets.UTF_8), baseBytes, idB) == null, "a signed kit may change them");
        check(PnkStore.gameTsvProblem(0, "title_id\t0100000000010000\n".getBytes(StandardCharsets.UTF_8), null, idB) != null, "a game.tsv of another game is refused");
        check(PnkStore.gameTsvProblem(0, new byte[] {(byte) 0xff, 'a'}, null, idB) != null, "a game.tsv that is not UTF-8 is refused");
        check(PnkStore.gameTsvProblem(0, "guest_vulkan\tx\n".getBytes(StandardCharsets.UTF_8), null, idB) != null,
                "malformed guest row cannot exempt a game from shader tables");
        check(PnkStore.gameTsvProblem(0, "Bad Key\tx\n".getBytes(StandardCharsets.UTF_8), null, idB) != null, "a row that is not a key is refused");
        check(PnkStore.gameTsvProblem(2, ("title_id\t" + idB + "\nwindow_fn\t0 1 2 3 4\n").getBytes(StandardCharsets.UTF_8), null, idB) != null,
                "tier 2, a game the app lacks: no code rows at all");
        File folderB = new File(packRepo, "games/" + idB);
        PnkStore.deleteQuietly(folderB);
        PnkStore.deleteQuietly(new File(packRepo, "games/" + idB + ".pnk-base"));
        Files.createDirectories(folderB.toPath());
        Files.write(new File(folderB, "game.tsv").toPath(), baseBytes);
        File kitGameB = new File(kdB, "profile/game.tsv");
        Files.createDirectories(kitGameB.getParentFile().toPath());
        Files.writeString(kitGameB.toPath(), baseTsv + "window_fn\t0 0x100 0x200 1280 720\n", StandardCharsets.UTF_8);
        boolean codeRefused = false;
        try { PnkStore.placeForPack(pnkRoot, packRepo, idB, true); } catch (IOException expected) { codeRefused = expected.getMessage().contains("window_fn"); }
        check(codeRefused && Files.readString(new File(folderB, "game.tsv").toPath(), StandardCharsets.UTF_8).equals(baseTsv)
                && !new File(packRepo, "games/" + idB + ".pnk-base").exists(), "placeForPack refuses an unsigned kit's window_fn row before writing anything");
        Files.writeString(kitGameB.toPath(), baseTsv + "present_interval\tgame\n", StandardCharsets.UTF_8);
        PnkStore.placeForPack(pnkRoot, packRepo, idB, true);
        check(Files.readString(new File(folderB, "game.tsv").toPath(), StandardCharsets.UTF_8).contains("present_interval"), "the same kit without the code row is placed");

        // The cheat files of a signed kit reach the build (its profile step stops without them); an unsigned kit's never do, not even over the app's own
        Files.deleteIfExists(new File(shadersDirC, "evil.py").toPath());   // (kit A is refused with it, as checked above)
        String cheat = "cheats/0123456789ABCDEF.txt";
        for (String id : new String[] {idA, idB}) {
            File kit = PnkStore.kitDir(pnkRoot, id);
            Files.createDirectories(new File(kit, "profile/cheats").toPath());
            Files.writeString(new File(kit, "profile/" + cheat).toPath(), "[of the kit]\n", StandardCharsets.UTF_8);
            Files.writeString(new File(kit, "profile/cheats/notes.txt").toPath(), "x\n", StandardCharsets.UTF_8);
        }
        Files.createDirectories(new File(folderB, "cheats").toPath());
        Files.writeString(new File(folderB, cheat).toPath(), "[of the app]\n", StandardCharsets.UTF_8);
        PnkStore.placeForPack(pnkRoot, packRepo, idA, false);
        PnkStore.placeForPack(pnkRoot, packRepo, idB, true);
        check("[of the kit]\n".equals(Files.readString(new File(packRepo, "games/" + idA + "/" + cheat).toPath(), StandardCharsets.UTF_8)), "a signed kit's cheat file is placed");
        check(!new File(packRepo, "games/" + idA + "/cheats/notes.txt").exists(), "and nothing else beside it");
        check("[of the app]\n".equals(Files.readString(new File(folderB, cheat).toPath(), StandardCharsets.UTF_8)), "an unsigned kit's cheat file is not");
        for (String id : new String[] {idA, idB}) PnkStore.deleteQuietly(new File(PnkStore.kitDir(pnkRoot, id), "profile/cheats"));

        // A remote APK's folder without patches.tsv: the app's own SHA-256 is the one compared (appPatchesSha256), and none at all says so
        File patchesB = new File(kdB, "profile/patches.tsv");
        Files.writeString(patchesB.toPath(), "own\n", StandardCharsets.UTF_8);
        String ownSha;
        {
            byte[] d = java.security.MessageDigest.getInstance("SHA-256").digest("own\n".getBytes(StandardCharsets.UTF_8));
            StringBuilder b = new StringBuilder();
            for (byte x : d) b.append(String.format("%02x", x));
            ownSha = b.toString();
        }
        PnkStore.placeForPack(pnkRoot, packRepo, idB, true, ownSha);
        check(new File(folderB, "patches.tsv").isFile(), "the app's own patches.tsv by its SHA-256 passes where the folder has none");
        String noneWhy = PnkStore.patchesProblem(2, "own\n".getBytes(StandardCharsets.UTF_8), "");
        check(noneWhy != null && noneWhy.contains("has none"), "patch tables for a game the app has none for: said so, " + noneWhy);
        Files.delete(patchesB.toPath());

        // A kit installed, updated or removed makes the pack need a build: the pack records the kit it was built with (recordBuilt, identity)
        File packB = workDir.resolve("pack_b").toFile();
        Files.createDirectories(packB.toPath());
        String idNow = PnkStore.identity(pnkRoot, idB);
        check(!"none".equals(idNow) && PnkStore.changedSince(pnkRoot, idB, packB), "a pack built before the kit was installed needs a build");
        PnkStore.recordBuilt(packB, idNow);
        check(!PnkStore.changedSince(pnkRoot, idB, packB) && PnkStore.builtWith(packB).equals(idNow), "built with the kit installed: current");
        Files.createDirectories(new File(kdB, "seeds").toPath());
        Files.writeString(new File(kdB, "seeds/new.bin").toPath(), "x", StandardCharsets.UTF_8);
        PnkStore.recordInstall(pnkRoot, probeB, instB);   // an update: other content, same id and version
        check(PnkStore.changedSince(pnkRoot, idB, packB), "a kit update needs a build");
        PnkStore.recordBuilt(packB, PnkStore.identity(pnkRoot, idB));
        PnkStore.remove(pnkRoot, idB);
        check("none".equals(PnkStore.identity(pnkRoot, idB)) && PnkStore.changedSince(pnkRoot, idB, packB), "a removed kit needs a build");
        PnkStore.recordBuilt(packB, "none");
        check(!new File(packB, PnkStore.BUILT_WITH).exists() && !PnkStore.changedSince(pnkRoot, idB, packB), "built without a kit: no record, current");

        // A pack made on a PC says so in its record: a device without the kit, or with an older one, has nothing to build again
        File packPc = workDir.resolve("pack_pc").toFile();
        String idPc = "0100DDDD0000D000", sha = "ab".repeat(32);
        Files.createDirectories(packPc.toPath());
        Path recordPc = new File(packPc, PnkStore.BUILT_WITH).toPath();
        Files.writeString(recordPc, "kit\tpeanuts/d 1.0.9 " + sha + "\n", StandardCharsets.UTF_8);
        check(PnkStore.changedSince(pnkRoot, idPc, packPc), "built on the device, and its kit is gone: needs a build");
        Files.writeString(recordPc, "kit\tpeanuts/d 1.0.9 " + sha + "\nmade\tpc\n", StandardCharsets.UTF_8);
        check(PnkStore.builtWith(packPc).equals("peanuts/d 1.0.9 " + sha) && !PnkStore.changedSince(pnkRoot, idPc, packPc), "built on a PC, no kit here: current");
        File metaPc = new File(PnkStore.kitDir(pnkRoot, idPc), ".installed.json");
        Files.createDirectories(metaPc.getParentFile().toPath());
        String[][] here = {{"peanuts/d", "1.0.9", sha, "", "the same kit"}, {"peanuts/d", "1.0.8", sha, "", "an older kit"}, {"peanuts/d", "1.0.10", sha, "x", "a newer kit"},
                {"peanuts/d", "1.0.9", "cd".repeat(32), "x", "other content of the same version"}, {"other/d", "1.0.8", sha, "x", "another kit"}};
        for (String[] k : here) {
            Files.writeString(metaPc.toPath(), "{\"title_id\":\"" + idPc + "\",\"id\":\"" + k[0] + "\",\"version\":\"" + k[1] + "\",\"tier\":\"official\",\"content_sha256\":\"" + k[2] + "\"}", StandardCharsets.UTF_8);
            check(PnkStore.identity(pnkRoot, idPc).equals(k[0] + " " + k[1] + " " + k[2]), "read: " + PnkStore.identity(pnkRoot, idPc));
            check(PnkStore.changedSince(pnkRoot, idPc, packPc) == !k[3].isEmpty(), "built on a PC, and the device has " + k[4]);
        }
        Files.writeString(recordPc, "kit\tpending none\nmade\tpc\n", StandardCharsets.UTF_8);
        PnkStore.deleteQuietly(PnkStore.kitDir(pnkRoot, idPc));
        check(PnkStore.changedSince(pnkRoot, idPc, packPc), "a record that names no kit is never current");

        // install: a run that stopped between its two renames left only <id>.old: it is the installed kit again, and an install that fails keeps it
        File oldB = new File(pnkRoot, idB + ".old");
        Files.createDirectories(oldB.toPath());
        Files.writeString(new File(oldB, "kept.tsv").toPath(), "k\n", StandardCharsets.UTF_8);
        PnkImporter failing = new PnkImporter(new PnkImporter.Backend() {
            @Override public String probeKit(String p) { return "{}"; }
            @Override public String installKit(String p, String d, boolean t) { return "{\"ok\":false,\"code\":\"zip\",\"error\":\"broken\"}"; }
            @Override public String compileProfile(String a, String b) { return "{}"; }
            @Override public String diffKitImpact(String a, String b) { return "{}"; }
        });
        boolean failed = false;
        try { PnkStore.install(failing, probeB, workDir.resolve("x.pnk").toFile(), pnkRoot, true); } catch (PnkImporter.PnkException expected) { failed = true; }
        check(failed && new File(PnkStore.kitDir(pnkRoot, idB), "kept.tsv").isFile() && !oldB.exists(), "the stopped run's kit is back and a failed install keeps it");

        // The kit an update replaced stays beside it: going back changes the two, removing takes both, and it is never listed as a game's kit
        String idC = "0100CCCC0000C000";
        String[] text = {"one"};
        PnkImporter writes = new PnkImporter(new PnkImporter.Backend() {
            @Override public String probeKit(String p) { return "{}"; }
            @Override public String installKit(String p, String d, boolean t) {
                try {
                    Files.createDirectories(new File(d).toPath());
                    if ("invalid".equals(text[0])) {
                        Path profile = Files.createDirectories(new File(d, "profile").toPath());
                        Files.writeString(profile.resolve("game.tsv"), "title_id\t0000000000000000\n");
                    }
                    Files.writeString(new File(d, "what.tsv").toPath(), text[0], StandardCharsets.UTF_8);
                } catch (IOException e) { throw new IllegalStateException(e); }
                return "{\"ok\":true,\"id\":\"peanuts/c\",\"title_id\":\"" + idC + "\",\"version\":\"" + text[0] + "\",\"tier\":\"official\",\"tier_level\":0,"
                        + "\"extracted_files\":1,\"profile_bin_path\":null,\"profile_bin_bytes\":0,\"engine_baseline\":1}";
            }
            @Override public String compileProfile(String a, String b) { return "{}"; }
            @Override public String diffKitImpact(String a, String b) { return "{}"; }
        });
        PnkImporter.ProbeResult probeC = new PnkImporter.ProbeResult("peanuts/c", idC, "C", "1", null, Collections.emptyList(), null, 1, Collections.emptyList(),
                "in_window", PnkImporter.BaselineStatus.IN_WINDOW, "verified", PnkImporter.Tier.OFFICIAL, Collections.emptyList(), t0.capabilities, Collections.emptyMap(),
                null, null, true, false, false);
        PnkStore.install(writes, probeC, workDir.resolve("x.pnk").toFile(), pnkRoot, true);
        check(PnkStore.previous(pnkRoot, idC) == null && PnkStore.goBack(pnkRoot, idC) == null, "a first kit has none before it");
        String identityOne = PnkStore.identity(pnkRoot, idC);
        text[0] = "invalid";
        try {
            PnkStore.install(writes, probeC, workDir.resolve("x.pnk").toFile(), pnkRoot, true);
            throw new AssertionError("accepted a profile for another game");
        } catch (IOException expected) {
            check(expected.getMessage().contains("game.tsv"), "profile error names its table");
        }
        check(identityOne.equals(PnkStore.identity(pnkRoot, idC)) && !new File(pnkRoot, idC + ".new").exists(),
                "bad profile leaves the installed kit intact and removes staging");
        text[0] = "one";
        PnkStore.install(writes, probeC, workDir.resolve("x.pnk").toFile(), pnkRoot, true);
        check(PnkStore.previous(pnkRoot, idC) == null, "the same kit again replaces nothing");
        text[0] = "two";
        PnkStore.install(writes, probeC, workDir.resolve("x.pnk").toFile(), pnkRoot, true);
        check("two".equals(PnkStore.installedMeta(pnkRoot, idC).version) && "one".equals(PnkStore.previous(pnkRoot, idC).version), "the kit before stays");
        check(PnkStore.listInstalled(pnkRoot).stream().filter(k -> k.titleId.equals(idC)).count() == 1, "the kit before is not listed");
        check("one".equals(PnkStore.goBack(pnkRoot, idC).version) && identityOne.equals(PnkStore.identity(pnkRoot, idC)), "going back is the same kit as before: a pack built with it is current");
        check("two".equals(PnkStore.goBack(pnkRoot, idC).version) && "one".equals(PnkStore.previous(pnkRoot, idC).version), "and forward again");
        check(PnkStore.remove(pnkRoot, idC) && !new File(pnkRoot, idC + ".prev").exists(), "removing the kit takes the one before it too");

        // A game.tsv or patches.tsv outside the profile's top never reaches the game's folder: shaders/<set>/ and seeds/ place only their known names
        PnkStore.deleteQuietly(PnkStore.kitDir(pnkRoot, idB));
        Files.createDirectories(kitGameB.getParentFile().toPath());
        PnkStore.recordInstall(pnkRoot, probeB, instB);
        Files.writeString(kitGameB.toPath(), baseTsv, StandardCharsets.UTF_8);
        for (String stray2 : new String[] {"shaders/s/game.tsv", "seeds/game.tsv", "profile/sub/game.tsv", "shaders/s/patches.tsv"}) {
            File f = new File(kdB, stray2);
            Files.createDirectories(f.getParentFile().toPath());
            Files.writeString(f.toPath(), "title_id\t" + idB + "\nwindow_fn\t0 1 2 3 4\n", StandardCharsets.UTF_8);
            boolean refusedStray = false;
            try { PnkStore.placeForPack(pnkRoot, packRepo, idB, true); } catch (IOException expected) { refusedStray = true; }
            check(refusedStray && !Files.readString(new File(folderB, "game.tsv").toPath(), StandardCharsets.UTF_8).contains("window_fn"), stray2 + " is refused");
            Files.delete(f.toPath());
        }
        PnkStore.deleteQuietly(new File(kdB, "shaders"));
        PnkStore.deleteQuietly(new File(kdB, "seeds"));
        PnkStore.deleteQuietly(new File(kdB, "profile/sub"));
        File setB = new File(kdB, "shaders/s");
        Files.createDirectories(setB.toPath());
        Files.writeString(new File(setB, "shader_map.tsv").toPath(), "m\n", StandardCharsets.UTF_8);
        Files.writeString(new File(setB, "fpslocker.tsv").toPath(), "x\n", StandardCharsets.UTF_8);
        PnkStore.placeForPack(pnkRoot, packRepo, idB, true);
        check(new File(folderB, "shader_map.tsv").isFile() && !new File(folderB, "fpslocker.tsv").exists(), "a shader set places its known tables only");
        PnkStore.deleteQuietly(new File(kdB, "shaders"));
        File strayGamePnk = workDir.resolve("stray-game.pnk").toFile();
        try (ZipOutputStream zos = new ZipOutputStream(Files.newOutputStream(strayGamePnk.toPath()))) {
            zos.putNextEntry(new ZipEntry("shaders/s/game.tsv"));
            zos.write("x\n".getBytes(StandardCharsets.UTF_8));
            zos.closeEntry();
        }
        boolean strayGameZip = false;
        try { PnkStore.kitGameTsvOf(strayGamePnk); } catch (IOException expected) { strayGameZip = true; }
        check(strayGameZip, "kitGameTsvOf refuses a game.tsv outside the profile of a .pnk file");

        // Lines as the packer's Python reads them (splitlines): a lone CR or another line end hides no row from the check
        for (String sep : new String[] {"\r", "\u000b", "\u000c", "\u001c", "\u0085", "\u2028", "\u2029"}) {
            byte[] sneaky = ("title_id\t" + idB + "\nname\tBeta" + sep + "window_fn\t0 1 2 3 4\n").getBytes(StandardCharsets.UTF_8);
            check(PnkStore.gameTsvProblem(2, sneaky, baseBytes, idB) != null, "a line ended by U+" + Integer.toHexString(sep.charAt(0)) + " is refused");
        }
        check(PnkStore.gameTsvProblem(2, ("title_id\t" + idB + "\r\nname\tBeta\r\nstatus\tbring-up\r\nfps_steps\t0 0x10 1 2 0x20\r\n").getBytes(StandardCharsets.UTF_8), baseBytes, idB) == null,
                "CR LF line ends pass");

        // The record says pending until the build is done: a build that stopped part way is not one made with the kit
        String kitIdB = PnkStore.identity(pnkRoot, idB);
        PnkStore.recordBuilt(packB, PnkStore.pending(kitIdB));
        check(PnkStore.changedSince(pnkRoot, idB, packB), "a pending record needs a build");
        PnkStore.recordBuilt(packB, kitIdB);
        check(!PnkStore.changedSince(pnkRoot, idB, packB), "the record of the finished build is current");
        PnkStore.recordBuilt(packB, PnkStore.pending("none"));
        check(PnkStore.changedSince(pnkRoot, idB, packB), "a pending build without a kit needs a build too");
        // The sheet's version line: an older file says it replaces the installed kit with the older version
        check(PnkStore.versionLine("1.0.3", "1.0.1").equals("Installed version 1.0.3, replacing it with the older 1.0.1."), PnkStore.versionLine("1.0.3", "1.0.1"));
        check(PnkStore.versionLine("1.0.9", "1.0.10").contains("updating to 1.0.10") && PnkStore.versionLine("1.0.1", "1.0.1").contains("replaces it"), "update and same version");
        check(PnkStore.KIT_CHANGED.equals("The build kit changed: build the game again."), "the words every place says");

        // Retry after the kit changed: a pending record of another kit makes the finished steps run again; the same kit resumes as it was
        PnkStore.recordBuilt(packB, PnkStore.pending("peanuts/b 0.9.0 aaaa"));
        check(PnkStore.resumedWithOtherKit(PnkStore.builtWith(packB), kitIdB), "resumed with an updated kit: its steps are made again");
        PnkStore.recordBuilt(packB, PnkStore.pending(kitIdB));
        check(!PnkStore.resumedWithOtherKit(PnkStore.builtWith(packB), kitIdB), "resumed with the same kit: the done steps stay");
        check(PnkStore.resumedWithOtherKit(PnkStore.pending("none"), kitIdB) && PnkStore.resumedWithOtherKit(PnkStore.pending(kitIdB), "none"),
                "a kit installed or removed during a failed build counts as another kit");
        PnkStore.recordBuilt(packB, kitIdB);
        check(!PnkStore.resumedWithOtherKit(PnkStore.builtWith(packB), "none"), "a finished build's record is no resume");

        // 14. Fix tables (PnkStore.compat): only a signed kit's compat/compat.tsv reaches the game, the game's kit before the official fixes kit.
        File signedRoot = workDir.resolve("compat_signed").toFile(), unsignedRoot = workDir.resolve("compat_unsigned").toFile();
        installFrom(opsDir, signedRoot, "compat_tier0", "0100000000010000");
        installFrom(opsDir, signedRoot, "fixes_tier0", "0100000000020000");
        PnkStore.Compat ok = PnkStore.compat(signedRoot, "0100000000010000");
        String gameDir = PnkStore.kitDir(signedRoot, "0100000000010000").getAbsolutePath() + File.separator + "compat";
        String fixesDir = PnkStore.kitDir(signedRoot, "0100000000020000").getAbsolutePath() + File.separator + "compat";
        check(ok.load.equals(List.of("peanuts/0100000000010000@1.0.0=" + gameDir, "fixes@1.0.0=" + fixesDir)), "game kit then fixes kit: " + ok.load);
        check(ok.notes.isEmpty() && ok.env().equals(String.join(";", ok.load)), "nothing left out: " + ok.notes);
        check(new File(gameDir, "compat.tsv").isFile() && new File(gameDir, "noise.spv").isFile(), "the table and its module installed beside each other");
        PnkStore.Compat other = PnkStore.compat(signedRoot, "0100000000030000");
        check(other.load.equals(List.of("fixes@1.0.0=" + fixesDir)), "a game without a kit gets the fixes kit only: " + other.load);
        installFrom(opsDir, unsignedRoot, "compat_tier2", "0100000000010000");
        installFrom(opsDir, unsignedRoot, "fixes_tier1", "0100000000020000");
        PnkStore.Compat left = PnkStore.compat(unsignedRoot, "0100000000010000");
        check(left.load.isEmpty() && left.env().isEmpty(), "an unsigned kit's table and a creator's fixes kit are not loaded: " + left.load);
        check(left.notes.size() == 2 && left.notes.get(0).startsWith("[nxlaunch] compat peanuts/0100000000010000@1.0.0: not loaded")
                && left.notes.get(1).contains("the fixes kit must be official"), "each says why: " + left.notes);

        // 15. .pnk v1 shader layouts (kit.toml + shaders/base + base+<dir> + standalone:<dir> + traversal guards).
        runPnkV1ShaderLayoutTests(workDir.resolve("pnk_v1_shaders"));

        // 16. Guest Vulkan (guest_vulkan / guest_spirv) shaderInputs in overlayIndex: verified Tier 0/1 only, strict format check, even with shaders/ dir.
        runGuestVulkanOverlayTests(workDir.resolve("pnk_guest_vulkan"));

        // 17. Engine fps_lock rates (fpsRates, col 42) in overlayIndex: verified Tier 0/1 only, every Android build's main has a rate kind.
        runFpsRatesOverlayTests(workDir.resolve("pnk_fps_rates"));

        System.out.println("ok");
    }

    private static void runGuestVulkanOverlayTests(Path baseDir) throws Exception {
        File root = baseDir.toFile();
        Files.createDirectories(root.toPath());
        String idHades = "0100535012974000";
        String idSpirv = "0100535012974001";
        String idUnsigned = "0100535012974002";
        String idBad = "0100535012974003";
        String idNvn = "0100535012974004";
        String mainId = "d41357a3da356b09fa400b90f303b564";
        String sha64 = "0123456789abcdef".repeat(4);

        // Verified Tier 0 guest_vulkan kit with shaders/base directory (exact Hades 0.2.3 kit layout).
        writeInstalledMeta(root, idHades, "1.0.2");
        writeFile(PnkStore.kitDir(root, idHades), "profile/game.tsv",
                "title_id\t0x" + idHades + "\nname\tHades\nstatus\tplayable\n"
                + "build\tv589824\t1.0.38233\tmain=" + mainId + "\n"
                + "guest_vulkan\t" + mainId + "\t\n");
        writeFile(PnkStore.kitDir(root, idHades), "shaders/base/shader_map.tsv", "# empty\n");

        // Verified Tier 0 guest_spirv kit.
        writeInstalledMeta(root, idSpirv, "1.0.0");
        writeFile(PnkStore.kitDir(root, idSpirv), "profile/game.tsv",
                "title_id\t0x" + idSpirv + "\nname\tSpirvGame\nstatus\tplayable\n"
                + "guest_spirv\t" + mainId + "\t1000\t200\t" + sha64 + "\n");

        // Unsigned Tier 2 kit with guest_vulkan must NOT populate vulkan: (security gate).
        File kdUnsigned = PnkStore.kitDir(root, idUnsigned);
        Files.createDirectories(kdUnsigned.toPath());
        Files.writeString(new File(kdUnsigned, ".installed.json").toPath(),
                "{\"title_id\":\"" + idUnsigned + "\",\"id\":\"local/u\",\"name\":\"UnsignedVk\",\"version\":\"1.0.0\","
                + "\"tier\":\"unsigned\",\"tier_level\":2,\"signature_state\":\"unsigned\",\"engine_baseline\":4,\"compat_status\":\"bring-up\"}",
                StandardCharsets.UTF_8);
        writeFile(kdUnsigned, "profile/game.tsv",
                "title_id\t0x" + idUnsigned + "\nname\tUnsignedVk\nguest_vulkan\t" + mainId + "\n");

        // Verified kit with malformed guest_spirv (size=0) alongside valid guest_vulkan must stay unknown (no silent fallback).
        writeInstalledMeta(root, idBad, "1.0.0");
        writeFile(PnkStore.kitDir(root, idBad), "profile/game.tsv",
                "title_id\t0x" + idBad + "\nname\tBadSpirv\n"
                + "guest_spirv\t" + mainId + "\t1000\t0\t" + sha64 + "\n"
                + "guest_vulkan\t" + mainId + "\n");

        // Normal NVN kit remains unknown.
        writeInstalledMeta(root, idNvn, "1.0.0");
        writeFile(PnkStore.kitDir(root, idNvn), "profile/game.tsv",
                "title_id\t0x" + idNvn + "\nname\tNvnGame\nstatus\tplayable\n");
        writeFile(PnkStore.kitDir(root, idNvn), "shaders/base/shader_map.tsv", "s0\n");

        // Kit-only (non-superseding) overlay.
        String mergedNew = PnkStore.overlayIndex(root, "", row -> true);
        java.util.Map<String, String> inputsNew = new java.util.HashMap<>();
        for (String line : mergedNew.split("\n", -1)) {
            if (line.isEmpty()) continue;
            String[] c = line.split("\t", -1);
            inputsNew.put(c[0], c[3]);
        }
        check(("vulkan:" + mainId).equals(inputsNew.get(idHades)), "verified guest_vulkan kit sets vulkan: inputs: " + inputsNew.get(idHades));
        check(("spirv:" + mainId + ":1000:200:" + sha64).equals(inputsNew.get(idSpirv)), "verified guest_spirv kit sets spirv: inputs: " + inputsNew.get(idSpirv));
        check("unknown".equals(inputsNew.get(idUnsigned)), "unsigned kit must not set guest_vulkan inputs: " + inputsNew.get(idUnsigned));
        check("unknown".equals(inputsNew.get(idBad)), "malformed guest_spirv must stay unknown: " + inputsNew.get(idBad));
        check("unknown".equals(inputsNew.get(idNvn)), "normal NVN kit stays unknown: " + inputsNew.get(idNvn));

        // Superseding an existing APK row also preserves vulkan: even when kit has shaders/ dir.
        String[] apkRow = new String[58];
        Arrays.fill(apkRow, "");
        apkRow[0] = idHades;
        apkRow[1] = "Hades";
        apkRow[2] = "0";
        apkRow[3] = "olddigest123";
        apkRow[4] = "589824 main=" + mainId;
        String mergedSup = PnkStore.overlayIndex(root, String.join("\t", apkRow), row -> true);
        String hadesSupInputs = mergedSup.split("\n", -1)[0].split("\t", -1)[3];
        check(("vulkan:" + mainId).equals(hadesSupInputs), "superseding verified guest_vulkan kit sets vulkan: inputs: " + hadesSupInputs);
    }

    private static void runFpsRatesOverlayTests(Path baseDir) throws Exception {
        File root = baseDir.toFile();
        Files.createDirectories(root.toPath());
        String idRate = "0100770011000000";
        String idVsync = "0100770011000001";
        String idPartial = "0100770011000002";
        String idFiltered = "0100770011000003";
        String idUnsigned = "0100770011000004";
        String idBad = "0100770011000005";
        String b1 = "11111111111111111111111111111111";
        String b2 = "22222222222222222222222222222222";

        // 1. Verified kit: every build has a rate-kind fps_lock (mixed with vsyncs_i32) -> "40,45".
        writeInstalledMeta(root, idRate, "1.0.0");
        writeFile(PnkStore.kitDir(root, idRate), "profile/game.tsv",
                "title_id\t0x" + idRate + "\nname\tRateGame\nstatus\tplayable\n"
                + "build\tv0\t1.0.0\tmain=" + b1 + "\n"
                + "build\tv65536\t1.1.0\tmain=" + b2 + "\n"
                + "fps_lock\t" + b1 + "\tvsyncs_i32\t@0x100\t1\t0\tvsync\n"
                + "fps_lock\t" + b1 + "\tfps_f32\t@0x104\t1\t0\trate\n"
                + "fps_lock\t" + b2 + "\tfps_f64\t@0x200\t1\t0\trate2\n");

        // 2. Verified kit with vsync-only kinds (mode_u32 + ticks_u32) -> "".
        writeInstalledMeta(root, idVsync, "1.0.0");
        writeFile(PnkStore.kitDir(root, idVsync), "profile/game.tsv",
                "title_id\t0x" + idVsync + "\nname\tVsyncGame\nstatus\tplayable\n"
                + "build\tv0\t1.0.0\tmain=" + b1 + "\n"
                + "fps_lock\t" + b1 + "\tmode_u32\t@0x100\t1\t0\tmode\n"
                + "fps_lock\t" + b1 + "\tticks_u32\t@0x104\t1\t19200000\tticks\n");

        // 3. Verified kit where only 1 of 2 builds has a rate-kind fps_lock -> "".
        writeInstalledMeta(root, idPartial, "1.0.0");
        writeFile(PnkStore.kitDir(root, idPartial), "profile/game.tsv",
                "title_id\t0x" + idPartial + "\nname\tPartialGame\nstatus\tplayable\n"
                + "build\tv0\t1.0.0\tmain=" + b1 + "\n"
                + "build\tv65536\t1.1.0\tmain=" + b2 + "\n"
                + "fps_lock\t" + b1 + "\tms_f32\t@0x100\t1\t0\trate\n");

        // 4. Verified kit with android_builds restricting to the covered build -> "40,45".
        writeInstalledMeta(root, idFiltered, "1.0.0");
        writeFile(PnkStore.kitDir(root, idFiltered), "profile/game.tsv",
                "title_id\t0x" + idFiltered + "\nname\tFilteredGame\nstatus\tplayable\n"
                + "android_builds\tv65536\n"
                + "build\tv0\t1.0.0\tmain=" + b1 + "\n"
                + "build\tv65536\t1.1.0\tmain=" + b2 + "\n"
                + "fps_lock\t" + b2 + "\tfps_i32\t@0x200\t1\t0\trate\n");

        // 5. Unsigned Tier 2 kit must NOT populate fpsRates (security gate).
        File kdUnsigned = PnkStore.kitDir(root, idUnsigned);
        Files.createDirectories(kdUnsigned.toPath());
        Files.writeString(new File(kdUnsigned, ".installed.json").toPath(),
                "{\"title_id\":\"" + idUnsigned + "\",\"id\":\"local/u\",\"name\":\"UnsignedRate\",\"version\":\"1.0.0\","
                + "\"tier\":\"unsigned\",\"tier_level\":2,\"signature_state\":\"unsigned\",\"engine_baseline\":4,\"compat_status\":\"bring-up\"}",
                StandardCharsets.UTF_8);
        writeFile(kdUnsigned, "profile/game.tsv",
                "title_id\t0x" + idUnsigned + "\nname\tUnsignedRate\n"
                + "build\tv0\t1.0.0\tmain=" + b1 + "\n"
                + "fps_lock\t" + b1 + "\tfps_f32\t@0x100\t1\t0\trate\n");

        // 6. Verified kit with a malformed fps_lock row alongside a valid one must leave fpsRates empty.
        writeInstalledMeta(root, idBad, "1.0.0");
        writeFile(PnkStore.kitDir(root, idBad), "profile/game.tsv",
                "title_id\t0x" + idBad + "\nname\tBadLock\n"
                + "build\tv0\t1.0.0\tmain=" + b1 + "\n"
                + "fps_lock\t" + b1 + "\tfps_f32\t@0x100\t1\t0\trate\n"
                + "fps_lock\t" + b1 + "\tbad_kind\t@0x104\t1\t0\tbad\n");

        String merged = PnkStore.overlayIndex(root, "", row -> true);
        java.util.Map<String, String> rates = new java.util.HashMap<>();
        for (String line : merged.split("\n", -1)) {
            if (line.isEmpty()) continue;
            String[] c = line.split("\t", -1);
            rates.put(c[0], c[42]);
        }
        check("40,45".equals(rates.get(idRate)), "verified rate-kind kit sets fpsRates 40,45: " + rates.get(idRate));
        check("".equals(rates.get(idVsync)), "vsync-only kit leaves fpsRates empty: " + rates.get(idVsync));
        check("".equals(rates.get(idPartial)), "multi-build kit missing a build lock leaves fpsRates empty: " + rates.get(idPartial));
        check("40,45".equals(rates.get(idFiltered)), "android_builds-filtered kit sets fpsRates 40,45: " + rates.get(idFiltered));
        check("".equals(rates.get(idUnsigned)), "unsigned kit must not set fpsRates: " + rates.get(idUnsigned));
        check("".equals(rates.get(idBad)), "malformed fps_lock kit leaves fpsRates empty: " + rates.get(idBad));

        // 7. Superseding an APK row that had 40,45 with a vsync-only verified kit clears stale fpsRates.
        String[] apkRow = new String[57];
        Arrays.fill(apkRow, "");
        apkRow[0] = idVsync;
        apkRow[1] = "VsyncGame";
        apkRow[2] = "0";
        apkRow[4] = "0 main=" + b1;
        apkRow[42] = "40,45";
        String mergedSup = PnkStore.overlayIndex(root, String.join("\t", apkRow), row -> true);
        String supRates = mergedSup.split("\n", -1)[0].split("\t", -1)[42];
        check("".equals(supRates), "superseding vsync-only kit clears stale APK fpsRates: " + supRates);
    }

    private static void writeInstalledMeta(File pnkRoot, String titleId, String version) throws Exception {
        File kd = PnkStore.kitDir(pnkRoot, titleId);
        Files.createDirectories(kd.toPath());
        String json = "{\"title_id\":\"" + titleId + "\",\"id\":\"peanuts/" + titleId
                + "\",\"name\":\"Shader Test\",\"version\":\"" + version
                + "\",\"tier\":\"official\",\"tier_level\":0,\"signature_state\":\"verified\","
                + "\"engine_baseline\":4,\"compat_status\":\"playable\"}";
        Files.writeString(new File(kd, ".installed.json").toPath(), json, StandardCharsets.UTF_8);
    }

    private static void writeFile(File root, String rel, String content) throws Exception {
        File f = new File(root, rel);
        File parent = f.getParentFile();
        if (parent != null) Files.createDirectories(parent.toPath());
        Files.writeString(f.toPath(), content, StandardCharsets.UTF_8);
    }

    private static void runPnkV1ShaderLayoutTests(Path root) throws Exception {
        Files.createDirectories(root);
        File filesRoot = root.resolve("files").toFile();
        File cacheRoot = root.resolve("cache").toFile();
        Context ctx = new Context(filesRoot, cacheRoot);
        File pnkRoot = PnkStore.dir(ctx);
        File repo = root.resolve("repo").toFile();

        // 15a. Single-mode "base" kit (no tables/ dir) via 3-arg and 4-arg placeForPack.
        String idSingle = "0100111100001000";
        File kdSingle = PnkStore.kitDir(pnkRoot, idSingle);
        writeInstalledMeta(pnkRoot, idSingle, "1.0.0");
        writeFile(kdSingle, "kit.toml",
                "format = \"pnk/1\"\n"
                + "[game]\n"
                + "program_id = \"" + idSingle + "\"\n"
                + "[builds.\"1.0.0\"] # single build\n"
                + "main = \"11112222333344445555666677778888\"\n"
                + "shaders = \"base\" # base mode\n");
        writeFile(kdSingle, "shaders/base/shader_map.tsv", "single_map\n");
        writeFile(kdSingle, "shaders/base/shader_pairs.tsv", "single_pairs\n");
        writeFile(kdSingle, "shaders/base/not_allowlisted.tsv", "drop_me\n");
        writeFile(kdSingle, "profile/game.tsv",
                "title_id\t0x" + idSingle + "\nname\tSingle Game\nstatus\tplayable\n"
                + "build\t0\t1.0.0\tmain=11112222333344445555666677778888\n");
        Files.createDirectories(new File(kdSingle, "seeds").toPath());
        Files.write(new File(kdSingle, "seeds/vk_prewarm.bin").toPath(), new byte[] {1, 2, 3});
        Files.write(new File(kdSingle, "seeds/evil.bin").toPath(), new byte[] {9, 9, 9});
        check(!new File(kdSingle, "tables").exists(), "v1 kit must not have tables/ dir");

        File destSingle = new File(repo, "games/" + idSingle);
        PnkStore.placeForPack(pnkRoot, repo, idSingle);
        check("single_map\n".equals(Files.readString(new File(destSingle, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)),
                "3-arg placeForPack copies shaders/base/shader_map.tsv");
        check("single_pairs\n".equals(Files.readString(new File(destSingle, "shader_pairs.tsv").toPath(), StandardCharsets.UTF_8)),
                "3-arg placeForPack copies shaders/base/shader_pairs.tsv");
        check(!new File(destSingle, "not_allowlisted.tsv").exists(), "non-allowlisted shader table must not be copied");
        check(new File(destSingle, "vk_prewarm.bin").isFile(), "seeds/vk_prewarm.bin copied");
        check(!new File(destSingle, "evil.bin").exists(), "non-allowlisted seed must not be copied");
        check(!new File(destSingle, ".installed.json").exists(), ".installed.json not copied");
        check(!new File(repo, "games/" + idSingle + ".pnk.tmp").exists(), "no .pnk.tmp left behind");

        PnkStore.deleteQuietly(destSingle);
        PnkStore.placeForPack(pnkRoot, repo, idSingle, null);
        check("single_map\n".equals(Files.readString(new File(destSingle, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)),
                "4-arg placeForPack(null) copies shaders/base/shader_map.tsv");
        check("single_pairs\n".equals(Files.readString(new File(destSingle, "shader_pairs.tsv").toPath(), StandardCharsets.UTF_8)),
                "4-arg placeForPack(null) copies shaders/base/shader_pairs.tsv");

        PnkStore.deleteQuietly(destSingle);
        PnkStore.placeForPack(ctx, repo, idSingle, "1.0.0");
        check("single_map\n".equals(Files.readString(new File(destSingle, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)),
                "Context 4-arg placeForPack copies shaders/base/shader_map.tsv");

        // Kits.tables of a game with a .pnk kit: the tables the packer was given, read without a build kit of the releases (0.2.3: a rebuild stopped there)
        File tablesCache = new File(pnkRoot.getParentFile(), "pnk-tables");
        check("single_map\n".equals(tableOf(pnkRoot, tablesCache, idSingle, "shader_map.tsv")), "tables: shaders/base/shader_map.tsv");
        check(Files.readString(new File(kdSingle, "profile/game.tsv").toPath(), StandardCharsets.UTF_8).equals(tableOf(pnkRoot, tablesCache, idSingle, "game.tsv")), "tables: profile/game.tsv");
        check(tableOf(pnkRoot, tablesCache, idSingle, "not_allowlisted.tsv") == null, "tables: only the shader tables");
        boolean noKit = false;
        try { PnkStore.tables(pnkRoot, tablesCache, "0100FFFFFFFFF000").close(); } catch (IOException expected) { noKit = true; }
        check(noKit, "tables: a game without a .pnk kit has none");
        check(tablesCache.list().length <= 1, "tables: nothing but the kept zip stays");

        // A map larger than one kit entry is placed as one file. A bad update leaves that file alone.
        File singleSet = new File(kdSingle, "shaders/base");
        File placedMap = new File(destSingle, "shader_map.tsv");
        Files.delete(new File(singleSet, "shader_map.tsv").toPath());
        writeFile(singleSet, "shader_map.part2-of-2.tsv", "second\n");
        writeFile(singleSet, "shader_map.part1-of-2.tsv", "first\r\n");
        PnkStore.placeForPack(pnkRoot, repo, idSingle);
        String joined = "first\r\nsecond\n";
        check(joined.equals(Files.readString(placedMap.toPath())), "join map parts in order without changing line endings");
        writeFile(singleSet, "shader_map.tsv", "extra\n");
        try {
            PnkStore.placeForPack(pnkRoot, repo, idSingle);
            throw new AssertionError("accepted both a whole and a split map");
        } catch (IOException expected) {
            check(expected.getMessage().contains("both shader_map"), "reject ambiguous map");
        }
        Files.delete(new File(singleSet, "shader_map.tsv").toPath());
        Files.delete(new File(singleSet, "shader_map.part2-of-2.tsv").toPath());
        try {
            PnkStore.placeForPack(pnkRoot, repo, idSingle);
            throw new AssertionError("accepted a missing final part");
        } catch (IOException expected) {
            check(expected.getMessage().contains("Missing or empty shader map part"), "reject incomplete map");
        }
        check(joined.equals(Files.readString(placedMap.toPath())), "a failed placement keeps the previous map");

        // 15b. Multi-version kit: 1.0.0 ("base"), 1.1.0 ("base+v110"), 200 ("standalone:v200").
        String idMulti = "0100222200002000";
        File kdMulti = PnkStore.kitDir(pnkRoot, idMulti);
        writeInstalledMeta(pnkRoot, idMulti, "1.1.0");
        String main100 = "11112222333344445555666677778888";
        String main110 = "aaaabbbbccccdddd1111222233334444";
        String main200 = "ccccddddeeeeffff0000111122223333";
        writeFile(kdMulti, "kit.toml",
                "format = \"pnk/1\"\n"
                + "[game]\n"
                + "program_id = \"" + idMulti + "\"\n"
                + "[builds.\"1.0.0\"] # double-quoted\n"
                + "main = \"" + main100 + "\"\n"
                + "shaders = \"base\" # base shaders\n"
                + "[builds.'1.1.0'] # single-quoted\n"
                + "main = '" + main110 + "'\n"
                + "shaders = 'base+v110' # overlay shaders\n"
                + "[builds.\"1.1.0\".extra]\n"
                + "shaders = \"bogus\" # sub-table must be ignored\n"
                + "[builds.200] # bare key\n"
                + "main = \"" + main200 + "\"\n"
                + "shaders = \"standalone:v200\" # standalone shaders\n");
        writeFile(kdMulti, "shaders/base/shader_map.tsv", "base_map\n");
        writeFile(kdMulti, "shaders/base/shader_pairs.tsv", "base_pairs\n");
        writeFile(kdMulti, "shaders/base/shader_facts.tsv", "from_base\n");
        writeFile(kdMulti, "shaders/v110/shader_map.tsv", "v110_map\n");
        writeFile(kdMulti, "shaders/v110/shader_optional.tsv", "from_v110\n");
        writeFile(kdMulti, "shaders/v200/shader_map.tsv", "v200_map\n");
        writeFile(kdMulti, "shaders/v200/shader_files.tsv", "from_v200\n");
        String multiGameTsv =
                "title_id\t0x" + idMulti + "\nname\tMulti Game\nstatus\tplayable\n"
                + "build\t0\t1.0.0\tmain=" + main100 + "\n"
                + "build\tv1507328\t1.1.0\tmain=" + main110 + "\n"
                + "build\tv2000000\t-\tmain=" + main200 + "\n"
                + "package\tv1507328\n";
        writeFile(kdMulti, "profile/game.tsv", multiGameTsv);
        Files.createDirectories(new File(kdMulti, "seeds").toPath());
        Files.write(new File(kdMulti, "seeds/vk_prewarm.bin").toPath(), new byte[] {4, 5, 6});
        check(!new File(kdMulti, "tables").exists(), "multi kit must not have tables/ dir");

        File destMulti = new File(repo, "games/" + idMulti);

        // Selecting "1.1.0", numeric version ("1507328", "v1507328"), >=16-hex prefix, and null (via package row).
        for (String sel : new String[] {"1.1.0", "1507328", "v1507328", "AAAABBBBCCCCDDDD", main110, null, "   "}) {
            PnkStore.deleteQuietly(destMulti);
            PnkStore.placeForPack(pnkRoot, repo, idMulti, sel);
            String label = "selector=" + sel;
            check("v110_map\n".equals(Files.readString(new File(destMulti, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)),
                    label + ": v110 must override shader_map.tsv");
            check("base_pairs\n".equals(Files.readString(new File(destMulti, "shader_pairs.tsv").toPath(), StandardCharsets.UTF_8)),
                    label + ": base shader_pairs.tsv must be kept");
            check("from_base\n".equals(Files.readString(new File(destMulti, "shader_facts.tsv").toPath(), StandardCharsets.UTF_8)),
                    label + ": base shader_facts.tsv must be kept");
            check("from_v110\n".equals(Files.readString(new File(destMulti, "shader_optional.tsv").toPath(), StandardCharsets.UTF_8)),
                    label + ": v110 shader_optional.tsv must be copied");
            check(!new File(destMulti, "shader_files.tsv").exists(), label + ": v200 files must not leak");
            check(new File(destMulti, "vk_prewarm.bin").isFile(), label + ": seeds must be copied");
        }

        // Selecting "1.0.0" copies only shaders/base (no v110 or v200 leak).
        PnkStore.deleteQuietly(destMulti);
        PnkStore.placeForPack(pnkRoot, repo, idMulti, "1.0.0");
        check("base_map\n".equals(Files.readString(new File(destMulti, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)),
                "1.0.0: base shader_map.tsv");
        check("base_pairs\n".equals(Files.readString(new File(destMulti, "shader_pairs.tsv").toPath(), StandardCharsets.UTF_8)),
                "1.0.0: base shader_pairs.tsv");
        check(!new File(destMulti, "shader_optional.tsv").exists(), "1.0.0: no v110 leak");
        check(!new File(destMulti, "shader_files.tsv").exists(), "1.0.0: no v200 leak");

        // 15c. "standalone:v200" (bare key "200" and numeric via game.tsv main=<id> when display is "-").
        for (String sel : new String[] {"200", "2000000"}) {
            PnkStore.deleteQuietly(destMulti);
            PnkStore.placeForPack(pnkRoot, repo, idMulti, sel);
            String label = "standalone selector=" + sel;
            check("v200_map\n".equals(Files.readString(new File(destMulti, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)),
                    label + ": v200 shader_map.tsv");
            check("from_v200\n".equals(Files.readString(new File(destMulti, "shader_files.tsv").toPath(), StandardCharsets.UTF_8)),
                    label + ": v200 shader_files.tsv");
            check(!new File(destMulti, "shader_pairs.tsv").exists(), label + ": no base shader_pairs.tsv leak");
            check(!new File(destMulti, "shader_facts.tsv").exists(), label + ": no base shader_facts.tsv leak");
            check(!new File(destMulti, "shader_optional.tsv").exists(), label + ": no v110 leak");
        }

        // 15d. Unlisted build selector and short (<16-hex) prefix fall back to shaders/base.
        for (String sel : new String[] {"9.9.9", "aaaabbbbccccddd"}) {
            PnkStore.deleteQuietly(destMulti);
            PnkStore.placeForPack(pnkRoot, repo, idMulti, sel);
            String label = "fallback selector=" + sel;
            check("base_map\n".equals(Files.readString(new File(destMulti, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)),
                    label + ": falls back to shaders/base");
            check("base_pairs\n".equals(Files.readString(new File(destMulti, "shader_pairs.tsv").toPath(), StandardCharsets.UTF_8)),
                    label + ": keeps base shader_pairs.tsv");
            check(!new File(destMulti, "shader_optional.tsv").exists(), label + ": no v110 leak");
            check(!new File(destMulti, "shader_files.tsv").exists(), label + ": no v200 leak");
        }

        // Without package row on a multi-version kit, null buildSelector falls back to shaders/base.
        writeFile(kdMulti, "profile/game.tsv", multiGameTsv.replace("package\tv1507328\n", ""));
        PnkStore.deleteQuietly(destMulti);
        PnkStore.placeForPack(pnkRoot, repo, idMulti, null);
        check("base_map\n".equals(Files.readString(new File(destMulti, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)),
                "null without package falls back to shaders/base");
        check(!new File(destMulti, "shader_optional.tsv").exists(), "null without package: no v110 leak");

        // All builds sharing one non-base mode use it when buildSelector is null.
        String idShared = "0100333300003000";
        File kdShared = PnkStore.kitDir(pnkRoot, idShared);
        writeInstalledMeta(pnkRoot, idShared, "2.0.0");
        writeFile(kdShared, "kit.toml",
                "format = \"pnk/1\"\n"
                + "[builds.\"2.0.0\"]\nshaders = \"standalone:v200\"\n"
                + "[builds.\"2.0.1\"]\nshaders = \"standalone:v200\"\n");
        writeFile(kdShared, "shaders/base/shader_facts.tsv", "should_not_copy\n");
        writeFile(kdShared, "shaders/v200/shader_map.tsv", "shared_v200\n");
        File destShared = new File(repo, "games/" + idShared);
        PnkStore.placeForPack(pnkRoot, repo, idShared, null);
        check("shared_v200\n".equals(Files.readString(new File(destShared, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)),
                "shared standalone mode used when buildSelector is null");
        check(!new File(destShared, "shader_facts.tsv").exists(), "shared standalone mode never copies base");

        // Layer order: shaders/ (base then overlay) < seeds/ < profile/; tables/ is ignored.
        String idOrder = "0100444400004000";
        File kdOrder = PnkStore.kitDir(pnkRoot, idOrder);
        writeInstalledMeta(pnkRoot, idOrder, "1.0.0");
        writeFile(kdOrder, "kit.toml",
                "format = \"pnk/1\"\n[builds.\"1.0.0\"]\nshaders = \"base+v110\"\n");
        writeFile(kdOrder, "tables/order_t.tsv", "from_tables\n");
        writeFile(kdOrder, "shaders/base/shader_map.tsv", "from_base\n");
        writeFile(kdOrder, "shaders/v110/shader_map.tsv", "from_v110\n");
        writeFile(kdOrder, "shaders/base/shader_pairs.tsv", "from_base\n");
        writeFile(kdOrder, "profile/shader_pairs.tsv", "from_profile\n");
        File destOrder = new File(repo, "games/" + idOrder);
        PnkStore.placeForPack(pnkRoot, repo, idOrder, "1.0.0");
        check(!new File(destOrder, "order_t.tsv").exists(), "tables/ is not placed");
        check("from_v110\n".equals(Files.readString(new File(destOrder, "shader_map.tsv").toPath(), StandardCharsets.UTF_8)),
                "v110 overlay overrides base shader_map.tsv");
        check("from_profile\n".equals(Files.readString(new File(destOrder, "shader_pairs.tsv").toPath(), StandardCharsets.UTF_8)),
                "profile overrides shaders");

        // 15e. Invalid/traversal modes throw IOException, preserve existing dest, leave no .pnk.tmp.
        String idBad = "0100555500005000";
        File kdBad = PnkStore.kitDir(pnkRoot, idBad);
        writeInstalledMeta(pnkRoot, idBad, "1.0.0");
        writeFile(kdBad, "shaders/base/shader_map.tsv", "base_map\n");
        writeFile(kdBad, "outside/leak.tsv", "leak\n");
        File destBad = new File(repo, "games/" + idBad);
        writeFile(destBad, "sentinel.tsv", "keep_me\n");
        String[] badModes = new String[] {
                "base+../outside",
                "standalone:../outside",
                "base+base",
                "bogus",
                "",
                "base+",
                "standalone:",
                "base+/abs",
                "base+a//b",
                "base+a\\\\b",
                "base+a\\u0000b",
                "base+a:b",
                "base+./v110",
                "base+v110/.",
                "base+v110/"
        };
        for (String badMode : badModes) {
            writeFile(kdBad, "kit.toml",
                    "format = \"pnk/1\"\n[builds.\"1.0.0\"]\nshaders = \"" + badMode + "\"\n");
            boolean threw = false;
            try {
                PnkStore.placeForPack(pnkRoot, repo, idBad, "1.0.0");
            } catch (IOException expected) {
                threw = true;
            }
            check(threw, "invalid shader mode must throw IOException: " + badMode);
            check("keep_me\n".equals(Files.readString(new File(destBad, "sentinel.tsv").toPath(), StandardCharsets.UTF_8)),
                    "existing dest must be preserved on invalid mode: " + badMode);
            check(!new File(destBad, "leak.tsv").exists(), "traversal must not copy leak.tsv: " + badMode);
            check(!new File(repo, "games/" + idBad + ".pnk.tmp").exists(), "no .pnk.tmp left behind: " + badMode);
        }
    }

    /** One kit as the import leaves it: pnk-ops' installed folder in its place, and its .installed.json */
    private static void installFrom(Path opsDir, File root, String name, String titleId) throws Exception {
        Path from = opsDir.resolve("inst_" + name), to = PnkStore.kitDir(root, titleId).toPath();
        try (java.util.stream.Stream<Path> all = Files.walk(from)) {
            for (Path p : (Iterable<Path>) all::iterator) {
                Path t = to.resolve(from.relativize(p).toString());
                if (Files.isDirectory(p)) Files.createDirectories(t); else Files.copy(p, t);
            }
        }
        PnkStore.recordInstall(root, PnkImporter.parseProbeJson(read(opsDir, "probe_" + name + ".json")), PnkImporter.parseInstallJson(read(opsDir, "install_" + name + ".json")));
    }
}
"""


def assert_host_profile(test, g, dump=("main", "rtld", "sdk", "subsdk0")):
    """g's profile.bin as the pack step writes it (gen_runtime_profile.py profile-modules) passes the checks the host's profile_rt_load makes first:
    its size, DM_PROFILE_MAGIC and the schema. A kit's own compiled profile.bin (pnk-profile's PNKPROF) would fail the magic. dump: the modules the
    dump has, which pack_android.py's dump_modules takes of the profile's list"""
    sys.path.insert(0, str(ROOT / "games"))
    sys.path.insert(0, str(ROOT / "engine/peanuts/profile"))
    import gen_runtime_profile as gen
    b = gen.build_profile_bytes(g, modules_override=[m for m in g.words("modules") if m in dump])
    test.assertEqual(len(b), gen.layout_size())
    test.assertEqual(struct.unpack_from("<II", b, 0), (0x504E5052, gen.schema_version()))   # DM_PROFILE_MAGIC (profile_rt.h), DM_PROFILE_SCHEMA_VERSION
    test.assertNotEqual(b[:4], b"PNKP")


class CompatWiring(unittest.TestCase):
    def test_fix_tables_reach_the_host(self):
        """the launcher names the signed kits' tables in DM_COMPAT_KITS; rt-gpu-hal's pn_compat_load_kits, which the core calls before any device, loads each"""
        game = (ROOT / "app/src/main/java/dev/peanuts/app/GameActivity.java").read_text(encoding="utf-8")
        self.assertIn('env.add("DM_COMPAT_KITS=" + compat.env())', game)
        self.assertIn("for (String n : compat.notes) Native.note(n);", game)
        loader = (ROOT / "crates/rt-gpu-hal/src/compat.rs").read_text(encoding="utf-8")
        self.assertIn("pub unsafe extern \"C\" fn pn_compat_load_kits(", loader)
        self.assertIn("uint32_t pn_compat_load_kits(const char *spec);", (ROOT / "engine/include/pn_gpu_hal.h").read_text(encoding="utf-8"))
        self.assertIn('pub const PN_COMPAT_KITS_ENV: &str = "DM_COMPAT_KITS";', loader)


class PnkImporterTests(unittest.TestCase):
    def test_a_kit_game_tsv_makes_the_hosts_profile(self):
        """A .pnk kit's game plays with the host's own profile.bin: the pack step writes it from the game.tsv the kit placed (--own-profile), never the kit's"""
        sys.path.insert(0, str(ROOT / "games"))
        import game as game_mod
        with tempfile.TemporaryDirectory() as td:
            d = Path(td) / "0100BBBB00002000"
            d.mkdir()
            (d / "game.tsv").write_text("title_id\t0x0100BBBB00002000\nprogram_id\t0x0100BBBB00002000\nname\tBeta Game\nstatus\tbring-up\n"
                                        "romfs_marker\tData/x.bin\nmem_reserve\t0x100000000\nmem_alias\t0x10000000\nmodules\tmain rtld sdk\n", encoding="utf-8")
            assert_host_profile(self, game_mod.Game(d))
        pack = (ROOT / "scripts/pack_android.py").read_text(encoding="utf-8")
        self.assertIn("own_profile = a.own_profile or ", pack)
        service = (ROOT / "app/src/ondevice/java/dev/peanuts/app/PackService.java").read_text(encoding="utf-8")
        self.assertRegex(service, r'PnkStore\.installedMeta\(this, j\.titleId\(\)\) != null\) \{\s*argv = java\.util\.Arrays\.copyOf\(argv, argv\.length \+ 1\);\s*argv\[argv\.length - 1\] = "--own-profile";')


    def test_the_host_never_gets_the_kits_profile_bin(self):
        self.assertNotIn("PnkStore.profileBinOf", (ROOT / "app/src/main/java/dev/peanuts/build/GenericProfile.java").read_text(encoding="utf-8"),
                         "the kit's compiled profile.bin never goes to the host, whose profile_rt_load refuses its magic")

    def test_store_matches_the_launcher(self):
        store_src = PNK_STORE_JAVA.read_text(encoding="utf-8")
        self.assertIn("static final int CODE_COLUMN = 48;", KITS_JAVA.read_text(encoding="utf-8"))
        self.assertIn("CODE_COLUMN = 48;", store_src)
        self.assertIn("isRejectedRawProfileName", store_src)
        self.assertIn("PnkStore.overlayIndex(PnkStore.dir(app), t, Kits::rowParses)", KITS_JAVA.read_text(encoding="utf-8"))
        for quoted in re.findall(r'"([^"\\]*(?:\\.[^"\\]*)*)"', store_src):
            for forbidden in ("\u2014", "\u2013", "\u00b7", "\u2022", "!"):
                self.assertNotIn(forbidden, quoted, f"forbidden glyph {forbidden!r} in PnkStore.java: {quoted}")

    def test_capability_sheet_uses_sheet_and_ui_rules(self):
        src = PNK_SHEET_JAVA.read_text(encoding="utf-8")
        self.assertIn("new Sheet(", src)
        self.assertNotIn("AlertDialog.Builder", src)
        self.assertIn("enable(b, false);", src)   # the yes stays off until the player vouches for the file: faded, as the app's own disabled buttons
        self.assertIn("b.setAlpha(on ? 1f : 0.42f);", src)
        kit_import_src = KIT_IMPORT_UI_JAVA.read_text(encoding="utf-8")
        self.assertNotIn("AlertDialog.Builder", kit_import_src)
        self.assertIn("isRejectedRawProfileName", kit_import_src)
        self.assertIn("Details: ", kit_import_src)
        kit_file_src = KIT_FILE_JAVA.read_text(encoding="utf-8")
        self.assertLess(kit_file_src.index("PnkTrust.ensure(app)"), kit_file_src.index("importer.probeKit(f)"), "the project's keys and the revoked ones before the first kit is read")
        self.assertEqual(kit_file_src.count("Kits.pnkCodeProblem("), 2, "a .pnk and a .pnk made from an older .zip")
        self.assertEqual(kit_file_src.count('"It was not used because " + why'), 2, "both say what the check found")
        self.assertIn("KitDetails.unknownSigner(p)", kit_file_src)
        for code in ("revoked", "signature"):   # the library's own codes (pnk-format trust.rs): the player reads why, not only that the file cannot be used
            self.assertIn(f'case "{code}":', kit_import_src)
            self.assertIn(f'PnkError::new("{code}"', (ROOT / "third_party/rust-vendor/pnk-format-1.0.0/src/trust.rs").read_text(encoding="utf-8"))
        # whoever waits for the pick's end hears of it whichever way it ends (ModKitGet blocks on it): every way ends in drop
        drop = kit_file_src[kit_file_src.index("private synchronized void drop() {"):]
        self.assertIn("if (e != null) a.runOnUiThread(e);", drop[:drop.index("\n        }\n")])
        self.assertIn(".gone(this::drop)", kit_file_src)
        self.assertEqual(kit_import_src.count("KitFile.take(a, u, then, KitImportUi::end)"), 2)
        details = (ROOT / "app/src/main/java/dev/peanuts/ui/KitDetails.java").read_text(encoding="utf-8")
        self.assertIn("PnkStore.versionLine(", details)
        self.assertIn("ignored by this app", details)
        self.assertIn("KitDetails.of(p, d)", kit_file_src)
        self.assertIn('"Import .pnk kit"', GAME_SHEET_JAVA.read_text(encoding="utf-8"))
        for path in (PNK_SHEET_JAVA, KIT_IMPORT_UI_JAVA, GAME_SHEET_JAVA):
            text = path.read_text(encoding="utf-8")
            for quoted in re.findall(r'"([^"\\]*(?:\\.[^"\\]*)*)"', text):
                for forbidden in ("\u2014", "\u2013", "\u00b7", "\u2022", "!"):
                    self.assertNotIn(forbidden, quoted, f"forbidden UI glyph {forbidden!r} in {path.name}: {quoted}")

    def test_code_keys_are_one_list(self):
        """PnkStore.CODE_KEYS, the game.tsv keys an unsigned .pnk kit may not change, holds every key Kits keeps for code: WRITES_KEYS (index columns the host
        writes into the code) and KEYED_ROWS but build (the rows the rewriter reads), and each is a key the profiles' reference names"""
        store = PNK_STORE_JAVA.read_text(encoding="utf-8")
        code = set(re.findall(r'"([a-z_0-9]+)"', re.search(r'CODE_KEYS = Collections\.unmodifiableList\(Arrays\.asList\(([^;]*)\)\);', store, re.S).group(1)))
        kits = KITS_JAVA.read_text(encoding="utf-8")
        writes = set(re.findall(r'"([a-z_0-9]+)"', re.search(r'WRITES_KEYS = \{([^}]*)\}', kits).group(1)))
        keyed = set(re.findall(r'"([a-z_0-9]+)"', re.search(r'KEYED_ROWS = Arrays\.asList\(([^)]*)\)', kits).group(1))) - {"build"}
        self.assertEqual(set(), (writes | keyed) - code)
        readers = "".join((ROOT / f).read_text(encoding="utf-8") for f in ("games/README.md", "games/game.py", "app/build.gradle"))
        for key in code:
            self.assertTrue(f"`{key}`" in readers or f"'{key}'" in readers or f'"{key}"' in readers, key + ": no game.tsv key of that name in games/README.md, game.py or build.gradle")

    def test_a_changed_kit_is_said_everywhere_a_build_is(self):
        """A pack built with another .pnk kit (PnkStore.changedSince) needs a build, and every place that says a game is built says so instead"""
        gs = GAME_SHEET_JAVA.read_text(encoding="utf-8")
        self.assertIn('PnkStore.changedSince(a, titleId, title.packDir) ? "Build needed" : "Built"', gs)   # the Build tile
        self.assertIn("if (kitChanged) warning = dev.peanuts.build.PnkStore.KIT_CHANGED;", gs)    # the Rebuild card
        lib = (ROOT / "app/src/main/java/dev/peanuts/ui/Library.java").read_text(encoding="utf-8")
        self.assertIn('return kitChanged(r) ? "Build needed" : "Ready";', lib)   # the Home tile's state
        self.assertIn('"Build needed, the build kit changed"', lib)              # the cover
        self.assertIn("if (PnkStore.changedSince(c, titleId, pack)) return FIX_BUILD;", KITS_JAVA.read_text(encoding="utf-8"))   # Prepare, Rebuild
        od = (ROOT / "app/src/ondevice/java/dev/peanuts/app/Ondevice.java").read_text(encoding="utf-8")
        self.assertIn("kitChanged ? dev.peanuts.build.PnkStore.KIT_CHANGED", od)   # the Update the build? question

    def test_baseline_window_is_the_apps(self):
        """The library's [F .. E] (crates/rt-config, which crates/android-pack-jni reads) is packer/env_switches.py's window(): a kit's baseline is judged against the default gates this app has"""
        sys.path.insert(0, str(ROOT / "packer"))
        import env_switches
        rust = (ROOT / "crates/rt-config/src/epochs.rs").read_text(encoding="utf-8")
        have = tuple(int(re.search(rf"pub const {n}: u32 = (\d+);", rust).group(1)) for n in ("PN_EPOCH_FLOOR", "PN_EPOCH_CURRENT"))
        self.assertEqual(have, env_switches.window(), "move PN_EPOCH_FLOOR / PN_EPOCH_CURRENT with the default gates")

    def test_nx_pack_tools_packages_baseline_epoch_tables(self):
        """nxPackTools must package env_switches.tsv and env_gates_retired.tsv so on-device --own-profile builds accept kits with baseline >= 1"""
        gradle = (ROOT / "app/build.gradle").read_text(encoding="utf-8")
        m = re.search(r"tasks\.register\('nxPackTools',\s*Zip\)\s*\{(.+?)\n\s*\}", gradle, re.DOTALL)
        self.assertIsNotNone(m, "nxPackTools task not found in app/build.gradle")
        block = m.group(1)
        self.assertIn("peanuts-docs/reference/env_switches.tsv", block)
        self.assertIn("peanuts-docs/reference/env_gates_retired.tsv", block)

    @unittest.skipUnless(
        shutil.which("javac") and shutil.which("java") and shutil.which("cargo"),
        "JDK 17 and Cargo required",
    )
    def test_pnk_importer_parses_live_pnk_ops_json_on_jvm(self):
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            ops_dir = d / "ops"
            cargo_cmd = [
                "cargo",
                "run",
                "--manifest-path",
                str(ROOT / "crates/Cargo.toml"),
                "-p",
                "android-pack-jni",
                "--example",
                "pnk_ops_json",
                "--locked",
                "--offline",
                "--",
                str(ops_dir),
            ]
            cargo_res = subprocess.run(cargo_cmd, cwd=ROOT, capture_output=True, text=True)
            self.assertEqual(cargo_res.returncode, 0, cargo_res.stdout + cargo_res.stderr)

            json_pkg = d / "src/org/json"
            json_pkg.mkdir(parents=True)
            (json_pkg / "JSONException.java").write_text(ORG_JSON_EXCEPTION, encoding="utf-8")
            (json_pkg / "JsonParser.java").write_text(ORG_JSON_SHIM, encoding="utf-8")
            (json_pkg / "JSONObject.java").write_text(ORG_JSON_OBJECT_JAVA, encoding="utf-8")
            (json_pkg / "JSONArray.java").write_text(ORG_JSON_ARRAY_JAVA, encoding="utf-8")
            ctx_pkg = d / "src/android/content"
            ctx_pkg.mkdir(parents=True)
            (ctx_pkg / "Context.java").write_text(ANDROID_CONTEXT_JAVA, encoding="utf-8")
            test_file = d / "PnkImporterJvmTest.java"
            test_file.write_text(JVM_TEST_JAVA, encoding="utf-8")

            cls_dir = d / "cls"
            cls_dir.mkdir()
            srcs = [
                json_pkg / "JSONException.java",
                json_pkg / "JsonParser.java",
                json_pkg / "JSONObject.java",
                json_pkg / "JSONArray.java",
                ctx_pkg / "Context.java",
                PNK_NATIVE_JAVA,
                PNK_IMPORTER_JAVA,
                PNK_STORE_JAVA,
                test_file,
            ]
            javac_res = subprocess.run(
                ["javac", "-Xlint:all,-try", "-Werror", "-encoding", "UTF-8", "-d", str(cls_dir), *map(str, srcs)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(javac_res.returncode, 0, javac_res.stdout + javac_res.stderr)

            java_res = subprocess.run(
                ["java", "-cp", str(cls_dir), "dev.peanuts.build.PnkImporterJvmTest", str(ops_dir)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(java_res.returncode, 0, java_res.stdout + java_res.stderr)
            self.assertEqual(java_res.stdout.strip(), "ok")

            # Confirm games/game.py loads both materialized game.tsv files cleanly.
            sys.path.insert(0, str(ROOT / "games"))
            import game as game_mod
            pack_games = d / "store_work/pack_repo/games"
            ga = game_mod.Game(pack_games / "0100AAAA00001000")
            self.assertEqual(ga.title_id, 0x0100AAAA00001000)
            self.assertIn("main", ga.words("modules"))
            self.assertEqual(ga.builds()["0"]["display"], "1.0.0")
            # the pack step's --own-profile (scripts/pack_android.py) makes the host's profile.bin from this placed game.tsv
            assert_host_profile(self, ga)
            gb = game_mod.Game(pack_games / "0100BBBB00002000")
            self.assertEqual(gb.title_id, 0x0100BBBB00002000)
            self.assertIn("main", gb.words("modules"))
            self.assertEqual(gb.get("status"), "bring-up")


    @unittest.skipUnless(
        shutil.which("javac") and shutil.which("java"),
        "JDK required",
    )
    def test_pnk_store_v1_shader_layouts_on_jvm(self):
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            json_pkg = d / "src/org/json"
            json_pkg.mkdir(parents=True)
            (json_pkg / "JSONException.java").write_text(ORG_JSON_EXCEPTION, encoding="utf-8")
            (json_pkg / "JsonParser.java").write_text(ORG_JSON_SHIM, encoding="utf-8")
            (json_pkg / "JSONObject.java").write_text(ORG_JSON_OBJECT_JAVA, encoding="utf-8")
            (json_pkg / "JSONArray.java").write_text(ORG_JSON_ARRAY_JAVA, encoding="utf-8")
            ctx_pkg = d / "src/android/content"
            ctx_pkg.mkdir(parents=True)
            (ctx_pkg / "Context.java").write_text(ANDROID_CONTEXT_JAVA, encoding="utf-8")
            test_file = d / "PnkImporterJvmTest.java"
            test_file.write_text(JVM_TEST_JAVA, encoding="utf-8")

            cls_dir = d / "cls"
            cls_dir.mkdir()
            srcs = [
                json_pkg / "JSONException.java",
                json_pkg / "JsonParser.java",
                json_pkg / "JSONObject.java",
                json_pkg / "JSONArray.java",
                ctx_pkg / "Context.java",
                PNK_NATIVE_JAVA,
                PNK_IMPORTER_JAVA,
                PNK_STORE_JAVA,
                test_file,
            ]
            javac_res = subprocess.run(
                ["javac", "-Xlint:all,-try", "-Werror", "-encoding", "UTF-8", "-d", str(cls_dir), *map(str, srcs)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(javac_res.returncode, 0, javac_res.stdout + javac_res.stderr)

            work_dir = d / "pnk_v1_shaders"
            java_res = subprocess.run(
                ["java", "-cp", str(cls_dir), "dev.peanuts.build.PnkImporterJvmTest", "--shaders-only", str(work_dir)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(java_res.returncode, 0, java_res.stdout + java_res.stderr)
            self.assertEqual(java_res.stdout.strip(), "ok")

            gv_dir = d / "pnk_guest_vulkan"
            gv_res = subprocess.run(
                ["java", "-cp", str(cls_dir), "dev.peanuts.build.PnkImporterJvmTest", "--guest-vulkan-only", str(gv_dir)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(gv_res.returncode, 0, gv_res.stdout + gv_res.stderr)
            self.assertEqual(gv_res.stdout.strip(), "ok")

            fr_dir = d / "pnk_fps_rates"
            fr_res = subprocess.run(
                ["java", "-cp", str(cls_dir), "dev.peanuts.build.PnkImporterJvmTest", "--fps-rates-only", str(fr_dir)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(fr_res.returncode, 0, fr_res.stdout + fr_res.stderr)
            self.assertEqual(fr_res.stdout.strip(), "ok")


if __name__ == "__main__":
    unittest.main()
