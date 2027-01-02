// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.app;

import android.app.ActivityManager;
import android.content.Context;
import android.os.Build;

import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.List;
import java.util.Map;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

/**
 * Manages the Official Peanuts Turnip driver slot ({@link GpuDriver#OFFICIAL_TURNIP}):
 * GitHub release checks (ETag + 6h TTL, silent fail, no auto-update when already installed),
 * double-SHA-256 verified atomic installs reusing {@link DriverZip} guards, persistent state
 * under {@code files/gpu_drivers/.official/state.json}, instant rollback, and safe GC.
 */
public final class OfficialTurnipStore {
    static final String RELEASES_URL = "https://api.github.com/repos/davdxpx/peanuts-turnip/releases/latest";
    static final long CACHE_TTL_MS = 6L * 60L * 60L * 1000L;
    static final String STATE_DIR = ".official";
    static final String STATE_FILE = "state.json";
    static final String OFFICIAL_DIR_PREFIX = "official-turnip-";
    private static final String INSTALLING_PREFIX = ".installing-official-";
    private static final int CONNECT_TIMEOUT_MS = 10_000;
    private static final int READ_TIMEOUT_MS = 15_000;
    private static final int MAX_METADATA_BYTES = 1024 * 1024;
    private static final Object LOCK = new Object();

    private OfficialTurnipStore() {}

    static final class RemoteRelease {
        final String tag;
        final OfficialTurnipManifest.Manifest manifest;
        final Map<String, String> assetUrls;

        RemoteRelease(String tag, OfficialTurnipManifest.Manifest manifest, Map<String, String> assetUrls) {
            this.tag = tag;
            this.manifest = manifest;
            this.assetUrls = assetUrls;
        }
    }

    static File stateDir(Context c) { return new File(GpuDriver.root(c), STATE_DIR); }
    static File stateFile(Context c) { return new File(stateDir(c), STATE_FILE); }

    static OfficialTurnipState loadState(Context c) {
        File f = stateFile(c);
        if (!f.isFile() || f.length() > MAX_METADATA_BYTES) return new OfficialTurnipState();
        try (InputStream in = new FileInputStream(f)) {
            return OfficialTurnipState.fromJson(new String(Streams.readAll(in), StandardCharsets.UTF_8));
        } catch (IOException | RuntimeException e) {
            return new OfficialTurnipState();
        }
    }

    static void saveState(Context c, OfficialTurnipState state) throws IOException {
        File dir = stateDir(c);
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("cannot create " + dir);
        File target = stateFile(c);
        File tmp = new File(dir, STATE_FILE + ".tmp");
        byte[] bytes = state.toJson().getBytes(StandardCharsets.UTF_8);
        try (FileOutputStream out = new FileOutputStream(tmp)) {
            out.write(bytes);
            out.flush();
            out.getFD().sync();
        }
        if (!tmp.renameTo(target)) {
            if (target.exists() && !target.delete()) {
                tmp.delete();
                throw new IOException("cannot replace " + target);
            }
            if (!tmp.renameTo(target)) {
                tmp.delete();
                throw new IOException("cannot rename " + tmp + " to " + target);
            }
        }
    }

    private static String glRenderer() {
        try {
            String name = GpuGl.name();
            return name == null ? "" : name;
        } catch (RuntimeException e) {
            return "";
        }
    }

    static boolean isEligible(Context c) {
        Map<String, String> info = Prefs.driverFacts(c, Recommend.SYSTEM);
        String renderer = OfficialTurnipSelect.resolveRenderer(info, glRenderer());
        return OfficialTurnipSelect.isEligible(info, renderer, Build.VERSION.SDK_INT);
    }

    static String currentChip(Context c) {
        Map<String, String> info = Prefs.driverFacts(c, Recommend.SYSTEM);
        return OfficialTurnipSelect.resolveChip(info, glRenderer());
    }

    static boolean isEligibleAndInstalled(Context c) { return activeInfo(c) != null; }

    public static GpuDriver.Info activeInfo(Context c) {
        if (!isEligible(c)) return null;
        OfficialTurnipState state = loadState(c);
        return infoForDir(c, state.activeDir);
    }

    private static GpuDriver.Info infoForDir(Context c, String dirName) {
        if (dirName == null || !dirName.startsWith(OFFICIAL_DIR_PREFIX)) return null;
        if (dirName.contains("/") || dirName.contains("\\") || dirName.contains("..")) return null;
        File dir = new File(GpuDriver.root(c), dirName);
        if (!dir.isDirectory()) return null;
        JSONObject m = GpuDriver.meta(new File(dir, "meta.json"));
        if (m == null) return null;
        String lib = m.optString("libraryName", "");
        if (lib.isEmpty() || lib.contains("/") || lib.contains("\\")) return null;
        if (!new File(dir, lib).isFile()) return null;
        return new GpuDriver.Info(dir, m);
    }

    /**
     * Checks {@code davdxpx/peanuts-turnip/releases/latest} using ETag and a 6-hour TTL.
     * Never downloads driver zips; fails silently on HTTP 304/403/429, offline, or malformed assets.
     */
    @SuppressWarnings("unchecked")
    static RemoteRelease checkRemote(Context c, boolean force) {
        long now = System.currentTimeMillis();
        long last = Prefs.officialTurnipCheckedMs(c);
        if (!force && last > 0L && now - last < CACHE_TTL_MS) return null;

        HttpURLConnection conn = null;
        try {
            conn = openGet(RELEASES_URL, Prefs.officialTurnipEtag(c));
            int code = conn.getResponseCode();
            if (code == HttpURLConnection.HTTP_NOT_MODIFIED) {
                Prefs.rememberOfficialTurnipCheck(c, conn.getHeaderField("ETag"), now);
                return null;
            }
            if (code != HttpURLConnection.HTTP_OK) {
                if (code == 403 || code == 429) {
                    Prefs.rememberOfficialTurnipCheck(c, null, now);
                }
                return null;
            }
            String etag = conn.getHeaderField("ETag");
            String body = new String(readBounded(conn.getInputStream(), MAX_METADATA_BYTES), StandardCharsets.UTF_8);
            Object parsed = Json.parse(body);
            if (!(parsed instanceof Map<?, ?>)) return null;
            Map<String, Object> rel = (Map<String, Object>) parsed;
            Object rawTag = rel.get("tag_name");
            Object rawAssets = rel.get("assets");
            if (!(rawTag instanceof String) || !(rawAssets instanceof List<?>)) return null;
            String tag = ((String) rawTag).trim();
            if (tag.isEmpty()) return null;

            Map<String, String> urls = new java.util.LinkedHashMap<>();
            for (Object item : (List<Object>) rawAssets) {
                if (!(item instanceof Map<?, ?>)) continue;
                Map<String, Object> a = (Map<String, Object>) item;
                Object n = a.get("name");
                Object u = a.get("browser_download_url");
                if (n instanceof String && u instanceof String && ((String) u).startsWith("https://")) {
                    urls.put((String) n, (String) u);
                }
            }
            String manifestUrl = urls.get("manifest.json");
            String shaUrl = urls.get("SHA256.txt");
            if (manifestUrl == null || shaUrl == null) return null;
            String manifestJson = new String(fetchBytes(manifestUrl, MAX_METADATA_BYTES), StandardCharsets.UTF_8);
            String sha256Txt = new String(fetchBytes(shaUrl, MAX_METADATA_BYTES), StandardCharsets.UTF_8);
            OfficialTurnipManifest.Manifest manifest = OfficialTurnipManifest.parse(manifestJson, sha256Txt);
            // Persist ETag/TTL only after manifest.json and SHA256.txt succeed and verify.
            Prefs.rememberOfficialTurnipCheck(c, etag, now);
            return new RemoteRelease(tag, manifest, urls);
        } catch (IOException | RuntimeException e) {
            return null;
        } finally {
            if (conn != null) conn.disconnect();
        }
    }

    /**
     * Downloads, verifies (size + double SHA-256 against manifest and SHA256.txt), unpacks flat
     * using {@link DriverZip} limits, atomically installs into {@code official-turnip-<tag>-<target>/},
     * and persists state with {@code fsync} + atomic rename.
     */
    static GpuDriver.Info install(
            Context c,
            String tag,
            OfficialTurnipManifest.Manifest manifest,
            OfficialTurnipManifest.Entry entry,
            String downloadUrl) throws IOException {
        if (downloadUrl == null || !downloadUrl.startsWith("https://")) {
            throw new IOException("official driver download requires https");
        }
        String safeTag = DriverZip.safe(tag);
        String safeTarget = DriverZip.safe(entry.target);
        if (safeTag.isEmpty() || safeTarget.isEmpty()) {
            throw new IOException("invalid official driver tag or target");
        }
        synchronized (LOCK) {
            File root = GpuDriver.root(c);
            if (!root.isDirectory() && !root.mkdirs()) throw new IOException("cannot create " + root);
            File staging = new File(root, INSTALLING_PREFIX + safeTag + "-" + safeTarget);
            File dest = new File(root, OFFICIAL_DIR_PREFIX + safeTag + "-" + safeTarget);
            File zipTmp = new File(stateDir(c), "download.zip.tmp");
            if (!stateDir(c).isDirectory() && !stateDir(c).mkdirs()) {
                throw new IOException("cannot create " + stateDir(c));
            }
            DriverZip.deleteTree(staging);
            if (!staging.mkdirs()) throw new IOException("cannot create " + staging);
            try {
                String actualSum = downloadAndHash(downloadUrl, zipTmp, entry.sizeBytes);
                if (!OfficialTurnipManifest.sha256Equals(entry.sha256, actualSum)) {
                    throw new IOException("official driver SHA-256 mismatch for " + entry.file);
                }
                unpackFlat(zipTmp, staging, manifest.libName);
                JSONObject meta = GpuDriver.meta(new File(staging, "meta.json"));
                if (meta == null) throw new IOException("missing or invalid meta.json in " + entry.file);
                String lib = meta.optString("libraryName", "");
                if (lib.isEmpty() || lib.contains("/") || lib.contains("\\") || !new File(staging, lib).isFile()) {
                    throw new IOException("meta.json names missing library: " + lib);
                }
                File backup = new File(root, DriverZip.REPLACED + OFFICIAL_DIR_PREFIX + safeTag + "-" + safeTarget);
                if (backup.exists()) {
                    if (gameProcessAlive(c)) {
                        backup = new File(root, DriverZip.REPLACED + OFFICIAL_DIR_PREFIX + safeTag + "-" + safeTarget + "-" + System.currentTimeMillis());
                    } else {
                        DriverZip.deleteTree(backup);
                    }
                }
                boolean backedUp = false;
                if (dest.exists()) {
                    if (!dest.isDirectory()) throw new IOException("destination is not a directory: " + dest);
                    if (!dest.renameTo(backup)) {
                        throw new IOException("cannot move old " + dest + " to " + backup);
                    }
                    backedUp = true;
                }
                if (!staging.renameTo(dest)) {
                    if (backedUp && !dest.exists()) backup.renameTo(dest);
                    throw new IOException("cannot move " + staging + " to " + dest);
                }
                if (backedUp && !gameProcessAlive(c)) DriverZip.deleteTree(backup);
                OfficialTurnipState state = loadState(c);
                state.swapTo(dest.getName(), tag, entry.target, entry.sha256);
                saveState(c, state);
                return new GpuDriver.Info(dest, meta);
            } finally {
                zipTmp.delete();
                if (staging.exists()) DriverZip.deleteTree(staging);
            }
        }
    }

    /**
     * Installs Official Turnip once on first run for eligible Adreno devices with no existing
     * official install and no explicit user driver pick. Never auto-updates an existing install.
     */
    static GpuDriver.Info firstTimeInstallIfEligible(Context c) {
        if (!isEligible(c)) return null;
        OfficialTurnipState state = loadState(c);
        if (!state.activeDir.isEmpty()) return null;
        if (Prefs.officialTurnipMigrated(c)) return null;
        String currentPick = Prefs.of(c).getString("gpu_driver", "");
        if (!currentPick.isEmpty()) return null;

        String chip = currentChip(c);
        if (chip == null) return null;
        RemoteRelease remote = checkRemote(c, false);
        if (remote == null) return null;
        OfficialTurnipManifest.Entry entry = OfficialTurnipSelect.pickVariant(
                remote.manifest, chip, Build.VERSION.SDK_INT, state.demotedTargetsFor(remote.tag));
        if (entry == null) return null;
        String url = remote.assetUrls.get(entry.file);
        if (url == null) return null;
        try {
            GpuDriver.Info installed = install(c, remote.tag, remote.manifest, entry, url);
            synchronized (LOCK) {
                // Re-check under LOCK so an explicit user choice made during download is never overwritten.
                if (!Prefs.officialTurnipMigrated(c) && Prefs.of(c).getString("gpu_driver", "").isEmpty()) {
                    Prefs.setOfficialTurnipMigrated(c);
                    Prefs.of(c).edit().putString("gpu_driver", GpuDriver.OFFICIAL_TURNIP).commit();
                }
            }
            return installed;
        } catch (IOException | RuntimeException e) {
            return null;
        }
    }

    /** Marks the active official Turnip install as launching so a crash before clean stop increments its failure count. */
    public static void markPending(Context c, String titleId) {
        synchronized (LOCK) {
            OfficialTurnipState state = loadState(c);
            boolean hadStale = !state.pendingTag.isEmpty() && !state.pendingTarget.isEmpty();
            if (state.activeDir.isEmpty()) {
                if (!hadStale) return;
                state.reconcilePending();
            } else {
                state.markPending(titleId, System.currentTimeMillis());
            }
            try {
                saveState(c, state);
            } catch (IOException ignored) {
                // Non-fatal: failure tracking simply skips this launch.
            }
        }
    }

    /** Reconciles an unfinished pending launch left behind by a native crash when {@code :game} is no longer running. */
    public static boolean reconcilePending(Context c) {
        synchronized (LOCK) {
            if (gameProcessAlive(c)) return false;
            OfficialTurnipState state = loadState(c);
            if (state.pendingTag.isEmpty() || state.pendingTarget.isEmpty()) return false;
            boolean demoted = state.reconcilePending();
            try {
                saveState(c, state);
            } catch (IOException ignored) {
                // Non-fatal.
            }
            return demoted;
        }
    }

    /** Records a clean exit for a pending official Turnip launch, clearing its failure count and unlocking GC. */
    public static void markClean(Context c) {
        synchronized (LOCK) {
            OfficialTurnipState state = loadState(c);
            if (state.pendingTag.isEmpty() || state.pendingTarget.isEmpty()) return;
            state.markClean();
            try {
                saveState(c, state);
            } catch (IOException ignored) {
                // Non-fatal.
            }
        }
    }

    /** Records a crash for a pending official Turnip launch; auto-demotes {@code <tag>:<target>} after 2 failures. */
    public static boolean markFailure(Context c) {
        synchronized (LOCK) {
            OfficialTurnipState state = loadState(c);
            if (state.pendingTag.isEmpty() || state.pendingTarget.isEmpty()) return false;
            boolean demoted = state.markFailure(state.pendingTag, state.pendingTarget);
            state.pendingTag = "";
            state.pendingTarget = "";
            state.pendingTitleId = "";
            state.pendingAtMs = 0L;
            try {
                saveState(c, state);
            } catch (IOException ignored) {
                // Non-fatal.
            }
            return demoted;
        }
    }

    public static final class Status {
        public final boolean eligible;
        public final boolean installed;
        public final boolean remoteChecked;
        public final boolean hasVariant;
        public final boolean canRollback;
        public final boolean shouldPromptUpdate;
        public final String chip;
        public final String activeTag;
        public final String previousTag;
        public final String updateTag;
        final String remoteTag;
        final OfficialTurnipManifest.Manifest remoteManifest;
        final OfficialTurnipManifest.Entry remoteEntry;
        final String remoteUrl;

        Status(
                boolean eligible,
                boolean installed,
                boolean remoteChecked,
                boolean hasVariant,
                boolean canRollback,
                boolean shouldPromptUpdate,
                String chip,
                String activeTag,
                String previousTag,
                String updateTag,
                String remoteTag,
                OfficialTurnipManifest.Manifest remoteManifest,
                OfficialTurnipManifest.Entry remoteEntry,
                String remoteUrl) {
            this.eligible = eligible;
            this.installed = installed;
            this.remoteChecked = remoteChecked;
            this.hasVariant = hasVariant;
            this.canRollback = canRollback;
            this.shouldPromptUpdate = shouldPromptUpdate;
            this.chip = chip;
            this.activeTag = activeTag == null ? "" : activeTag;
            this.previousTag = previousTag == null ? "" : previousTag;
            this.updateTag = updateTag == null ? "" : updateTag;
            this.remoteTag = remoteTag;
            this.remoteManifest = remoteManifest;
            this.remoteEntry = remoteEntry;
            this.remoteUrl = remoteUrl;
        }
    }

    public static String displayTag(String raw) {
        return OfficialTurnipSelect.displayTag(raw);
    }

    public static boolean showOfficialCard(Status s) {
        if (s == null) return false;
        return OfficialTurnipSelect.showOfficialCard(s.eligible, s.remoteChecked, s.hasVariant, s.installed);
    }

    public static boolean isAppSelectedOfficial(Context c) {
        return GpuDriver.OFFICIAL_TURNIP.equals(Prefs.of(c).getString("gpu_driver", "")) && activeInfo(c) != null;
    }

    public static void selectOfficial(Context c, String titleId) {
        if (titleId == null) {
            Prefs.of(c).edit().putString("gpu_driver", GpuDriver.OFFICIAL_TURNIP).commit();
        } else {
            GpuDriver.choice(c, titleId, GpuDriver.OFFICIAL_TURNIP);
        }
    }

    public static void dismissUpdate(Context c, String tag) {
        Prefs.dismissOfficialTurnipTag(c, tag);
    }

    public static Status status(Context c, boolean checkRemoteNow) {
        boolean eligible = isEligible(c);
        if (!eligible) {
            return new Status(false, false, false, false, false, false, null, "", "", "", null, null, null, null);
        }
        String chip = currentChip(c);
        OfficialTurnipState state = loadState(c);
        boolean installed = infoForDir(c, state.activeDir) != null;
        boolean canRollback = infoForDir(c, state.previousDir) != null && !state.previousTag.isEmpty();
        boolean remoteChecked = false;
        boolean hasVariant = false;
        boolean shouldPrompt = false;
        String updateTag = "";
        String remoteTag = null;
        OfficialTurnipManifest.Manifest remoteManifest = null;
        OfficialTurnipManifest.Entry remoteEntry = null;
        String remoteUrl = null;
        if (checkRemoteNow) {
            RemoteRelease remote = checkRemote(c, false);
            if (remote != null) {
                remoteChecked = true;
                OfficialTurnipManifest.Entry entry = chip == null
                        ? null
                        : OfficialTurnipSelect.pickVariant(
                                remote.manifest, chip, Build.VERSION.SDK_INT, state.demotedTargetsFor(remote.tag));
                String url = entry == null ? null : remote.assetUrls.get(entry.file);
                if (entry != null && url != null) {
                    hasVariant = true;
                    remoteTag = remote.tag;
                    remoteManifest = remote.manifest;
                    remoteEntry = entry;
                    remoteUrl = url;
                    if (installed && state.shouldPromptUpdate(remote.tag, "")) {
                        updateTag = remote.tag;
                        shouldPrompt = state.shouldPromptUpdate(remote.tag, Prefs.dismissedOfficialTurnipTag(c));
                    }
                }
            }
        }
        return new Status(
                true,
                installed,
                remoteChecked,
                hasVariant,
                canRollback,
                shouldPrompt,
                chip,
                state.tag,
                state.previousTag,
                updateTag,
                remoteTag,
                remoteManifest,
                remoteEntry,
                remoteUrl);
    }

    public static GpuDriver.Info installUpdate(Context c, Status s) throws IOException {
        if (s == null || s.remoteManifest == null || s.remoteEntry == null || s.remoteUrl == null || s.remoteTag == null) {
            throw new IOException("no official driver release is available");
        }
        return install(c, s.remoteTag, s.remoteManifest, s.remoteEntry, s.remoteUrl);
    }

    /** Rolls back to {@code previousDir} immediately with no network call. */
    public static boolean rollback(Context c) {
        synchronized (LOCK) {
            OfficialTurnipState state = loadState(c);
            if (infoForDir(c, state.previousDir) == null) return false;
            if (!state.rollback()) return false;
            try {
                saveState(c, state);
                return true;
            } catch (IOException e) {
                return false;
            }
        }
    }

    /** Deletes stale {@code official-turnip-*} dirs once active install has >= 1 clean launch and no {@code :game} process is alive. */
    public static void gcOldDirs(Context c) {
        synchronized (LOCK) {
            OfficialTurnipState state = loadState(c);
            if (!state.canGcOldDirs(gameProcessAlive(c))) return;
            String replacedPrefix = DriverZip.REPLACED + OFFICIAL_DIR_PREFIX;
            File[] dirs = GpuDriver.root(c).listFiles(d -> d.isDirectory()
                    && (d.getName().startsWith(OFFICIAL_DIR_PREFIX) || d.getName().startsWith(replacedPrefix)));
            if (dirs == null) return;
            for (File d : dirs) {
                String n = d.getName();
                if (n.equals(state.activeDir) || n.equals(state.previousDir)) continue;
                DriverZip.deleteTree(d);
            }
        }
    }

    private static boolean gameProcessAlive(Context c) {
        try {
            ActivityManager am = (ActivityManager) c.getSystemService(Context.ACTIVITY_SERVICE);
            if (am == null) return true;
            List<ActivityManager.RunningAppProcessInfo> procs = am.getRunningAppProcesses();
            if (procs == null) return false;
            String gameProc = c.getPackageName() + ":game";
            for (ActivityManager.RunningAppProcessInfo p : procs) {
                if (gameProc.equals(p.processName)) return true;
            }
            return false;
        } catch (RuntimeException e) {
            return true;
        }
    }

    private static HttpURLConnection openGet(String url, String etag) throws IOException {
        if (url == null || !url.startsWith("https://")) {
            throw new IOException("official driver requests require https");
        }
        HttpURLConnection conn = (HttpURLConnection) new URL(url).openConnection();
        conn.setRequestMethod("GET");
        conn.setConnectTimeout(CONNECT_TIMEOUT_MS);
        conn.setReadTimeout(READ_TIMEOUT_MS);
        conn.setRequestProperty("User-Agent", "peanuts-native");
        if (etag != null && !etag.isEmpty()) conn.setRequestProperty("If-None-Match", etag);
        return conn;
    }

    private static byte[] fetchBytes(String url, int maxBytes) throws IOException {
        HttpURLConnection conn = openGet(url, null);
        try {
            int code = conn.getResponseCode();
            if (code != HttpURLConnection.HTTP_OK) throw new IOException("HTTP " + code + " for " + url);
            return readBounded(conn.getInputStream(), maxBytes);
        } finally {
            conn.disconnect();
        }
    }

    private static byte[] readBounded(InputStream in, int maxBytes) throws IOException {
        try (InputStream src = in; ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            byte[] buf = new byte[16 * 1024];
            int total = 0;
            int n;
            while ((n = src.read(buf)) > 0) {
                total += n;
                if (total > maxBytes) throw new IOException("response exceeds " + maxBytes + " bytes");
                out.write(buf, 0, n);
            }
            return out.toByteArray();
        }
    }

    private static String downloadAndHash(String url, File dst, long expectedSize) throws IOException {
        if (expectedSize <= 0 || expectedSize > OfficialTurnipManifest.MAX_ZIP_BYTES) {
            throw new IOException("invalid expected zip size: " + expectedSize);
        }
        HttpURLConnection conn = openGet(url, null);
        try {
            int code = conn.getResponseCode();
            if (code != HttpURLConnection.HTTP_OK) throw new IOException("HTTP " + code + " for " + url);
            MessageDigest md;
            try {
                md = MessageDigest.getInstance("SHA-256");
            } catch (NoSuchAlgorithmException e) {
                throw new IOException("SHA-256 unavailable", e);
            }
            try (InputStream in = conn.getInputStream(); FileOutputStream out = new FileOutputStream(dst)) {
                byte[] buf = new byte[32 * 1024];
                long total = 0;
                int n;
                while ((n = in.read(buf)) > 0) {
                    total += n;
                    if (total > expectedSize || total > OfficialTurnipManifest.MAX_ZIP_BYTES) {
                        throw new IOException("downloaded zip exceeds expected size");
                    }
                    md.update(buf, 0, n);
                    out.write(buf, 0, n);
                }
                if (total != expectedSize) {
                    throw new IOException("downloaded zip size mismatch: " + total + " != " + expectedSize);
                }
                out.flush();
                out.getFD().sync();
            }
            byte[] sum = md.digest();
            char[] hex = new char[sum.length * 2];
            char[] digits = "0123456789abcdef".toCharArray();
            for (int i = 0; i < sum.length; i++) {
                int v = sum[i] & 0xff;
                hex[i * 2] = digits[v >>> 4];
                hex[i * 2 + 1] = digits[v & 0x0f];
            }
            return new String(hex);
        } finally {
            conn.disconnect();
        }
    }

    /** Per-launch tracker keeping official Turnip pending/clean/failure bookkeeping out of GameActivity. */
    public static final class LaunchGuard {
        private boolean pendingMarked;
        private boolean cleanMarked;

        public boolean markPendingIfOfficial(Context c, String titleId, GpuDriver.Info picked) {
            boolean isOfficial = picked != null
                    && picked.dir.getName().startsWith(OFFICIAL_DIR_PREFIX);
            if (isOfficial && !pendingMarked) {
                pendingMarked = true;
                markPending(c, titleId);
            }
            return isOfficial;
        }

        public String finishReadiness(
                Context c,
                String titleId,
                java.util.Map<String, String> facts,
                GpuDriver.Info picked,
                String system,
                java.util.function.Consumer<String> onDriverRuns) {
            String pickedDir = picked == null ? null : picked.dir.getName();
            String pickedLabel = picked == null ? null : picked.label();
            String runs = Readiness.running(facts, pickedDir, pickedLabel, system);
            onDriverRuns.accept(runs);
            String ran = Readiness.customRuns(facts, pickedLabel, system);
            boolean pickedIsOfficial = markPendingIfOfficial(c, titleId, picked);
            if (pickedIsOfficial && "".equals(ran)) markFailure(c);
            return ran;
        }

        public void markFirstFrame(Context c) {
            if (pendingMarked && !cleanMarked) {
                cleanMarked = true;
                markClean(c);
            }
        }
    }

    /** Records failure or clean stop at GameActivity teardown and returns {@code died}. */
    public static boolean onEnd(Context c, boolean died) {
        if (died) markFailure(c);
        else markClean(c);
        return died;
    }

    private static void unpackFlat(File zipFile, File staging, String requiredLib) throws IOException {
        try (InputStream fin = new FileInputStream(zipFile); ZipInputStream z = new ZipInputStream(fin)) {
            ZipEntry e;
            byte[] buf = new byte[1 << 16];
            int files = 0;
            long total = 0;
            while ((e = z.getNextEntry()) != null) {
                if (e.isDirectory()) continue;
                String name = new File(e.getName().replace('\\', '/')).getName();
                if (name.isEmpty() || name.startsWith(".")) continue;
                if (++files > DriverZip.MAX_FILES) {
                    throw new IOException("more than " + DriverZip.MAX_FILES + " files in official driver zip");
                }
                try (FileOutputStream out = new FileOutputStream(new File(staging, name))) {
                    int n;
                    while ((n = z.read(buf)) > 0) {
                        total += n;
                        if (total > DriverZip.MAX_BYTES) {
                            throw new IOException("official driver zip exceeds 512 MB unpacked");
                        }
                        out.write(buf, 0, n);
                    }
                }
            }
        } catch (RuntimeException e) {
            throw new IOException("damaged official driver zip: " + e.getMessage(), e);
        }
        if (requiredLib != null && !requiredLib.isEmpty() && !new File(staging, requiredLib).isFile()) {
            throw new IOException("official driver zip missing expected library: " + requiredLib);
        }
    }
}
