// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.app;

import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;

/**
 * Pure-Java parser and integrity verifier for Official Peanuts Turnip release manifests
 * ({@code manifest.json} paired with {@code SHA256.txt}).
 */
final class OfficialTurnipManifest {
    static final int SCHEMA_VERSION = 1;
    static final int CONTRACT = 1;
    static final long MAX_ZIP_BYTES = 64L << 20;

    static final class Manifest {
        final int schemaVersion;
        final String packageVersion;
        final String libName;
        final String mesaVersion;
        final String mesaCommit;
        final List<Entry> drivers;

        Manifest(
                int schemaVersion,
                String packageVersion,
                String libName,
                String mesaVersion,
                String mesaCommit,
                List<Entry> drivers) {
            this.schemaVersion = schemaVersion;
            this.packageVersion = packageVersion;
            this.libName = libName;
            this.mesaVersion = mesaVersion;
            this.mesaCommit = mesaCommit;
            this.drivers = Collections.unmodifiableList(new ArrayList<>(drivers));
        }
    }

    static final class Entry {
        final String id;
        final String target;
        final int peanutsContract;
        final String name;
        final String file;
        final String driverVersion;
        final String packageVersion;
        final int minApi;
        final Set<String> chips;
        final String sha256;
        final long sizeBytes;
        final String pgoMode;
        final boolean supportsQueryWaitSkip;
        final List<EnvBucket> buckets;

        Entry(
                String id,
                String target,
                int peanutsContract,
                String name,
                String file,
                String driverVersion,
                String packageVersion,
                int minApi,
                Set<String> chips,
                String sha256,
                long sizeBytes,
                String pgoMode,
                boolean supportsQueryWaitSkip,
                List<EnvBucket> buckets) {
            this.id = id;
            this.target = target;
            this.peanutsContract = peanutsContract;
            this.name = name;
            this.file = file;
            this.driverVersion = driverVersion;
            this.packageVersion = packageVersion;
            this.minApi = minApi;
            this.chips = Collections.unmodifiableSet(new LinkedHashSet<>(chips));
            this.sha256 = sha256;
            this.sizeBytes = sizeBytes;
            this.pgoMode = pgoMode;
            this.supportsQueryWaitSkip = supportsQueryWaitSkip;
            this.buckets = Collections.unmodifiableList(new ArrayList<>(buckets));
        }
    }

    static final class EnvBucket {
        final String name;
        final Set<String> chips;
        final Map<String, String> env;
        final Set<String> smallGmemChips;
        final String smallGmemTuDebug;

        EnvBucket(
                String name,
                Set<String> chips,
                Map<String, String> env,
                Set<String> smallGmemChips,
                String smallGmemTuDebug) {
            this.name = name;
            this.chips = Collections.unmodifiableSet(new LinkedHashSet<>(chips));
            this.env = Collections.unmodifiableMap(new LinkedHashMap<>(env));
            this.smallGmemChips = Collections.unmodifiableSet(new LinkedHashSet<>(smallGmemChips));
            this.smallGmemTuDebug = smallGmemTuDebug;
        }
    }

    private OfficialTurnipManifest() {}

    static Map<String, String> parseSha256File(String text) {
        if (text == null) throw new IllegalArgumentException("missing SHA256.txt");
        Map<String, String> out = new LinkedHashMap<>();
        String[] lines = text.split("\\r?\\n");
        for (String raw : lines) {
            String line = raw.trim();
            if (line.isEmpty()) continue;
            int sep = line.indexOf("  ");
            if (sep != 64) {
                throw new IllegalArgumentException("malformed SHA256.txt line: " + line);
            }
            String digest = line.substring(0, 64);
            String name = line.substring(sep + 2).trim();
            if (!isLowerHex64(digest) || name.isEmpty()) {
                throw new IllegalArgumentException("invalid SHA256.txt entry: " + line);
            }
            if (out.put(name, digest) != null) {
                throw new IllegalArgumentException("duplicate SHA256.txt entry: " + name);
            }
        }
        return out;
    }

    static boolean sha256Equals(String a, String b) {
        if (!isLowerHex64(a) || !isLowerHex64(b)) return false;
        return MessageDigest.isEqual(
                a.getBytes(StandardCharsets.UTF_8), b.getBytes(StandardCharsets.UTF_8));
    }

    static String sha256Hex(byte[] data) {
        try {
            MessageDigest md = MessageDigest.getInstance("SHA-256");
            byte[] sum = md.digest(data);
            char[] hex = new char[sum.length * 2];
            char[] digits = "0123456789abcdef".toCharArray();
            for (int i = 0; i < sum.length; i++) {
                int v = sum[i] & 0xff;
                hex[i * 2] = digits[v >>> 4];
                hex[i * 2 + 1] = digits[v & 0x0f];
            }
            return new String(hex);
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException("SHA-256 unavailable", e);
        }
    }

    static Manifest parse(String json, String sha256Txt) {
        if (json == null || sha256Txt == null) {
            throw new IllegalArgumentException("manifest and SHA256.txt are required");
        }
        Map<String, String> sums = parseSha256File(sha256Txt);
        String expectedManifestSum = sums.get("manifest.json");
        String actualManifestSum = sha256Hex(json.getBytes(StandardCharsets.UTF_8));
        if (expectedManifestSum == null || !sha256Equals(expectedManifestSum, actualManifestSum)) {
            throw new IllegalArgumentException("manifest.json SHA-256 mismatch");
        }

        Map<String, Object> root = asObject(Json.parse(json), "manifest root");
        int schemaVersion = asInt(root, "schemaVersion");
        if (schemaVersion != SCHEMA_VERSION) {
            throw new IllegalArgumentException("unsupported schemaVersion: " + schemaVersion);
        }
        String packageVersion = requireString(root, "packageVersion");
        String libName = requireString(root, "libName");
        if (!isSafeFileName(libName)) {
            throw new IllegalArgumentException("unsafe libName: " + libName);
        }
        String mesaVersion = optString(root, "mesaVersion", "");
        String mesaCommit = optString(root, "mesaCommit", "");

        List<Object> rawDrivers = asArray(root.get("drivers"), "drivers");
        List<Entry> entries = new ArrayList<>(rawDrivers.size());
        Set<String> seenTargets = new LinkedHashSet<>();
        for (Object item : rawDrivers) {
            Map<String, Object> d = asObject(item, "driver entry");
            String id = requireString(d, "id");
            String target = requireString(d, "target");
            if (!seenTargets.add(target)) {
                throw new IllegalArgumentException("duplicate driver target: " + target);
            }
            int contract = asInt(d, "peanutsContract");
            String name = requireString(d, "name");
            String file = requireString(d, "file");
            if (!isSafeFileName(file) || !file.endsWith(".zip")) {
                throw new IllegalArgumentException("unsafe driver zip filename: " + file);
            }
            long sizeBytes = asLong(d, "sizeBytes");
            if (sizeBytes <= 0 || sizeBytes > MAX_ZIP_BYTES) {
                throw new IllegalArgumentException("driver zip size out of bounds: " + sizeBytes);
            }
            String sha256 = requireString(d, "sha256");
            String expectedZipSum = sums.get(file);
            if (!isLowerHex64(sha256)
                    || expectedZipSum == null
                    || !sha256Equals(sha256, expectedZipSum)) {
                throw new IllegalArgumentException("driver zip SHA-256 mismatch: " + file);
            }
            String driverVersion = optString(d, "driverVersion", packageVersion);
            String entryPkgVersion = optString(d, "packageVersion", packageVersion);
            int minApi = asInt(d, "minApi");
            Set<String> chips = readStringSet(d.get("chips"), "chips");
            String pgoMode = optString(d, "pgoMode", "off").toLowerCase(Locale.ROOT);
            boolean waitSkip = false;
            Object rawCaps = d.get("capabilities");
            if (rawCaps != null) {
                Map<String, Object> caps = asObject(rawCaps, "capabilities");
                Object ws = caps.get("supportsQueryWaitSkip");
                if (ws instanceof Boolean) waitSkip = (Boolean) ws;
            }
            List<EnvBucket> buckets = readBuckets(d.get("recommendedEnv"));
            entries.add(
                    new Entry(
                            id,
                            target,
                            contract,
                            name,
                            file,
                            driverVersion,
                            entryPkgVersion,
                            minApi,
                            chips,
                            sha256,
                            sizeBytes,
                            pgoMode,
                            waitSkip,
                            buckets));
        }
        return new Manifest(schemaVersion, packageVersion, libName, mesaVersion, mesaCommit, entries);
    }

    private static List<EnvBucket> readBuckets(Object raw) {
        if (raw == null) return Collections.emptyList();
        Map<String, Object> map = asObject(raw, "recommendedEnv");
        List<EnvBucket> out = new ArrayList<>(map.size());
        for (Map.Entry<String, Object> kv : map.entrySet()) {
            String bucketName = kv.getKey();
            Map<String, Object> b = asObject(kv.getValue(), "recommendedEnv." + bucketName);
            Set<String> chips = readStringSet(b.get("chips"), bucketName + ".chips");
            Map<String, String> env = new LinkedHashMap<>();
            Object rawEnv = b.get("env");
            if (rawEnv != null) {
                Map<String, Object> envObj = asObject(rawEnv, bucketName + ".env");
                for (Map.Entry<String, Object> ekv : envObj.entrySet()) {
                    if (!(ekv.getValue() instanceof String)) {
                        throw new IllegalArgumentException(
                                "non-string env value for " + bucketName + "." + ekv.getKey());
                    }
                    env.put(ekv.getKey(), (String) ekv.getValue());
                }
            }
            Set<String> smallChips = Collections.emptySet();
            String smallDebug = null;
            Object rawSmall = b.get("smallGmemOverrides");
            if (rawSmall != null) {
                Map<String, Object> small = asObject(rawSmall, bucketName + ".smallGmemOverrides");
                smallChips = readStringSet(small.get("chips"), bucketName + ".smallGmemOverrides.chips");
                Object td = small.get("TU_DEBUG");
                if (td instanceof String) smallDebug = (String) td;
            }
            out.add(new EnvBucket(bucketName, chips, env, smallChips, smallDebug));
        }
        return out;
    }

    private static boolean isLowerHex64(String s) {
        if (s == null || s.length() != 64) return false;
        for (int i = 0; i < 64; i++) {
            char c = s.charAt(i);
            boolean ok = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f');
            if (!ok) return false;
        }
        return true;
    }

    private static boolean isSafeFileName(String name) {
        if (name == null
                || name.isEmpty()
                || name.equals(".")
                || name.equals("..")
                || name.contains("..")) {
            return false;
        }
        for (int i = 0; i < name.length(); i++) {
            char c = name.charAt(i);
            if (c < 0x20 || c == '/' || c == '\\' || c == ':') {
                return false;
            }
        }
        return true;
    }

    @SuppressWarnings("unchecked")
    private static Map<String, Object> asObject(Object v, String what) {
        if (!(v instanceof Map<?, ?>)) {
            throw new IllegalArgumentException("expected object for " + what);
        }
        return (Map<String, Object>) v;
    }

    @SuppressWarnings("unchecked")
    private static List<Object> asArray(Object v, String what) {
        if (!(v instanceof List<?>)) {
            throw new IllegalArgumentException("expected array for " + what);
        }
        return (List<Object>) v;
    }

    private static Set<String> readStringSet(Object v, String what) {
        if (v == null) return Collections.emptySet();
        List<Object> arr = asArray(v, what);
        Set<String> out = new LinkedHashSet<>(arr.size());
        for (Object item : arr) {
            if (!(item instanceof String)) {
                throw new IllegalArgumentException("expected string in " + what);
            }
            out.add((String) item);
        }
        return out;
    }

    private static String requireString(Map<String, Object> obj, String key) {
        Object v = obj.get(key);
        if (!(v instanceof String) || ((String) v).isEmpty()) {
            throw new IllegalArgumentException("missing or empty string: " + key);
        }
        return (String) v;
    }

    private static String optString(Map<String, Object> obj, String key, String fallback) {
        Object v = obj.get(key);
        return v instanceof String ? (String) v : fallback;
    }

    private static long asLong(Map<String, Object> obj, String key) {
        Object v = obj.get(key);
        if (!(v instanceof Long)) {
            throw new IllegalArgumentException("missing or non-integer field: " + key);
        }
        return (Long) v;
    }

    private static int asInt(Map<String, Object> obj, String key) {
        long v = asLong(obj, key);
        if (v < 0 || v > Integer.MAX_VALUE) {
            throw new IllegalArgumentException("integer field out of range: " + key + "=" + v);
        }
        return (int) v;
    }
}
