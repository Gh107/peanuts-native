// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

package dev.peanuts.build;

import android.content.Context;
import android.content.SharedPreferences;
import android.util.Log;

import dev.peanuts.app.Prefs;
import dev.peanuts.app.Streams;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;

/**
 * The app's `.pnk` trust: bundled root keys in `assets/pnk-trust/root_keys.toml` and root-signed
 * `delegations.toml` / `revocations.toml` (bundled or cached from remote refresh), handed to the native
 * verifier before kits or feeds are checked.
 * Rollback: highest accepted `serial` values for `delegations.toml` and `revocations.toml` (along with
 * the last update timestamp for diagnostics) are persisted in `SharedPreferences("pnk_trust")`, and older
 * documents are refused. Failures are never latched permanently so a later call can retry.
 */
public final class PnkTrust {
    static final String DIR = "pnk-trust/";
    private static final String TAG = "PnkTrust";
    private static final String PREFS = "pnk_trust";
    private static final String KEY_DELEGATIONS_SERIAL = "delegations_serial";
    private static final String KEY_REVOCATIONS_SERIAL = "revocations_serial";
    private static final String KEY_LAST_UPDATED_MS = "last_updated_ms";
    private static final String KEY_ROOT_KEY_ID = "root_key_id";
    private static final String KEY_LAST_ERROR = "last_error";
    private static final long MAX_CACHE_BYTES = 4L << 20;

    private static boolean done;
    private static volatile String lastError;

    private PnkTrust() {}

    /** Snapshot of the currently active trust state for settings/diagnostics UI. */
    public static final class TrustStatus {
        public final String rootKeyId;
        public final long delegationsSerial;
        public final long revocationsSerial;
        public final long lastUpdatedMs;
        public final String lastError;

        public TrustStatus(
                String rootKeyId,
                long delegationsSerial,
                long revocationsSerial,
                long lastUpdatedMs,
                String lastError) {
            this.rootKeyId = rootKeyId;
            this.delegationsSerial = delegationsSerial;
            this.revocationsSerial = revocationsSerial;
            this.lastUpdatedMs = lastUpdatedMs;
            this.lastError = lastError;
        }
    }

    /** Loads trust into the native verifier if not yet loaded successfully in this process. */
    public static synchronized void ensure(Context c) {
        if (done) return;
        if (!PnkNative.load()) {
            lastError = PnkNative.missing();
            return;
        }
        SharedPreferences p = Prefs.open(c, PREFS);
        long minDelegations = Math.max(0L, p.getLong(KEY_DELEGATIONS_SERIAL, 0L));
        long minRevocations = Math.max(0L, p.getLong(KEY_REVOCATIONS_SERIAL, 0L));
        byte[] rootKeys = asset(c, "root_keys.toml");
        byte[] delegations = firstPresent(readCached(c, "delegations.toml"), asset(c, "delegations.toml"));
        byte[] revocations = firstPresent(readCached(c, "revocations.toml"), asset(c, "revocations.toml"));
        String json = PnkNative.setTrust(rootKeys, delegations, revocations, minDelegations, minRevocations);
        if (recordNativeResult(p, minDelegations, minRevocations, json, 0L)) {
            done = true;
            lastError = null;
        }
    }

    /** Returns the persisted trust metadata and latest error (if any). */
    public static TrustStatus trustStatus(Context c) {
        SharedPreferences p = Prefs.open(c, PREFS);
        String err = lastError != null ? lastError : p.getString(KEY_LAST_ERROR, null);
        if (err != null && err.isEmpty()) err = null;
        return new TrustStatus(
                p.getString(KEY_ROOT_KEY_ID, ""),
                Math.max(0L, p.getLong(KEY_DELEGATIONS_SERIAL, 0L)),
                Math.max(0L, p.getLong(KEY_REVOCATIONS_SERIAL, 0L)),
                Math.max(0L, p.getLong(KEY_LAST_UPDATED_MS, 0L)),
                err);
    }

    /** Pluggable trust verifier backend for JVM unit testing. */
    interface Verifier {
        void load() throws UnsatisfiedLinkError;
        String setTrust(byte[] rootKeys, byte[] delegations, byte[] revocations, long minDel, long minRev);
    }

    private static final Verifier NATIVE_VERIFIER = new Verifier() {
        @Override public void load() throws UnsatisfiedLinkError {
            if (!PnkNative.load()) throw new UnsatisfiedLinkError(PnkNative.missing());
        }
        @Override public String setTrust(byte[] r, byte[] d, byte[] v, long minD, long minV) {
            return PnkNative.setTrust(r, d, v, minD, minV);
        }
    };

    /**
     * Validates and atomically installs remotely fetched `delegations.toml` and/or `revocations.toml`.
     * Enforces strict `serial` anti-rollback (since trust TOML documents carry monotonic serial numbers).
     * Returns `null` on success, or an error message on refusal while leaving the existing active trust
     * state and cache files intact.
     */
    public static synchronized String applyRemote(Context c, byte[] delegationsToml, byte[] revocationsToml) {
        return applyRemote(
                c,
                delegationsToml,
                revocationsToml,
                asset(c, "root_keys.toml"),
                NATIVE_VERIFIER);
    }

    static synchronized String applyRemote(
            Context c,
            byte[] delegationsToml,
            byte[] revocationsToml,
            byte[] rootKeys,
            Verifier verifier) {
        if (delegationsToml == null && revocationsToml == null) {
            return null;
        }
        if (delegationsToml != null && delegationsToml.length > MAX_CACHE_BYTES) {
            return fail(c, "Remote delegations.toml exceeds 4 MiB limit.");
        }
        if (revocationsToml != null && revocationsToml.length > MAX_CACHE_BYTES) {
            return fail(c, "Remote revocations.toml exceeds 4 MiB limit.");
        }
        try {
            verifier.load();
        } catch (UnsatisfiedLinkError e) {
            return fail(c, "Native trust verifier is unavailable: " + e.getMessage());
        }

        SharedPreferences p = Prefs.open(c, PREFS);
        long prevDelegations = Math.max(0L, p.getLong(KEY_DELEGATIONS_SERIAL, 0L));
        long prevRevocations = Math.max(0L, p.getLong(KEY_REVOCATIONS_SERIAL, 0L));
        long prevUpdatedMs = Math.max(0L, p.getLong(KEY_LAST_UPDATED_MS, 0L));
        long nowMs = Math.max(System.currentTimeMillis(), prevUpdatedMs);

        if (rootKeys == null || rootKeys.length == 0) {
            return fail(c, "Bundled root_keys.toml is missing.");
        }

        byte[] prevCachedDel = readCached(c, "delegations.toml");
        byte[] prevCachedRev = readCached(c, "revocations.toml");
        byte[] candDelegations = delegationsToml != null
                ? delegationsToml
                : firstPresent(prevCachedDel, asset(c, "delegations.toml"));
        byte[] candRevocations = revocationsToml != null
                ? revocationsToml
                : firstPresent(prevCachedRev, asset(c, "revocations.toml"));

        String json = verifier.setTrust(
                rootKeys,
                candDelegations,
                candRevocations,
                prevDelegations,
                prevRevocations);
        boolean wroteDel = false;
        boolean wroteRev = false;
        try {
            JSONObject o = new JSONObject(json);
            if (!o.optBoolean("ok", false)) {
                return fail(c, o.optString("error", "Remote trust update was refused."));
            }
            long newDel = o.optLong("delegations_serial", 0L);
            long newRev = o.optLong("revocations_serial", 0L);
            if (newDel < prevDelegations || newRev < prevRevocations) {
                return fail(c, "Remote trust serial rollback refused.");
            }

            if (delegationsToml != null) {
                PnkFeed.writeAtomic(cacheFile(c, "delegations.toml"), delegationsToml, "pnk-del-");
                wroteDel = true;
            }
            if (revocationsToml != null) {
                PnkFeed.writeAtomic(cacheFile(c, "revocations.toml"), revocationsToml, "pnk-rev-");
                wroteRev = true;
            }

            String rootId = firstRootKeyId(o);
            SharedPreferences.Editor ed = p.edit()
                    .putLong(KEY_DELEGATIONS_SERIAL, Math.max(prevDelegations, newDel))
                    .putLong(KEY_REVOCATIONS_SERIAL, Math.max(prevRevocations, newRev))
                    .putLong(KEY_LAST_UPDATED_MS, nowMs)
                    .putString(KEY_LAST_ERROR, "");
            if (!rootId.isEmpty()) {
                ed.putString(KEY_ROOT_KEY_ID, rootId);
            }
            if (!ed.commit()) {
                throw new IOException("Failed to persist trust preferences.");
            }
            done = true;
            lastError = null;
            return null;
        } catch (Exception e) {
            // Roll back any cache file written during this failed attempt and restore previous native trust.
            if (wroteDel) restoreCached(c, "delegations.toml", prevCachedDel);
            if (wroteRev) restoreCached(c, "revocations.toml", prevCachedRev);
            try {
                verifier.setTrust(
                        rootKeys,
                        firstPresent(prevCachedDel, asset(c, "delegations.toml")),
                        firstPresent(prevCachedRev, asset(c, "revocations.toml")),
                        prevDelegations,
                        prevRevocations);
            } catch (RuntimeException ignored) {
            }
            return fail(c, "Failed to apply remote trust update: " + e.getMessage());
        }
    }

    private static void restoreCached(Context c, String name, byte[] previous) {
        File f = cacheFile(c, name);
        try {
            if (previous != null) {
                PnkFeed.writeAtomic(f, previous, "pnk-restore-");
            } else {
                Files.deleteIfExists(f.toPath());
            }
        } catch (IOException ignored) {
        }
    }

    static synchronized void resetForTest() {
        done = false;
        lastError = null;
    }

    private static boolean recordNativeResult(
            SharedPreferences p,
            long minDelegations,
            long minRevocations,
            String json,
            long updatedMs) {
        try {
            JSONObject o = new JSONObject(json);
            if (!o.optBoolean("ok", false)) {
                String err = o.optString("error", json);
                lastError = err;
                Log.w(TAG, "kit trust refused: " + err);
                p.edit().putString(KEY_LAST_ERROR, err).commit();
                return false;
            }
            long newDel = Math.max(minDelegations, o.optLong("delegations_serial", 0L));
            long newRev = Math.max(minRevocations, o.optLong("revocations_serial", 0L));
            long prevUpdated = Math.max(0L, p.getLong(KEY_LAST_UPDATED_MS, 0L));
            String rootId = firstRootKeyId(o);
            SharedPreferences.Editor ed = p.edit()
                    .putLong(KEY_DELEGATIONS_SERIAL, newDel)
                    .putLong(KEY_REVOCATIONS_SERIAL, newRev)
                    .putString(KEY_LAST_ERROR, "");
            if (!rootId.isEmpty()) {
                ed.putString(KEY_ROOT_KEY_ID, rootId);
            }
            if (updatedMs > prevUpdated) {
                ed.putLong(KEY_LAST_UPDATED_MS, updatedMs);
            }
            ed.commit();
            return true;
        } catch (Exception e) {
            String err = "unreadable trust answer";
            lastError = err;
            Log.w(TAG, "kit trust: " + err + " " + json);
            p.edit().putString(KEY_LAST_ERROR, err).commit();
            return false;
        }
    }

    private static String fail(Context c, String message) {
        lastError = message;
        Log.w(TAG, message);
        try {
            Prefs.open(c, PREFS).edit().putString(KEY_LAST_ERROR, message).commit();
        } catch (RuntimeException ignored) {
        }
        return message;
    }

    private static String firstRootKeyId(JSONObject o) {
        JSONArray ids = o.optJSONArray("root_key_ids");
        if (ids == null || ids.length() == 0) return "";
        String first = ids.optString(0, "");
        return first == null ? "" : first;
    }

    static File cacheDir(Context c) {
        return new File(c.getFilesDir(), "peanuts/pnk-trust");
    }

    private static File cacheFile(Context c, String name) {
        return new File(cacheDir(c), name);
    }

    private static byte[] readCached(Context c, String name) {
        File f = cacheFile(c, name);
        if (!f.isFile() || f.length() <= 0 || f.length() > MAX_CACHE_BYTES) {
            return null;
        }
        try {
            return Files.readAllBytes(f.toPath());
        } catch (IOException e) {
            return null;
        }
    }

    private static byte[] firstPresent(byte[] preferred, byte[] fallback) {
        return (preferred != null && preferred.length > 0) ? preferred : fallback;
    }

    /** An optional trust file from the APK; null when it is not bundled. */
    private static byte[] asset(Context c, String name) {
        try (InputStream in = c.getAssets().open(DIR + name)) {
            return Streams.readAll(in);
        } catch (IOException e) {
            return null;
        }
    }
}
