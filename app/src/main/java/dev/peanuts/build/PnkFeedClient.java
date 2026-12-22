// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

package dev.peanuts.build;

import android.content.Context;
import android.content.SharedPreferences;
import android.util.Log;

import dev.peanuts.app.BuildConfig;
import dev.peanuts.app.Prefs;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URI;
import java.net.URISyntaxException;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.time.Instant;
import java.time.OffsetDateTime;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * HTTPS remote client for the signed `.pnk` kit feed and trust list refresh.
 * Enforces HTTPS-only URLs (including redirect hops), size caps, Ed25519 verification via
 * {@link PnkTrust} / {@link PnkNative#verifyAndFilterFeed}, strict serial + timestamp anti-rollback,
 * atomic cache writes, `minAppVersion` gating, and SHA-256 verification on staged kit archives.
 */
public final class PnkFeedClient {
    public static final String DEFAULT_BASE_URL =
            "https://github.com/davdxpx/peanuts-kits/releases/latest/download/";
    public static final String FILE_FEED_JSON = "feed.json";
    public static final String FILE_FEED_SIG = "feed.json.sig";
    public static final String FILE_DELEGATIONS = "delegations.toml";
    public static final String FILE_REVOCATIONS = "revocations.toml";

    private static final String PREFS = "pnk_feed";
    private static final String KEY_ALLOWED = "feed_allowed";
    private static final String KEY_PROMPT_SEEN = "feed_prompt_seen";
    private static final String KEY_BASE_URL = "feed_base_url";
    private static final String KEY_LAST_SERIAL = "last_feed_serial";
    private static final String KEY_LAST_GENERATED_AT = "last_generated_at";
    private static final String KEY_LAST_FETCHED_MS = "last_fetched_ms";
    private static final String KEY_LAST_ERROR = "last_error";
    private static final String CACHE_FEED_FILE = "feed.json";
    private static final String CACHE_EVAL_FILE = "feed.eval.json";

    private static final int CONNECT_TIMEOUT_MS = 15_000;
    private static final int READ_TIMEOUT_MS = 30_000;
    private static final int MAX_REDIRECTS = 5;
    private static final int MAX_RETRIES = 2;
    private static final long MAX_SIG_BYTES = 4096L;
    private static final String TAG = "PnkFeed";
    private static final long MAX_TRUST_BYTES = 4L << 20;

    private PnkFeedClient() {}

    /** Rebuild impact classification for a remote feed entry relative to the installed kit and app version. */
    public enum UpdateImpact {
        NONE,
        META_ONLY,
        PLAY_ONLY,
        REBUILD_CONTENT,
        REBUILD_SHADERS,
        REBUILD_CODE,
        FRESH_INSTALL,
        NEEDS_NEWER_APP
    }

    /** Public feed entry model consumed by UI screens. */
    public static final class FeedEntry {
        public final String titleId;
        public final String kitId;
        public final String name;
        public final String version;
        public final String downloadUrl;
        public final String sha256;
        public final String minAppVersion;
        public final String compatStatus;
        public final long sizeBytes;
        public final int engineBaseline;
        public final int tierLevel;
        public final boolean installed;
        public final boolean hasUpdate;
        public final boolean compatible;
        public final UpdateImpact impact;
        public final String installedVersion;

        public FeedEntry(
                String titleId,
                String kitId,
                String name,
                String version,
                String downloadUrl,
                String sha256,
                String minAppVersion,
                String compatStatus,
                long sizeBytes,
                int engineBaseline,
                int tierLevel,
                boolean installed,
                boolean hasUpdate,
                boolean compatible,
                UpdateImpact impact,
                String installedVersion) {
            this.titleId = titleId;
            this.kitId = kitId;
            this.name = name;
            this.version = version;
            this.downloadUrl = downloadUrl;
            this.sha256 = sha256;
            this.minAppVersion = minAppVersion;
            this.compatStatus = compatStatus;
            this.sizeBytes = sizeBytes;
            this.engineBaseline = engineBaseline;
            this.tierLevel = tierLevel;
            this.installed = installed;
            this.hasUpdate = hasUpdate;
            this.compatible = compatible;
            this.impact = impact;
            this.installedVersion = installedVersion;
        }
    }

    /** Verified snapshot of the remote `.pnk` feed. */
    public static final class FeedSnapshot {
        public final boolean signatureVerified;
        public final String channel;
        public final String generatedAt;
        public final long feedSerial;
        public final long fetchedAtMs;
        public final List<FeedEntry> entries;
        public final String error;

        public FeedSnapshot(
                boolean signatureVerified,
                String channel,
                String generatedAt,
                long feedSerial,
                long fetchedAtMs,
                List<FeedEntry> entries,
                String error) {
            this.signatureVerified = signatureVerified;
            this.channel = channel == null ? "" : channel;
            this.generatedAt = generatedAt == null ? "" : generatedAt;
            this.feedSerial = feedSerial;
            this.fetchedAtMs = fetchedAtMs;
            this.entries = entries == null
                    ? Collections.emptyList()
                    : Collections.unmodifiableList(new ArrayList<>(entries));
            this.error = error;
        }
    }

    /** Progress callback with cooperative cancellation. */
    public interface Progress {
        void at(long done, long total);
        default boolean stopped() { return false; }
    }

    /** Pure-Java rollback watermark stored across feed syncs. */
    public static final class FeedWatermark {
        public final long lastSerial;
        public final String lastGeneratedAt;

        public FeedWatermark(long lastSerial, String lastGeneratedAt) {
            this.lastSerial = Math.max(0L, lastSerial);
            this.lastGeneratedAt = lastGeneratedAt == null ? "" : lastGeneratedAt.trim();
        }
    }

    /** Internal HTTP status exception so optional fetches distinguish 404 from real failures. */
    /** A response over the size its reader allows. */
    static final class TooLargeException extends IOException {
        private static final long serialVersionUID = 1L;
        TooLargeException() {
            super("Response exceeds size limit.");
        }
    }

    static final class HttpStatusException extends IOException {
        private static final long serialVersionUID = 1L;
        final int statusCode;
        HttpStatusException(int statusCode, String url) {
            super("HTTP " + statusCode + " for " + url);
            this.statusCode = statusCode;
        }
    }

    /** Whether the user enabled remote `.pnk` feed downloads. */
    public static boolean feedAllowed(Context c) {
        return Prefs.open(c, PREFS).getBoolean(KEY_ALLOWED, false);
    }

    /** Whether the first-start kit feed prompt should be shown (feed is off and the user has not dismissed it). */
    public static boolean feedPromptNeeded(Context c) {
        return !feedAllowed(c) && !Prefs.open(c, PREFS).getBoolean(KEY_PROMPT_SEEN, false);
    }

    /** Marks the first-start kit feed prompt as seen without enabling automatic feed downloads. */
    public static void markFeedPromptSeen(Context c) {
        Prefs.open(c, PREFS).edit().putBoolean(KEY_PROMPT_SEEN, true).commit();
    }

    /** Persists the user's choice for remote `.pnk` feed downloads. */
    public static void allowFeed(Context c, boolean allow) {
        Prefs.open(c, PREFS).edit()
                .putBoolean(KEY_ALLOWED, allow)
                .putBoolean(KEY_PROMPT_SEEN, true)
                .commit();
    }

    /** Returns the configured HTTPS base URL (defaults to {@link #DEFAULT_BASE_URL}). */
    public static String baseUrl(Context c) {
        String configured = Prefs.open(c, PREFS).getString(KEY_BASE_URL, DEFAULT_BASE_URL);
        if (configured == null || configured.trim().isEmpty()) {
            return DEFAULT_BASE_URL;
        }
        String url = configured.trim();
        return url.endsWith("/") ? url : url + "/";
    }

    /** Updates the HTTPS feed base URL (throws {@link IllegalArgumentException} for non-HTTPS URLs). */
    public static void setBaseUrl(Context c, String url) {
        String raw = url == null || url.trim().isEmpty() ? DEFAULT_BASE_URL : url.trim();
        if (!raw.endsWith("/")) raw = raw + "/";
        requireHttpsUrl(raw);
        Prefs.open(c, PREFS).edit().putString(KEY_BASE_URL, raw).commit();
    }

    /** Reads the last verified cached feed snapshot without performing network I/O. */
    public static FeedSnapshot readCachedSnapshot(Context c) {
        SharedPreferences p = Prefs.open(c, PREFS);
        long serial = Math.max(0L, p.getLong(KEY_LAST_SERIAL, 0L));
        String lastGen = p.getString(KEY_LAST_GENERATED_AT, "");
        long fetchedAt = Math.max(0L, p.getLong(KEY_LAST_FETCHED_MS, 0L));
        String lastErr = p.getString(KEY_LAST_ERROR, null);
        if (lastErr != null && lastErr.isEmpty()) lastErr = null;
        try {
            File evalFile = new File(cacheDir(c), CACHE_EVAL_FILE);
            File feedFile = new File(cacheDir(c), CACHE_FEED_FILE);
            String evalJson = PnkFeed.readCachedFeed(evalFile);
            String rawFeedJson = PnkFeed.readCachedFeed(feedFile);
            if (evalJson == null || rawFeedJson == null) {
                return new FeedSnapshot(false, "", lastGen, serial, fetchedAt, Collections.emptyList(), lastErr);
            }
            return parseSnapshot(
                    rawFeedJson,
                    evalJson,
                    PnkStore.listInstalled(c),
                    BuildConfig.VERSION_NAME,
                    fetchedAt,
                    lastErr);
        } catch (IOException | RuntimeException e) {
            return new FeedSnapshot(false, "", lastGen, serial, fetchedAt, Collections.emptyList(), e.getMessage());
        }
    }

    /** Looks up a single game's entry from the cached feed snapshot. */
    public static FeedEntry entryFor(Context c, String titleId) {
        if (!PnkStore.isValidTitleId(titleId)) return null;
        String id = PnkStore.requireTitleId(titleId);
        for (FeedEntry e : readCachedSnapshot(c).entries) {
            if (id.equalsIgnoreCase(e.titleId)) {
                return e;
            }
        }
        return null;
    }

    /**
     * Synchronizes trust lists (`delegations.toml`, `revocations.toml`) and the signed `feed.json`
     * + `feed.json.sig`. Verifies signatures via {@link PnkTrust} / {@link PnkNative#verifyAndFilterFeed},
     * enforces strict serial + timestamp anti-rollback, and writes cache files atomically.
     */
    public static synchronized FeedSnapshot syncFeed(Context c, Progress progress) {
        if (!feedAllowed(c)) {
            return new FeedSnapshot(false, "", "", 0L, 0L, Collections.emptyList(),
                    "Remote feed downloads are turned off.");
        }
        return syncFeedInternal(c, progress);
    }

    /**
     * Runs an explicit user-triggered feed sync even while automatic remote feed downloads are
     * turned off. Keeps the same HTTPS-only, size cap, Ed25519 signature, trust-list,
     * anti-rollback, and atomic cache guarantees as {@link #syncFeed}.
     */
    public static synchronized FeedSnapshot syncFeedManual(Context c, Progress progress) {
        return syncFeedInternal(c, progress);
    }

    private static FeedSnapshot syncFeedInternal(Context c, Progress progress) {
        Progress p = progress == null ? (done, total) -> {} : progress;
        String base;
        try {
            base = baseUrl(c);
            requireHttpsUrl(base);
        } catch (IllegalArgumentException e) {
            return storeError(c, "Invalid feed URL: " + e.getMessage());
        }

        PnkTrust.ensure(c);
        // The trust lists first. One the server does not have (404) is fine, one it has must be taken: a refused list ends the sync before the feed is
        // looked at, because it may revoke the key the feed is signed with. The other list is applied all the same (PnkTrust.applyRemote)
        PnkTrust.TrustStatus held = PnkTrust.trustStatus(c);
        List<String> notes = new ArrayList<>();
        List<String> refused = new ArrayList<>();
        byte[] remoteDel = fetchTrustList(base, FILE_DELEGATIONS, held.delegationsSerial, p, notes, refused);
        byte[] remoteRev = fetchTrustList(base, FILE_REVOCATIONS, held.revocationsSerial, p, notes, refused);
        String applyErr = PnkTrust.applyRemote(c, remoteDel, remoteRev);
        if (applyErr != null) refused.add(applyErr);
        String trustNote = notes.isEmpty() ? null : String.join("; ", notes);
        if (!refused.isEmpty()) {
            refused.addAll(notes);
            String why = "Kit feed not used, a trust list was refused: " + String.join("; ", refused);
            Log.w(TAG, why);
            return storeError(c, why);
        }

        SharedPreferences prefs = Prefs.open(c, PREFS);
        FeedWatermark watermark = new FeedWatermark(
                prefs.getLong(KEY_LAST_SERIAL, 0L),
                prefs.getString(KEY_LAST_GENERATED_AT, ""));

        try {
            if (p.stopped()) {
                return readCachedSnapshot(c);
            }
            byte[] feedBytes = fetchWithRetry(base + FILE_FEED_JSON, PnkFeed.MAX_CACHED_FEED_BYTES, p);
            if (p.stopped()) {
                return readCachedSnapshot(c);
            }
            byte[] sigBytes = fetchWithRetry(base + FILE_FEED_SIG, MAX_SIG_BYTES, p);
            String sigHex = normalizeSignatureHex(sigBytes);
            String feedJson = new String(feedBytes, StandardCharsets.UTF_8);

            List<PnkStore.InstalledKit> installed = PnkStore.listInstalled(c);
            long fetchedAtMs = System.currentTimeMillis();
            FeedSnapshot snap = verifyAndParseFeed(
                    PnkFeed.NATIVE_BACKEND,
                    feedJson,
                    sigHex,
                    "",
                    installed,
                    watermark,
                    BuildConfig.VERSION_NAME,
                    fetchedAtMs,
                    cacheDir(c));
            if (!snap.signatureVerified || snap.error != null) {
                return storeError(c, snap.error != null ? snap.error : "Feed verification failed.");
            }
            prefs.edit()
                    .putLong(KEY_LAST_SERIAL, Math.max(watermark.lastSerial, snap.feedSerial))
                    .putString(KEY_LAST_GENERATED_AT, snap.generatedAt)
                    .putLong(KEY_LAST_FETCHED_MS, fetchedAtMs)
                    .putString(KEY_LAST_ERROR, trustNote == null ? "" : trustNote)
                    .commit();
            return trustNote == null
                    ? snap
                    : new FeedSnapshot(snap.signatureVerified, snap.channel, snap.generatedAt,
                            snap.feedSerial, snap.fetchedAtMs, snap.entries, trustNote);
        } catch (IOException | RuntimeException e) {
            return storeError(c, e.getMessage() == null ? e.toString() : e.getMessage());
        }
    }

    /**
     * Downloads a compatible feed entry's `.pnk` archive into `PnkStore.stagingDir(c)` with bounded
     * retries, HTTPS-only enforcement, size cap, and streaming SHA-256 verification.
     * Deletes partial or mismatched files before throwing.
     */
    public static File fetchKitToStage(Context c, FeedEntry entry, Progress progress) throws IOException {
        return fetchKitToStage(
                PnkStore.stagingDir(c),
                entry,
                progress,
                PnkFeedClient::fetchHttpsToFile);
    }

    // ---- Pure-Java core methods (directly tested on JVM) ----

    static FeedSnapshot verifyAndParseFeed(
            PnkFeed.Backend backend,
            String feedJson,
            String sigHex,
            String pubkeyHex,
            List<PnkStore.InstalledKit> installed,
            FeedWatermark watermark,
            String appVersion,
            long fetchedAtMs,
            File cacheDirectory) throws IOException {
        if (feedJson == null || feedJson.isEmpty()) {
            return new FeedSnapshot(false, "", "", watermark.lastSerial, fetchedAtMs,
                    Collections.emptyList(), "Feed manifest is empty.");
        }
        if (feedJson.getBytes(StandardCharsets.UTF_8).length > PnkFeed.MAX_CACHED_FEED_BYTES) {
            return new FeedSnapshot(false, "", "", watermark.lastSerial, fetchedAtMs,
                    Collections.emptyList(), "Feed manifest exceeds 16 MiB limit.");
        }
        List<PnkFeed.InstalledKitEntry> installedEntries = new ArrayList<>();
        if (installed != null) {
            for (PnkStore.InstalledKit k : installed) {
                String sha = (k.archiveSha256 != null && isHex64(k.archiveSha256))
                        ? k.archiveSha256.toLowerCase(Locale.ROOT)
                        : (k.contentSha256 != null && isHex64(k.contentSha256))
                                ? k.contentSha256.toLowerCase(Locale.ROOT)
                                : "0000000000000000000000000000000000000000000000000000000000000000";
                installedEntries.add(new PnkFeed.InstalledKitEntry(
                        k.titleId.toLowerCase(Locale.ROOT),
                        k.version,
                        sha,
                        k.engineBaseline));
            }
        }

        String evalJson = PnkFeed.verifyAndFilterFeed(
                backend,
                feedJson,
                sigHex,
                pubkeyHex == null ? "" : pubkeyHex,
                installedEntries);
        JSONObject eval;
        try {
            eval = new JSONObject(evalJson);
        } catch (JSONException e) {
            return new FeedSnapshot(false, "", "", watermark.lastSerial, fetchedAtMs,
                    Collections.emptyList(), "Unreadable feed verification response.");
        }
        boolean verified = eval.optBoolean("signature_verified", false);
        boolean ok = eval.optBoolean("ok", false);
        if (!verified || !ok) {
            return new FeedSnapshot(false, "", "", watermark.lastSerial, fetchedAtMs,
                    Collections.emptyList(), eval.optString("error", "Feed signature verification failed."));
        }

        String generatedAt = eval.optString("generated_at", "").trim();
        long incomingSerial = extractFeedSerial(feedJson);
        String rollbackError = checkAntiRollback(watermark, incomingSerial, generatedAt);
        if (rollbackError != null) {
            return new FeedSnapshot(false, "", generatedAt, incomingSerial, fetchedAtMs,
                    Collections.emptyList(), rollbackError);
        }

        if (cacheDirectory != null) {
            PnkFeed.writeCachedFeed(new File(cacheDirectory, CACHE_FEED_FILE), feedJson);
            PnkFeed.writeCachedFeed(new File(cacheDirectory, CACHE_EVAL_FILE), evalJson);
        }
        return parseSnapshot(feedJson, evalJson, installed, appVersion, fetchedAtMs, null);
    }

    static String checkAntiRollback(FeedWatermark watermark, long incomingSerial, String incomingGeneratedAt) {
        if (incomingSerial <= 0L) {
            return "Feed serial must be a positive integer.";
        }
        Instant incomingTs;
        try {
            incomingTs = OffsetDateTime.parse(incomingGeneratedAt).toInstant();
        } catch (RuntimeException e) {
            return "Feed timestamp is not valid RFC 3339 timestamp.";
        }
        if (watermark == null) return null;
        if (incomingSerial < watermark.lastSerial) {
            return "Feed serial rollback refused (" + incomingSerial + " < " + watermark.lastSerial + ").";
        }
        if (!watermark.lastGeneratedAt.isEmpty()) {
            try {
                Instant prevTs = OffsetDateTime.parse(watermark.lastGeneratedAt).toInstant();
                if (incomingTs.isBefore(prevTs)) {
                    return "Feed timestamp rollback refused (" + incomingGeneratedAt + " < " + watermark.lastGeneratedAt + ").";
                }
            } catch (RuntimeException ignored) {
                // Previous stored timestamp was unparseable; accept the new verified one.
            }
        }
        return null;
    }

    static FeedSnapshot parseSnapshot(
            String rawFeedJson,
            String evalJson,
            List<PnkStore.InstalledKit> installed,
            String appVersion,
            long fetchedAtMs,
            String error) {
        try {
            JSONObject eval = new JSONObject(evalJson);
            boolean verified = eval.optBoolean("signature_verified", false);
            String channel = eval.optString("channel", "");
            String generatedAt = eval.optString("generated_at", "");
            long serial = extractFeedSerial(rawFeedJson);

            Map<String, JSONObject> rawById = new HashMap<>();
            if (rawFeedJson != null && !rawFeedJson.isEmpty()) {
                JSONObject raw = new JSONObject(rawFeedJson);
                JSONArray kits = raw.optJSONArray("kits");
                if (kits != null) {
                    for (int i = 0; i < kits.length(); i++) {
                        JSONObject k = kits.optJSONObject(i);
                        if (k == null) continue;
                        String tid = k.optString("title_id", "").trim();
                        if (!tid.isEmpty()) {
                            String key = "fixes".equalsIgnoreCase(tid) ? "fixes" : tid.toUpperCase(Locale.ROOT);
                            rawById.put(key, k);
                        }
                    }
                }
            }

            Map<String, PnkStore.InstalledKit> instById = new HashMap<>();
            if (installed != null) {
                for (PnkStore.InstalledKit k : installed) {
                    String ik = "fixes".equalsIgnoreCase(k.titleId) ? "fixes" : k.titleId.toUpperCase(Locale.ROOT);
                    instById.put(ik, k);
                }
            }

            JSONArray arr = eval.optJSONArray("entries");
            List<FeedEntry> entries = new ArrayList<>();
            if (arr != null) {
                for (int i = 0; i < arr.length(); i++) {
                    JSONObject o = arr.optJSONObject(i);
                    if (o == null) continue;
                    String tid = o.optString("title_id", "").trim();
                    boolean isFixes = "fixes".equalsIgnoreCase(tid);
                    if (!isFixes && !PnkStore.isValidTitleId(tid)) continue;
                    tid = isFixes ? "fixes" : tid.toUpperCase(Locale.ROOT);
                    JSONObject extra = rawById.get(tid);
                    PnkStore.InstalledKit inst = instById.get(tid);

                    String kitId = extra != null ? extra.optString("kit_id", extra.optString("id", tid)) : tid;
                    String name = o.optString("name", tid);
                    String version = o.optString("kit_version", "");
                    String downloadUrl = o.optString("download_url", "");
                    String sha256 = o.optString("sha256", "").toLowerCase(Locale.ROOT);
                    String minApp = optNullable(o, "min_app_version");
                    if (minApp == null && extra != null) minApp = optNullable(extra, "min_app_version");
                    String compatStatus = extra != null ? extra.optString("compat_status", "") : "";
                    long sizeBytes = Math.max(0L, o.optLong("size", o.optLong("size_bytes", 0L)));
                    if (sizeBytes == 0L && extra != null) {
                        sizeBytes = Math.max(0L, extra.optLong("size", extra.optLong("size_bytes", 0L)));
                    }
                    int baseline = o.optInt("engine_baseline", 0);
                    int tierLevel = tierLevelOf(o.optString("tier", "unsigned"));
                    String action = o.optString("action", "");
                    boolean preservedBlock = "incompatible_epoch".equals(action)
                            || "requires_newer_app".equals(action)
                            || "downgrade_blocked".equals(action);
                    if (!preservedBlock && inst != null) {
                        String instSha = inst.archiveSha256 == null ? "" : inst.archiveSha256.trim();
                        boolean bothHashes = !sha256.isEmpty() && !instSha.isEmpty();
                        boolean matchesInstalled = bothHashes
                                ? sha256.equalsIgnoreCase(instSha)
                                : (!version.isEmpty() && version.equals(inst.version));
                        if (matchesInstalled) {
                            action = "up_to_date";
                        } else if ("install".equals(action)) {
                            boolean olderBaseline = baseline < inst.engineBaseline;
                            boolean olderVersion = baseline == inst.engineBaseline
                                    && !version.isEmpty()
                                    && inst.version != null
                                    && !inst.version.isEmpty()
                                    && compareAppVersions(version, inst.version) < 0;
                            action = (olderBaseline || olderVersion) ? "downgrade_blocked" : "update";
                        }
                    }
                    String instVer = inst != null ? inst.version : optNullable(o, "installed_version");
                    boolean isInstalled = inst != null || instVer != null;
                    boolean appTooOld = minApp != null && compareAppVersions(appVersion, minApp) < 0;
                    boolean compatible = !appTooOld
                            && !"incompatible_epoch".equals(action)
                            && !"requires_newer_app".equals(action);
                    UpdateImpact impact = resolveImpact(
                            action,
                            extra != null ? optNullable(extra, "impact") : null,
                            isInstalled,
                            compatible);
                    boolean hasUpdate = isInstalled && compatible && "update".equals(action);

                    entries.add(new FeedEntry(
                            tid,
                            kitId,
                            name,
                            version,
                            downloadUrl,
                            sha256,
                            minApp,
                            compatStatus,
                            sizeBytes,
                            baseline,
                            tierLevel,
                            isInstalled,
                            hasUpdate,
                            compatible,
                            impact,
                            instVer));
                }
            }
            return new FeedSnapshot(verified, channel, generatedAt, serial, fetchedAtMs, entries, error);
        } catch (JSONException e) {
            return new FeedSnapshot(false, "", "", 0L, fetchedAtMs, Collections.emptyList(),
                    "Unreadable feed data: " + e.getMessage());
        }
    }

    static UpdateImpact resolveImpact(String action, String rawImpact, boolean installed, boolean compatible) {
        if (!compatible || "incompatible_epoch".equals(action)) {
            return UpdateImpact.NEEDS_NEWER_APP;
        }
        if ("up_to_date".equals(action) || "downgrade_blocked".equals(action)) {
            return UpdateImpact.NONE;
        }
        if ("install".equals(action) && !installed) {
            return UpdateImpact.FRESH_INSTALL;
        }
        if (rawImpact != null) {
            switch (rawImpact.trim().toLowerCase(Locale.ROOT)) {
                case "meta":
                case "meta_only":
                    return UpdateImpact.META_ONLY;
                case "play":
                case "play_only":
                    return UpdateImpact.PLAY_ONLY;
                case "shaders":
                case "rebuild_shaders":
                    return UpdateImpact.REBUILD_SHADERS;
                case "code":
                case "rebuild_code":
                    return UpdateImpact.REBUILD_CODE;
                case "content":
                case "rebuild_content":
                    return UpdateImpact.REBUILD_CONTENT;
                default:
                    break;
            }
        }
        return installed ? UpdateImpact.REBUILD_CONTENT : UpdateImpact.FRESH_INSTALL;
    }

    interface StreamToFile {
        void download(String url, File dest, long maxBytes, Progress progress) throws IOException;
    }

    static File fetchKitToStage(
            File stagingDir,
            FeedEntry entry,
            Progress progress,
            StreamToFile downloader) throws IOException {
        if (entry == null) {
            throw new IOException("Feed entry is missing.");
        }
        if (!entry.compatible || entry.impact == UpdateImpact.NEEDS_NEWER_APP) {
            throw new IOException("This kit update requires a newer app version.");
        }
        requireHttpsUrl(entry.downloadUrl);
        if (!isHex64(entry.sha256)) {
            throw new IOException("Feed entry is missing a valid SHA-256 digest.");
        }
        boolean isFixes = "fixes".equalsIgnoreCase(entry.titleId);
        if (!isFixes && !PnkStore.isValidTitleId(entry.titleId)) {
            throw new IOException("Feed entry has an invalid title ID.");
        }
        Files.createDirectories(stagingDir.toPath());
        String expected = entry.sha256.toLowerCase(Locale.ROOT);
        File target = new File(stagingDir, (isFixes ? "fixes" : entry.titleId.toUpperCase(Locale.ROOT)) + "-" + expected.substring(0, 12) + ".pnk");
        File tmp = File.createTempFile("pnk-dl-", ".tmp", stagingDir);
        Progress p = progress == null ? (done, total) -> {} : progress;
        IOException last = null;
        try {
            for (int attempt = 0; attempt <= MAX_RETRIES; attempt++) {
                if (p.stopped()) {
                    throw new IOException("Download cancelled.");
                }
                PnkStore.deleteQuietly(tmp);
                try {
                    downloader.download(entry.downloadUrl, tmp, PnkStore.MAX_PNK_BYTES, p);
                    String actual = PnkStore.sha256File(tmp);
                    if (!expected.equals(actual)) {
                        throw new IOException("SHA-256 mismatch for downloaded kit (expected "
                                + expected.substring(0, 12) + ", got " + actual.substring(0, 12) + ").");
                    }
                    try {
                        Files.move(tmp.toPath(), target.toPath(),
                                StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
                    } catch (AtomicMoveNotSupportedException ignored) {
                        Files.move(tmp.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING);
                    }
                    return target;
                } catch (IOException e) {
                    last = e;
                    PnkStore.deleteQuietly(tmp);
                    if (e.getMessage() != null && (e.getMessage().contains("SHA-256 mismatch")
                            || e.getMessage().contains("HTTPS")
                            || e.getMessage().contains("cancelled"))) {
                        throw e;
                    }
                }
            }
            PnkStore.deleteQuietly(target);
            throw last != null ? last : new IOException("Failed to download kit.");
        } finally {
            PnkStore.deleteQuietly(tmp);
        }
    }

    static String requireHttpsUrl(String url) {
        if (url == null || url.trim().isEmpty()) {
            throw new IllegalArgumentException("URL is empty.");
        }
        try {
            URI uri = new URI(url.trim());
            if (!"https".equalsIgnoreCase(uri.getScheme())) {
                throw new IllegalArgumentException("Only HTTPS URLs are allowed.");
            }
            if (uri.getHost() == null || uri.getHost().isEmpty()) {
                throw new IllegalArgumentException("URL is missing a host.");
            }
            if (uri.getUserInfo() != null) {
                throw new IllegalArgumentException("URL must not contain user info.");
            }
            return uri.toString();
        } catch (URISyntaxException e) {
            throw new IllegalArgumentException("Malformed URL: " + e.getMessage(), e);
        }
    }

    static int compareAppVersions(String current, String minimum) {
        int[] a = parseSemverCore(current);
        int[] b = parseSemverCore(minimum);
        for (int i = 0; i < 3; i++) {
            if (a[i] != b[i]) return Integer.compare(a[i], b[i]);
        }
        return 0;
    }

    private static int[] parseSemverCore(String raw) {
        int[] out = new int[] {0, 0, 0};
        if (raw == null) return out;
        String s = raw.trim();
        if (s.startsWith("v") || s.startsWith("V")) s = s.substring(1);
        int dash = s.indexOf('-');
        if (dash >= 0) s = s.substring(0, dash);
        String[] parts = s.split("\\.");
        for (int i = 0; i < Math.min(3, parts.length); i++) {
            try {
                out[i] = Math.max(0, Integer.parseInt(parts[i].trim()));
            } catch (NumberFormatException ignored) {
                out[i] = 0;
            }
        }
        return out;
    }

    private static long extractFeedSerial(String feedJson) {
        if (feedJson == null || feedJson.isEmpty()) return 0L;
        try {
            JSONObject obj = new JSONObject(feedJson);
            if (obj.has("feed_serial") && !obj.isNull("feed_serial")) {
                return obj.optLong("feed_serial", 0L);
            }
            return obj.optLong("version", 0L);
        } catch (JSONException e) {
            return 0L;
        }
    }

    private static int tierLevelOf(String tier) {
        if (tier == null) return 2;
        String t = tier.trim().toLowerCase(Locale.ROOT);
        if ("official".equals(t) || "tier0".equals(t)) return 0;
        if ("trusted_creator".equals(t) || "trusted".equals(t) || "tier1".equals(t)) return 1;
        return 2;
    }

    static String normalizeSignatureHex(byte[] raw) throws IOException {
        if (raw == null || raw.length == 0) {
            throw new IOException("Feed signature is empty.");
        }
        if (raw.length == 64) {
            // Check whether it is 64 raw signature bytes or 64 ASCII chars (128 hex chars are ASCII).
            boolean allHex = true;
            for (byte b : raw) {
                char c = (char) (b & 0xFF);
                boolean h = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
                if (!h) {
                    allHex = false;
                    break;
                }
            }
            if (!allHex) {
                return bytesToHex(raw);
            }
        }
        String text = new String(raw, StandardCharsets.UTF_8).trim();
        if (text.length() == 128 && isHex(text)) {
            return text.toLowerCase(Locale.ROOT);
        }
        throw new IOException("Feed signature is not a valid 64-byte Ed25519 signature.");
    }

    private static String bytesToHex(byte[] b) {
        StringBuilder sb = new StringBuilder(b.length * 2);
        for (byte x : b) {
            sb.append(String.format(Locale.ROOT, "%02x", x));
        }
        return sb.toString();
    }

    private static boolean isHex64(String s) {
        return s != null && s.length() == 64 && isHex(s);
    }

    private static boolean isHex(String s) {
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            boolean h = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
            if (!h) return false;
        }
        return true;
    }

    private static String optNullable(JSONObject obj, String key) {
        if (!obj.has(key) || obj.isNull(key)) return null;
        String v = obj.optString(key, null);
        return (v == null || v.isEmpty()) ? null : v;
    }

    private static File cacheDir(Context c) {
        return new File(c.getFilesDir(), "peanuts/pnk-feed");
    }

    private static FeedSnapshot storeError(Context c, String message) {
        SharedPreferences p = Prefs.open(c, PREFS);
        p.edit().putString(KEY_LAST_ERROR, message).commit();
        return new FeedSnapshot(
                false,
                "",
                p.getString(KEY_LAST_GENERATED_AT, ""),
                Math.max(0L, p.getLong(KEY_LAST_SERIAL, 0L)),
                Math.max(0L, p.getLong(KEY_LAST_FETCHED_MS, 0L)),
                Collections.emptyList(),
                message);
    }

    /** One trust list, null when the server has none or it could not be read; the reasons go to notes, or to refused for a list that is there but too large. */
    private static byte[] fetchTrustList(String base, String name, long heldSerial, Progress p, List<String> notes, List<String> refused) {
        try {
            byte[] list = fetchOptional(base + name, MAX_TRUST_BYTES, p);
            if (list == null && heldSerial > 0L) Log.w(TAG, name + " is not on the server (404); serial " + heldSerial + " stays in use");
            return list;
        } catch (TooLargeException e) {
            refused.add(name + ": " + e.getMessage());
        } catch (IOException e) {
            String note = name + " fetch failed: " + e.getMessage();
            Log.w(TAG, note);
            notes.add(note);
        }
        return null;
    }

    private static byte[] fetchOptional(String url, long maxBytes, Progress progress) throws IOException {
        try {
            return fetchHttpsBytes(url, maxBytes, progress);
        } catch (HttpStatusException e) {
            if (e.statusCode == HttpURLConnection.HTTP_NOT_FOUND) {
                return null;
            }
            throw e;
        }
    }

    private static byte[] fetchWithRetry(String url, long maxBytes, Progress progress) throws IOException {
        IOException last = null;
        for (int i = 0; i <= MAX_RETRIES; i++) {
            if (progress.stopped()) throw new IOException("Cancelled.");
            try {
                return fetchHttpsBytes(url, maxBytes, progress);
            } catch (IOException e) {
                last = e;
                if (e.getMessage() != null && e.getMessage().contains("HTTPS")) {
                    throw e;
                }
            }
        }
        throw last != null ? last : new IOException("Download failed.");
    }

    static String resolveRedirectUrl(String current, String location) throws IOException {
        if (location == null || location.isEmpty()) {
            throw new IOException("Redirect without Location header.");
        }
        try {
            return requireHttpsUrl(URI.create(current).resolve(location).toString());
        } catch (IllegalArgumentException e) {
            throw new IOException("Redirect blocked: " + e.getMessage(), e);
        }
    }

    private static HttpURLConnection openHttpsConnection(String urlStr) throws IOException {
        String current = requireHttpsUrl(urlStr);
        for (int hop = 0; hop <= MAX_REDIRECTS; hop++) {
            HttpURLConnection conn = (HttpURLConnection) new URL(current).openConnection();
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(CONNECT_TIMEOUT_MS);
            conn.setReadTimeout(READ_TIMEOUT_MS);
            conn.setRequestMethod("GET");
            conn.setRequestProperty("Accept-Encoding", "identity");
            int code = conn.getResponseCode();
            if (code == HttpURLConnection.HTTP_MOVED_PERM
                    || code == HttpURLConnection.HTTP_MOVED_TEMP
                    || code == HttpURLConnection.HTTP_SEE_OTHER
                    || code == 307
                    || code == 308) {
                String loc = conn.getHeaderField("Location");
                conn.disconnect();
                current = resolveRedirectUrl(current, loc);
                continue;
            }
            if (code != HttpURLConnection.HTTP_OK) {
                conn.disconnect();
                throw new HttpStatusException(code, current);
            }
            return conn;
        }
        throw new IOException("Too many redirects.");
    }

    static byte[] readBoundedStream(InputStream in, long contentLen, long maxBytes, Progress progress) throws IOException {
        if (contentLen > maxBytes) {
            throw new TooLargeException();
        }
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buf = new byte[16 * 1024];
        long total = 0;
        int n;
        while ((n = in.read(buf)) > 0) {
            if (progress != null && progress.stopped()) throw new IOException("Cancelled.");
            total += n;
            if (total > maxBytes) {
                throw new TooLargeException();
            }
            out.write(buf, 0, n);
            if (progress != null) progress.at(total, contentLen);
        }
        return out.toByteArray();
    }

    private static byte[] fetchHttpsBytes(String urlStr, long maxBytes, Progress progress) throws IOException {
        HttpURLConnection conn = openHttpsConnection(urlStr);
        try (InputStream in = conn.getInputStream()) {
            return readBoundedStream(in, conn.getContentLengthLong(), maxBytes, progress);
        } finally {
            conn.disconnect();
        }
    }

    private static void fetchHttpsToFile(String urlStr, File dest, long maxBytes, Progress progress) throws IOException {
        HttpURLConnection conn = openHttpsConnection(urlStr);
        try (InputStream in = conn.getInputStream(); OutputStream out = new FileOutputStream(dest)) {
            long contentLen = conn.getContentLengthLong();
            if (contentLen > maxBytes) {
                throw new IOException("Archive exceeds size limit.");
            }
            byte[] buf = new byte[1 << 16];
            long total = 0;
            int n;
            while ((n = in.read(buf)) > 0) {
                if (progress.stopped()) throw new IOException("Download cancelled.");
                total += n;
                if (total > maxBytes) {
                    throw new IOException("Archive exceeds size limit.");
                }
                out.write(buf, 0, n);
                progress.at(total, contentLen);
            }
            if (total == 0) {
                throw new IOException("Downloaded archive is empty.");
            }
        } finally {
            conn.disconnect();
        }
    }
}
