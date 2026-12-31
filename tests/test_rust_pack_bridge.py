# Peanuts Native — Java Bridge & CLI Contract Tests
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Unit and live Rust->Java contract tests for PnkNative, RustPackBridge, and peanuts-pack CLI."""

from __future__ import annotations

import json
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PNK_NATIVE_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkNative.java"
RUST_PACK_BRIDGE_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/RustPackBridge.java"
PEANUTS_PACK_TOML = ROOT / "crates/peanuts-pack/Cargo.toml"

ORG_JSON_EXCEPTION = r"""package org.json;

public class JSONException extends RuntimeException {
    private static final long serialVersionUID = 1L;
    public JSONException(String message) { super(message); }
}
"""

ORG_JSON_PARSER = r"""package org.json;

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

    public long getLong(String k) {
        Object v = map.get(k);
        if (!(v instanceof Number)) throw new JSONException("Missing long: " + k);
        return ((Number) v).longValue();
    }

    public long optLong(String k, long fallback) {
        Object v = map.get(k);
        return v instanceof Number ? ((Number) v).longValue() : fallback;
    }

    public boolean optBoolean(String k, boolean fallback) {
        Object v = map.get(k);
        return v instanceof Boolean ? (Boolean) v : fallback;
    }

    public JSONArray getJSONArray(String k) {
        Object v = map.get(k);
        if (!(v instanceof JSONArray)) throw new JSONException("Missing array: " + k);
        return (JSONArray) v;
    }

    public JSONArray optJSONArray(String k) {
        Object v = map.get(k);
        return v instanceof JSONArray ? (JSONArray) v : null;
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
    public JSONObject getJSONObject(int index) {
        Object v = items.get(index);
        if (!(v instanceof JSONObject)) throw new JSONException("Not a JSONObject at " + index);
        return (JSONObject) v;
    }
    public String getString(int index) {
        Object v = items.get(index);
        if (!(v instanceof String)) throw new JSONException("Not a String at " + index);
        return (String) v;
    }
}
"""

JVM_TEST_JAVA = r"""package dev.peanuts.build;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;

public final class RustPackBridgeJvmTest {
    private static void check(boolean cond, String msg) {
        if (!cond) throw new AssertionError(msg);
    }

    private static String read(Path dir, String name) throws Exception {
        return Files.readString(dir.resolve(name), StandardCharsets.UTF_8);
    }

    public static void main(String[] args) throws Exception {
        Path opsDir = Path.of(args[0]);

        // 1. PnkNative safely returns native_unavailable when libpeanuts_pack.so is absent.
        try {
            RustPackBridge.parseSplitJson(PnkNative.splitShaders("missing", "out", "auto"));
            throw new AssertionError("Expected native_unavailable for splitShaders");
        } catch (RustPackBridge.PackBridgeException expected) {
            check("native_unavailable".equals(expected.code), "unexpected split code: " + expected.code);
        }

        try {
            RustPackBridge.parseExtractJson(PnkNative.extractArchive("missing.romfs", "out", ""));
            throw new AssertionError("Expected native_unavailable for extractArchive");
        } catch (RustPackBridge.PackBridgeException expected) {
            check("native_unavailable".equals(expected.code), "unexpected extract code: " + expected.code);
        }

        try {
            RustPackBridge.parseRewritePackJson(
                    PnkNative.rewritePack("missing.nup", "out", "game", "", "", ""));
            throw new AssertionError("Expected native_unavailable for rewritePack");
        } catch (RustPackBridge.PackBridgeException expected) {
            check("native_unavailable".equals(expected.code), "unexpected rewritePack code: " + expected.code);
        }

        // 2. Live Rust->Java JSON contract parsing from pnk_ops_json.
        String splitOkJson = read(opsDir, "split_ok.json");
        String splitErrJson = read(opsDir, "split_err.json");
        String extractOkJson = read(opsDir, "extract_ok.json");
        String extractErrJson = read(opsDir, "extract_err.json");
        String rewriteOkJson = read(opsDir, "rewrite_ok.json");
        String rewritePackOkJson = read(opsDir, "rewrite_pack_ok.json");
        String compileOkJson = read(opsDir, "compile.json");

        RustPackBridge.SplitResult sr = RustPackBridge.parseSplitJson(splitOkJson);
        check("romfs".equals(sr.mode), "expected romfs mode, got " + sr.mode);
        check(sr.shaderCount == 2, "expected shaderCount=2, got " + sr.shaderCount);
        check(sr.uniqueCount == 2, "expected uniqueCount=2, got " + sr.uniqueCount);
        check(sr.mapPath != null && sr.mapPath.endsWith("shader_map.tsv"), "bad mapPath: " + sr.mapPath);
        check(sr.elapsedMs >= 0, "negative elapsedMs");

        try {
            RustPackBridge.parseSplitJson(splitErrJson);
            throw new AssertionError("Expected split_arg error");
        } catch (RustPackBridge.PackBridgeException expected) {
            check("split_arg".equals(expected.code), "expected split_arg, got " + expected.code);
        }

        RustPackBridge.ExtractResult er = RustPackBridge.parseExtractJson(extractOkJson);
        check("romfs".equals(er.format), "expected romfs format, got " + er.format);
        check(er.extractedFiles == 1, "expected extractedFiles=1");
        check(er.totalBytes > 0, "expected positive totalBytes");
        check(er.elapsedMs >= 0, "negative elapsedMs");

        try {
            RustPackBridge.parseExtractJson(extractErrJson);
            throw new AssertionError("Expected path_traversal error");
        } catch (RustPackBridge.PackBridgeException expected) {
            check("path_traversal".equals(expected.code), "expected path_traversal, got " + expected.code);
        }

        RustPackBridge.RewriteResult rr = RustPackBridge.parseRewriteJson(rewriteOkJson);
        check(rr.patchedSha256 != null && rr.patchedSha256.length() == 64, "bad sha256");

        RustPackBridge.RewritePackResult rpr = RustPackBridge.parseRewritePackJson(rewritePackOkJson);
        check(rpr.modulesCount == 2 && rpr.modules.size() == 2, "expected 2 pack modules");
        check("main".equals(rpr.modules.get(0).name), "expected first module main");
        check("sdk".equals(rpr.modules.get(1).name), "expected second module sdk");
        check(rpr.modules.get(0).buildId.length() == 32, "bad buildId");
        RustPackBridge.RewritePackResult red = RustPackBridge.parseRewritePackJson(
                "{\"ok\":true,\"modules_count\":1,\"modules\":[{\"name\":\"main\",\"build_id\":\"\",\"input_sha256\":\"\",\"patched_sha256\":\"\",\"log\":[\"[RED] main: x\"]}]}");
        check(red.modules.get(0).log.equals(java.util.Arrays.asList("[RED] main: x")), "the rewriter's lines");
        check(rpr.modules.get(0).inputSha256.length() == 64, "bad inputSha256");
        check(rpr.modules.get(0).patchedSha256.length() == 64, "bad patchedSha256");

        RustPackBridge.CompileResult cr = RustPackBridge.parseCompileJson(compileOkJson);
        check("0100000000010000".equals(cr.titleId), "bad titleId");
        check("nintendo_sead_v1".equals(cr.enginePreset), "bad preset");
        check(cr.engineBaseline == 4 && cr.bytesWritten > 0, "bad compile result");

        // 3. Mocked RustPackBridge Backend round-trip.
        String canBuildOkJson = Files.readString(opsDir.resolve("can_build.json"), StandardCharsets.UTF_8);
        RustPackBridge bridge = new RustPackBridge(new RustPackBridge.Backend() {
            @Override public String canBuild(String in, String prof, String env) { return canBuildOkJson; }
            @Override public String splitShaders(String in, String out, String mode) { return splitOkJson; }
            @Override public String extractArchive(String arch, String out, String flt) { return extractOkJson; }
            @Override public String rewriteNso(String nso, String out, String mod, String tgt) { return rewriteOkJson; }
            @Override public String rewritePack(String d, String o, String g, String s, String m, String v) { return rewritePackOkJson; }
            @Override public String compileProfile(String rt, String out) { return compileOkJson; }
        });

        RustPackBridge.CanBuildResult cb = bridge.canBuild(opsDir.toFile(), null, java.util.Map.of("FOO", "bar"));
        check("native".equals(cb.mode) && "dir".equals(cb.inputKind) && cb.isNative() && cb.isBuildable(), "bridge canBuild mode/kind");
        check(!cb.needsOodle && !cb.needsRuntimeCapture && cb.reasons.isEmpty() && cb.missingFormats.isEmpty(), "bridge canBuild flags");
        RustPackBridge.CanBuildResult hybridCb = RustPackBridge.parseCanBuildJson(
            "{\"mode\":\"hybrid_python_split\",\"input_kind\":\"nup\",\"reasons\":[\"ue3\"],\"missing_formats\":[\"ue3_oodle\"],\"needs_oodle\":true,\"needs_runtime_capture\":false,\"native_import_available\":true}");
        check(!hybridCb.isNative() && hybridCb.isBuildable() && hybridCb.needsOodle, "hybrid canBuild parse");
        check(hybridCb.reasons.size() == 1 && "ue3_oodle".equals(hybridCb.missingFormats.get(0)), "hybrid canBuild arrays");
        check(bridge.splitShaders(new File("in.romfs"), new File("out"), null).uniqueCount == 2, "bridge split");
        check(bridge.extractArchive(new File("in.romfs"), new File("out"), null).extractedFiles == 1, "bridge extract");
        check(bridge.rewriteNso(new File("main.nso"), new File("out"), "main", "android").patchedSha256.length() == 64, "bridge rewrite");
        check(bridge.rewritePack("in.nup", new File("out"), new File("game"), null, "", "").modulesCount == 2, "bridge rewritePack");
        check(bridge.compileProfile(new File("runtime.toml"), new File("profile.bin")).bytesWritten > 0, "bridge compile");

        System.out.println("ok");
    }
}
"""


class RustPackBridgeTests(unittest.TestCase):
    def test_java_bridge_is_pure_java_and_collision_free(self):
        bridge_src = RUST_PACK_BRIDGE_JAVA.read_text(encoding="utf-8")
        native_src = PNK_NATIVE_JAVA.read_text(encoding="utf-8")
        cli_toml = PEANUTS_PACK_TOML.read_text(encoding="utf-8")

        self.assertNotIn("import android.", bridge_src)
        self.assertNotIn("PackNative", bridge_src)
        self.assertIn("SPDX-License-Identifier: GPL-3.0-only", bridge_src)
        self.assertIn("nativeSplitShaders", native_src)
        self.assertIn("nativeExtractArchive", native_src)
        self.assertIn("nativeRewritePack", native_src)
        self.assertIn("splitShaders(", native_src)
        self.assertIn("extractArchive(", native_src)
        self.assertIn("rewritePack(", native_src)
        self.assertIn('license = "GPL-3.0-only"', cli_toml)

    @unittest.skipUnless(
        shutil.which("javac") and shutil.which("java") and shutil.which("cargo"),
        "JDK 17 and Cargo required",
    )
    def test_rust_pack_bridge_parses_live_json_on_jdk17(self):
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

            cb_cmd = [
                "cargo",
                "run",
                "--manifest-path",
                str(ROOT / "crates/Cargo.toml"),
                "-p",
                "peanuts-pack",
                "--locked",
                "--offline",
                "--",
                "can-build",
                str(ops_dir),
                "--json",
            ]
            cb_res = subprocess.run(cb_cmd, cwd=ROOT, capture_output=True, text=True)
            self.assertEqual(cb_res.returncode, 0, cb_res.stdout + cb_res.stderr)
            (ops_dir / "can_build.json").write_text(cb_res.stdout, encoding="utf-8")

            json_pkg = d / "src/org/json"
            json_pkg.mkdir(parents=True)
            (json_pkg / "JSONException.java").write_text(ORG_JSON_EXCEPTION, encoding="utf-8")
            (json_pkg / "JsonParser.java").write_text(ORG_JSON_PARSER, encoding="utf-8")
            (json_pkg / "JSONObject.java").write_text(ORG_JSON_OBJECT_JAVA, encoding="utf-8")
            (json_pkg / "JSONArray.java").write_text(ORG_JSON_ARRAY_JAVA, encoding="utf-8")
            test_file = d / "RustPackBridgeJvmTest.java"
            test_file.write_text(JVM_TEST_JAVA, encoding="utf-8")

            cls_dir = d / "cls"
            cls_dir.mkdir()
            srcs = [
                json_pkg / "JSONException.java",
                json_pkg / "JsonParser.java",
                json_pkg / "JSONObject.java",
                json_pkg / "JSONArray.java",
                PNK_NATIVE_JAVA,
                RUST_PACK_BRIDGE_JAVA,
                test_file,
            ]
            javac_res = subprocess.run(
                ["javac", "-Xlint:all,-try", "-Werror", "-encoding", "UTF-8", "-d", str(cls_dir), *map(str, srcs)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(javac_res.returncode, 0, javac_res.stdout + javac_res.stderr)

            java_res = subprocess.run(
                ["java", "-cp", str(cls_dir), "dev.peanuts.build.RustPackBridgeJvmTest", str(ops_dir)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(java_res.returncode, 0, java_res.stdout + java_res.stderr)
            self.assertEqual(java_res.stdout.strip(), "ok")

            # Also verify peanuts-pack CLI JSON output directly against RustPackBridge expectations.
            cli_out_dir = d / "cli_split"
            cli_cmd = [
                "cargo",
                "run",
                "--manifest-path",
                str(ROOT / "crates/Cargo.toml"),
                "-p",
                "peanuts-pack",
                "--locked",
                "--offline",
                "--",
                "split-shaders",
                str(ops_dir / "fixture.romfs"),
                str(cli_out_dir),
                "--mode",
                "romfs",
                "--json",
            ]
            cli_res = subprocess.run(cli_cmd, cwd=ROOT, capture_output=True, text=True)
            self.assertEqual(cli_res.returncode, 0, cli_res.stdout + cli_res.stderr)
            payload = json.loads(cli_res.stdout)
            self.assertTrue(payload["ok"])
            self.assertEqual(payload["mode"], "romfs")
            self.assertEqual(payload["unique_count"], 2)

            cli_pack_out = d / "cli_rewrite_pack"
            cli_pack_cmd = [
                "cargo",
                "run",
                "--manifest-path",
                str(ROOT / "crates/Cargo.toml"),
                "-p",
                "peanuts-pack",
                "--locked",
                "--offline",
                "--",
                "rewrite-pack",
                f"{ops_dir / 'fixture_pack.nup'}#update/65536",
                str(cli_pack_out),
                str(ops_dir / "fixture_game"),
                "--sdk-patches",
                str(ops_dir / "fixture_sdk_patches.tsv"),
                "--json",
            ]
            cli_pack_res = subprocess.run(cli_pack_cmd, cwd=ROOT, capture_output=True, text=True)
            self.assertEqual(cli_pack_res.returncode, 0, cli_pack_res.stdout + cli_pack_res.stderr)
            pack_payload = json.loads(cli_pack_res.stdout)
            self.assertTrue(pack_payload["ok"])
            self.assertEqual(pack_payload["modules_count"], 2)
            for mod in ("main", "sdk"):
                self.assertEqual(
                    (cli_pack_out / f"{mod}.patched.bin").read_bytes(),
                    (ops_dir / "rewrite_pack_out" / f"{mod}.patched.bin").read_bytes(),
                )


if __name__ == "__main__":
    unittest.main()
