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
 * atomic cache writes, and SHA-256 verification on staged kit archives. Whether this app can use a kit is the library's answer (its FEATURES against the kit's needs).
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
    private static final String KEY_EVAL_APP = "eval_app";
    private static final String KEY_HELD = "held_";
    private static final String CACHE_FEED_FILE = "feed.json";
    private static final String CACHE_EVAL_FILE = "feed.eval.json";
    private static final String CACHE_SIG_FILE = "feed.json.sig";
    /** The build the cached evaluation is of: another one may be able to use other kits */
    private static final String THIS_APP = BuildConfig.VERSION_NAME + " " + BuildConfig.VERSION_CODE + " " + BuildConfig.NX_COMMIT;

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
        UPDATE,   // the feed does not say what it asks for: the kit itself does, once it is here (PnkImporter.diff)
        REBUILD_CONTENT,
        REBUILD_SHADERS,
        REBUILD_CODE,
        FRESH_INSTALL,
        NEEDS_NEWER_APP
    }

    /** One version of a kit the feed has: where it is, whether this app can use it, and what it changed (empty when the feed no longer says). */
    public static final class KitVersion {
        public final String version;
        public final String downloadUrl;
        public final String sha256;
        public final long sizeBytes;
        public final String minAppVersion;   // the release it needs, in words for the player
        public final boolean usable;
        public final String date;
        public final List<KitNotes.Note> notes;
        public final Map<String, KitStage> stages;   // each game version it builds, oldest first, and how far that was tried; empty when the feed does not say

        public final Map<String, List<KitRun>> runs;   // and on which GPUs, for the same game versions

        KitVersion(String version, String downloadUrl, String sha256, long sizeBytes, String minAppVersion, boolean usable, String date, List<KitNotes.Note> notes, Map<String, KitStage> stages, Map<String, List<KitRun>> runs) {
            this.version = version;
            this.downloadUrl = downloadUrl;
            this.sha256 = sha256;
            this.sizeBytes = sizeBytes;
            this.minAppVersion = minAppVersion;
            this.usable = usable;
            this.date = date;
            this.notes = Collections.unmodifiableList(notes);
            this.stages = Collections.unmodifiableMap(stages);
            this.runs = Collections.unmodifiableMap(runs);
        }

        /** How far the kit was tried with this version of the game, or with the newest one it builds when it is not known which the player has; null when the feed does not say */
        public KitStage stage(String gameVersion) { return of(stages, gameVersion); }

        /** The same for this phone: what was seen on its GPU and driver, else on others; null when the feed does not say */
        public KitRun.Says says(String gameVersion, KitRun.Phone me) {
            KitStage all = stage(gameVersion);
            return all == null ? null : KitRun.says(of(runs, gameVersion), all, me);
        }

        private static <T> T of(Map<String, T> m, String gameVersion) {
            T newest = null;
            for (Map.Entry<String, T> e : m.entrySet()) { if (e.getKey().equals(gameVersion)) return e.getValue(); newest = e.getValue(); }
            return newest;
        }
    }

    /**
     * Public feed entry model consumed by UI screens: the newest version of the kit this app can use. versions has every one the feed knows, newest first;
     * compatible is false only when the app can use none of them.
     */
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
        public final boolean fromFile;   // the game uses a kit from a file nobody signed: this signed one is offered whatever number the file gave itself
        public final List<KitVersion> versions;
        public final String onlinePlay;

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
                String installedVersion,
                boolean fromFile,
                List<KitVersion> versions) {
            this(titleId, kitId, name, version, downloadUrl, sha256, minAppVersion, compatStatus, sizeBytes,
                    engineBaseline, tierLevel, installed, hasUpdate, compatible, impact, installedVersion,
                    fromFile, versions, "");
        }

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
                String installedVersion,
                boolean fromFile,
                List<KitVersion> versions,
                String onlinePlay) {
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
            this.fromFile = fromFile;
            this.versions = Collections.unmodifiableList(versions);
            this.onlinePlay = onlinePlay == null ? "" : onlinePlay.trim();
        }

        /** The newest version while it waits for a newer app, or null */
        public KitVersion waiting() { return versions.isEmpty() || versions.get(0).usable ? null : versions.get(0); }

        /** The version this app would take: the newest it can use, or null while every one waits for a newer app */
        public KitVersion newest() {
            for (KitVersion v : versions) if (v.usable) return v;
            return null;
        }

        /** The versions this app can use with their notes, newest first, as the kits' own history has them */
        public List<KitNotes.Version> history() {
            List<KitNotes.Version> out = new ArrayList<>();
            for (KitVersion v : versions) {
                if (!v.usable || v.notes.isEmpty()) continue;
                KitNotes.Version h = new KitNotes.Version(v.version, v.date, v.minAppVersion == null ? "" : v.minAppVersion);
                h.notes.addAll(v.notes);
                out.add(h);
            }
            return out;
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

    /** Whether remote `.pnk` feed downloads are on: the player's choice, and until there is one off in a release and on in every other build. An answer of "not now" counts as a no. */
    public static boolean feedAllowed(Context c) {
        SharedPreferences p = Prefs.open(c, PREFS);
        return p.getBoolean(KEY_ALLOWED, !BuildConfig.NX_RELEASE && !p.getBoolean(KEY_PROMPT_SEEN, false));
    }

    /** Whether the first-start kit feed prompt should be shown (feed is off and the user has not dismissed it). */
    public static boolean feedPromptNeeded(Context c) {
        return !feedAllowed(c) && !Prefs.open(c, PREFS).getBoolean(KEY_PROMPT_SEEN, false);
    }

    /** Whether the player said yes or no to it, in the setup or in Settings */
    public static boolean feedAnswered(Context c) { return Prefs.open(c, PREFS).getBoolean(KEY_PROMPT_SEEN, false); }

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

    private static final Object ONLINE_CACHE_LOCK = new Object();
    private static String onlineCacheKey = "";
    private static Map<String, String> cachedOnlineRows = Collections.emptyMap();
    private static Map<String, String> cachedLatestVersions = Collections.emptyMap();

    private static void ensureOnlineCache(Context c) {
        if (c == null) return;
        synchronized (ONLINE_CACHE_LOCK) {
            SharedPreferences p = Prefs.open(c, PREFS);
            String key = p.getLong(KEY_LAST_SERIAL, 0L) + "|" + p.getLong(KEY_LAST_FETCHED_MS, 0L) + "|" + p.getString(KEY_LAST_GENERATED_AT, "");
            if (key.equals(onlineCacheKey)) return;
            FeedSnapshot snap = readCachedSnapshot(c);
            Map<String, String> rows = new java.util.LinkedHashMap<>();
            Map<String, String> latest = new java.util.LinkedHashMap<>();
            boolean verified = snap != null && snap.signatureVerified;
            if (verified) {
                for (FeedEntry e : snap.entries) {
                    if ("fixes".equalsIgnoreCase(e.titleId)) continue;
                    String tid = e.titleId.toUpperCase(Locale.ROOT);
                    if (!e.onlinePlay.isEmpty()) rows.put(tid, e.onlinePlay);
                    KitVersion newest = e.newest();
                    if (newest != null && !newest.stages.isEmpty()) {
                        String best = null;
                        for (String ver : newest.stages.keySet()) {
                            if (ver == null || ver.isEmpty()) continue;
                            if (best == null || PnkStore.compareVersions(ver, best) > 0) best = ver;
                        }
                        if (best != null) latest.put(tid, best);
                    }
                }
            }
            cachedOnlineRows = Collections.unmodifiableMap(rows);
            cachedLatestVersions = Collections.unmodifiableMap(latest);
            boolean cacheFilesPresent = new File(cacheDir(c), CACHE_EVAL_FILE).isFile()
                    && new File(cacheDir(c), CACHE_FEED_FILE).isFile();
            if (verified || !cacheFilesPresent) {
                onlineCacheKey = key;
            }
        }
    }

    /** Verified cached {@code online_play} rows from {@code feed.json} (no network I/O). */
    public static Map<String, String> cachedOnlinePlayRows(Context c) {
        if (c == null) return Collections.emptyMap();
        ensureOnlineCache(c);
        return cachedOnlineRows;
    }

    /** Verified cached {@code online_play} row for {@code titleId}, or {@code ""} when absent. */
    public static String cachedOnlinePlay(Context c, String titleId) {
        if (c == null || titleId == null || titleId.isEmpty()) return "";
        String v = cachedOnlinePlayRows(c).get(titleId.toUpperCase(Locale.ROOT));
        return v == null ? "" : v;
    }

    /** Highest game version listed in the verified cached feed for {@code titleId}, or {@code null}. */
    public static String cachedLatestVersion(Context c, String titleId) {
        if (c == null || titleId == null || titleId.isEmpty()) return null;
        ensureOnlineCache(c);
        return cachedLatestVersions.get(titleId.toUpperCase(Locale.ROOT));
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
            List<PnkStore.InstalledKit> installed = PnkStore.listInstalled(c);
            if (!THIS_APP.equals(p.getString(KEY_EVAL_APP, ""))) {   // the app was updated since: the same signed feed, asked again
                String sig = PnkFeed.readCachedFeed(new File(cacheDir(c), CACHE_SIG_FILE));
                if (sig != null) {
                    PnkTrust.ensure(c);
                    String again = PnkFeed.verifyAndFilterFeed(rawFeedJson, sig, "", installedEntries(installed));
                    if (answered(again)) {
                        PnkFeed.writeCachedFeed(evalFile, again);
                        p.edit().putString(KEY_EVAL_APP, THIS_APP).commit();
                        evalJson = again;
                    }
                }
            }
            return parseSnapshot(rawFeedJson, evalJson, installed, held(c), Kits.ownVersions(c), fetchedAt, lastErr);
        } catch (IOException | RuntimeException e) {
            return new FeedSnapshot(false, "", lastGen, serial, fetchedAt, Collections.emptyList(), e.getMessage());
        }
    }

    /**
     * The player changed to an earlier kit, keeps a kit from a file, or skips a version: the versions up to `version` are not offered again, only a newer one
     * is. null: every update is offered, as after the player installed the newest
     */
    public static void hold(Context c, String titleId, String version) {
        SharedPreferences.Editor e = Prefs.open(c, PREFS).edit();
        String key = KEY_HELD + PnkStore.requireTitleId(titleId);
        if (version == null) e.remove(key); else e.putString(key, version);
        e.commit();
    }

    private static Map<String, String> held(Context c) {
        Map<String, String> out = new HashMap<>();
        for (Map.Entry<String, ?> e : Prefs.open(c, PREFS).getAll().entrySet())
            if (e.getKey().startsWith(KEY_HELD) && e.getValue() instanceof String) out.put(e.getKey().substring(KEY_HELD.length()), (String) e.getValue());
        return out;
    }

    /** Why the last feed's kit of a game was left out: this app could not read its entry. null when it was not */
    public static String skipped(Context c, String titleId) {
        try { return skippedIn(PnkFeed.readCachedFeed(new File(cacheDir(c), CACHE_EVAL_FILE))).get(PnkStore.requireTitleId(titleId)); }
        catch (IOException | RuntimeException e) { return null; }
    }

    /** The entries a feed's answer names as left out: title ID, and why */
    static Map<String, String> skippedIn(String evalJson) {
        Map<String, String> out = new java.util.LinkedHashMap<>();
        try {
            JSONArray left = evalJson == null ? null : new JSONObject(evalJson).optJSONArray("skipped");
            for (int i = 0; left != null && i < left.length(); i++) {
                JSONObject o = left.optJSONObject(i);
                if (o != null) out.put(o.optString("title_id", "").toUpperCase(Locale.ROOT), o.optString("reason", ""));
            }
        } catch (JSONException e) { /* the answer itself is refused where it is read */ }
        return out;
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
                    held(c),
                    Kits.ownVersions(c),
                    watermark,
                    fetchedAtMs,
                    cacheDir(c));
            if (!snap.signatureVerified || snap.error != null) {
                return storeError(c, snap.error != null ? snap.error : "Feed verification failed.");
            }
            prefs.edit()
                    .putLong(KEY_LAST_SERIAL, Math.max(watermark.lastSerial, snap.feedSerial))
                    .putString(KEY_LAST_GENERATED_AT, snap.generatedAt)
                    .putLong(KEY_LAST_FETCHED_MS, fetchedAtMs)
                    .putString(KEY_EVAL_APP, THIS_APP)
                    .putString(KEY_LAST_ERROR, trustNote == null ? "" : trustNote)
                    .commit();
            pruneAhead(c, snap.entries);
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
        File ahead = aheadFile(c, entry.titleId, entry.sha256);
        if (isKit(ahead, entry.sha256)) return stageAhead(c, ahead);
        return fetchKitToStage(
                PnkStore.stagingDir(c),
                entry,
                progress,
                PnkFeedClient::fetchHttpsToFile);
    }

    /** One version of a kit the player chose, as fetchKitToStage: it must be one this app can use */
    public static File fetchVersionToStage(Context c, String titleId, KitVersion v, Progress progress) throws IOException {
        if (!v.usable) throw new IOException("This version needs a newer app.");
        File ahead = aheadFile(c, titleId, v.sha256);
        if (isKit(ahead, v.sha256)) return stageAhead(c, ahead);
        return fetchTo(PnkStore.stagingDir(c), titleId, v.downloadUrl, v.sha256, progress, PnkFeedClient::fetchHttpsToFile);
    }

    /** A kit a source of the player's lists (KitSources), as fetchKitToStage: its digest is the list's */
    static File fetchListed(Context c, String titleId, String url, String sha256, Progress progress) throws IOException {
        return fetchTo(PnkStore.stagingDir(c), titleId, url, sha256, progress, PnkFeedClient::fetchHttpsToFile);
    }

    /** A small file over HTTPS, null when the server has none of that name */
    static byte[] fetchFile(String url, long maxBytes) throws IOException { return fetchOptional(url, maxBytes, (done, total) -> {}); }

    /** Downloads a version and keeps its file: it is taken later without the network, one that waits for a newer app once the app is updated */
    public static void fetchAhead(Context c, String titleId, KitVersion v, Progress progress) throws IOException {
        if (!isKit(aheadFile(c, titleId, v.sha256), v.sha256))
            fetchTo(aheadDir(c), titleId, v.downloadUrl, v.sha256, progress, PnkFeedClient::fetchHttpsToFile);
    }

    /** Whether that version is on the phone already (its file is there; its digest is checked when it is taken) */
    public static boolean isAhead(Context c, String titleId, KitVersion v) { return isHex64(v.sha256) && aheadFile(c, titleId, v.sha256).isFile(); }

    private static File aheadDir(Context c) { return new File(cacheDir(c), "ahead"); }

    private static File aheadFile(Context c, String titleId, String sha256) { return new File(aheadDir(c), fileName(titleId, sha256)); }

    private static boolean isKit(File f, String sha256) throws IOException { return f.isFile() && PnkStore.sha256File(f).equalsIgnoreCase(sha256); }

    private static File stageAhead(Context c, File ahead) throws IOException {
        File staged = new File(PnkStore.stagingDir(c), ahead.getName());
        Files.createDirectories(staged.getParentFile().toPath());
        Files.move(ahead.toPath(), staged.toPath(), StandardCopyOption.REPLACE_EXISTING);
        return staged;
    }

    /** Kits kept ahead that the feed no longer has go */
    private static void pruneAhead(Context c, List<FeedEntry> entries) {
        File[] kept = aheadDir(c).listFiles();
        if (kept == null || kept.length == 0) return;
        java.util.Set<String> names = new java.util.HashSet<>();
        for (FeedEntry e : entries) for (KitVersion v : e.versions) if (isHex64(v.sha256)) names.add(fileName(e.titleId, v.sha256));
        for (File f : kept) if (!names.contains(f.getName())) PnkStore.deleteQuietly(f);
    }

    // ---- Pure-Java core methods (directly tested on JVM) ----

    static FeedSnapshot verifyAndParseFeed(
            PnkFeed.Backend backend,
            String feedJson,
            String sigHex,
            String pubkeyHex,
            List<PnkStore.InstalledKit> installed,
            Map<String, String> held,
            Map<String, String> own,
            FeedWatermark watermark,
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
        String evalJson = PnkFeed.verifyAndFilterFeed(
                backend,
                feedJson,
                sigHex,
                pubkeyHex == null ? "" : pubkeyHex,
                installedEntries(installed));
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
            PnkFeed.writeCachedFeed(new File(cacheDirectory, CACHE_SIG_FILE), sigHex);
            PnkFeed.writeCachedFeed(new File(cacheDirectory, CACHE_EVAL_FILE), evalJson);
        }
        for (Map.Entry<String, String> s : skippedIn(evalJson).entrySet()) android.util.Log.w("peanuts", "pnk feed: the kit of " + s.getKey() + " was left out: " + s.getValue());
        return parseSnapshot(feedJson, evalJson, installed, held, own, fetchedAtMs, null);
    }

    private static boolean answered(String evalJson) {
        try {
            JSONObject o = new JSONObject(evalJson);
            return o.optBoolean("ok", false) && o.optBoolean("signature_verified", false);
        } catch (JSONException e) { return false; }
    }

    private static List<PnkFeed.InstalledKitEntry> installedEntries(List<PnkStore.InstalledKit> installed) {
        List<PnkFeed.InstalledKitEntry> out = new ArrayList<>();
        if (installed == null) return out;
        for (PnkStore.InstalledKit k : installed) {
            String sha = (k.archiveSha256 != null && isHex64(k.archiveSha256))
                    ? k.archiveSha256.toLowerCase(Locale.ROOT)
                    : (k.contentSha256 != null && isHex64(k.contentSha256))
                            ? k.contentSha256.toLowerCase(Locale.ROOT)
                            : "0000000000000000000000000000000000000000000000000000000000000000";
            out.add(new PnkFeed.InstalledKitEntry(k.titleId.toLowerCase(Locale.ROOT), k.version, sha, k.engineBaseline));
        }
        return out;
    }

    /** What the feed says of each game version a kit builds, oldest first (a kit may name them in any order) */
    private static <T> Map<String, T> perBuild(JSONArray builds, java.util.function.Function<JSONObject, T> says) {
        Map<String, T> out = new java.util.TreeMap<>((x, y) -> { int c = PnkStore.compareVersions(x, y); return c != 0 ? c : x.compareTo(y); });
        for (int i = 0; builds != null && i < builds.length(); i++) {
            JSONObject b = builds.optJSONObject(i);
            if (b != null) out.put(b.optString("version", ""), says.apply(b));
        }
        return out;
    }

    private static List<KitVersion> versionsOf(String titleId, JSONArray versions, JSONArray changes) {
        Map<String, JSONObject> told = new HashMap<>();
        for (int i = 0; changes != null && i < changes.length(); i++) {
            JSONObject c = changes.optJSONObject(i);
            if (c != null) told.put(c.optString("version", ""), c);
        }
        List<KitVersion> out = new ArrayList<>();
        for (int i = 0; versions != null && i < versions.length(); i++) {
            JSONObject v = versions.optJSONObject(i);
            if (v == null) continue;
            String version = v.optString("kit_version", "");
            JSONObject c = told.get(version);
            JSONArray lines = c == null ? null : c.optJSONArray("lines");
            List<KitNotes.Note> notes = new ArrayList<>();
            for (int j = 0; lines != null && j < lines.length(); j++) {
                JSONObject l = lines.optJSONObject(j);
                if (l == null) continue;
                JSONArray by = l.optJSONArray("authors");
                List<String> authors = new ArrayList<>();
                for (int k = 0; by != null && k < by.length(); k++) authors.add(by.optString(k, ""));
                notes.add(new KitNotes.Note(titleId, "-", version, l.optString("kind", ""), l.optString("text", ""), authors));
            }
            out.add(new KitVersion(version, v.optString("download_url", ""), v.optString("sha256", "").toLowerCase(Locale.ROOT),
                    Math.max(0L, v.optLong("size", 0L)), optNullable(v, "min_app_version"), v.optBoolean("usable", false),
                    c == null ? "" : c.optString("date", ""), notes, perBuild(v.optJSONArray("builds"), b -> KitStage.of(b.optString("status", ""))),
                    perBuild(v.optJSONArray("builds"), b -> KitRun.of(b.optJSONArray("gpus")))));
        }
        return out;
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
            Map<String, String> held,
            Map<String, String> own,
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
                    boolean fromFile = inst != null && inst.tierLevel >= 2;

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
                    boolean appBlocks = "incompatible_epoch".equals(action) || "requires_newer_app".equals(action);
                    String brings = inst == null ? own.get(tid) : null;   // the app's own tables of the game are that version
                    if (!appBlocks && brings != null) {
                        boolean newer = PnkStore.compareVersions(version, brings) > 0;
                        action = newer && !(held.containsKey(tid) && PnkStore.compareVersions(version, held.get(tid)) <= 0) ? "update" : "up_to_date";
                    } else if (!appBlocks && inst == null) {
                        action = "install";   // removed since the feed was read: offered again
                    } else if (!appBlocks && fromFile) {   // whoever made the file chose its number, so it says nothing about which one is newer
                        action = held.containsKey(tid) && PnkStore.compareVersions(version, held.get(tid)) <= 0 ? "up_to_date" : "update";
                    } else if (!appBlocks && !"downgrade_blocked".equals(action)) {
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
                                    && PnkStore.compareVersions(version, inst.version) < 0;
                            action = (olderBaseline || olderVersion) ? "downgrade_blocked" : "update";
                        }
                        if ("update".equals(action) && held.containsKey(tid) && PnkStore.compareVersions(version, held.get(tid)) <= 0) action = "up_to_date";
                    }
                    String instVer = inst != null ? inst.version : brings != null ? brings : optNullable(o, "installed_version");
                    boolean isInstalled = inst != null || instVer != null;
                    boolean compatible = !appBlocks;
                    UpdateImpact impact = resolveImpact(
                            action,
                            extra != null ? optNullable(extra, "impact") : null,
                            isInstalled,
                            compatible);
                    boolean hasUpdate = isInstalled && compatible && "update".equals(action);
                    String onlinePlay = optNullable(o, "online_play");
                    if (onlinePlay == null && extra != null) onlinePlay = optNullable(extra, "online_play");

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
                            isInstalled && brings == null,
                            hasUpdate,
                            compatible,
                            impact,
                            instVer,
                            fromFile,
                            versionsOf(tid, o.optJSONArray("versions"), o.optJSONArray("changes")),
                            onlinePlay == null ? "" : onlinePlay.trim()));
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
        return installed ? UpdateImpact.UPDATE : UpdateImpact.FRESH_INSTALL;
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
        return fetchTo(stagingDir, entry.titleId, entry.downloadUrl, entry.sha256, progress, downloader);
    }

    private static String fileName(String titleId, String sha256) {
        return ("fixes".equalsIgnoreCase(titleId) ? "fixes" : titleId.toUpperCase(Locale.ROOT)) + "-" + sha256.toLowerCase(Locale.ROOT).substring(0, 12) + ".pnk";
    }

    private static File fetchTo(File stagingDir, String titleId, String downloadUrl, String sha256, Progress progress, StreamToFile downloader) throws IOException {
        requireHttpsUrl(downloadUrl);
        if (!isHex64(sha256)) {
            throw new IOException("Feed entry is missing a valid SHA-256 digest.");
        }
        if (!"fixes".equalsIgnoreCase(titleId) && !PnkStore.isValidTitleId(titleId)) {
            throw new IOException("Feed entry has an invalid title ID.");
        }
        Files.createDirectories(stagingDir.toPath());
        String expected = sha256.toLowerCase(Locale.ROOT);
        File target = new File(stagingDir, fileName(titleId, sha256));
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
                    downloader.download(downloadUrl, tmp, PnkStore.MAX_PNK_BYTES, p);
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

    private static long extractFeedSerial(String feedJson) {
        if (feedJson == null || feedJson.isEmpty()) return 0L;
        try {
            JSONObject obj = new JSONObject(feedJson);
            if (obj.has("serial") && !obj.isNull("serial")) {
                return obj.optLong("serial", 0L);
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
