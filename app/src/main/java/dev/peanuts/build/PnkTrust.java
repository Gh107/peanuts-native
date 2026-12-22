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
import java.util.ArrayList;
import java.util.List;

/**
 * The app's `.pnk` trust: bundled root keys in `assets/pnk-trust/root_keys.toml` and root-signed
 * `delegations.toml` / `revocations.toml` (bundled or cached from remote refresh), handed to the native
 * verifier before kits or feeds are checked.
 * Each list is judged on its own: a refused one takes nothing away and never holds back the other.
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
        byte[][] cached = {readCached(c, "delegations.toml"), readCached(c, "revocations.toml")};
        byte[][] bundled = {asset(c, "delegations.toml"), asset(c, "revocations.toml")};
        String json = loadStored(NATIVE_VERIFIER, rootKeys, cached, bundled, minDelegations, minRevocations);
        if (recordNativeResult(p, minDelegations, minRevocations, json)) {
            done = true;
        }
    }

    /**
     * Gives the verifier the cached lists and the APK's ({delegations, revocations} each); it keeps the higher serial of each list.
     * The cached ones go again when they were refused at first: the APK's may bring the revocation list without which none is taken.
     */
    static String loadStored(Verifier verifier, byte[] rootKeys, byte[][] cached, byte[][] bundled, long minDelegations, long minRevocations) {
        String first = verifier.setTrust(rootKeys, cached[0], cached[1], minDelegations, minRevocations);
        if (bundled[0] == null && bundled[1] == null) return first;
        String second = verifier.setTrust(rootKeys, bundled[0], bundled[1], minDelegations, minRevocations);
        return isOk(first) ? second : verifier.setTrust(rootKeys, cached[0], cached[1], minDelegations, minRevocations);
    }

    private static boolean isOk(String json) {
        try {
            return new JSONObject(json).optBoolean("ok", false);
        } catch (Exception e) {
            return false;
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
     * Takes remotely fetched `delegations.toml` and/or `revocations.toml` (null: not on the server), each on its own: a list
     * signed by the root key with a serial not below the last accepted one is applied and cached, whatever became of the other.
     * A refused list leaves what is held and cached of it. Returns `null` when every given list was taken, else what was
     * refused or not kept and why; the caller then accepts no feed.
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
        List<String> errors = new ArrayList<>();
        byte[] del = withinLimit(delegationsToml, "delegations.toml", errors);
        byte[] rev = withinLimit(revocationsToml, "revocations.toml", errors);
        if (del == null && rev == null) {
            return errors.isEmpty() ? null : fail(c, String.join("; ", errors));
        }
        try {
            verifier.load();
        } catch (UnsatisfiedLinkError e) {
            return fail(c, "Native trust verifier is unavailable: " + e.getMessage());
        }
        if (rootKeys == null || rootKeys.length == 0) {
            return fail(c, "Bundled root_keys.toml is missing.");
        }

        SharedPreferences p = Prefs.open(c, PREFS);
        long prevDelegations = Math.max(0L, p.getLong(KEY_DELEGATIONS_SERIAL, 0L));
        long prevRevocations = Math.max(0L, p.getLong(KEY_REVOCATIONS_SERIAL, 0L));
        long prevUpdatedMs = Math.max(0L, p.getLong(KEY_LAST_UPDATED_MS, 0L));

        String json = verifier.setTrust(
                rootKeys,
                del != null ? del : firstPresent(readCached(c, "delegations.toml"), asset(c, "delegations.toml")),
                rev != null ? rev : firstPresent(readCached(c, "revocations.toml"), asset(c, "revocations.toml")),
                prevDelegations,
                prevRevocations);
        JSONObject o;
        try {
            o = new JSONObject(json);
        } catch (Exception e) {   // a null answer as well
            return fail(c, "Unreadable answer to the trust update.");
        }
        if (!o.optBoolean("ok", false)) {
            errors.add(o.optString("error", "Remote trust update was refused."));
            return fail(c, String.join("; ", errors));
        }

        // The verifier holds what it took from now on. A list that cannot be cached keeps its old serial in the prefs, so the next start still accepts the file it has
        SharedPreferences.Editor ed = p.edit();
        boolean tookRev = rev != null && take(c, o, "revocations", rev, errors);
        boolean tookDel = del != null && take(c, o, "delegations", del, errors);
        if (tookRev) ed.putLong(KEY_REVOCATIONS_SERIAL, Math.max(prevRevocations, o.optLong("revocations_serial", 0L)));
        if (tookDel) ed.putLong(KEY_DELEGATIONS_SERIAL, Math.max(prevDelegations, o.optLong("delegations_serial", 0L)));
        if (tookRev || tookDel) ed.putLong(KEY_LAST_UPDATED_MS, Math.max(System.currentTimeMillis(), prevUpdatedMs));
        String rootId = firstRootKeyId(o);
        if (!rootId.isEmpty()) ed.putString(KEY_ROOT_KEY_ID, rootId);
        ed.putString(KEY_LAST_ERROR, "");
        if (!ed.commit()) errors.add("Failed to persist trust preferences.");
        if (!errors.isEmpty()) return fail(c, String.join("; ", errors));
        lastError = null;
        return null;
    }

    private static byte[] withinLimit(byte[] list, String name, List<String> errors) {
        if (list == null || list.length <= MAX_CACHE_BYTES) return list;
        errors.add("Remote " + name + " exceeds 4 MiB limit.");
        return null;
    }

    /** Caches one given list the verifier took; false with the reason in errors when it was refused or could not be written. */
    private static boolean take(Context c, JSONObject answer, String list, byte[] toml, List<String> errors) {
        String refused = answer.optString(list + "_refused", "");
        if (!refused.isEmpty()) {
            errors.add("Remote " + list + ".toml refused: " + refused);
            return false;
        }
        try {
            PnkFeed.writeAtomic(cacheFile(c, list + ".toml"), toml, "pnk-trust-");
            return true;
        } catch (IOException e) {
            errors.add("Failed to keep " + list + ".toml: " + e.getMessage());
            return false;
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
            String json) {
        try {
            JSONObject o = new JSONObject(json);
            if (!o.optBoolean("ok", false)) {
                String err = o.optString("error", json);
                lastError = err;
                Log.w(TAG, "kit trust refused: " + err);
                p.edit().putString(KEY_LAST_ERROR, err).commit();
                return false;
            }
            long haveDel = o.optLong("delegations_serial", 0L);
            String note = haveDel < minDelegations
                    ? "delegations.toml of serial " + minDelegations + " is missing or damaged: kits signed by its keys count as unsigned until it is downloaded again."
                    : "";
            lastError = note.isEmpty() ? null : note;
            if (lastError != null) Log.w(TAG, note);
            long newDel = Math.max(minDelegations, haveDel);
            long newRev = Math.max(minRevocations, o.optLong("revocations_serial", 0L));
            String rootId = firstRootKeyId(o);
            SharedPreferences.Editor ed = p.edit()
                    .putLong(KEY_DELEGATIONS_SERIAL, newDel)
                    .putLong(KEY_REVOCATIONS_SERIAL, newRev)
                    .putString(KEY_LAST_ERROR, note);
            if (!rootId.isEmpty()) {
                ed.putString(KEY_ROOT_KEY_ID, rootId);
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
