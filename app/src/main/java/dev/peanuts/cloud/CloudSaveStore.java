package dev.peanuts.cloud;

import android.content.Context;
import android.content.SharedPreferences;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import android.util.Log;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.KeyStore;
import java.util.LinkedHashMap;
import java.util.Map;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/** Persistent encrypted credential store, sync ledgers, and user preferences for {@code dev.peanuts.cloud}. */
public final class CloudSaveStore {
    private CloudSaveStore() {}

    static final String TAG = "peanuts-cloud";
    private static final String PREFS = "peanuts_cloud_prefs";
    private static final String KEY_ALIAS = "peanuts_cloud_creds";

    private static SharedPreferences prefs(Context c) {
        return c.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    public static String activeBackendId(Context c) {
        return prefs(c).getString("active_backend", "");
    }

    public static void activeBackendId(Context c, String id) {
        SharedPreferences.Editor ed = prefs(c).edit();
        if (id == null || id.isEmpty()) ed.remove("active_backend");
        else ed.putString("active_backend", id);
        ed.commit();
    }

    /** Opt-in automatic upload after a game exits cleanly. Defaults to {@code false} (zero idle cost). */
    public static boolean autoUpload(Context c) { return prefs(c).getBoolean("auto_upload", false); }
    public static void autoUpload(Context c, boolean on) { prefs(c).edit().putBoolean("auto_upload", on).commit(); }

    public static boolean wifiOnly(Context c) { return prefs(c).getBoolean("wifi_only", true); }
    public static void wifiOnly(Context c, boolean on) { prefs(c).edit().putBoolean("wifi_only", on).commit(); }

    public static String lastAutoNote(Context c) { return prefs(c).getString("last_auto_note", ""); }
    public static void lastAutoNote(Context c, String note) {
        prefs(c).edit().putString("last_auto_note", note == null ? "" : note).apply();
    }

    // ---- WebDAV config ----

    public static String webDavUrl(Context c) { return prefs(c).getString("webdav_url", ""); }
    public static String webDavPrefix(Context c) { return prefs(c).getString("webdav_prefix", "peanuts-saves"); }

    public static void setWebDavConfig(Context c, String url, String prefix, String username, char[] password) throws IOException {
        String normUrl = WebDavCloudClient.validateBaseUrl(url);
        if (normUrl == null) throw new IOException("invalid WebDAV URL");
        String normPrefix = WebDavCloudClient.normalizePrefix(prefix);
        Map<String, Object> creds = new LinkedHashMap<>();
        creds.put("user", username == null ? "" : username.trim());
        creds.put("pass", password == null ? "" : new String(password));
        writeEncrypted(c, WebDavCloudBackend.ID, creds);
        prefs(c).edit()
                .putString("webdav_url", normUrl)
                .putString("webdav_prefix", normPrefix)
                .commit();
    }

    public static void clearWebDav(Context c) {
        prefs(c).edit().remove("webdav_url").remove("webdav_prefix").commit();
        deleteEncrypted(c, WebDavCloudBackend.ID);
    }

    static Map<String, Object> readWebDavCreds(Context c) { return readEncrypted(c, WebDavCloudBackend.ID); }

    // ---- Synced folder config ----

    public static String folderPath(Context c) { return prefs(c).getString("folder_path", ""); }
    public static void folderPath(Context c, String path) {
        SharedPreferences.Editor ed = prefs(c).edit();
        if (path == null || path.trim().isEmpty()) ed.remove("folder_path");
        else ed.putString("folder_path", path.trim());
        ed.commit();
    }

    // ---- Sync ledgers ----

    public static File ledgerFile(Context c, String backendId, String uid) {
        String b = safeId(backendId);
        String u = safeId(uid);
        if (b == null || u == null) return null;
        return new File(new File(new File(c.getApplicationContext().getFilesDir(), "cloud"), "ledger"), b + "_" + u + ".json");
    }

    private static String safeId(String s) {
        return s != null && s.matches("[A-Za-z0-9_-]{1,64}") ? s : null;
    }

    // ---- AES-256-GCM encrypted credentials ----

    private static File credsFile(Context c, String id) {
        String safe = safeId(id);
        if (safe == null) return null;
        return new File(new File(c.getApplicationContext().getFilesDir(), "cloud"), safe + ".creds");
    }

    private static Map<String, Object> readEncrypted(Context c, String id) {
        File f = credsFile(c, id);
        if (f == null || !f.isFile()) return new LinkedHashMap<>();
        try {
            String raw = new String(Files.readAllBytes(f.toPath()), StandardCharsets.US_ASCII).trim();
            String[] parts = raw.split(":");
            if (parts.length != 3 || !"1".equals(parts[0])) return new LinkedHashMap<>();
            Cipher ci = Cipher.getInstance("AES/GCM/NoPadding");
            ci.init(Cipher.DECRYPT_MODE, key(), new GCMParameterSpec(128, Base64.decode(parts[1], Base64.NO_WRAP)));
            Map<String, Object> m = CloudJson.object(new String(ci.doFinal(Base64.decode(parts[2], Base64.NO_WRAP)), StandardCharsets.UTF_8));
            return m == null ? new LinkedHashMap<>() : m;
        } catch (Exception e) {
            Log.w(TAG, "cloud creds unreadable: " + e.getClass().getSimpleName());
            return new LinkedHashMap<>();
        }
    }

    private static void writeEncrypted(Context c, String id, Map<String, Object> data) throws IOException {
        File f = credsFile(c, id);
        if (f == null) throw new IOException("invalid backend id");
        File dir = f.getParentFile();
        if (dir != null && !dir.isDirectory() && !dir.mkdirs()) throw new IOException("cannot create cloud dir");
        File tmp = new File(f.getPath() + ".tmp");
        try {
            Cipher ci = Cipher.getInstance("AES/GCM/NoPadding");
            ci.init(Cipher.ENCRYPT_MODE, key());
            byte[] ct = ci.doFinal(CloudJson.write(data).getBytes(StandardCharsets.UTF_8));
            String out = "1:" + Base64.encodeToString(ci.getIV(), Base64.NO_WRAP) + ":" + Base64.encodeToString(ct, Base64.NO_WRAP);
            try (FileOutputStream o = new FileOutputStream(tmp)) {
                o.write(out.getBytes(StandardCharsets.US_ASCII));
                o.getFD().sync();
            }
        } catch (IOException e) {
            throw e;
        } catch (Exception e) {
            throw new IOException("cannot encrypt cloud creds: " + e.getClass().getSimpleName());
        }
        if (!tmp.renameTo(f)) {
            if (!tmp.delete()) Log.w(TAG, "temp creds file left behind");
            throw new IOException("cannot replace cloud creds");
        }
    }

    private static void deleteEncrypted(Context c, String id) {
        File f = credsFile(c, id);
        if (f != null && f.exists() && !f.delete()) Log.w(TAG, "could not delete cloud creds");
    }

    private static SecretKey key() throws Exception {
        KeyStore ks = KeyStore.getInstance("AndroidKeyStore");
        ks.load(null);
        KeyStore.Entry entry = ks.getEntry(KEY_ALIAS, null);
        if (entry instanceof KeyStore.SecretKeyEntry) return ((KeyStore.SecretKeyEntry) entry).getSecretKey();
        KeyGenerator g = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        g.init(new KeyGenParameterSpec.Builder(KEY_ALIAS, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build());
        return g.generateKey();
    }
}
