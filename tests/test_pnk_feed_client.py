# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""JVM unit tests for PnkTrust, PnkFeedClient, PnkStore.overlayIndex tier gating/supersede, and PnkMigration."""

from __future__ import annotations

import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PNK_NATIVE_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkNative.java"
PNK_IMPORTER_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkImporter.java"
PNK_STORE_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkStore.java"
PNK_FEED_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkFeed.java"
PNK_TRUST_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkTrust.java"
PNK_FEED_CLIENT_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkFeedClient.java"
KIT_STAGE_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/KitStage.java"
KIT_RUN_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/KitRun.java"
KIT_TEST_REPORT_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/KitTestReport.java"
KIT_NOTES_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/KitNotes.java"
KIT_SOURCES_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/KitSources.java"
PNK_MIGRATION_JAVA = ROOT / "app/src/main/java/dev/peanuts/build/PnkMigration.java"

sys.path.insert(0, str(ROOT / "tests"))
import test_pnk_importer as ti


ASSET_MANAGER_JAVA = r"""
package android.content.res;

import java.io.FileNotFoundException;
import java.io.IOException;
import java.io.InputStream;

public class AssetManager {
    public InputStream open(String fileName) throws IOException {
        throw new FileNotFoundException(fileName);
    }
}
"""

ANDROID_CONTEXT_EXT_JAVA = r"""
package android.content;

import android.content.res.AssetManager;
import java.io.File;

public class Context {
    private final File filesDir;
    private final File cacheDir;
    private final AssetManager assets = new AssetManager();

    public Context(File filesDir, File cacheDir) {
        this.filesDir = filesDir;
        this.cacheDir = cacheDir;
    }

    public File getFilesDir() { return filesDir; }
    public File getCacheDir() { return cacheDir; }
    public AssetManager getAssets() { return assets; }
}
"""

ANDROID_PREFS_JAVA = r"""
package android.content;

public interface SharedPreferences {
    String getString(String key, String defValue);
    long getLong(String key, long defValue);
    int getInt(String key, int defValue);
    boolean getBoolean(String key, boolean defValue);
    java.util.Map<String, ?> getAll();
    Editor edit();

    interface Editor {
        Editor putString(String key, String value);
        Editor putLong(String key, long value);
        Editor putInt(String key, int value);
        Editor putBoolean(String key, boolean value);
        Editor remove(String key);
        boolean commit();
        void apply();
    }
}
"""

BUILD_CONFIG_JAVA = r"""
package dev.peanuts.app;

public final class BuildConfig {
    public static final String VERSION_NAME = "0.2.3";
    public static final int VERSION_CODE = 200300;
    public static final String NX_COMMIT = "test";
    public static final boolean NX_RELEASE = Boolean.parseBoolean("true");
    private BuildConfig() {}
}
"""

PREFS_JAVA = r"""
package dev.peanuts.app;

import android.content.Context;
import android.content.SharedPreferences;
import java.util.HashMap;
import java.util.Map;

public final class Prefs {
    private static final Map<String, MemPrefs> STORES = new HashMap<>();
    public static boolean failNextCommit;
    private Prefs() {}

    public static SharedPreferences open(Context c, String name) {
        return STORES.computeIfAbsent(name, k -> new MemPrefs());
    }

    private static final class MemPrefs implements SharedPreferences {
        final Map<String, Object> data = new HashMap<>();
        @Override public String getString(String k, String d) { Object v = data.get(k); return v instanceof String ? (String) v : d; }
        @Override public long getLong(String k, long d) { Object v = data.get(k); return v instanceof Long ? (Long) v : d; }
        @Override public int getInt(String k, int d) { Object v = data.get(k); return v instanceof Integer ? (Integer) v : d; }
        @Override public boolean getBoolean(String k, boolean d) { Object v = data.get(k); return v instanceof Boolean ? (Boolean) v : d; }
        @Override public Map<String, ?> getAll() { return data; }
        @Override public Editor edit() { return new MemEditor(data); }
    }

    private static final class MemEditor implements SharedPreferences.Editor {
        final Map<String, Object> target;
        final Map<String, Object> staged = new HashMap<>();
        MemEditor(Map<String, Object> target) { this.target = target; }
        @Override public SharedPreferences.Editor putString(String k, String v) { staged.put(k, v); return this; }
        @Override public SharedPreferences.Editor putLong(String k, long v) { staged.put(k, v); return this; }
        @Override public SharedPreferences.Editor putInt(String k, int v) { staged.put(k, v); return this; }
        @Override public SharedPreferences.Editor putBoolean(String k, boolean v) { staged.put(k, v); return this; }
        @Override public SharedPreferences.Editor remove(String k) { staged.put(k, null); return this; }
        @Override public boolean commit() {
            if (failNextCommit) {
                failNextCommit = false;
                staged.clear();
                return false;
            }
            for (Map.Entry<String, Object> e : staged.entrySet()) {
                if (e.getValue() == null) target.remove(e.getKey());
                else target.put(e.getKey(), e.getValue());
            }
            staged.clear();
            return true;
        }
        @Override public void apply() { commit(); }
    }
}
"""

STREAMS_JAVA = r"""
package dev.peanuts.app;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;

public final class Streams {
    private Streams() {}
    public static byte[] readAll(InputStream in) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buf = new byte[4096];
        for (int n; (n = in.read(buf)) > 0; ) out.write(buf, 0, n);
        return out.toByteArray();
    }
}
"""

KITS_STUB_JAVA = r"""
package dev.peanuts.build;

import android.content.Context;
import java.io.File;

final class Kits {
    private Kits() {}
    static File dir(Context c) { return new File(c.getFilesDir(), "peanuts/kits"); }
    static java.util.Map<String, String> ownVersions(Context c) { return java.util.Collections.emptyMap(); }
}
"""

LOG_STUB_JAVA = r"""
package android.util;

public final class Log {
    private Log() {}
    public static int i(String tag, String msg) { return 0; }
    public static int w(String tag, String msg) { return 0; }
    public static int e(String tag, String msg) { return 0; }
}
"""

JVM_TEST_JAVA = r"""
package dev.peanuts.build;

import android.content.Context;
import dev.peanuts.app.Prefs;

import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashSet;
import java.util.Locale;
import java.util.Set;

public final class PnkFeedClientJvmTest {
    private static void check(boolean cond, String msg) {
        if (!cond) throw new AssertionError(msg);
    }

    private static String sha256Hex(byte[] b) throws Exception {
        byte[] d = MessageDigest.getInstance("SHA-256").digest(b);
        StringBuilder sb = new StringBuilder(64);
        for (byte x : d) sb.append(String.format(Locale.ROOT, "%02x", x));
        return sb.toString();
    }

    private static void writeFile(File root, String rel, String content) throws IOException {
        File f = new File(root, rel);
        File parent = f.getParentFile();
        if (parent != null) Files.createDirectories(parent.toPath());
        Files.writeString(f.toPath(), content, StandardCharsets.UTF_8);
    }

    public static void main(String[] args) throws Exception {
        Path root = Path.of(args[0]);
        Files.createDirectories(root);
        Context ctx = new Context(root.resolve("files").toFile(), root.resolve("cache").toFile());

        // 0. The player's own kit sources (KitSources): what they typed, and what an index names.
        for (String typed : new String[] {"Some-one/kits", " https://github.com/Some-one/kits ", "github.com/Some-one/kits.git", "https://github.com/Some-one/kits/tree/main/kits"})
            check("Some-one/kits".equals(KitSources.parse(typed)), "source read: " + typed);
        for (String typed : new String[] {null, "", "kits", "https://example.com/Some-one/kits", "a/..", "a b/c", "http://github.com/a/b", "a/b\nc", "example.com/a/b"})
            check(KitSources.parse(typed) == null, "no source: " + typed);
        String h1 = "a".repeat(64), h2 = "B".repeat(64);
        java.util.Map<String, KitSources.Kit> listed = KitSources.read("a/b", h1 + "  kits/0400000000010000-0.9.0.pnk\r\n" + h2 + " *./kits/0400000000010000-0.10.0.pnk\n"
                + h1 + "  0400486024dec000-1.0.pnk\n" + h1 + "  ../0400000000020000-1.0.0.pnk\n" + h1 + "  kits/../0400000000020000-1.0.0.pnk\n"
                + h1 + "  kits/0400000000020000-1.0.0.zip\n" + "abc  0400000000020000-1.0.0.pnk\nREADME\n");
        check(listed.size() == 2, "only the kits an index names inside its repository: " + listed.keySet());
        KitSources.Kit found = listed.get("0400000000010000");
        check(found.version.equals("0.10.0") && found.path.equals("kits/0400000000010000-0.10.0.pnk") && found.sha256.equals("b".repeat(64)), "the newest version of a game");
        check(found.fileName().equals("0400000000010000-0.10.0.pnk"), "its file name");
        check(KitSources.url(found.source, found.path).equals("https://raw.githubusercontent.com/a/b/HEAD/kits/0400000000010000-0.10.0.pnk"), "its address");
        check(listed.containsKey("0400486024DEC000"), "title IDs in upper case");
        check(KitSources.list(ctx).isEmpty() && KitSources.find(ctx, "0400000000010000") == null, "no source until the player adds one");
        Path indexes = ctx.getFilesDir().toPath().resolve("peanuts/kit-sources");
        Files.createDirectories(indexes);
        Files.writeString(indexes.resolve("a~b.sums"), h1 + "  0400000000010000-0.10.0.pnk\n");
        Files.writeString(indexes.resolve("c~d.sums"), h2 + "  0400000000010000-0.10.0.pnk\n" + h2 + "  0100000000010000-1.0.pnk\n");
        Prefs.open(ctx, "kit_sources").edit().putString("list", "a/b\nc/d").commit();
        KitSources.load(ctx);
        check(KitSources.count(ctx, "c/d") == 2 && KitSources.now("0100000000010000") != null, "offline catalog includes both generations");
        check(KitSources.now("0400000000010000").source.equals("a/b"), "first source wins a tie");
        KitSources.remove(ctx, "a/b");
        check(KitSources.now("0400000000010000").source.equals("c/d") && !Files.exists(indexes.resolve("a~b.sums")), "removal reveals the next source");
        KitSources.remove(ctx, "c/d");
        check(KitSources.now("0400000000010000") == null, "no stale offers after removal");

        // 1. HTTPS enforcement and https -> http redirect rejection as IOException.
        check("https://example.com/feed.json".equals(PnkFeedClient.requireHttpsUrl("https://example.com/feed.json")),
                "HTTPS URL accepted");
        for (String bad : new String[] {
                "http://example.com/feed.json",
                "file:///etc/passwd",
                "ftp://example.com/feed.json",
                "https://user:pass@example.com/feed.json",
                ""
        }) {
            boolean threw = false;
            try { PnkFeedClient.requireHttpsUrl(bad); } catch (IllegalArgumentException expected) { threw = true; }
            check(threw, "non-HTTPS URL must be rejected: " + bad);
        }
        boolean redirectBlocked = false;
        try {
            PnkFeedClient.resolveRedirectUrl("https://example.com/feed.json", "http://evil.example/feed.json");
        } catch (IOException expected) {
            redirectBlocked = expected.getMessage().contains("HTTPS");
        }
        check(redirectBlocked, "https -> http redirect must throw IOException");
        check("https://cdn.example.com/feed.json".equals(
                PnkFeedClient.resolveRedirectUrl("https://example.com/a/feed.json", "https://cdn.example.com/feed.json")),
                "https -> https redirect allowed");

        // 2. normalizeSignatureHex: 128-hex, raw 64-byte, and invalid cases.
        String hexSig = "aB".repeat(64);
        check(hexSig.toLowerCase(Locale.ROOT).equals(
                PnkFeedClient.normalizeSignatureHex(hexSig.getBytes(StandardCharsets.UTF_8))),
                "128-hex signature normalized to lowercase");
        byte[] rawSig = new byte[64];
        for (int i = 0; i < rawSig.length; i++) rawSig[i] = (byte) (i + 1); // includes non-ASCII bytes
        check(PnkFeedClient.normalizeSignatureHex(rawSig).length() == 128,
                "raw 64-byte signature converted to 128-hex");
        for (byte[] badSig : new byte[][] {
                new byte[0],
                "abcd".getBytes(StandardCharsets.UTF_8),
                "0".repeat(64).getBytes(StandardCharsets.UTF_8), // 64 ASCII hex chars is neither raw binary nor 128-hex
                "z".repeat(128).getBytes(StandardCharsets.UTF_8)
        }) {
            boolean threw = false;
            try { PnkFeedClient.normalizeSignatureHex(badSig); } catch (IOException expected) { threw = true; }
            check(threw, "invalid signature must throw IOException");
        }

        // 3. Streaming 16 MiB cap enforcement (both declared Content-Length and streaming body).
        boolean overDeclared = false;
        try {
            PnkFeedClient.readBoundedStream(
                    new ByteArrayInputStream(new byte[] {1}),
                    PnkFeed.MAX_CACHED_FEED_BYTES + 1,
                    PnkFeed.MAX_CACHED_FEED_BYTES,
                    null);
        } catch (IOException expected) {
            overDeclared = expected.getMessage().contains("size limit");
        }
        check(overDeclared, "declared oversized content length rejected");
        byte[] smallCapData = new byte[1025];
        boolean overStream = false;
        try {
            PnkFeedClient.readBoundedStream(
                    new ByteArrayInputStream(smallCapData), -1L, 1024L, null);
        } catch (IOException expected) {
            overStream = expected.getMessage().contains("size limit");
        }
        check(overStream, "streaming body exceeding cap rejected");

        // 4. Anti-rollback on serial and RFC 3339 timestamps (including numeric offsets).
        PnkFeedClient.FeedWatermark wm = new PnkFeedClient.FeedWatermark(5L, "2026-12-20T12:00:00Z");
        check(PnkFeedClient.checkAntiRollback(wm, 5L, "2026-12-20T12:00:00Z") == null, "equal serial+ts allowed");
        check(PnkFeedClient.checkAntiRollback(wm, 5L, "2026-12-20T14:00:00+02:00") == null, "equal instant with offset allowed");
        check(PnkFeedClient.checkAntiRollback(wm, 6L, "2026-12-20T14:00:00+03:00") != null, "earlier instant with offset blocked");
        check(PnkFeedClient.checkAntiRollback(wm, 6L, "2026-12-20T13:00:00Z") == null, "newer serial+ts allowed");
        check(PnkFeedClient.checkAntiRollback(wm, 4L, "2026-12-20T13:00:00Z") != null, "lower serial blocked");
        check(PnkFeedClient.checkAntiRollback(wm, 0L, "2026-12-20T13:00:00Z") != null, "zero serial blocked");
        check(PnkFeedClient.checkAntiRollback(wm, 6L, "not-a-timestamp") != null, "bad ts blocked");

        // 5. Signature verification, cache preservation on refusal, a kit for a newer app, fixes kit ID, and size field.
        String tidOk = "0100AAAA00001000";
        String tidNewApp = "0100BBBB00002000";
        String goodSha = sha256Hex("hello-pnk".getBytes(StandardCharsets.UTF_8));
        String feedJson = "{"
                + "\"version\":2,"
                + "\"serial\":10,"
                + "\"channel\":\"stable\","
                + "\"generated_at\":\"2026-12-20T14:00:00Z\","
                + "\"kits\":["
                + "{\"title_id\":\"" + tidOk + "\",\"kit_id\":\"peanuts/alpha\",\"name\":\"Alpha\",\"kit_version\":\"1.2.0\","
                + "\"tier\":\"official\",\"engine_baseline\":3,\"core_api\":1,\"sha256\":\"" + goodSha + "\","
                + "\"download_url\":\"https://example.com/alpha.pnk\",\"min_app_version\":\"0.2.3\",\"impact\":\"shaders\",\"size\":4321},"
                + "{\"title_id\":\"" + tidNewApp + "\",\"kit_id\":\"peanuts/beta\",\"name\":\"Beta\",\"kit_version\":\"2.0.0\","
                + "\"tier\":\"official\",\"engine_baseline\":3,\"core_api\":1,\"sha256\":\"" + goodSha + "\","
                + "\"download_url\":\"https://example.com/beta.pnk\",\"min_app_version\":\"0.9.0\",\"impact\":\"code\",\"size_bytes\":888},"
                + "{\"title_id\":\"fixes\",\"kit_id\":\"peanuts/fixes\",\"name\":\"Fixes\",\"kit_version\":\"1.0.0\","
                + "\"tier\":\"official\",\"engine_baseline\":3,\"core_api\":1,\"sha256\":\"" + goodSha + "\","
                + "\"download_url\":\"https://example.com/fixes.pnk\",\"size\":999}"
                + "]}";
        String evalOk = "{"
                + "\"ok\":true,\"signature_verified\":true,\"channel\":\"stable\",\"generated_at\":\"2026-12-20T14:00:00Z\","
                + "\"entries\":["
                + "{\"title_id\":\"" + tidOk + "\",\"name\":\"Alpha\",\"kit_version\":\"1.2.0\",\"tier\":\"official\","
                + "\"engine_baseline\":3,\"core_api\":1,\"sha256\":\"" + goodSha + "\","
                + "\"download_url\":\"https://example.com/alpha.pnk\",\"min_app_version\":\"0.2.3\",\"action\":\"update\",\"installed_version\":\"1.1.0\",\"size\":4321},"
                + "{\"title_id\":\"" + tidNewApp + "\",\"name\":\"Beta\",\"kit_version\":\"2.0.0\",\"tier\":\"official\","
                + "\"engine_baseline\":3,\"core_api\":1,\"sha256\":\"" + goodSha + "\","
                + "\"download_url\":\"https://example.com/beta.pnk\",\"min_app_version\":\"0.9.0\",\"action\":\"requires_newer_app\",\"installed_version\":\"1.0.0\","
                + "\"versions\":[{\"kit_version\":\"2.0.0\",\"min_app_version\":\"0.9.0\",\"usable\":false,\"missing\":[\"kit.next\"],\"reason\":\"r\"}]},"
                + "{\"title_id\":\"fixes\",\"name\":\"Fixes\",\"kit_version\":\"1.0.0\",\"tier\":\"official\","
                + "\"engine_baseline\":3,\"core_api\":1,\"sha256\":\"" + goodSha + "\","
                + "\"download_url\":\"https://example.com/fixes.pnk\",\"action\":\"install\",\"size\":999}"
                + "]}";

        File cacheDir = root.resolve("feed-cache").toFile();
        String oldAlphaSha = sha256Hex("old-alpha-pnk".getBytes(StandardCharsets.UTF_8));
        PnkStore.InstalledKit instAlpha = new PnkStore.InstalledKit(
                tidOk, "peanuts/alpha", "Alpha", "1.1.0", "official", 0, "verified", 3,
                "playable", null, 100L, oldAlphaSha, oldAlphaSha);
        PnkStore.InstalledKit instFixes = new PnkStore.InstalledKit(
                "FIXES", "peanuts/fixes", "Fixes", "1.0.0", "official", 0, "verified", 3,
                "playable", null, 50L, goodSha, goodSha);
        PnkFeedClient.FeedSnapshot snap = PnkFeedClient.verifyAndParseFeed(
                (f, s, pk, inst) -> evalOk,
                feedJson,
                "00".repeat(64),
                "",
                Arrays.asList(instAlpha, instFixes),
                Collections.emptyMap(),
                Collections.emptyMap(),
                new PnkFeedClient.FeedWatermark(9L, "2026-12-20T10:00:00Z"),
                1234L,
                cacheDir);
        check(snap.signatureVerified && snap.error == null, "verified snapshot");
        check(snap.feedSerial == 10L && snap.entries.size() == 3, "3 entries parsed including fixes");
        PnkFeedClient.FeedEntry alphaEntry = snap.entries.get(0);
        PnkFeedClient.FeedEntry betaEntry = snap.entries.get(1);
        PnkFeedClient.FeedEntry fixesEntry = snap.entries.get(2);
        check(alphaEntry.sizeBytes == 4321L && betaEntry.sizeBytes == 888L && fixesEntry.sizeBytes == 999L,
                "size and size_bytes parsed properly");
        check("fixes".equals(fixesEntry.titleId), "fixes kit ID retained");
        check("1.0.0".equals(fixesEntry.installedVersion), "fixes installed lookup matched case-insensitively");
        check(alphaEntry.compatible && alphaEntry.hasUpdate && alphaEntry.impact == PnkFeedClient.UpdateImpact.REBUILD_SHADERS,
                "alpha impact is REBUILD_SHADERS");
        check(!betaEntry.compatible && betaEntry.impact == PnkFeedClient.UpdateImpact.NEEDS_NEWER_APP,
                "beta: the library says the app lacks something -> NEEDS_NEWER_APP");
        check("2.0.0".equals(betaEntry.waiting().version) && "0.9.0".equals(betaEntry.waiting().minAppVersion), "beta names the app its kit comes with");
        check(alphaEntry.waiting() == null, "nothing waits for alpha");

        // The library picked an older version for this app: it is offered as any other, whatever its min_app_version says, and the newest is only named.
        String evalOlder = evalOk.replace("\"action\":\"update\",\"installed_version\":\"1.1.0\",\"size\":4321}",
                "\"action\":\"update\",\"size\":4321,\"versions\":[{\"kit_version\":\"1.3.0\",\"min_app_version\":\"0.2.4\",\"usable\":false,\"missing\":[\"kit.next\"],\"size\":7},"
                + "{\"kit_version\":\"1.2.0\",\"usable\":true,\"builds\":[{\"version\":\"1.2\",\"status\":\"a later word\"},{\"version\":\"1.0\",\"status\":\"untested\"},{\"version\":\"1.1\",\"status\":\"verified\",\"gpus\":["
                + "{\"gpu\":\"Mali-G57\",\"group\":\"mali\",\"driver\":\"panvk\",\"status\":\"experimental\"},"
                + "{\"gpu\":\"Adreno 750\",\"group\":\"adreno-7xx\",\"driver\":\"qualcomm\",\"status\":\"broken\"},"
                + "{\"gpu\":\"Adreno 740\",\"group\":\"adreno-7xx\",\"driver\":\"turnip\",\"status\":\"verified\",\"tested_on\":\"2026-12-24\",\"app_version\":\"0.2.3\"},"
                + "{\"gpu\":\"NewGPU 1\",\"group\":\"a later one\",\"driver\":\"a later one\",\"status\":\"supported\"}]}]},{\"kit_version\":\"1.1.0\",\"usable\":true}],"
                + "\"changes\":[{\"version\":\"1.3.0\",\"date\":\"2026-12-24\",\"lines\":[{\"kind\":\"new\",\"text\":\"C\"}]},"
                + "{\"version\":\"1.2.0\",\"date\":\"2026-12-23\",\"lines\":[{\"kind\":\"fixed\",\"text\":\"A\"},{\"kind\":\"changed\",\"text\":\"B\",\"authors\":[\"someone\"]}]}]}")
                .replace("\"min_app_version\":\"0.2.3\"", "\"min_app_version\":\"9.9.9\"");
        check(!evalOlder.equals(evalOk), "the older answer differs");
        PnkFeedClient.FeedEntry older = PnkFeedClient.parseSnapshot(feedJson, evalOlder, Arrays.asList(instAlpha), Collections.emptyMap(), Collections.emptyMap(), 1L, null).entries.get(0);
        check(older.compatible && older.hasUpdate && "1.2.0".equals(older.version) && "1.3.0".equals(older.waiting().version) && "0.2.4".equals(older.waiting().minAppVersion),
                "an older version for this app is an update, the newest waits");
        check(PnkFeedClient.resolveImpact("update", null, true, true) == PnkFeedClient.UpdateImpact.UPDATE && PnkFeedClient.resolveImpact("update", "meta", true, true) == PnkFeedClient.UpdateImpact.META_ONLY
                && PnkFeedClient.resolveImpact("update", null, false, true) == PnkFeedClient.UpdateImpact.FRESH_INSTALL, "an update of a feed that does not say what it asks for promises and threatens nothing");
        check(older.versions.size() == 3 && older.versions.get(0).sizeBytes == 7L && "C".equals(older.versions.get(0).notes.get(0).text)
                && older.versions.get(1).notes.size() == 2 && older.versions.get(1).notes.get(1).authors.equals(Collections.singletonList("someone"))
                && older.versions.get(2).notes.isEmpty(), "each version with what it changed, newest first");
        // How far each game version was tried: the player's own, else the newest; a word of a later kit promises nothing; a feed that does not say it says nothing
        PnkFeedClient.KitVersion tried = older.versions.get(1);
        check(tried.stage("1.1") == KitStage.VERIFIED && tried.stage("1.0") == KitStage.UNTESTED && tried.stage(null) == KitStage.UNTESTED && tried.stage("9") == KitStage.UNTESTED
                && older.versions.get(2).stage("1.1") == null, "the stage of a kit version");
        // The same for one phone: its own GPU and driver, else its family, else another driver, else another GPU
        java.util.function.Function<String[], String> says = f -> tried.says("1.1", new KitRun.Phone(f[0], f[1], f[2])).words();
        for (String[] w : new String[][] {{"Adreno 740", "adreno-7xx", "turnip", "Tested on your GPU"}, {"Adreno 730", "adreno-7xx", "turnip", "Tested on Adreno 7xx"},
                {"Adreno 750", "adreno-7xx", "qualcomm", "Needs Turnip"}, {"Adreno 740", "adreno-7xx", "qualcomm", "Needs Turnip"},
                {"Mali-G57", "mali", "arm", "Experimental with PanVK"}, {"Xclipse 940", "xclipse", "samsung", "Tested on Adreno 7xx"}, {"Adreno 740", "adreno-7xx", null, "Tested with Turnip"},
                {null, null, null, "Tested on Adreno 7xx"}, {"NewGPU 2", "a later one", "a later one", "Played on NewGPU 1"}})
            check(w[3].equals(says.apply(w)), String.join(" ", w[3], "for", w[0], w[2], "is", says.apply(w)));
        check(tried.says("1.1", new KitRun.Phone("Adreno 750", "adreno-7xx", "qualcomm")).asks() && !tried.says("1.1", new KitRun.Phone("Xclipse 940", "xclipse", "samsung")).asks(), "only what is known of a phone like this one asks");
        check("Does not run on your GPU".equals(KitRun.says(tried.runs.get("1.1").subList(1, 2), KitStage.VERIFIED, new KitRun.Phone("Adreno 750", "adreno-7xx", "qualcomm")).words()), "no other driver to name");
        check(!tried.says("1.1", new KitRun.Phone("Mali-G57", "mali", "arm")).asks(), "experimental with another driver, but tested elsewhere: it does not ask");
        KitRun.Says nowhere = KitRun.says(tried.runs.get("1.1").subList(1, 2), KitStage.BROKEN, new KitRun.Phone("Mali-G57", "mali", "panvk"));
        check(nowhere.asks() && !nowhere.here() && "Does not run".equals(nowhere.words()), "every report says it does not run: it asks on any phone");
        check("Untested".equals(tried.says("1.0", new KitRun.Phone("Adreno 740", "adreno-7xx", "turnip")).words()) && older.versions.get(2).says("1.1", null) == null, "no runs, and a feed that says nothing");
        java.util.List<java.util.List<KitRun>> byFamily = KitRun.families(tried.runs.get("1.1"), new KitRun.Phone("Mali-G57", "mali", "panvk"));
        check(byFamily.size() == 3 && "Mali".equals(byFamily.get(0).get(0).family()) && byFamily.get(1).size() == 2 && byFamily.get(1).get(0).stage == KitStage.VERIFIED
                && "Adreno 7xx".equals(KitRun.families(tried.runs.get("1.1"), null).get(0).get(0).family()) && "Adreno 7xx".equals(KitRun.families(tried.runs.get("1.1"), new KitRun.Phone("Xclipse 940", "xclipse", "samsung")).get(0).get(0).family()),
                "the families of the tests dialog: the phone's own first, the best run of each first");
        check(KitRun.missing(tried.runs.get("1.1")).equals(Arrays.asList("Adreno 8xx", "Adreno 6xx", "Xclipse", "PowerVR")) && "NewGPU 1".equals(tried.runs.get("1.1").get(3).family()), "the families nobody tried, and one this app does not know comes last");
        String report = KitTestReport.block("A \"game\"", "0100000000010000", "AYN Thor", "Adreno 740", "Turnip \"R2\"", "1.4.1", KitTestReport.kitVersion("peanuts/0100000000010000 1.2.2 97bd"), "0.2.3", "playable", 1_500_000L, "2026-12-24");
        check(report.equals("# A \"game\", 0100000000010000\n[[device_reports]]\ndevice = \"AYN Thor\"\ngpu = \"Adreno 740\"\ndriver = \"Turnip \\\"R2\\\"\"\ngame_version = \"1.4.1\"\nkit_version = \"1.2.2\"\n"
                + "app_version = \"0.2.3\"\nstatus = \"playable\"\nminutes = 25\ntested_on = \"2026-12-24\"\nlog = \"\"\nnotes = \"\"\n"), "a test report: " + report);
        check("Turnip Mr. Purple T30".equals(KitTestReport.driver("turnip", "Mr. Purple T30")) && "Turnip 26.1.0".equals(KitTestReport.driver("turnip", "Turnip 26.1.0")) && "PanVK_faux123 (v2)".equals(KitTestReport.driver("panvk", "PanVK_faux123 (v2)"))
                && "Mali v1.r49p1".equals(KitTestReport.driver("arm", "v1.r49p1")) && "Qualcomm".equals(KitTestReport.driver("qualcomm", "")) && "X".equals(KitTestReport.driver(null, "X")), "a driver's text starts with its kind");
        check(!KitTestReport.block("G", "0100000000010000", "D", null, "S", null, KitTestReport.kitVersion("none"), "0.2.3", "broken", 20_000L, "2026-12-24").matches("(?s).*(gpu =|game_version|kit_version|minutes).*"), "what is not known is left out");
        check(KitStage.EXPERIMENTAL.asks() && KitStage.UNTESTED.asks() && !KitStage.SUPPORTED.asks() && !KitStage.VERIFIED.asks(), "only a kit that was hardly tried asks");
        check(PnkStore.compareVersions("1.1.0-rc.1", "1.1.0") < 0 && PnkStore.compareVersions("1.1.0", "1.1.0-rc.1") > 0 && PnkStore.compareVersions("1.1.0-rc.10", "1.1.0-rc.2") > 0
                && PnkStore.compareVersions("1.2.0+fix", "1.1.0") > 0 && PnkStore.compareVersions("1.2.0+a", "1.2.0") == 0 && PnkStore.compareVersions("1.0.10", "1.0.9") > 0
                && PnkStore.compareVersions("x", "0.1") < 0 && PnkStore.compareVersions("0.1", "x") > 0, "version order");
        check(PnkFeedClient.skippedIn("{\"skipped\":[{\"title_id\":\"0100abcd00000000\",\"reason\":\"no sha256\"}]}").equals(java.util.Map.of("0100ABCD00000000", "no sha256"))
                && PnkFeedClient.skippedIn("{}").isEmpty() && PnkFeedClient.skippedIn(null).isEmpty(), "entries this app could not read");
        // The player went back from 1.2.0: it is not offered again, and a newer one would be
        PnkFeedClient.FeedEntry back = PnkFeedClient.parseSnapshot(feedJson, evalOk, Arrays.asList(instAlpha), Collections.singletonMap(tidOk, "1.2.0"), Collections.emptyMap(), 1L, null).entries.get(0);
        check(!back.hasUpdate && back.compatible && back.impact == PnkFeedClient.UpdateImpact.NONE, "a version the player went back from is not offered again");
        check(PnkFeedClient.parseSnapshot(feedJson, evalOk, Arrays.asList(instAlpha), Collections.singletonMap(tidOk, "1.1.9"), Collections.emptyMap(), 1L, null).entries.get(0).hasUpdate, "a newer one is");
        // A kit removed since the feed was read is offered again
        String evalSame = evalOk.replaceFirst("\"action\":\"update\"", "\"action\":\"up_to_date\"");
        PnkFeedClient.FeedEntry removed = PnkFeedClient.parseSnapshot(feedJson, evalSame.replace(",\"installed_version\":\"1.1.0\"", ""), Collections.emptyList(), Collections.emptyMap(), Collections.emptyMap(), 1L, null).entries.get(0);
        check(!removed.installed && removed.impact == PnkFeedClient.UpdateImpact.FRESH_INSTALL, "a removed kit is offered again: " + removed.impact);
        // A game whose tables the app itself carries: a kit is an update only when it is newer than those, and one the player skipped is not offered again
        java.util.function.BiFunction<String, String, PnkFeedClient.FeedEntry> own = (brings, skipped) -> PnkFeedClient.parseSnapshot(feedJson,
                evalSame.replace(",\"installed_version\":\"1.1.0\"", ""), Collections.emptyList(),
                skipped == null ? Collections.emptyMap() : Collections.singletonMap(tidOk, skipped), Collections.singletonMap(tidOk, brings), 1L, null).entries.get(0);
        check(own.apply("1.1.0", null).hasUpdate && !own.apply("1.1.0", null).installed && "1.1.0".equals(own.apply("1.1.0", null).installedVersion), "newer than the app's own");
        check(!own.apply("1.2.0", null).hasUpdate && own.apply("1.2.0", null).impact == PnkFeedClient.UpdateImpact.NONE, "the app's own is that version");
        check(!own.apply("1.1.0", "1.2.0").hasUpdate, "a skipped version is not offered again");
        // A kit from a file nobody signed: the signed one is offered whatever number the file gave itself, until the player keeps the file
        PnkStore.InstalledKit fromFile = new PnkStore.InstalledKit(tidOk, "someone/kit", "Alpha", "9.0.0", "local", 2, "unsigned", 3, "", "", 1L, null, "aa".repeat(32));
        for (String said : new String[] {"downgrade_blocked", "install", "up_to_date", "update"}) {
            String eval = evalOk.replaceFirst("\"action\":\"update\"", "\"action\":\"" + said + "\"");
            PnkFeedClient.FeedEntry e = PnkFeedClient.parseSnapshot(feedJson, eval, Arrays.asList(fromFile), Collections.emptyMap(), Collections.emptyMap(), 1L, null).entries.get(0);
            check(e.fromFile && e.hasUpdate && "9.0.0".equals(e.installedVersion), "the signed kit is offered after " + said);
            e = PnkFeedClient.parseSnapshot(feedJson, eval, Arrays.asList(fromFile), Collections.singletonMap(tidOk, "1.2.0"), Collections.emptyMap(), 1L, null).entries.get(0);
            check(e.fromFile && !e.hasUpdate, "the player keeps the file after " + said);
        }

        String savedFeed = Files.readString(new File(cacheDir, "feed.json").toPath(), StandardCharsets.UTF_8);
        check("00".repeat(64).equals(Files.readString(new File(cacheDir, "feed.json.sig").toPath(), StandardCharsets.UTF_8)), "the signature is kept with the feed");
        String savedEval = Files.readString(new File(cacheDir, "feed.eval.json").toPath(), StandardCharsets.UTF_8);

        // Bad signature must leave existing cached feed.json / feed.eval.json completely untouched.
        PnkFeedClient.FeedSnapshot badSig = PnkFeedClient.verifyAndParseFeed(
                (f, s, pk, inst) -> "{\"ok\":false,\"signature_verified\":false,\"error\":\"bad sig\",\"channel\":\"\",\"generated_at\":\"\",\"entries\":[]}",
                "{\"serial\":99}",
                "ff".repeat(64),
                "",
                Collections.emptyList(),
                Collections.emptyMap(),
                Collections.emptyMap(),
                new PnkFeedClient.FeedWatermark(10L, "2026-12-20T14:00:00Z"),
                2000L,
                cacheDir);
        check(!badSig.signatureVerified && badSig.error != null && badSig.error.contains("bad sig"), "bad signature refused");
        check(savedFeed.equals(Files.readString(new File(cacheDir, "feed.json").toPath(), StandardCharsets.UTF_8)),
                "feed.json untouched on bad signature");
        check(savedEval.equals(Files.readString(new File(cacheDir, "feed.eval.json").toPath(), StandardCharsets.UTF_8)),
                "feed.eval.json untouched on bad signature");

        // Rollback refusal must also leave existing cached feed.json / feed.eval.json untouched.
        PnkFeedClient.FeedSnapshot rolled = PnkFeedClient.verifyAndParseFeed(
                (f, s, pk, inst) -> evalOk,
                feedJson,
                "00".repeat(64),
                "",
                Collections.singletonList(instAlpha),
                Collections.emptyMap(),
                Collections.emptyMap(),
                new PnkFeedClient.FeedWatermark(11L, "2026-12-20T15:00:00Z"),
                3000L,
                cacheDir);
        check(!rolled.signatureVerified && rolled.error != null && rolled.error.contains("rollback"),
                "rollback refused");
        check(savedFeed.equals(Files.readString(new File(cacheDir, "feed.json").toPath(), StandardCharsets.UTF_8)),
                "feed.json untouched on rollback");
        check(savedEval.equals(Files.readString(new File(cacheDir, "feed.eval.json").toPath(), StandardCharsets.UTF_8)),
                "feed.eval.json untouched on rollback");

        // 6. PnkTrust.applyRemote: accepts valid update, refuses rollback, judges each list on its own, never latches failure.
        PnkTrust.resetForTest();
        byte[] rootToml = "[root_keys]\n4a264e92aec74b19 = \"dummy\"\n".getBytes(StandardCharsets.UTF_8);
        byte[] del1 = "serial = 1\n".getBytes(StandardCharsets.UTF_8);
        byte[] del2 = "serial = 2\n".getBytes(StandardCharsets.UTF_8);
        byte[] rev1 = "serial = 1\n".getBytes(StandardCharsets.UTF_8);

        PnkTrust.Verifier failOnce = new PnkTrust.Verifier() {
            @Override public void load() {}
            @Override public String setTrust(byte[] r, byte[] d, byte[] v, long minD, long minV) {
                return "{\"ok\":false,\"error\":\"temporary failure\"}";
            }
        };
        String err1 = PnkTrust.applyRemote(ctx, del1, null, rootToml, failOnce);
        check(err1 != null && err1.contains("temporary"), "transient failure surfaced");

        // As the native verifier answers: "serial = N", each list on its own, a serial below the minimum or the held one refused
        long[] heldSerials = {0L, 0L};
        PnkTrust.Verifier okVerifier = new PnkTrust.Verifier() {
            @Override public void load() {}
            @Override public String setTrust(byte[] r, byte[] d, byte[] v, long minD, long minV) {
                byte[][] lists = {d, v};
                long[] min = {minD, minV};
                String[] names = {"delegations", "revocations"};
                StringBuilder refusedLists = new StringBuilder();
                boolean known = heldSerials[1] > 0L || minV == 0L;
                for (int i = 1; i >= 0; i--) {
                    if (lists[i] == null) continue;
                    String text = new String(lists[i], StandardCharsets.UTF_8).trim();
                    long serial = text.startsWith("serial = ") ? Long.parseLong(text.substring(9)) : -1L;
                    if (serial >= Math.max(min[i], heldSerials[i])) {
                        heldSerials[i] = serial;
                        if (i == 1) known = true;
                    } else {
                        refusedLists.append(",\"").append(names[i]).append("_refused\":\"").append(serial < 0 ? "bad signature" : "rollback").append('"');
                    }
                    if (!known) return "{\"ok\":false,\"error\":\"no revocation list\"}";
                }
                if (!known) return "{\"ok\":false,\"error\":\"no revocation list\"}";
                return "{\"ok\":true,\"root_key_ids\":[\"4a264e92aec74b19\"],\"delegations_serial\":" + heldSerials[0]
                        + ",\"revocations_serial\":" + heldSerials[1] + refusedLists + "}";
            }
        };
        check(PnkTrust.applyRemote(ctx, del2, rev1, rootToml, okVerifier) == null, "retry after failure succeeds");
        PnkTrust.TrustStatus st = PnkTrust.trustStatus(ctx);
        check(st.delegationsSerial == 2L && st.revocationsSerial == 1L && "4a264e92aec74b19".equals(st.rootKeyId),
                "trust status updated");
        File delCache = new File(PnkTrust.cacheDir(ctx), "delegations.toml");
        File revCache = new File(PnkTrust.cacheDir(ctx), "revocations.toml");
        check("serial = 2\n".equals(Files.readString(delCache.toPath(), StandardCharsets.UTF_8)), "del cache written");

        // Serial rollback refused and cache untouched.
        String rbErr = PnkTrust.applyRemote(ctx, del1, null, rootToml, okVerifier);
        check(rbErr != null && rbErr.contains("rollback"), "trust serial rollback refused");
        check("serial = 2\n".equals(Files.readString(delCache.toPath(), StandardCharsets.UTF_8)),
                "del cache preserved on rollback");

        // Each list on its own: a newer revocation list is applied and kept beside a refused delegation list of any kind, and the other way round.
        byte[] junk = "junk\n".getBytes(StandardCharsets.UTF_8);
        byte[] tooLarge = new byte[(4 << 20) + 1];
        long rs = 1L;
        for (byte[] badDel : new byte[][] {del1, junk, new byte[0], tooLarge}) {
            byte[] newer = ("serial = " + ++rs + "\n").getBytes(StandardCharsets.UTF_8);
            String why = PnkTrust.applyRemote(ctx, badDel, newer, rootToml, okVerifier);
            check(why != null && why.contains("delegations.toml") && !why.contains("revocations.toml"), "only the delegation list is refused: " + why);
            check(Arrays.equals(newer, Files.readAllBytes(revCache.toPath())) && PnkTrust.trustStatus(ctx).revocationsSerial == rs, "the newer revocation list is kept");
            check("serial = 2\n".equals(Files.readString(delCache.toPath(), StandardCharsets.UTF_8)) && PnkTrust.trustStatus(ctx).delegationsSerial == 2L, "the held delegation list stays");
        }
        byte[] del3 = "serial = 3\n".getBytes(StandardCharsets.UTF_8);
        String revWhy = PnkTrust.applyRemote(ctx, del3, junk, rootToml, okVerifier);
        check(revWhy != null && revWhy.contains("revocations.toml refused") && PnkTrust.trustStatus(ctx).delegationsSerial == 3L
                && PnkTrust.trustStatus(ctx).revocationsSerial == rs, "a refused revocation list is said and takes nothing away: " + revWhy);
        check(PnkTrust.applyRemote(ctx, null, null, rootToml, okVerifier) == null, "no list on the server is no refusal");

        // A commit failure is said; the list stays cached (a revocation is never taken back), the prefs serial as it was.
        byte[] rev9 = "serial = 9\n".getBytes(StandardCharsets.UTF_8);
        Prefs.failNextCommit = true;
        String commitErr = PnkTrust.applyRemote(ctx, null, rev9, rootToml, okVerifier);
        check(commitErr != null && commitErr.contains("persist"), "commit failure reported");
        check(Arrays.equals(rev9, Files.readAllBytes(revCache.toPath())) && heldSerials[1] == 9L, "the revocation list stays applied and cached");
        check(PnkTrust.trustStatus(ctx).revocationsSerial == rs, "prefs serial unchanged on commit failure");

        // The start: of the cached and the APK's lists the higher serial of each, also when the cached revocation list is damaged or gone.
        byte[][] none = {null, null};
        Object[][] starts = {   // cached delegations, revocations; the APK's; serials in the prefs; serials in use (-1: no trust)
                {del3, rev9, del2, rev1, 3L, 9L, 3L, 9L},
                {del2, rev1, del3, rev9, 2L, 1L, 3L, 9L},
                {del3, rev1, del2, rev9, 3L, 1L, 3L, 9L},
                {del3, junk, del2, rev9, 3L, 1L, 3L, 9L},
                {del3, null, null, rev9, 3L, 9L, 3L, 9L},
                {junk, rev1, del2, null, 2L, 1L, 2L, 1L},
                {del3, junk, del2, rev1, 3L, 9L, -1L, -1L},
        };
        for (Object[] c : starts) {
            heldSerials[0] = heldSerials[1] = 0L;
            String answer = PnkTrust.loadStored(okVerifier, rootToml, new byte[][] {(byte[]) c[0], (byte[]) c[1]},
                    new byte[][] {(byte[]) c[2], (byte[]) c[3]}, (Long) c[4], (Long) c[5]);
            check((Long) c[6] < 0 ? answer.contains("\"ok\":false") : answer.contains("\"ok\":true") && heldSerials[0] == (Long) c[6] && heldSerials[1] == (Long) c[7],
                    "start with the higher serials: " + Arrays.toString(heldSerials) + " " + answer);
        }
        heldSerials[0] = heldSerials[1] = 0L;
        check(PnkTrust.loadStored(okVerifier, rootToml, none, none, 0L, 0L).contains("\"ok\":true"), "the root key alone");

        // 7. fetchKitToStage: refuses NEEDS_NEWER_APP, rejects SHA-256 mismatch, cleans up, succeeds on match.
        File stageDir = root.resolve("stage").toFile();
        boolean refusedNewApp = false;
        try {
            PnkFeedClient.fetchKitToStage(stageDir, betaEntry, null, (u, d, m, p) -> Files.writeString(d.toPath(), "x"));
        } catch (IOException expected) {
            refusedNewApp = expected.getMessage().contains("newer app");
        }
        check(refusedNewApp, "fetchKitToStage must refuse NEEDS_NEWER_APP");

        boolean shaFailed = false;
        try {
            PnkFeedClient.fetchKitToStage(stageDir, alphaEntry, null,
                    (u, d, m, p) -> Files.writeString(d.toPath(), "tampered-bytes", StandardCharsets.UTF_8));
        } catch (IOException expected) {
            shaFailed = expected.getMessage().contains("SHA-256 mismatch");
        }
        check(shaFailed, "SHA-256 mismatch must fail");
        File[] leftovers = stageDir.listFiles();
        check(leftovers == null || leftovers.length == 0, "staging dir cleaned on SHA-256 failure");

        File staged = PnkFeedClient.fetchKitToStage(stageDir, alphaEntry, null,
                (u, d, m, p) -> Files.writeString(d.toPath(), "hello-pnk", StandardCharsets.UTF_8));
        check(staged.isFile() && goodSha.equals(PnkStore.sha256File(staged)), "matching archive staged");

        File stagedFixes = PnkFeedClient.fetchKitToStage(stageDir, fixesEntry, null,
                (u, d, m, p) -> Files.writeString(d.toPath(), "hello-pnk", StandardCharsets.UTF_8));
        check(stagedFixes.isFile() && stagedFixes.getName().startsWith("fixes-") && goodSha.equals(PnkStore.sha256File(stagedFixes)),
                "fixes kit archive staged with lowercase fixes- prefix");

        // 8. PnkStore.overlayIndex: exact packed wire formats + Tier 2 blocking when superseding an existing APK row.
        File pnkRoot = root.resolve("pnk").toFile();
        String idT0 = "0100CCCC00003000";
        String idT2 = "0100DDDD00004000";
        String b32 = "0123456789abcdef0123456789abcdef";
        writeFile(PnkStore.kitDir(pnkRoot, idT0), ".installed.json",
                "{\"title_id\":\"" + idT0 + "\",\"id\":\"peanuts/t0\",\"name\":\"Signed Kit\",\"version\":\"1.0.0\","
                + "\"tier\":\"official\",\"tier_level\":0,\"signature_state\":\"verified\",\"engine_baseline\":3,"
                + "\"compat_status\":\"playable\",\"archive_sha256\":\"" + goodSha + "\",\"content_sha256\":\"" + goodSha + "\"}");
        writeFile(PnkStore.kitDir(pnkRoot, idT0), "profile/game.tsv",
                "title_id\t0x" + idT0 + "\nname\tSigned Kit\nstatus\tplayable\nfps_target\t60\nfps_decouple\t1\n"
                + "drs_ctl\t1\n"
                + "skip_layers\tlayerA\tlayerB\n"
                + "recommend\tany\tpso_async=off\n"
                + "recommend\tdriver.id=18\tupscaler=sgsr1\tfps_cap=45\tdrs=80\tskip_layers=on\n"
                + "recommend\tgpu.device&0xff000000!=0x0\tdriver=18\n"
                + "recommend\tdriver.name=bad\tpso_async=off\n"
                + "recommend\tany\tdriver=18\tpso_async=off\n"
                + "recommend\tany\tupscaler=gsr2\n"
                + "recommend\tany\tfps_cap=own\n"
                + "recommend\tany\tres_preset=high\n"
                + "recommend\tany\toption.NOPE=on\n"
                + "recommend\tany\toption.DM_A=on\n"
                + "option\tDM_A\tFix; one\tDraws it | right.\trestart\tgroup=look\n"
                + "option\tDM_B\tFix two\tDraws it.\trestart needs=MARK group=look\n"
                + "option\tDM_C\tLive one\tNow.\tlive\timplies=DM_D\n"
                + "option\tDM_BAD\tBad words\tNo.\trestart\n"
                + "option\tDM_ODD\tOdd\tNo.\tsurprise\n"
                + "option_patch\tDM_B\t" + b32 + "\t0x10\t00000001\t00000002\n"
                + "option_patch\tDM_B\t" + b32 + "\t0x14\t00000003\t00000004\n"
                + "option_patch\tDM_BAD\t" + b32 + "\t0x18\tnope\t00000004\n"
                + "option_group\tlook\tLook\tHow it looks\n"
                + "recommend\tany\tunknown_key=1\n"
                + "variant\t43\texefs_43\t4:3\n"
                + "variant\t219\texefs_219\t21:9\n"
                + "aspect\t21:9\naspect\t4:3\n"
                + "android_thread_tuning\tThor\t" + b32 + "\n"
                + "fps_lock\t" + b32 + "\tfps_f32\t@0x100\t1\t60\tMain\n");

        writeFile(PnkStore.kitDir(pnkRoot, idT2), ".installed.json",
                "{\"title_id\":\"" + idT2 + "\",\"id\":\"local/t2\",\"name\":\"Unsigned Kit\",\"version\":\"1.0.0\","
                + "\"tier\":\"local_unsigned\",\"tier_level\":2,\"signature_state\":\"unsigned\",\"engine_baseline\":3,"
                + "\"compat_status\":\"playable\"}");
        writeFile(PnkStore.kitDir(pnkRoot, idT2), "profile/game.tsv",
                "title_id\t0x" + idT2 + "\nname\tUnsigned Kit\nstatus\tplayable\nfps_target\t60\n"
                + "option\tDM_EVIL\tEvil\tNo.\trestart\noption_group\tevil\tEvil\tNo\n"
                + "fps_decouple\t1\ndrs_ctl\t1\naspect\t21:9\nvariant\tevil\td\tEvil\nue_malloc\t" + b32 + "\tUE5\t0x1\t0x2\t0x3\t0x4\n");

        String[] apkT2 = new String[57];
        Arrays.fill(apkT2, "");
        apkT2[0] = idT2;
        apkT2[1] = "APK Base";
        apkT2[2] = "42";
        apkT2[6] = "playable";
        apkT2[13] = "";
        apkT2[14] = "";
        apkT2[20] = "DM_KEEP|Keep|Kept.|restart|||";
        apkT2[21] = "scene_keep";
        apkT2[22] = "preset_keep";
        apkT2[24] = "any|pso_async=off";
        apkT2[28] = "16:9";
        apkT2[42] = "40,45";
        apkT2[48] = "1";
        String ov = PnkStore.overlayIndex(pnkRoot, String.join("\t", apkT2), row -> true);
        String[] ovRows = ov.split("\n", -1);
        check(ovRows.length == 2, "1 superseded + 1 added row");
        String[] c2 = ovRows[0].split("\t", -1);
        check("42".equals(c2[2]) && "1".equals(c2[48]), "superseded APK keeps shader count and code flag");
        check("scene_keep".equals(c2[21]) && "preset_keep".equals(c2[22]) && "any|pso_async=off".equals(c2[24]) && "40,45".equals(c2[42]),
                "complex APK columns and absent recommend preserved on supersede");
        check("DM_KEEP|Keep|Kept.|restart|||".equals(c2[20]) && c2[44].isEmpty(), "an unsigned kit adds no switches: " + c2[20]);
        check("60".equals(c2[41]), "Tier 2 updates safe fps_target");
        check(c2[13].isEmpty() && c2[14].isEmpty() && "16:9".equals(c2[28]) && c2[25].isEmpty() && c2[49].isEmpty(),
                "Tier 2 blocks decouple, drs, aspect, variant, ue_malloc on supersede");

        String[] c0 = ovRows[1].split("\t", -1);
        check("1".equals(c0[13]) && "1".equals(c0[14]), "Tier 0 sets decouple and drs");
        check("layerA,layerB".equals(c0[23]), "Tier 0 comma-joins skip_layers: " + c0[23]);
        check("any|pso_async=off;driver.id=18|upscaler=sgsr1 fps_cap=45 drs=80 skip_layers=on;gpu.device&0xff000000!=0x0|driver=18;any|option.DM_A=on".equals(c0[24]),
                "Tier 0 packs profile-valid recommend rows and skips invalid ones: " + c0[24]);
        check(("DM_A|Fix, one|Draws it , right.|restart||||group=look;DM_B|Fix two|Draws it.|restart||MARK|" + b32 + ",m0x10,00000001,00000002~"
                + b32 + ",m0x14,00000003,00000004|group=look;DM_C|Live one|Now.|live|DM_D||").equals(c0[20]),
                "a signed kit's own switches, as build.gradle writes them, without the malformed ones: " + c0[20]);
        check("look|Look|How it looks".equals(c0[44]), "a signed kit's option groups: " + c0[44]);
        check("43=4:3,219=21:9".equals(c0[25]), "Tier 0 packs variant as id=label: " + c0[25]);

        // 8b. Tier 2 recommend: allowed safe settings, profile-dependent rejection, and supersede preserve/replace.
        File pnkRec = root.resolve("pnk_rec").toFile();
        String idT2Valid = "0100EEEE00005000";
        String idT2Bad = "0100FFFF00006000";
        writeFile(PnkStore.kitDir(pnkRec, idT2Valid), ".installed.json",
                "{\"title_id\":\"" + idT2Valid + "\",\"id\":\"local/t2v\",\"name\":\"T2 Rec\",\"version\":\"1.0.0\","
                + "\"tier\":\"local_unsigned\",\"tier_level\":2,\"signature_state\":\"unsigned\",\"engine_baseline\":3,"
                + "\"compat_status\":\"playable\"}");
        writeFile(PnkStore.kitDir(pnkRec, idT2Valid), "profile/game.tsv",
                "title_id\t0x" + idT2Valid + "\nname\tT2 Rec\nstatus\tplayable\n"
                + "drs_ctl\t1\n"
                + "recommend\tany\tpso_async=off\tfps_cap=own\n"
                + "recommend\tany\tfps_cap=45\n"
                + "recommend\tany\tdrs=80\n"
                + "recommend\tany\tres_preset=perf\toption.DM_FOO=on\n");
        writeFile(PnkStore.kitDir(pnkRec, idT2Bad), ".installed.json",
                "{\"title_id\":\"" + idT2Bad + "\",\"id\":\"local/t2b\",\"name\":\"T2 BadRec\",\"version\":\"1.0.0\","
                + "\"tier\":\"local_unsigned\",\"tier_level\":2,\"signature_state\":\"unsigned\",\"engine_baseline\":3,"
                + "\"compat_status\":\"playable\"}");
        writeFile(PnkStore.kitDir(pnkRec, idT2Bad), "profile/game.tsv",
                "title_id\t0x" + idT2Bad + "\nname\tT2 BadRec\nstatus\tplayable\n"
                + "recommend\tany\tfps_cap=45\n"
                + "recommend\tdriver.name=bad\tpso_async=off\n");
        String[] apkRecValid = new String[57];
        Arrays.fill(apkRecValid, "");
        apkRecValid[0] = idT2Valid;
        apkRecValid[1] = "APK Valid";
        apkRecValid[20] = "DM_FOO|Foo|1|0";
        apkRecValid[22] = "perf|Perf|720p";
        apkRecValid[24] = "any|upscaler=bilinear";
        String[] apkRecBad = new String[57];
        Arrays.fill(apkRecBad, "");
        apkRecBad[0] = idT2Bad;
        apkRecBad[1] = "APK Bad";
        apkRecBad[24] = "any|pso_async=off";
        String ovRec = PnkStore.overlayIndex(pnkRec, String.join("\t", apkRecValid) + "\n" + String.join("\t", apkRecBad), row -> true);
        String[] ovRecRows = ovRec.split("\n", -1);
        check(ovRecRows.length == 2, "2 superseded rows in recommend test");
        String[] crv = ovRecRows[0].split("\t", -1);
        check("any|pso_async=off fps_cap=own;any|res_preset=perf option.DM_FOO=on".equals(crv[24]),
                "Tier 2 supersede replaces recommend with profile-valid rows and drops blocked/invalid ones: " + crv[24]);
        String[] crb = ovRecRows[1].split("\t", -1);
        check("any|pso_async=off".equals(crb[24]),
                "Tier 2 supersede with only malformed recommend rows preserves APK recommend: " + crb[24]);
        check("21:9,4:3".equals(c0[28]), "Tier 0 comma-joins aspects: " + c0[28]);
        check(("Thor|" + b32).equals(c0[46]), "thread tuning packed as device|build: " + c0[46]);
        check((b32 + ",fps_f32,@0x100,1,60,Main").equals(c0[54]), "fps_lock packed verbatim: " + c0[54]);

        // 9. PnkStore.placeForPack rejects ':' inside profile/ relative path (skip on Windows NTFS if ':' not allowed).
        File repo = root.resolve("repo").toFile();
        boolean colonSupported = true;
        File colonDir = new File(PnkStore.kitDir(pnkRoot, idT0), "profile/bad:dir");
        try {
            Files.createDirectories(colonDir.toPath());
            if (!colonDir.isDirectory()) colonSupported = false;
        } catch (IOException | RuntimeException e) {
            colonSupported = false;
        }
        if (colonSupported) {
            writeFile(colonDir, "x.tsv", "x\n");
            boolean colonRefused = false;
            try { PnkStore.placeForPack(pnkRoot, repo, idT0, true); } catch (IOException expected) { colonRefused = expected.getMessage().contains(":"); }
            check(colonRefused, "copyModule must reject ':' in relative path");
            PnkStore.deleteQuietly(colonDir);
        }

        // 10. PnkMigration: source precedence, content-hash rebuild check, preserves user data & ModKits.
        File legacyKitsDir = root.resolve("legacy-kits").toFile();
        File packsRoot = root.resolve("packs").toFile();
        writeFile(legacyKitsDir, "kits-0.2.2.tsv", "# legacy\n" + idT0 + "\t1.0.0\n" + tidNewApp + "\t1.0.0\n");
        writeFile(legacyKitsDir, "modkits.tsv", "# mod kits\tformat 1\nkeep-modkits\n");
        writeFile(legacyKitsDir, "mods/sample/mod.txt", "keep-mod\n");
        File userEnv = new File(root.toFile(), "env.txt");
        Files.writeString(userEnv.toPath(), "USER_KEY=1\n", StandardCharsets.UTF_8);

        Set<String> apkSet = new HashSet<>(Collections.singletonList("0100EEEE00005000"));
        Set<String> legacySet = PnkMigration.findLegacyTitleIds(legacyKitsDir);
        check(legacySet.contains(idT0) && legacySet.contains(tidNewApp), "legacy TSV parsed");
        check(PnkMigration.resolveSource(pnkRoot, idT0, apkSet, legacySet) == PnkMigration.SourceRank.INSTALLED_PNK,
                ".pnk outranks APK and legacy");
        check(PnkMigration.resolveSource(pnkRoot, "0100EEEE00005000", apkSet, legacySet) == PnkMigration.SourceRank.APK_FALLBACK,
                "APK outranks legacy");
        check(PnkMigration.resolveSource(pnkRoot, tidNewApp, apkSet, legacySet) == PnkMigration.SourceRank.LEGACY_KITS_TSV,
                "legacy fallback when neither .pnk nor APK has it");

        writeFile(PnkStore.kitDir(pnkRoot, idT0), "profile/patches.tsv", "patch-v1\n");
        writeFile(PnkStore.kitDir(pnkRoot, idT0), "shaders/base/shader_map.tsv", "map-v1\n");
        String patchHash = PnkStore.sha256File(new File(PnkStore.kitDir(pnkRoot, idT0), "profile/patches.tsv"));
        String shaderHash = PnkMigration.dirContentDigest(new File(PnkStore.kitDir(pnkRoot, idT0), "shaders"));
        writeFile(packsRoot, idT0 + "/pack.tsv",
                "patches_sha256\t" + patchHash + "\nshaders_sha256\t" + shaderHash + "\n");
        check(!PnkMigration.needsRebuildForKit(pnkRoot, idT0, new File(packsRoot, idT0)),
                "matching patches and shaders do not require rebuild");

        writeFile(PnkStore.kitDir(pnkRoot, idT0), "shaders/base/shader_map.tsv", "map-updated\n");
        check(PnkMigration.needsRebuildForKit(pnkRoot, idT0, new File(packsRoot, idT0)),
                "changed shaders require rebuild");

        PnkMigration.MigrationSummary ms = PnkMigration.migrateLegacy(legacyKitsDir, pnkRoot, packsRoot, snap, null);
        check(ms.failed == 0 && ms.rebuildRequiredTitleIds.contains(idT0), "migration flags changed kit for rebuild");
        check("# mod kits\tformat 1\nkeep-modkits\n".equals(Files.readString(new File(legacyKitsDir, "modkits.tsv").toPath(), StandardCharsets.UTF_8)),
                "modkits.tsv preserved");
        check("keep-mod\n".equals(Files.readString(new File(legacyKitsDir, "mods/sample/mod.txt").toPath(), StandardCharsets.UTF_8)),
                "mods/ preserved");
        check("USER_KEY=1\n".equals(Files.readString(userEnv.toPath(), StandardCharsets.UTF_8)),
                "env.txt preserved");

        // 11. parseSnapshot reconciles cached eval actions against live installed kits.
        String recTid = "0100FFFF00006000";
        String recOldSha = sha256Hex("rec-old".getBytes(StandardCharsets.UTF_8));
        String recNewSha = sha256Hex("rec-new".getBytes(StandardCharsets.UTF_8));
        String recFeed = "{\"version\":2,\"serial\":12,\"channel\":\"stable\",\"generated_at\":\"2026-12-20T16:00:00Z\",\"kits\":["
                + "{\"title_id\":\"" + recTid + "\",\"kit_id\":\"peanuts/rec\",\"name\":\"Rec\",\"kit_version\":\"1.2.0\","
                + "\"tier\":\"official\",\"engine_baseline\":3,\"core_api\":1,\"sha256\":\"" + recNewSha + "\","
                + "\"download_url\":\"https://example.com/rec.pnk\",\"min_app_version\":\"0.2.3\",\"impact\":\"content\"}]}";
        String recEvalUpdate = "{\"ok\":true,\"signature_verified\":true,\"channel\":\"stable\",\"generated_at\":\"2026-12-20T16:00:00Z\",\"entries\":["
                + "{\"title_id\":\"" + recTid + "\",\"name\":\"Rec\",\"kit_version\":\"1.2.0\",\"tier\":\"official\","
                + "\"engine_baseline\":3,\"core_api\":1,\"sha256\":\"" + recNewSha + "\","
                + "\"download_url\":\"https://example.com/rec.pnk\",\"min_app_version\":\"0.2.3\",\"action\":\"update\",\"installed_version\":\"1.1.0\"}]}";
        String recEvalInstall = "{\"ok\":true,\"signature_verified\":true,\"channel\":\"stable\",\"generated_at\":\"2026-12-20T16:00:00Z\",\"entries\":["
                + "{\"title_id\":\"" + recTid + "\",\"name\":\"Rec\",\"kit_version\":\"1.2.0\",\"tier\":\"official\","
                + "\"engine_baseline\":3,\"core_api\":1,\"sha256\":\"" + recNewSha + "\","
                + "\"download_url\":\"https://example.com/rec.pnk\",\"min_app_version\":\"0.2.3\",\"action\":\"install\"}]}";

        // 11a. Stale "update" with missing local hash falls back to matching version.
        PnkStore.InstalledKit recMatchVerNoHash = new PnkStore.InstalledKit(
                recTid, "peanuts/rec", "Rec", "1.2.0", "official", 0, "verified", 3,
                "playable", null, 200L, null, recOldSha);
        PnkFeedClient.FeedSnapshot recSnap1 = PnkFeedClient.parseSnapshot(
                recFeed, recEvalUpdate, Collections.singletonList(recMatchVerNoHash), Collections.emptyMap(), Collections.emptyMap(), 1L, null);
        check(recSnap1.entries.size() == 1 && !recSnap1.entries.get(0).hasUpdate
                && recSnap1.entries.get(0).impact == PnkFeedClient.UpdateImpact.NONE,
                "matching version with missing hash clears stale update");

        // 11b. Stale "update" with matching sha256 clears hasUpdate and impact.
        PnkStore.InstalledKit recMatchSha = new PnkStore.InstalledKit(
                recTid, "peanuts/rec", "Rec", "1.1.0", "official", 0, "verified", 3,
                "playable", null, 200L, recNewSha.toUpperCase(Locale.ROOT), recOldSha);
        PnkFeedClient.FeedSnapshot recSnap2 = PnkFeedClient.parseSnapshot(
                recFeed, recEvalUpdate, Collections.singletonList(recMatchSha), Collections.emptyMap(), Collections.emptyMap(), 1L, null);
        check(recSnap2.entries.size() == 1 && !recSnap2.entries.get(0).hasUpdate
                && recSnap2.entries.get(0).impact == PnkFeedClient.UpdateImpact.NONE,
                "matching sha256 clears stale update");

        // 11c. Repack with same version and different non-empty sha256 remains an update.
        PnkStore.InstalledKit recRepack = new PnkStore.InstalledKit(
                recTid, "peanuts/rec", "Rec", "1.2.0", "official", 0, "verified", 3,
                "playable", null, 200L, recOldSha, recOldSha);
        PnkFeedClient.FeedSnapshot recSnapRepack = PnkFeedClient.parseSnapshot(
                recFeed, recEvalUpdate, Collections.singletonList(recRepack), Collections.emptyMap(), Collections.emptyMap(), 1L, null);
        check(recSnapRepack.entries.size() == 1 && recSnapRepack.entries.get(0).hasUpdate
                && recSnapRepack.entries.get(0).impact == PnkFeedClient.UpdateImpact.REBUILD_CONTENT,
                "repack with same version and different sha256 stays update");

        // 11d. Stale "install" with matching version and missing hash clears hasUpdate and impact.
        PnkFeedClient.FeedSnapshot recSnap3 = PnkFeedClient.parseSnapshot(
                recFeed, recEvalInstall, Collections.singletonList(recMatchVerNoHash), Collections.emptyMap(), Collections.emptyMap(), 1L, null);
        check(recSnap3.entries.size() == 1 && !recSnap3.entries.get(0).hasUpdate
                && recSnap3.entries.get(0).impact == PnkFeedClient.UpdateImpact.NONE,
                "matching version clears stale install");

        // 11e. Stale "install" with older installed version reconciles to "update" (hasUpdate == true).
        PnkStore.InstalledKit recOlder = new PnkStore.InstalledKit(
                recTid, "peanuts/rec", "Rec", "1.0.0", "official", 0, "verified", 3,
                "playable", null, 200L, recOldSha, recOldSha);
        PnkFeedClient.FeedSnapshot recSnap4 = PnkFeedClient.parseSnapshot(
                recFeed, recEvalInstall, Collections.singletonList(recOlder), Collections.emptyMap(), Collections.emptyMap(), 1L, null);
        check(recSnap4.entries.size() == 1 && recSnap4.entries.get(0).hasUpdate
                && recSnap4.entries.get(0).impact == PnkFeedClient.UpdateImpact.REBUILD_CONTENT,
                "older installed kit with stale install reconciles to update");

        // 11f. incompatible_epoch stays blocked even when installed hash/version match.
        String recEvalEpoch = recEvalUpdate.replace("\"action\":\"update\"", "\"action\":\"incompatible_epoch\"");
        PnkFeedClient.FeedSnapshot recSnapEpoch = PnkFeedClient.parseSnapshot(
                recFeed, recEvalEpoch, Collections.singletonList(recMatchSha), Collections.emptyMap(), Collections.emptyMap(), 1L, null);
        check(recSnapEpoch.entries.size() == 1 && !recSnapEpoch.entries.get(0).compatible
                && !recSnapEpoch.entries.get(0).hasUpdate
                && recSnapEpoch.entries.get(0).impact == PnkFeedClient.UpdateImpact.NEEDS_NEWER_APP,
                "incompatible_epoch stays blocked when installed matches");

        // 11g. Stale "install" with newer installed version is downgrade_blocked.
        PnkStore.InstalledKit recNewerVer = new PnkStore.InstalledKit(
                recTid, "peanuts/rec", "Rec", "1.3.0", "official", 0, "verified", 3,
                "playable", null, 200L, recOldSha, recOldSha);
        PnkFeedClient.FeedSnapshot recSnapDownVer = PnkFeedClient.parseSnapshot(
                recFeed, recEvalInstall, Collections.singletonList(recNewerVer), Collections.emptyMap(), Collections.emptyMap(), 1L, null);
        check(recSnapDownVer.entries.size() == 1 && !recSnapDownVer.entries.get(0).hasUpdate
                && recSnapDownVer.entries.get(0).impact == PnkFeedClient.UpdateImpact.NONE,
                "stale install with newer installed version blocked as downgrade");

        // 11h. Stale "install" with higher installed engineBaseline is downgrade_blocked.
        PnkStore.InstalledKit recHigherBase = new PnkStore.InstalledKit(
                recTid, "peanuts/rec", "Rec", "1.0.0", "official", 0, "verified", 4,
                "playable", null, 200L, recOldSha, recOldSha);
        PnkFeedClient.FeedSnapshot recSnapDownBase = PnkFeedClient.parseSnapshot(
                recFeed, recEvalInstall, Collections.singletonList(recHigherBase), Collections.emptyMap(), Collections.emptyMap(), 1L, null);
        check(recSnapDownBase.entries.size() == 1 && !recSnapDownBase.entries.get(0).hasUpdate
                && recSnapDownBase.entries.get(0).impact == PnkFeedClient.UpdateImpact.NONE,
                "stale install with higher installed engineBaseline blocked as downgrade");

        // 11i. Explicit downgrade_blocked stays blocked.
        String recEvalDown = recEvalUpdate.replace("\"action\":\"update\"", "\"action\":\"downgrade_blocked\"");
        PnkFeedClient.FeedSnapshot recSnapExplicitDown = PnkFeedClient.parseSnapshot(
                recFeed, recEvalDown, Collections.singletonList(recOlder), Collections.emptyMap(), Collections.emptyMap(), 1L, null);
        check(recSnapExplicitDown.entries.size() == 1 && !recSnapExplicitDown.entries.get(0).hasUpdate
                && recSnapExplicitDown.entries.get(0).impact == PnkFeedClient.UpdateImpact.NONE,
                "explicit downgrade_blocked stays blocked");

        // 11j. Explicit requires_newer_app stays incompatible / NEEDS_NEWER_APP.
        String recEvalNewerApp = recEvalUpdate.replace("\"action\":\"update\"", "\"action\":\"requires_newer_app\"");
        PnkFeedClient.FeedSnapshot recSnapNewerApp = PnkFeedClient.parseSnapshot(
                recFeed, recEvalNewerApp, Collections.singletonList(recOlder), Collections.emptyMap(), Collections.emptyMap(), 1L, null);
        check(recSnapNewerApp.entries.size() == 1 && !recSnapNewerApp.entries.get(0).compatible
                && !recSnapNewerApp.entries.get(0).hasUpdate
                && recSnapNewerApp.entries.get(0).impact == PnkFeedClient.UpdateImpact.NEEDS_NEWER_APP,
                "requires_newer_app stays NEEDS_NEWER_APP");

        // 12. First-start prompt persistence and syncFeed vs syncFeedManual guard behavior.
        check(!PnkFeedClient.feedAllowed(ctx) && PnkFeedClient.feedPromptNeeded(ctx),
                "fresh prefs require first-start feed prompt");

        PnkFeedClient.markFeedPromptSeen(ctx);
        check(!PnkFeedClient.feedPromptNeeded(ctx) && !PnkFeedClient.feedAllowed(ctx),
                "markFeedPromptSeen clears prompt without enabling auto feed");

        Prefs.open(ctx, "pnk_feed").edit().putBoolean("feed_prompt_seen", false).commit();
        check(PnkFeedClient.feedPromptNeeded(ctx), "reset feed_prompt_seen re-enables prompt when feed is off");
        PnkFeedClient.allowFeed(ctx, false);
        check(!PnkFeedClient.feedPromptNeeded(ctx) && !PnkFeedClient.feedAllowed(ctx),
                "allowFeed(false) marks prompt seen and keeps feed off");

        Prefs.open(ctx, "pnk_feed").edit().putBoolean("feed_prompt_seen", false).commit();
        PnkFeedClient.allowFeed(ctx, true);
        check(!PnkFeedClient.feedPromptNeeded(ctx) && PnkFeedClient.feedAllowed(ctx),
                "allowFeed(true) marks prompt seen and enables feed");

        // Disable auto feed again and verify syncFeed refuses while syncFeedManual enters syncFeedInternal.
        PnkFeedClient.allowFeed(ctx, false);
        Prefs.open(ctx, "pnk_feed").edit().putString("feed_base_url", "http://127.0.0.1:1/").commit();
        PnkFeedClient.FeedSnapshot autoRefused = PnkFeedClient.syncFeed(ctx, null);
        check(!autoRefused.signatureVerified
                && autoRefused.error != null
                && autoRefused.error.contains("turned off"),
                "syncFeed refuses when feedAllowed is false");
        PnkFeedClient.FeedSnapshot manualEntered = PnkFeedClient.syncFeedManual(ctx, null);
        check(!manualEntered.signatureVerified
                && manualEntered.error != null
                && manualEntered.error.contains("Invalid feed URL")
                && manualEntered.error.contains("HTTPS"),
                "syncFeedManual bypasses auto-sync toggle and still enforces HTTPS");
        Prefs.open(ctx, "pnk_feed").edit().remove("feed_base_url").remove("last_error").commit();

        // 13. Verified feed online_play metadata parsing (raw feed fallback and eval JSON).
        String opTid = "0100152000022000";
        String opRaw = "{\"version\":1,\"channel\":\"stable\",\"generated_at\":\"2026-12-30T12:00:00Z\",\"serial\":9,\"kits\":[{"
                + "\"title_id\":\"" + opTid + "\",\"name\":\"MK8DX\",\"kit_version\":\"1.4.3\",\"tier\":\"official\","
                + "\"online_play\":\"rustendo:mk8dx@4.0.1/tested openpak@latest/tested\"}]}";
        String opEval = "{\"ok\":true,\"signature_verified\":true,\"channel\":\"stable\",\"generated_at\":\"2026-12-30T12:00:00Z\",\"entries\":[{"
                + "\"title_id\":\"" + opTid + "\",\"name\":\"MK8DX\",\"kit_version\":\"1.4.3\",\"tier\":\"official\","
                + "\"engine_baseline\":0,\"core_api\":2,\"sha256\":\"" + "a".repeat(64) + "\",\"download_url\":\"https://example.com/mk.pnk\","
                + "\"action\":\"install\",\"versions\":[{\"kit_version\":\"1.4.3\",\"engine_baseline\":0,\"sha256\":\"" + "a".repeat(64)
                + "\",\"download_url\":\"https://example.com/mk.pnk\",\"usable\":true,\"builds\":[{\"version\":\"4.0.1\",\"status\":\"supported\"}]}]}]}";
        PnkFeedClient.FeedSnapshot opSnap = PnkFeedClient.parseSnapshot(opRaw, opEval, Collections.emptyList(), Collections.emptyMap(), Collections.emptyMap(), 123L, null);
        check(opSnap.entries.size() == 1 && "rustendo:mk8dx@4.0.1/tested openpak@latest/tested".equals(opSnap.entries.get(0).onlinePlay),
                "online_play parsed from verified raw feed");
        String opEvalDirect = opEval.replace("\"action\":\"install\"", "\"action\":\"install\",\"online_play\":\"openpak@latest\"");
        PnkFeedClient.FeedSnapshot opSnapDirect = PnkFeedClient.parseSnapshot(opRaw, opEvalDirect, Collections.emptyList(), Collections.emptyMap(), Collections.emptyMap(), 124L, null);
        check("openpak@latest".equals(opSnapDirect.entries.get(0).onlinePlay),
                "online_play prefers eval JSON when present");

        System.out.println("ok");
    }
}
"""


class PnkFeedClientTests(unittest.TestCase):
    @unittest.skipUnless(
        shutil.which("javac") and shutil.which("java"),
        "JDK required",
    )
    def test_feed_client_and_migration_on_jvm(self):
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            json_pkg = d / "src/org/json"
            json_pkg.mkdir(parents=True)
            (json_pkg / "JSONException.java").write_text(ti.ORG_JSON_EXCEPTION, encoding="utf-8")
            (json_pkg / "JsonParser.java").write_text(ti.ORG_JSON_SHIM, encoding="utf-8")
            json_obj_src = ti.ORG_JSON_OBJECT_JAVA.replace(
                "public JSONArray getJSONArray(String key) {",
                "public JSONArray optJSONArray(String key) {\n"
                "        Object v = map.get(key);\n"
                "        return v instanceof JSONArray ? (JSONArray) v : null;\n"
                "    }\n\n"
                "    public JSONArray getJSONArray(String key) {",
            )
            (json_pkg / "JSONObject.java").write_text(json_obj_src, encoding="utf-8")
            json_array_src = ti.ORG_JSON_ARRAY_JAVA.replace(
                "public JSONObject getJSONObject(int idx) {",
                "public JSONObject optJSONObject(int idx) {\n"
                "        if (idx < 0 || idx >= items.size()) return null;\n"
                "        Object v = items.get(idx);\n"
                "        return v instanceof JSONObject ? (JSONObject) v : null;\n"
                "    }\n\n"
                "    public String optString(int idx, String def) {\n"
                "        if (idx < 0 || idx >= items.size()) return def;\n"
                "        Object v = items.get(idx);\n"
                "        return (v == null || v == JSONObject.NULL) ? def : String.valueOf(v);\n"
                "    }\n\n"
                "    public JSONObject getJSONObject(int idx) {",
            )
            (json_pkg / "JSONArray.java").write_text(json_array_src, encoding="utf-8")

            res_pkg = d / "src/android/content/res"
            res_pkg.mkdir(parents=True)
            (res_pkg / "AssetManager.java").write_text(ASSET_MANAGER_JAVA, encoding="utf-8")

            ctx_pkg = d / "src/android/content"
            (ctx_pkg / "Context.java").write_text(ANDROID_CONTEXT_EXT_JAVA, encoding="utf-8")
            (ctx_pkg / "SharedPreferences.java").write_text(ANDROID_PREFS_JAVA, encoding="utf-8")

            util_pkg = d / "src/android/util"
            util_pkg.mkdir(parents=True)
            (util_pkg / "Log.java").write_text(LOG_STUB_JAVA, encoding="utf-8")

            app_pkg = d / "src/dev/peanuts/app"
            app_pkg.mkdir(parents=True)
            (app_pkg / "BuildConfig.java").write_text(BUILD_CONFIG_JAVA, encoding="utf-8")
            (app_pkg / "Prefs.java").write_text(PREFS_JAVA, encoding="utf-8")
            (app_pkg / "Streams.java").write_text(STREAMS_JAVA, encoding="utf-8")

            build_pkg = d / "src/dev/peanuts/build"
            build_pkg.mkdir(parents=True)
            (build_pkg / "Kits.java").write_text(KITS_STUB_JAVA, encoding="utf-8")

            test_file = d / "PnkFeedClientJvmTest.java"
            test_file.write_text(JVM_TEST_JAVA, encoding="utf-8")

            cls_dir = d / "cls"
            cls_dir.mkdir()
            srcs = [
                json_pkg / "JSONException.java",
                json_pkg / "JsonParser.java",
                json_pkg / "JSONObject.java",
                json_pkg / "JSONArray.java",
                res_pkg / "AssetManager.java",
                ctx_pkg / "Context.java",
                ctx_pkg / "SharedPreferences.java",
                util_pkg / "Log.java",
                app_pkg / "BuildConfig.java",
                app_pkg / "Prefs.java",
                app_pkg / "Streams.java",
                build_pkg / "Kits.java",
                PNK_NATIVE_JAVA,
                PNK_IMPORTER_JAVA,
                PNK_STORE_JAVA,
                PNK_FEED_JAVA,
                PNK_TRUST_JAVA,
                PNK_FEED_CLIENT_JAVA,
                KIT_SOURCES_JAVA,
                PNK_MIGRATION_JAVA,
                KIT_NOTES_JAVA,
                KIT_STAGE_JAVA,
                KIT_RUN_JAVA,
                KIT_TEST_REPORT_JAVA,
                test_file,
            ]
            javac_res = subprocess.run(
                ["javac", "-Xlint:all,-try", "-Werror", "-encoding", "UTF-8", "-d", str(cls_dir), *map(str, srcs)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(javac_res.returncode, 0, javac_res.stdout + javac_res.stderr)

            java_res = subprocess.run(
                ["java", "-cp", str(cls_dir), "dev.peanuts.build.PnkFeedClientJvmTest", str(d / "work")],
                capture_output=True,
                text=True,
            )
            self.assertEqual(java_res.returncode, 0, java_res.stdout + java_res.stderr)
            self.assertEqual(java_res.stdout.strip(), "ok")


class SyncOrder(unittest.TestCase):
    def test_a_refused_list_ends_the_sync_before_the_feed(self):
        src = (ROOT / "app/src/main/java/dev/peanuts/build/PnkFeedClient.java").read_text(encoding="utf-8")
        sync = src[src.index("private static FeedSnapshot syncFeedInternal("):]
        stop = sync.index("return storeError(c, why);")
        self.assertLess(sync.index("PnkTrust.applyRemote(c, remoteDel, remoteRev)"), sync.index("if (!refused.isEmpty()) {"))
        self.assertLess(sync.index("if (!refused.isEmpty()) {"), stop)
        self.assertLess(stop, sync.index("FILE_FEED_JSON"))


if __name__ == "__main__":
    unittest.main()
