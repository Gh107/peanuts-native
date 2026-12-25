package dev.peanuts.app;

import android.app.Activity;
import android.app.ActivityManager;
import android.app.AlertDialog;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import android.util.Log;
import android.view.Gravity;
import android.widget.TextView;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.KeyPairGenerator;
import java.security.KeyStore;
import java.security.PrivateKey;
import java.security.Signature;
import java.security.cert.Certificate;
import java.security.spec.ECGenParameterSpec;
import java.util.LinkedHashMap;
import java.util.Map;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * The peanuts-native.dev device link (BuildConfig.NX_SITE_LINK, off by default): one link a Peanuts user on this phone, one site account may link many.
 * Link asks the site for a code, makes an EC P-256 key in the Android Keystore (TEE) whose attestation carries the site's nonce, sends that certificate chain
 * once, shows the code to approve at peanuts-native.dev/link, and polls for the token. The token lives in an AES-GCM record (files/site/&lt;uid&gt;.acct,
 * under a Keystore key; data_extraction_rules.xml does not name it, so no backup has it); the signing key never leaves the Keystore. Every call with the token is signed
 * (SiteApi). Unlink revokes the token at the site and forgets the key and the record. The phone's profile (model, chip, GPU, driver, Android, RAM class,
 * a random key of this install) goes to the site after the link and whenever it changes. Send report on an unlinked user starts the link (SiteSend.open);
 * only SiteUpload sends.
 */
final class SiteLink {
    private SiteLink() {}

    static final String TAG = "peanuts-site";
    private static final String DIR = "site", RECORDS_KEY = "peanuts_site_records", PREFS = "peanuts_site";
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static final SiteRules.Attempts ATTEMPTS = new SiteRules.Attempts();

    /** The build has the site link (-PnxSiteLink=true) */
    static boolean on() { return BuildConfig.NX_SITE_LINK; }

    static boolean user(String uid) { return uid != null && uid.matches("[0-9a-f]{32}"); }

    static File dir(Context c) { return new File(c.getApplicationContext().getFilesDir(), DIR); }

    // ---- The API with this phone's clock offset ----

    static SiteApi api(Context c) {
        android.content.SharedPreferences p = c.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        return new SiteApi(BuildConfig.NX_SITE_URL, new SiteApi.Clock() {
            @Override public long offsetS() { return p.getLong("offset_s", 0); }
            @Override public void offsetS(long s) { p.edit().putLong("offset_s", s).apply(); }
        });
    }

    /** The user's signing key, for SiteApi */
    static SiteApi.Signer signer(String uid) {
        return m -> {
            KeyStore ks = KeyStore.getInstance("AndroidKeyStore");
            ks.load(null);
            Signature s = Signature.getInstance("SHA256withECDSA");
            s.initSign((PrivateKey) ks.getKey(alias(uid), null));
            s.update(m);
            return s.sign();
        };
    }

    private static String alias(String uid) { return "peanuts_site_" + uid; }

    // ---- The user's record ----

    /** The user's record (token, name, role, device_id, device_hash), empty when not linked */
    static JSONObject record(Context c, String uid) {
        File f = file(c, uid);
        if (f == null || !f.isFile()) return new JSONObject();
        try {
            String[] p = new String(Files.readAllBytes(f.toPath()), StandardCharsets.US_ASCII).trim().split(":");
            if (p.length != 3 || !p[0].equals("1")) return new JSONObject();
            Cipher ci = Cipher.getInstance("AES/GCM/NoPadding");
            ci.init(Cipher.DECRYPT_MODE, recordsKey(), new GCMParameterSpec(128, Base64.decode(p[1], Base64.NO_WRAP)));
            return new JSONObject(new String(ci.doFinal(Base64.decode(p[2], Base64.NO_WRAP)), StandardCharsets.UTF_8));
        } catch (Exception e) {
            Log.w(TAG, "a site record does not read (" + e.getClass().getSimpleName() + "): as none");
            return new JSONObject();
        }
    }

    /** Writes the record whole (a temporary file renamed over it); an empty record removes it */
    static void write(Context c, String uid, JSONObject rec) throws IOException {
        File f = file(c, uid);
        if (f == null) throw new IOException("not a Peanuts user");
        if (rec.length() == 0) { if (f.exists() && !f.delete()) throw new IOException("cannot remove a site record"); return; }
        File tmp = new File(f.getPath() + ".tmp");
        if (!f.getParentFile().isDirectory() && !f.getParentFile().mkdirs()) throw new IOException("cannot make the site folder");
        try (FileOutputStream o = new FileOutputStream(tmp)) {
            Cipher ci = Cipher.getInstance("AES/GCM/NoPadding");
            ci.init(Cipher.ENCRYPT_MODE, recordsKey());
            byte[] ct = ci.doFinal(rec.toString().getBytes(StandardCharsets.UTF_8));
            o.write(("1:" + Base64.encodeToString(ci.getIV(), Base64.NO_WRAP) + ":" + Base64.encodeToString(ct, Base64.NO_WRAP)).getBytes(StandardCharsets.US_ASCII));
            o.getFD().sync();
        } catch (IOException e) {
            throw e;
        } catch (Exception e) {
            throw new IOException("cannot encrypt the site record: " + e.getClass().getSimpleName());
        }
        if (!tmp.renameTo(f)) throw new IOException("cannot replace the site record");
    }

    /**
     * The user has a token and its signing key. A token without its key (Android cleared the Keystore, or the app's data came back from another
     * phone) can sign nothing: the link is forgotten and the player is told to link again
     */
    static boolean linked(Context c, String uid) {
        if (!on() || !user(uid) || record(c, uid).optString("token").isEmpty()) return false;
        try {
            KeyStore ks = KeyStore.getInstance("AndroidKeyStore");
            ks.load(null);
            if (ks.containsAlias(alias(uid))) return true;
        } catch (Exception e) {
            Log.w(TAG, "the Keystore does not answer (" + e.getClass().getSimpleName() + ")");
            return false;   // not known: the link stays for the next look
        }
        forget(c, uid);
        SiteUpload.tell(c, "Link again to send reports", "This phone lost the key of its peanuts-native.dev link. Link again in Settings, App, Account.");
        return false;
    }

    private static File file(Context c, String uid) { return user(uid) ? new File(dir(c), uid + ".acct") : null; }

    private static SecretKey recordsKey() throws Exception {
        KeyStore ks = KeyStore.getInstance("AndroidKeyStore");
        ks.load(null);
        KeyStore.Entry e = ks.getEntry(RECORDS_KEY, null);
        if (e instanceof KeyStore.SecretKeyEntry) return ((KeyStore.SecretKeyEntry) e).getSecretKey();
        KeyGenerator g = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        g.init(new KeyGenParameterSpec.Builder(RECORDS_KEY, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).setKeySize(256).build());
        return g.generateKey();
    }

    /** The user whose link a launcher action uses: the last one who played this game, else the default user */
    static String uidFor(Context c, String titleId) {
        String last = titleId == null ? null : dev.peanuts.users.UsersPrefs.last(c, titleId);
        return user(last) ? last : dev.peanuts.users.UsersPort.defaultUid(c);
    }

    // ---- The phone's profile ----

    /** model, soc, gpu, driver, android, ram_gb, device_key (random, one an install: kept in the site folder, which no backup carries) */
    static Map<String, Object> profile(Context c) throws IOException {
        Map<String, Object> m = new LinkedHashMap<>();
        m.put("device_key", deviceKey(c));
        m.put("model", SiteRules.model(Build.MANUFACTURER, Build.MODEL));
        m.put("soc", (Build.SOC_MANUFACTURER + " " + Build.SOC_MODEL).trim());
        String gpu = GpuGl.name();
        if (gpu != null) m.put("gpu", gpu);
        GpuDriver.Info d = GpuDriver.selected(c);
        String sys = Readiness.driverWord(Prefs.facts(c, Recommend.SYSTEM));
        m.put("driver", d != null ? d.label() : sys != null ? sys : "System driver");
        m.put("android", Build.VERSION.RELEASE);
        ActivityManager.MemoryInfo mi = new ActivityManager.MemoryInfo();
        c.getSystemService(ActivityManager.class).getMemoryInfo(mi);
        m.put("ram_gb", SiteRules.ramClass(mi.totalMem));
        return m;
    }

    private static synchronized String deviceKey(Context c) throws IOException {
        File f = new File(dir(c), "device_key");
        if (f.isFile()) { String k = new String(Files.readAllBytes(f.toPath()), StandardCharsets.US_ASCII).trim(); if (k.matches("[0-9a-f]{32}")) return k; }
        byte[] b = new byte[16];
        new java.security.SecureRandom().nextBytes(b);
        String k = SiteRules.hex(b);
        if (!dir(c).isDirectory() && !dir(c).mkdirs()) throw new IOException("cannot make the site folder");
        Files.write(f.toPath(), k.getBytes(StandardCharsets.US_ASCII));
        return k;
    }

    /** Sends the profile when it changed since the last time (or force); the record keeps the site's device id. Off the main thread */
    static SiteApi.Reply syncDevice(Context c, String uid, boolean force) throws IOException {
        JSONObject rec = record(c, uid);
        String token = rec.optString("token");
        if (token.isEmpty()) return null;
        Map<String, Object> p = profile(c);
        String hash = SiteRules.deviceHash(p);
        if (!force && hash.equals(rec.optString("device_hash")) && !rec.optString("device_id").isEmpty()) return null;
        SiteApi.Reply r = api(c).call("PUT", "/api/v1/me/device", token, signer(uid), SiteRules.json(p).getBytes(StandardCharsets.UTF_8), "application/json", null);
        if (r.code == 200 && !r.str("id").isEmpty()) {
            try { write(c, uid, record(c, uid).put("device_id", r.str("id")).put("device_hash", hash)); } catch (JSONException e) { throw new IOException("record"); }
        } else if (r.act() == SiteRules.Act.RELINK) forget(c, uid);
        return r;
    }

    /** Name, role and badges from GET /api/v1/me into the record; a revoked token forgets the link. Off the main thread */
    static void refresh(Context c, String uid) {
        JSONObject rec = record(c, uid);
        if (rec.optString("token").isEmpty()) return;
        try {
            SiteApi.Reply r = api(c).call("GET", "/api/v1/me", rec.optString("token"), signer(uid), null, null, null);
            if (r.code == 200) {
                JSONObject now = record(c, uid);   // read again: the sender may have stored the device id meanwhile
                if (!now.optString("token").isEmpty()) write(c, uid, now.put("name", r.str("name")).put("role", r.str("role"))
                        .put("badges", new org.json.JSONArray(SiteRules.badges(r.json == null ? null : r.json.get("badges")))));
            }
            else if (r.act() == SiteRules.Act.RELINK) forget(c, uid);
        } catch (IOException | JSONException e) {
            Log.w(TAG, "account check: " + e.getClass().getSimpleName());
        }
    }

    /** The link's token and key go from this phone (the site already refused the token, or Unlink revoked it) */
    static void forget(Context c, String uid) {
        try { write(c, uid, new JSONObject()); } catch (IOException e) { Log.w(TAG, "cannot remove a site record"); }
        try { KeyStore ks = KeyStore.getInstance("AndroidKeyStore"); ks.load(null); ks.deleteEntry(alias(uid)); }
        catch (Exception e) { Log.w(TAG, "cannot remove a site key: " + e.getClass().getSimpleName()); }
    }

    // ---- Settings › App › Account ----

    /** The row's value line for the user */
    static String rowText(Context c, String uid) {
        JSONObject rec = record(c, uid);
        if (rec.optString("token").isEmpty()) return "Not linked. Link this user to send reports to peanuts-native.dev";
        String name = rec.optString("name"), role = rec.optString("role");
        return name.isEmpty() ? "Linked" : "Linked as " + name + (role.isEmpty() ? "" : ", " + role);
    }

    /** The badges line under the row's value ("" none): the words SiteRules.badges made when the record was written */
    static String badgeLine(Context c, String uid) {
        org.json.JSONArray b = record(c, uid).optJSONArray("badges");
        if (b == null || b.length() == 0) return "";
        java.util.List<String> w = new java.util.ArrayList<>();
        for (int i = 0; i < b.length(); i++) w.add(b.optString(i));
        return "\nBadges: " + String.join(", ", w);
    }

    /** The row's tap: Unlink when linked, else Link. done runs on the main thread when the state changed */
    static void tap(Activity a, String uid, Runnable done) {
        if (!user(uid)) return;
        if (!linked(a, uid)) { link(a, uid, null, done); return; }
        new dev.peanuts.ui.Sheet(a).setTitle("peanuts-native.dev").setMessage(rowText(a, uid) + "." + badgeLine(a, uid) + "\n\nReports you send while this user plays go to that account.")
                .setPositiveButton("Close", null)
                .setNegativeButton("Unlink", (d, w) -> new Thread(() -> {
                    JSONObject rec = record(a, uid);
                    boolean revoked;
                    try { SiteApi.Reply r = api(a).call("DELETE", "/api/v1/me/token", rec.optString("token"), signer(uid), null, null, null); revoked = r.code == 200 || r.act() == SiteRules.Act.RELINK; }
                    catch (IOException e) { Log.w(TAG, "unlink: " + e.getClass().getSimpleName()); revoked = false; }
                    forget(a, uid);
                    boolean gone = revoked;
                    UI.post(() -> {
                        done.run();
                        if (gone) return;
                        if (Ui.gone(a)) note(a, "Unlinked on this phone only. Revoke its token on your account page at peanuts-native.dev.");
                        else new dev.peanuts.ui.Sheet(a).setTitle("Unlinked on this phone").setMessage("peanuts-native.dev could not be reached, so the link "
                                + "still exists there. To end it, sign in at peanuts-native.dev and revoke this phone's token on your account page.").setPositiveButton("OK", null).show();
                    });
                }, "site-unlink").start()).show();
        new Thread(() -> { refresh(a, uid); UI.post(done); }, "site-me").start();
    }

    /** The words for a refused link step */
    static String why(SiteApi.Reply r) {
        if (r.code == 403) return "Linking is not available yet.";
        if (r.code == 429) return "Too many tries from this network. Try again in an hour.";
        if (r.code == 503) return "Linking is not available right now. Try again later.";
        if (r.code == 422 || "attestation_required".equals(r.word())) return "This copy of the app cannot link. Only the official release of Peanuts Native can.";
        if ("expired_token".equals(r.error()) || "invalid_grant".equals(r.error())) return "The code ran out. Tap Link to get a new one.";
        return "The site said no (" + r.code + "). Try again later.";
    }

    /** Link: a code from the site, the key, then the code sheet (intro: its first line, or null). done runs on the main thread only once the token came */
    static void link(Activity a, String uid, String intro, Runnable done) {
        AlertDialog wait = new dev.peanuts.ui.Sheet(a).setMessage((intro == null ? "" : intro + "\n\n") + "Asking peanuts-native.dev for a code…").setCancelable(false).show();
        new Thread(() -> {
            Object mine = ATTEMPTS.start(uid);   // before the site is asked: a slow answer to an older attempt finds that it is not the newest
            String err;
            try {
                SiteApi api = api(a);
                byte[] name = SiteRules.json(java.util.Collections.singletonMap("device_name", Build.MODEL)).getBytes(StandardCharsets.UTF_8);
                SiteApi.Reply s = api.call("POST", "/api/v1/device/start", null, null, name, "application/json", null);
                if (s.code != 200 || s.str("nonce").isEmpty()) err = s.code == 200 ? "Linking is not available yet." : why(s);
                else {
                    Map<String, Object> proof = new LinkedHashMap<>();
                    if (!ATTEMPTS.run(uid, mine, () -> proof.putAll(attest(a, uid, s.str("device_code"), s.str("nonce"))))) {   // Link was tapped again meanwhile
                        UI.post(() -> { if (!Ui.gone(a)) wait.dismiss(); });
                        return;
                    }
                    byte[] body = SiteRules.json(proof).getBytes(StandardCharsets.UTF_8);
                    SiteApi.Reply at = api.call("POST", "/api/v1/device/attest", null, null, body, "application/json", null);
                    if (at.code != 200) { ATTEMPTS.run(uid, mine, () -> forget(a, uid)); err = SiteRules.selfRefused(proof.containsKey("self"), at.code, at.error()) ? SiteRules.SELF_REFUSED : why(at); }
                    else { UI.post(() -> {
                        if (Ui.gone(a)) { note(a, "Not linked: the screen changed meanwhile. Tap Link again."); return; }
                        wait.dismiss();
                        code(a, uid, mine, s, intro, done);
                    }); return; }
                }
            } catch (Exception e) {
                Log.w(TAG, "link: " + e.getClass().getSimpleName());
                err = SiteRules.linkFailed(e);
            }
            String msg = err;
            UI.post(() -> {
                if (Ui.gone(a)) { note(a, msg); return; }
                wait.dismiss();
                new dev.peanuts.ui.Sheet(a).setTitle("Link").setMessage(msg).setPositiveButton("OK", null).show();
            });
        }, "site-link").start();
    }

    private static void note(Activity a, String s) { dev.peanuts.ui.Toasts.makeText(a.getApplicationContext(), s, android.widget.Toast.LENGTH_LONG).show(); }

    /**
     * A new key for the user with the site's nonce as its attestation challenge (TEE; StrongBox is slower and adds nothing here), and its chain for /device/attest.
     * A phone without attestation keys (KeyMint "Out of keys", an unlocked bootloader) gets a plain key under the same alias and sends the app's self-check instead
     */
    private static Map<String, Object> attest(Context c, String uid, String deviceCode, String nonce) throws Exception {
        KeyPairGenerator g = KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, "AndroidKeyStore");
        KeyStore ks = KeyStore.getInstance("AndroidKeyStore");
        ks.load(null);
        try {
            g.initialize(new KeyGenParameterSpec.Builder(alias(uid), KeyProperties.PURPOSE_SIGN).setAlgorithmParameterSpec(new ECGenParameterSpec("secp256r1"))
                    .setDigests(KeyProperties.DIGEST_SHA256).setAttestationChallenge(Base64.decode(nonce, Base64.URL_SAFE | Base64.NO_WRAP | Base64.NO_PADDING)).build());
            g.generateKeyPair();
        } catch (java.security.ProviderException | java.security.GeneralSecurityException e) {
            Log.w(TAG, "no attested key, self-check instead: " + e.getClass().getSimpleName());
            ks.deleteEntry(alias(uid));
            g.initialize(new KeyGenParameterSpec.Builder(alias(uid), KeyProperties.PURPOSE_SIGN).setAlgorithmParameterSpec(new ECGenParameterSpec("secp256r1"))
                    .setDigests(KeyProperties.DIGEST_SHA256).build());
            byte[] spki = g.generateKeyPair().getPublic().getEncoded();
            android.content.pm.SigningInfo si = c.getPackageManager().getPackageInfo(c.getPackageName(), android.content.pm.PackageManager.GET_SIGNING_CERTIFICATES).signingInfo;
            android.content.pm.Signature[] certs = si.hasMultipleSigners() ? si.getApkContentsSigners() : si.getSigningCertificateHistory();
            // the current signer: the first of several signers, the last of a rotated history
            byte[] cert = (si.hasMultipleSigners() ? certs[0] : certs[certs.length - 1]).toByteArray();
            return SiteRules.selfCheck(deviceCode, c.getPackageName(), cert, spki);
        }
        java.util.List<String> chain = new java.util.ArrayList<>();
        for (Certificate cert : ks.getCertificateChain(alias(uid))) chain.add(Base64.encodeToString(cert.getEncoded(), Base64.NO_WRAP));
        Map<String, Object> m = new LinkedHashMap<>();
        m.put("device_code", deviceCode);
        m.put("chain", chain);
        return m;
    }

    /** The code to approve, big, with Open in browser; polls /device/token at the site's interval until the token comes, the code runs out or Cancel */
    private static void code(Activity a, String uid, Object mine, SiteApi.Reply s, String intro, Runnable done) {
        dev.peanuts.ui.Sheet.Body box = new dev.peanuts.ui.Sheet.Body(a);
        if (intro != null) box.text(intro);
        box.text("On peanuts-native.dev, sign in and enter this code. Open in browser fills it in for you; on another phone or a PC, go to " + s.str("verification_uri") + ".");
        TextView big = box.group(Ui.text(a, s.str("user_code"), 34, R.color.pn_text, 800));
        big.setGravity(Gravity.CENTER);
        big.setTextIsSelectable(true);
        TextView state = box.note("Waiting for the code to be approved…");
        boolean[] stop = {false};
        AlertDialog d = Ui.sheet(a, "Link to peanuts-native.dev", box)
                .setPositiveButton("Open in browser", null)
                .setNegativeButton("Cancel", (x, w) -> stop[0] = true).setCancelable(false).show();
        d.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            try { a.startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(s.str("verification_uri_complete")))); }
            catch (android.content.ActivityNotFoundException e) { state.setText("No browser could open it: go to " + s.str("verification_uri") + " and enter the code."); }
        });
        long every = Math.max(3, Math.min(60, num(s, "interval", 5))) * 1000, until = System.currentTimeMillis() + Math.max(60, num(s, "expires_in", 600)) * 1000;
        new Thread(() -> {
            String err = "The code ran out. Tap Link to get a new one.";
            byte[] body = SiteRules.json(java.util.Collections.singletonMap("device_code", s.str("device_code"))).getBytes(StandardCharsets.UTF_8);
            while (!stop[0] && ATTEMPTS.isNewest(uid, mine) && System.currentTimeMillis() < until) {
                try { Thread.sleep(every); } catch (InterruptedException e) { return; }
                if (stop[0]) break;
                try {
                    SiteApi.Reply t = api(a).call("POST", "/api/v1/device/token", null, null, body, "application/json", null);
                    if (t.code == 428 || t.code == 429) continue;
                    if (t.code == 200 && !t.str("token").isEmpty()) {
                        JSONObject rec = new JSONObject().put("token", t.str("token"));
                        if (!ATTEMPTS.run(uid, mine, () -> write(a, uid, rec))) return;   // its key is gone: the newer attempt has its own
                        refresh(a, uid);
                        try { syncDevice(a, uid, true); } catch (IOException e) { Log.w(TAG, "device profile: " + e.getClass().getSimpleName()); }
                        SiteUpload.kick(a);   // reports that waited for a link
                        UI.post(() -> { if (!Ui.gone(a)) d.dismiss(); done.run(); note(a, rowText(a, uid)); });
                        return;
                    }
                    err = why(t);
                    break;
                } catch (IOException | JSONException e) {
                    Log.w(TAG, "link poll: " + e.getClass().getSimpleName());   // the network came and went: the next poll
                }
            }
            if (!ATTEMPTS.run(uid, mine, () -> forget(a, uid))) return;   // the key of a code that was not approved goes, never a newer attempt's
            if (stop[0]) return;
            String msg = err;
            UI.post(() -> { state.setText(msg); d.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(false); d.getButton(AlertDialog.BUTTON_NEGATIVE).setText("Close"); });
        }, "site-link-poll").start();
    }

    private static long num(SiteApi.Reply r, String k, long none) { Object v = r.json == null ? null : r.json.get(k); return v instanceof Number ? ((Number) v).longValue() : none; }
}
