"""Unit and live Rust->Java contract tests for PackNative, PnkImporter, and PnkCapabilitySheet."""

from __future__ import annotations

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PACK_NATIVE_JAVA = ROOT / "app/src/ondevice/java/dev/peanuts/app/PackNative.java"
PNK_IMPORTER_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkImporter.java"
PNK_SHEET_JAVA = ROOT / "app/src/main/java/dev/peanuts/ui/PnkCapabilitySheet.java"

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

import dev.peanuts.app.PackNative;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.concurrent.atomic.AtomicInteger;

public final class PnkImporterJvmTest {
    private static void check(boolean cond, String msg) {
        if (!cond) throw new AssertionError(msg);
    }

    private static String read(Path dir, String name) throws Exception {
        return Files.readString(dir.resolve(name), StandardCharsets.UTF_8);
    }

    public static void main(String[] args) throws Exception {
        Path opsDir = Path.of(args[0]);

        // 1. PackNative safely returns structured JSON error when native library is absent.
        String unavailable = PackNative.probeKit("missing.pnk");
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
        check(t0.verifiedKeyIds.size() == 1, "expected 1 verified key");
        check(t0.engineBaseline == 4, "expected engine_baseline=4");
        check(t0.isWithinBaselineWindow(0, 4), "baseline 4 within [0..4]");
        check(t0.baselineStatus == PnkImporter.BaselineStatus.IN_WINDOW_WITH_HOLDS, "expected IN_WINDOW_WITH_HOLDS");
        check(t0.hasHolds() && t0.engineHolds.size() == 1, "expected 1 hold");
        check("gpu.tex_dead_sweep_v2".equals(t0.engineHolds.get(0).gate), "unexpected hold gate");
        check(t0.capabilities.runtimeTuning == PnkImporter.CapabilityState.AUTO_ALLOWED, "Tier 0 runtimeTuning");
        check(t0.capabilities.contentRecipes == PnkImporter.CapabilityState.AUTO_ALLOWED, "Tier 0 contentRecipes");
        check(t0.modules.containsKey("profile") && t0.modules.containsKey("seeds"), "expected profile & seeds modules");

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

        System.out.println("ok");
    }
}
"""


class PnkImporterTests(unittest.TestCase):
    def test_capability_sheet_uses_sheet_and_ui_rules(self):
        src = PNK_SHEET_JAVA.read_text(encoding="utf-8")
        self.assertIn("new Sheet(", src)
        self.assertNotIn("AlertDialog.Builder", src)
        self.assertIn("allowTier2", src)
        self.assertIn("importer.installKit(", src)
        for forbidden in ("—", "–", "·", "•", "!"):
            # Ignore Java '!=' / '!cond' operators when checking '!'
            if forbidden == "!":
                for line in src.splitlines():
                    for quoted in line.split('"')[1::2]:
                        self.assertNotIn("!", quoted, f"exclamation mark in UI string: {quoted}")
            else:
                self.assertNotIn(forbidden, src, f"forbidden UI glyph {forbidden!r} in PnkCapabilitySheet.java")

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
            test_file = d / "PnkImporterJvmTest.java"
            test_file.write_text(JVM_TEST_JAVA, encoding="utf-8")

            cls_dir = d / "cls"
            cls_dir.mkdir()
            srcs = [
                json_pkg / "JSONException.java",
                json_pkg / "JsonParser.java",
                json_pkg / "JSONObject.java",
                json_pkg / "JSONArray.java",
                PACK_NATIVE_JAVA,
                PNK_IMPORTER_JAVA,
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


if __name__ == "__main__":
    unittest.main()
