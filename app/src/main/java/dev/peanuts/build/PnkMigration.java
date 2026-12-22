// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

package dev.peanuts.build;

import android.content.Context;
import android.content.SharedPreferences;

import dev.peanuts.app.Prefs;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;

/**
 * Safe 0.2.x to `.pnk` migration helper.
 * Source precedence: installed `.pnk` kit > APK fallback > legacy `kits-0.2` TSV (read-only fallback).
 * Compares content hashes against existing `pack.tsv` so games are only flagged for rebuild when
 * `patches.tsv` or `shaders/` content actually changed. Never touches user controller layouts
 * (`touch_controls`), user mods, saves, `env.txt`, or `ModKits` (`files/peanuts/kits/mods/`, `modkits.tsv`).
 */
public final class PnkMigration {
    private static final String PREFS = "pnk_migration";
    private static final String KEY_DONE_VERSION = "migrated_schema";
    private static final int SCHEMA_VERSION = 1;

    private PnkMigration() {}

    /** Resolution rank for kit sources during transition. */
    public enum SourceRank {
        INSTALLED_PNK,
        APK_FALLBACK,
        LEGACY_KITS_TSV,
        NONE
    }

    /** Summary returned by {@link #migrateLegacyIfNeeded(Context, PnkFeedClient.Progress)}. */
    public static final class MigrationSummary {
        public final int migrated;
        public final int skipped;
        public final int failed;
        public final List<String> rebuildRequiredTitleIds;
        public final String detail;

        public MigrationSummary(
                int migrated,
                int skipped,
                int failed,
                List<String> rebuildRequiredTitleIds,
                String detail) {
            this.migrated = migrated;
            this.skipped = skipped;
            this.failed = failed;
            this.rebuildRequiredTitleIds = rebuildRequiredTitleIds == null
                    ? Collections.emptyList()
                    : Collections.unmodifiableList(new ArrayList<>(rebuildRequiredTitleIds));
            this.detail = detail == null ? "" : detail;
        }
    }

    /** Determines source precedence without modifying any files. */
    public static SourceRank resolveSource(
            File pnkRoot,
            String titleId,
            Set<String> apkTitleIds,
            Set<String> legacyTitleIds) {
        if (PnkStore.isValidTitleId(titleId)) {
            String id = PnkStore.requireTitleId(titleId);
            if (PnkStore.installedMeta(pnkRoot, id) != null) {
                return SourceRank.INSTALLED_PNK;
            }
            if (apkTitleIds != null && apkTitleIds.contains(id)) {
                return SourceRank.APK_FALLBACK;
            }
            if (legacyTitleIds != null && legacyTitleIds.contains(id)) {
                return SourceRank.LEGACY_KITS_TSV;
            }
        }
        return SourceRank.NONE;
    }

    /** Returns `true` when legacy `kits-0.2` data exists and has not been migrated for this schema. */
    public static boolean hasPendingLegacyMigration(Context c) {
        SharedPreferences p = Prefs.open(c, PREFS);
        if (p.getInt(KEY_DONE_VERSION, 0) >= SCHEMA_VERSION) {
            return false;
        }
        return !findLegacyTitleIds(Kits.dir(c)).isEmpty();
    }

    /**
     * Checks legacy `kits-0.2` manifests (read-only) against installed `.pnk` kits and existing packs,
     * computing rebuild-required title IDs strictly from `patches.tsv` / `shaders/` content hashes.
     * Does not modify or delete `touch_controls`, user mods, saves, `env.txt`, or `ModKits` files.
     */
    public static MigrationSummary migrateLegacyIfNeeded(Context c, PnkFeedClient.Progress progress) {
        PnkFeedClient.Progress p = progress == null ? (done, total) -> {} : progress;
        File kitsDir = Kits.dir(c);
        File pnkRoot = PnkStore.dir(c);
        File packsRoot = new File(c.getFilesDir(), "peanuts/packs");
        MigrationSummary summary = migrateLegacy(
                kitsDir,
                pnkRoot,
                packsRoot,
                PnkFeedClient.readCachedSnapshot(c),
                p);
        if (summary.failed == 0) {
            Prefs.open(c, PREFS).edit().putInt(KEY_DONE_VERSION, SCHEMA_VERSION).commit();
        }
        return summary;
    }

    /** Pure-Java migration core for JVM unit tests. */
    static MigrationSummary migrateLegacy(
            File legacyKitsDir,
            File pnkRoot,
            File packsRoot,
            PnkFeedClient.FeedSnapshot snapshot,
            PnkFeedClient.Progress progress) {
        Set<String> legacyIds = findLegacyTitleIds(legacyKitsDir);
        if (legacyIds.isEmpty()) {
            return new MigrationSummary(0, 0, 0, Collections.emptyList(), "No legacy kit data found.");
        }

        int migrated = 0;
        int skipped = 0;
        int failed = 0;
        List<String> rebuildIds = new ArrayList<>();
        int idx = 0;
        int total = legacyIds.size();

        Map<String, PnkFeedClient.FeedEntry> feedById = new HashMap<>();
        if (snapshot != null) {
            for (PnkFeedClient.FeedEntry e : snapshot.entries) {
                if (PnkStore.isValidTitleId(e.titleId)) {
                    feedById.put(PnkStore.requireTitleId(e.titleId), e);
                }
            }
        }

        for (String id : legacyIds) {
            if (progress != null && progress.stopped()) {
                return new MigrationSummary(migrated, skipped, failed, rebuildIds, "Migration cancelled.");
            }
            idx++;
            if (progress != null) progress.at(idx, total);

            // Installed .pnk always wins over legacy TSV.
            File packDir = findPackDir(packsRoot, id);
            if (PnkStore.installedMeta(pnkRoot, id) != null) {
                if (needsRebuildForKit(pnkRoot, id, packDir)) {
                    rebuildIds.add(id);
                }
                skipped++;
                continue;
            }
            PnkFeedClient.FeedEntry entry = feedById.get(id);
            if (entry != null && entry.compatible) {
                // Available in verified feed for upgrade; mark skipped until downloaded by user/sync.
                migrated++;
                if (packDir != null && packDir.isDirectory()) {
                    rebuildIds.add(id);
                }
            } else {
                skipped++;
            }
        }

        String detail = "Checked " + legacyIds.size() + " legacy kit entries ("
                + migrated + " matched feed, " + skipped + " kept as-is, "
                + rebuildIds.size() + " needing rebuild).";
        return new MigrationSummary(migrated, skipped, failed, rebuildIds, detail);
    }

    /**
     * Reads legacy `kits-0.2*.tsv` title IDs without touching `modkits.tsv` or `mods/`.
     */
    static Set<String> findLegacyTitleIds(File kitsDir) {
        Set<String> out = new LinkedHashSet<>();
        if (kitsDir == null || !kitsDir.isDirectory()) return out;
        File[] files = kitsDir.listFiles();
        if (files == null) return out;
        for (File f : files) {
            if (!f.isFile()) continue;
            String name = f.getName();
            if ("modkits.tsv".equals(name)) continue;
            if (!name.startsWith("kits-0.2") || !name.endsWith(".tsv")) continue;
            try {
                String text = new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8);
                for (String rawLine : text.split("\n", -1)) {
                    String line = rawLine.endsWith("\r") ? rawLine.substring(0, rawLine.length() - 1) : rawLine;
                    if (line.isEmpty() || line.startsWith("#")) continue;
                    String[] cols = line.split("\t", -1);
                    if (cols.length >= 2 && PnkStore.isValidTitleId(cols[0])) {
                        out.add(PnkStore.requireTitleId(cols[0]));
                    } else if (cols.length >= 2 && PnkStore.isValidTitleId(cols[1])) {
                        out.add(PnkStore.requireTitleId(cols[1]));
                    }
                }
            } catch (IOException | RuntimeException ignored) {
            }
        }
        return out;
    }

    /**
     * Returns `true` only when `patches.tsv` or `shaders/` content inside the installed `.pnk` kit
     * differs from the digests recorded in `<packDir>/pack.tsv` (or when `<packDir>/pack.tsv` is absent).
     */
    static boolean needsRebuildForKit(File pnkRoot, String titleId, File packDir) {
        if (packDir == null || !packDir.isDirectory()) return false;
        File packTsv = new File(packDir, "pack.tsv");
        if (!packTsv.isFile()) return true;
        Map<String, String> recorded = readPackTsv(packTsv);
        File kitDir = PnkStore.kitDir(pnkRoot, titleId);
        if (!kitDir.isDirectory()) return false;

        try {
            File patches = new File(kitDir, "profile/patches.tsv");
            String recPatches = recorded.get("patches_sha256");
            if (patches.isFile()) {
                String nowPatches = PnkStore.sha256File(patches);
                if (recPatches == null || !recPatches.equalsIgnoreCase(nowPatches)) {
                    return true;
                }
            }
            String recShaders = recorded.get("shaders_sha256");
            File shadersDir = new File(kitDir, "shaders");
            if (shadersDir.isDirectory()) {
                String nowShaders = dirContentDigest(shadersDir);
                if (recShaders == null || !recShaders.equalsIgnoreCase(nowShaders)) {
                    return true;
                }
            }
            // If pack.tsv recorded neither hash, fall back cleanly to PnkStore.changedSince.
            if (recPatches == null && recShaders == null) {
                return PnkStore.changedSince(pnkRoot, titleId, packDir);
            }
            return false;
        } catch (IOException e) {
            return true;
        }
    }

    static String dirContentDigest(File root) throws IOException {
        List<File> files = new ArrayList<>();
        collectFiles(root, files);
        files.sort((a, b) -> rel(root, a).compareTo(rel(root, b)));
        try {
            java.security.MessageDigest md = java.security.MessageDigest.getInstance("SHA-256");
            for (File f : files) {
                md.update(rel(root, f).getBytes(StandardCharsets.UTF_8));
                md.update((byte) 0);
                md.update(Files.readAllBytes(f.toPath()));
            }
            StringBuilder out = new StringBuilder(64);
            for (byte x : md.digest()) {
                out.append(String.format(Locale.ROOT, "%02x", x));
            }
            return out.toString();
        } catch (java.security.NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    private static void collectFiles(File dir, List<File> out) {
        File[] children = dir.listFiles();
        if (children == null) return;
        for (File c : children) {
            if (c.isDirectory()) collectFiles(c, out);
            else if (c.isFile()) out.add(c);
        }
    }

    private static String rel(File root, File f) {
        return root.toPath().relativize(f.toPath()).toString().replace(File.separatorChar, '/');
    }

    private static Map<String, String> readPackTsv(File packTsv) {
        Map<String, String> out = new HashMap<>();
        try {
            String text = new String(Files.readAllBytes(packTsv.toPath()), StandardCharsets.UTF_8);
            for (String rawLine : text.split("\n", -1)) {
                String line = rawLine.endsWith("\r") ? rawLine.substring(0, rawLine.length() - 1) : rawLine;
                if (line.isEmpty() || line.startsWith("#")) continue;
                int tab = line.indexOf('\t');
                if (tab <= 0) continue;
                out.put(line.substring(0, tab).trim(), line.substring(tab + 1).trim());
            }
        } catch (IOException | RuntimeException ignored) {
        }
        return out;
    }

    private static File findPackDir(File packsRoot, String titleId) {
        if (packsRoot == null || !packsRoot.isDirectory()) return null;
        File direct = new File(packsRoot, titleId);
        return direct.isDirectory() ? direct : null;
    }
}
