package dev.peanuts.online;

import android.content.Context;
import android.content.SharedPreferences;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import android.util.Log;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.RandomAccessFile;
import java.nio.channels.FileLock;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.KeyStore;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * Multi-provider encrypted account storage: one AES-256-GCM record per {@code (providerId, uid)} under
 * {@code files/online/<providerId>/<uid>.acct} with a Keystore key that never leaves the device.
 * Legacy {@code files/nextendo/} records stay untouched in {@link NextendoStore}.
 */
final class OnlineStore {
    private OnlineStore() {}

    static final String TAG = "peanuts-online";
    private static final String ROOT_DIR = "online";
    private static final String KEY_ALIAS = "peanuts_online_accounts";
    private static final String VERSIONS_PREFS = "peanuts_online_versions";
    private static final String PROVIDERS_PREFS = "peanuts_online_providers";

    static boolean validProviderId(String id) {
        return id != null && id.matches("[a-z0-9_-]{2,32}");
    }

    static File dir(Context c, String providerId) {
        if (!validProviderId(providerId)) return null;
        return new File(new File(c.getApplicationContext().getFilesDir(), ROOT_DIR), providerId);
    }

    private static File file(Context c, String providerId, String uid) {
        File d = dir(c, providerId);
        return d != null && Nextendo.user(uid) ? new File(d, uid + ".acct") : null;
    }

    static Map<String, Object> read(Context c, String providerId, String uid) {
        Nextendo.rememberContext(c);
        File f = file(c, providerId, uid);
        if (f == null || !f.isFile()) return new LinkedHashMap<>();
        try {
            String s = new String(Files.readAllBytes(f.toPath()), StandardCharsets.US_ASCII).trim();
            String[] p = s.split(":");
            if (p.length != 3 || !p[0].equals("1")) return new LinkedHashMap<>();
            Cipher ci = Cipher.getInstance("AES/GCM/NoPadding");
            ci.init(Cipher.DECRYPT_MODE, key(), new GCMParameterSpec(128, Base64.decode(p[1], Base64.NO_WRAP)));
            Map<String, Object> rec = NextendoJson.object(new String(ci.doFinal(Base64.decode(p[2], Base64.NO_WRAP)), StandardCharsets.UTF_8));
            return rec == null ? new LinkedHashMap<>() : rec;
        } catch (Exception e) {
            Log.w(TAG, "online record unreadable (" + e.getClass().getSimpleName() + "): as none");
            return new LinkedHashMap<>();
        }
    }

    static void write(Context c, String providerId, String uid, Map<String, Object> rec) throws IOException {
        File f = file(c, providerId, uid);
        if (f == null) throw new IOException("invalid provider or user");
        if (rec.isEmpty()) {
            if (f.exists() && !f.delete()) throw new IOException("cannot remove account record");
            return;
        }
        File d = f.getParentFile();
        File tmp = new File(f.getPath() + ".tmp");
        if (!d.isDirectory() && !d.mkdirs()) throw new IOException("cannot create accounts directory");
        try {
            Cipher ci = Cipher.getInstance("AES/GCM/NoPadding");
            ci.init(Cipher.ENCRYPT_MODE, key());
            byte[] ct = ci.doFinal(NextendoJson.write(rec).getBytes(StandardCharsets.UTF_8));
            String out = "1:" + Base64.encodeToString(ci.getIV(), Base64.NO_WRAP) + ":" + Base64.encodeToString(ct, Base64.NO_WRAP);
            try (FileOutputStream o = new FileOutputStream(tmp)) {
                o.write(out.getBytes(StandardCharsets.US_ASCII));
                o.getFD().sync();
            }
        } catch (IOException e) {
            throw e;
        } catch (Exception e) {
            throw new IOException("cannot encrypt account record: " + e.getClass().getSimpleName());
        }
        if (!tmp.renameTo(f)) {
            if (!tmp.delete()) Log.w(TAG, "temporary account file remains");
            throw new IOException("cannot replace account record");
        }
    }

    static List<String> users(Context c, String providerId) {
        List<String> out = new ArrayList<>();
        File d = dir(c, providerId);
        File[] all = d == null ? null : d.listFiles();
        if (all != null) {
            for (File f : all) {
                String n = f.getName();
                if (n.endsWith(".acct") && Nextendo.user(n.substring(0, n.length() - 5))) {
                    out.add(n.substring(0, n.length() - 5));
                }
            }
        }
        return out;
    }

    static NextendoAccount.Records records(Context c, String providerId) {
        Context app = c.getApplicationContext();
        return new NextendoAccount.Records() {
            @Override public Map<String, Object> read(String uid) { return OnlineStore.read(app, providerId, uid); }
            @Override public void write(String uid, Map<String, Object> rec) throws IOException { OnlineStore.write(app, providerId, uid, rec); }
            @Override public List<String> users() { return OnlineStore.users(app, providerId); }
            @Override public Held refreshLock(String uid) throws IOException { return lock(app, providerId, uid); }
        };
    }

    static NextendoAccount.Records.Held lock(Context c, String providerId, String uid) throws IOException {
        File f = file(c, providerId, uid);
        if (f == null) throw new IOException("invalid provider or user");
        File d = f.getParentFile();
        File l = new File(d, uid + ".lock");
        if (!d.isDirectory() && !d.mkdirs()) throw new IOException("cannot create accounts directory");
        RandomAccessFile raf = new RandomAccessFile(l, "rw");
        FileLock held;
        try {
            held = raf.getChannel().lock();
        } catch (IOException | RuntimeException e) {
            raf.close();
            throw e;
        }
        return () -> {
            try { held.release(); } catch (IOException e) { Log.w(TAG, "refresh lock: " + e.getClass().getSimpleName()); }
            try { raf.close(); } catch (IOException e) { Log.w(TAG, "refresh lock: " + e.getClass().getSimpleName()); }
        };
    }

    static void dropLock(Context c, String providerId, String uid) throws IOException {
        File f = file(c, providerId, uid);
        if (f == null) return;
        File l = new File(f.getParentFile(), uid + ".lock");
        if (!l.isFile()) return;
        NextendoAccount.Records.Held held = lock(c, providerId, uid);
        try {
            if (!l.delete()) Log.w(TAG, "refresh lock file remains");
        } finally {
            held.release();
        }
    }

    private static SecretKey key() throws Exception {
        KeyStore ks = KeyStore.getInstance("AndroidKeyStore");
        ks.load(null);
        KeyStore.Entry e = ks.getEntry(KEY_ALIAS, null);
        if (e instanceof KeyStore.SecretKeyEntry) return ((KeyStore.SecretKeyEntry) e).getSecretKey();
        KeyGenerator g = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        g.init(new KeyGenParameterSpec.Builder(KEY_ALIAS, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build());
        return g.generateKey();
    }

    // ---- Plain per-provider caches (never account secrets) ----

    static File plain(Context c, String providerId, String name) {
        File d = dir(c, providerId);
        return d == null || name == null || !name.matches("[A-Za-z0-9._-]{1,64}") ? null : new File(d, name);
    }

    static void writePlain(File f, String content) throws IOException {
        if (f == null) throw new IOException("invalid cache path");
        File d = f.getParentFile();
        if (!d.isDirectory() && !d.mkdirs()) throw new IOException("cannot create provider cache directory");
        File tmp = new File(f.getPath() + ".tmp");
        try (FileOutputStream o = new FileOutputStream(tmp)) {
            o.write(content.getBytes(StandardCharsets.UTF_8));
            o.getFD().sync();
        }
        if (!tmp.renameTo(f)) {
            if (!tmp.delete()) Log.w(TAG, "temporary cache file remains");
            throw new IOException("cannot replace cache file");
        }
    }

    static String readPlain(File f, int maxBytes) {
        if (f == null || !f.isFile() || f.length() > maxBytes) return null;
        try { return new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8); }
        catch (IOException e) { return null; }
    }

    // ---- Shared preferences (multi-process safe for :game) ----

    @SuppressWarnings("deprecation")
    private static SharedPreferences versions(Context c) {
        return c.getApplicationContext().getSharedPreferences(VERSIONS_PREFS, Context.MODE_MULTI_PROCESS);
    }

    @SuppressWarnings("deprecation")
    private static SharedPreferences providers(Context c) {
        return c.getApplicationContext().getSharedPreferences(PROVIDERS_PREFS, Context.MODE_MULTI_PROCESS);
    }

    static NextendoApi.Wait waits(Context c, String providerId) {
        Context app = c.getApplicationContext();
        String k = "wait." + providerId;
        return new NextendoApi.Wait() {
            @Override public long until() { return versions(app).getLong(k, 0); }
            @Override public void until(long ms) { versions(app).edit().putLong(k, ms).commit(); }
        };
    }

    static String installed(Context c, String titleId) { return NextendoStore.installed(c, titleId); }
    static void installed(Context c, String titleId, String version) { NextendoStore.installed(c, titleId, version); }

    static String customServerUrl(Context c, String providerId) {
        String s = providers(c).getString("custom_url." + providerId, "");
        return s == null ? "" : s.trim();
    }

    static String customClientId(Context c, String providerId) {
        String s = providers(c).getString("custom_client_id." + providerId, "");
        return s == null ? "" : s.trim();
    }

    static void setCustomServer(Context c, String providerId, String url, String clientId) {
        SharedPreferences.Editor ed = providers(c).edit();
        if (url == null || url.trim().isEmpty()) ed.remove("custom_url." + providerId);
        else ed.putString("custom_url." + providerId, url.trim());
        if (clientId == null || clientId.trim().isEmpty()) ed.remove("custom_client_id." + providerId);
        else ed.putString("custom_client_id." + providerId, clientId.trim());
        ed.commit();
    }

    static String selectedProvider(Context c, String titleId) {
        if (titleId == null) return null;
        return providers(c).getString("sel." + titleId.toUpperCase(java.util.Locale.ROOT), null);
    }

    static void selectProvider(Context c, String titleId, String providerId) {
        if (titleId == null) return;
        SharedPreferences.Editor ed = providers(c).edit();
        String k = "sel." + titleId.toUpperCase(java.util.Locale.ROOT);
        if (providerId == null || providerId.isEmpty()) ed.remove(k);
        else ed.putString(k, providerId);
        ed.commit();
    }

    private static String scopeSignature(List<String> scopes) {
        if (scopes == null || scopes.isEmpty()) return "";
        java.util.TreeSet<String> sorted = new java.util.TreeSet<>();
        for (String s : scopes) {
            if (s != null) {
                String clean = s.trim().toLowerCase(java.util.Locale.ROOT);
                if (!clean.isEmpty()) sorted.add(clean);
            }
        }
        return String.join(",", sorted);
    }

    static boolean permissionNoticeDismissed(Context c, String providerId, String uid, List<String> missing) {
        if (!Nextendo.user(uid) || missing == null || missing.isEmpty()) return true;
        String sig = scopeSignature(missing);
        if (sig.isEmpty()) return true;
        String stored = providers(c).getString("perm_dismiss." + providerId + "." + uid, "");
        return sig.equals(stored);
    }

    static void dismissPermissionNotice(Context c, String providerId, String uid, List<String> missing) {
        if (!Nextendo.user(uid)) return;
        String sig = scopeSignature(missing);
        SharedPreferences.Editor ed = providers(c).edit();
        String k = "perm_dismiss." + providerId + "." + uid;
        if (sig.isEmpty()) ed.remove(k);
        else ed.putString(k, sig);
        ed.commit();
    }

    static void clearPermissionNoticeDismissed(Context c, String providerId, String uid) {
        if (!Nextendo.user(uid)) return;
        providers(c).edit().remove("perm_dismiss." + providerId + "." + uid).commit();
    }
}
