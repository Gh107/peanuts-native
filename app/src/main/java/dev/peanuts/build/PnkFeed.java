// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

package dev.peanuts.build;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.List;
import java.util.Objects;

/**
 * Pure-Java facade for signed `.pnk` feed verification, local cache persistence,
 * and streaming overlay planning via {@link PnkNative}.
 * Performs zero network I/O and depends only on standard JDK types.
 */
public final class PnkFeed {
    public static final long MAX_CACHED_FEED_BYTES = 16L << 20;

    private PnkFeed() {}

    /** Transport interface delegating feed verification and overlay planning to native Rust or a test double. */
    public interface Backend {
        String verifyAndFilterFeed(String feedJson, String sigHex, String pubkeyHex, String installedJson);
        String planStreamingOverlay(String pnkPath, String inputPath, String specJson);
    }

    public static final Backend NATIVE_BACKEND = new Backend() {
        @Override
        public String verifyAndFilterFeed(String feedJson, String sigHex, String pubkeyHex, String installedJson) {
            return PnkNative.verifyAndFilterFeed(feedJson, sigHex, pubkeyHex, installedJson);
        }

        @Override
        public String planStreamingOverlay(String pnkPath, String inputPath, String specJson) {
            return PnkNative.planStreamingOverlay(pnkPath, inputPath, specJson);
        }
    };

    /** Local installed kit summary passed into feed diffing. */
    public static final class InstalledKitEntry {
        public final String titleId;
        public final String kitVersion;
        public final String sha256;
        public final int engineBaseline;

        public InstalledKitEntry(String titleId, String kitVersion, String sha256, int engineBaseline) {
            this.titleId = Objects.requireNonNull(titleId, "titleId");
            this.kitVersion = Objects.requireNonNull(kitVersion, "kitVersion");
            this.sha256 = Objects.requireNonNull(sha256, "sha256");
            this.engineBaseline = engineBaseline;
        }
    }

    /** Overlay target entry serialized for {@link PnkNative#planStreamingOverlay}. */
    public static final class OverlayTargetSpec {
        public final String targetRelPath;
        public final String op;
        public final Long maxBytes;
        public final Long byteSize;

        public OverlayTargetSpec(String targetRelPath, String op, Long maxBytes, Long byteSize) {
            this.targetRelPath = Objects.requireNonNull(targetRelPath, "targetRelPath");
            this.op = (op == null || op.isEmpty()) ? "replace" : op;
            this.maxBytes = maxBytes;
            this.byteSize = byteSize;
        }
    }

    /** Verifies and diffs a signed feed manifest JSON using {@link #NATIVE_BACKEND}. */
    public static String verifyAndFilterFeed(
            String feedJson,
            String sigHex,
            String pubkeyHex,
            List<InstalledKitEntry> installed) {
        return verifyAndFilterFeed(NATIVE_BACKEND, feedJson, sigHex, pubkeyHex, installed);
    }

    /** Verifies and diffs a signed feed manifest JSON using an explicit {@link Backend}. */
    public static String verifyAndFilterFeed(
            Backend backend,
            String feedJson,
            String sigHex,
            String pubkeyHex,
            List<InstalledKitEntry> installed) {
        Objects.requireNonNull(backend, "backend");
        String installedJson = encodeInstalledListJson(installed);
        return backend.verifyAndFilterFeed(feedJson, sigHex, pubkeyHex, installedJson);
    }

    /** Plans a streaming overlay against a directory or Switch container using {@link #NATIVE_BACKEND}. */
    public static String planStreamingOverlay(
            String pnkPath,
            String inputPath,
            Long maxEntryBytes,
            List<OverlayTargetSpec> entries) {
        return planStreamingOverlay(NATIVE_BACKEND, pnkPath, inputPath, maxEntryBytes, entries);
    }

    /** Plans a streaming overlay against a directory or Switch container using an explicit {@link Backend}. */
    public static String planStreamingOverlay(
            Backend backend,
            String pnkPath,
            String inputPath,
            Long maxEntryBytes,
            List<OverlayTargetSpec> entries) {
        Objects.requireNonNull(backend, "backend");
        String specJson = encodeOverlaySpecJson(maxEntryBytes, entries);
        return backend.planStreamingOverlay(pnkPath, inputPath, specJson);
    }

    /** Atomically caches verified feed JSON text to `cacheFile`. */
    public static void writeCachedFeed(File cacheFile, String feedJson) throws IOException {
        Objects.requireNonNull(cacheFile, "cacheFile");
        Objects.requireNonNull(feedJson, "feedJson");
        byte[] bytes = feedJson.getBytes(StandardCharsets.UTF_8);
        if (bytes.length > MAX_CACHED_FEED_BYTES) {
            throw new IOException("Feed JSON exceeds " + (MAX_CACHED_FEED_BYTES >> 20) + " MiB limit.");
        }
        File parent = cacheFile.getAbsoluteFile().getParentFile();
        if (parent != null) {
            Files.createDirectories(parent.toPath());
        }
        File tmp = File.createTempFile("pnk-feed-", ".tmp", parent);
        boolean moved = false;
        try {
            Files.write(tmp.toPath(), bytes);
            try {
                Files.move(
                        tmp.toPath(),
                        cacheFile.toPath(),
                        StandardCopyOption.REPLACE_EXISTING,
                        StandardCopyOption.ATOMIC_MOVE);
            } catch (AtomicMoveNotSupportedException ignored) {
                Files.move(tmp.toPath(), cacheFile.toPath(), StandardCopyOption.REPLACE_EXISTING);
            }
            moved = true;
        } finally {
            if (!moved) {
                Files.deleteIfExists(tmp.toPath());
            }
        }
    }

    /** Reads cached feed JSON text from `cacheFile`, or returns `null` if missing/oversized. */
    public static String readCachedFeed(File cacheFile) throws IOException {
        if (cacheFile == null || !cacheFile.isFile()) {
            return null;
        }
        long len = cacheFile.length();
        if (len <= 0 || len > MAX_CACHED_FEED_BYTES) {
            return null;
        }
        byte[] bytes = Files.readAllBytes(cacheFile.toPath());
        return new String(bytes, StandardCharsets.UTF_8);
    }

    /** Serializes a list of {@link InstalledKitEntry} records to canonical JSON array text. */
    public static String encodeInstalledListJson(List<InstalledKitEntry> installed) {
        if (installed == null || installed.isEmpty()) {
            return "[]";
        }
        StringBuilder sb = new StringBuilder();
        sb.append('[');
        for (int i = 0; i < installed.size(); i++) {
            InstalledKitEntry e = installed.get(i);
            if (i > 0) sb.append(',');
            sb.append('{');
            sb.append("\"title_id\":");
            appendJsonString(sb, e.titleId);
            sb.append(",\"kit_version\":");
            appendJsonString(sb, e.kitVersion);
            sb.append(",\"sha256\":");
            appendJsonString(sb, e.sha256);
            sb.append(",\"engine_baseline\":").append(e.engineBaseline);
            sb.append('}');
        }
        sb.append(']');
        return sb.toString();
    }

    /** Serializes an overlay specification (`max_entry_bytes` + `entries[]`) to JSON text. */
    public static String encodeOverlaySpecJson(Long maxEntryBytes, List<OverlayTargetSpec> entries) {
        if (maxEntryBytes == null && (entries == null || entries.isEmpty())) {
            return "";
        }
        StringBuilder sb = new StringBuilder();
        sb.append('{');
        boolean needComma = false;
        if (maxEntryBytes != null) {
            sb.append("\"max_entry_bytes\":").append(maxEntryBytes.longValue());
            needComma = true;
        }
        if (needComma) sb.append(',');
        sb.append("\"entries\":[");
        if (entries != null) {
            for (int i = 0; i < entries.size(); i++) {
                OverlayTargetSpec e = entries.get(i);
                if (i > 0) sb.append(',');
                sb.append('{');
                sb.append("\"target_rel_path\":");
                appendJsonString(sb, e.targetRelPath);
                sb.append(",\"op\":");
                appendJsonString(sb, e.op);
                if (e.maxBytes != null) {
                    sb.append(",\"max_bytes\":").append(e.maxBytes.longValue());
                }
                if (e.byteSize != null) {
                    sb.append(",\"byte_size\":").append(e.byteSize.longValue());
                }
                sb.append('}');
            }
        }
        sb.append("]}");
        return sb.toString();
    }

    private static void appendJsonString(StringBuilder sb, String value) {
        sb.append('"');
        for (int i = 0; i < value.length(); i++) {
            char c = value.charAt(i);
            switch (c) {
                case '"' -> sb.append("\\\"");
                case '\\' -> sb.append("\\\\");
                case '\b' -> sb.append("\\b");
                case '\f' -> sb.append("\\f");
                case '\n' -> sb.append("\\n");
                case '\r' -> sb.append("\\r");
                case '\t' -> sb.append("\\t");
                default -> {
                    if (c < 0x20) {
                        sb.append(String.format(java.util.Locale.ROOT, "\\u%04x", (int) c));
                    } else {
                        sb.append(c);
                    }
                }
            }
        }
        sb.append('"');
    }
}
