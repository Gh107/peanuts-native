package dev.peanuts.online;

import android.app.Activity;
import android.content.Context;
import android.content.SharedPreferences;
import android.net.ConnectivityManager;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

import java.io.File;
import java.io.IOException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.EnumSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.Consumer;

/**
 * {@link OnlineProvider} implementation for OpenPak ({@code https://openpak.org}, or a self-hosted HTTPS / loopback
 * instance configured via the opt-in Custom server sheet). Stores encrypted credentials under
 * {@code files/online/openpak/}, verifies the Ed25519 signed redirect ceiling, and emits neutral {@code PN_ONLINE_*}
 * launch lines.
 */
final class OpenPakProvider implements OnlineProvider, CredentialsSignInSheet.Backend {
    static final String ID = "openpak";
    static final OpenPakProvider INSTANCE = new OpenPakProvider();

    private static final String TAG = "peanuts-online";
    private static final String CA_FILE = "ca.pem";
    private static final String NET_CFG_FILE = "netcfg.json";
    private static final int NET_CFG_SCHEMA = 3;
    private static final String CEILING_PREF = "openpak_ceiling_version";
    private static final long NET_CFG_TTL_MS = 6 * 3600_000L;
    private static final long LIVE_COUNTS_TTL_MS = 60_000L;
    private static volatile long liveCachedAt;
    private static volatile OnlineLiveCounts liveCached = OnlineLiveCounts.EMPTY;

    private static final Set<OnlineCapability> CAPS = Collections.unmodifiableSet(EnumSet.of(
            OnlineCapability.FRIENDS,
            OnlineCapability.BLOCK_LIST,
            OnlineCapability.DYNAMIC_NET_CONFIG,
            OnlineCapability.LIVE_COUNTS,
            OnlineCapability.CUSTOM_SERVER
    ));

    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static final AtomicBoolean BUSY = new AtomicBoolean();
    private static volatile OpenPakAccount core;
    private static volatile String coreBase;

    private OpenPakProvider() {}

    private static synchronized OpenPakAccount core(Context c) {
        Context app = c.getApplicationContext();
        String base = INSTANCE.baseUrl(app);
        if (core == null || !base.equals(coreBase)) {
            NextendoApi api = new NextendoApi(base, "", null,
                    (warn, line) -> { if (warn) Log.w(TAG, line); else Log.i(TAG, line); },
                    OnlineStore.waits(app, ID), System::currentTimeMillis);
            core = new OpenPakAccount(api, OnlineStore.records(app, ID));
            coreBase = base;
        }
        return core;
    }

    private static SharedPreferences prefs(Context c) {
        return c.getApplicationContext().getSharedPreferences("peanuts_online_choices", Context.MODE_PRIVATE);
    }

    // ---- Identity & metadata ----

    @Override public String id() { return ID; }
    @Override public String displayName() { return "OpenPak"; }
    @Override public String iconName() { return "openpak"; }
    @Override public String defaultBaseUrl() { return OpenPakAccount.DEFAULT_BASE; }
    @Override public String attributionLine() { return OnlineText.SERVICE_OPENPAK; }
    @Override public boolean enabled() { return dev.peanuts.app.BuildConfig.OPENPAK; }

    @Override public String baseUrl(Context c) {
        String custom = RustendoAccount.validateBaseUrl(OnlineStore.customServerUrl(c, ID));
        return custom != null ? custom : OpenPakAccount.DEFAULT_BASE;
    }

    @Override public String hostLabel(Context c) { return RustendoAccount.hostLabel(baseUrl(c)); }
    @Override public boolean configured(Context c) { return enabled(); }
    @Override public Set<OnlineCapability> capabilities() { return CAPS; }

    @Override public boolean offered(String titleId) { return OnlinePlayRow.parse(Nextendo.onlinePlay(titleId)).supports(ID); }
    @Override public boolean tested(String titleId) {
        OnlinePlayRow row = OnlinePlayRow.parse(Nextendo.onlinePlay(titleId));
        return row.testedFor(ID);
    }

    // ---- Custom server ----

    @Override public String customServerUrl(Context c) { return OnlineStore.customServerUrl(c, ID); }
    @Override public String customClientId(Context c) { return ""; }

    @Override public void setCustomServer(Context c, String url, String clientId) {
        OnlineStore.setCustomServer(c, ID, url, "");
        synchronized (OpenPakProvider.class) { core = null; coreBase = null; }
    }

    @Override public void clearCustomServer(Context c) {
        OnlineStore.setCustomServer(c, ID, null, null);
        synchronized (OpenPakProvider.class) { core = null; coreBase = null; }
    }

    // ---- Account state ----

    @Override public boolean signedIn(Context c, String uid) {
        return Nextendo.user(uid) && OpenPakAccount.bearer(OnlineStore.read(c, ID, uid)) != null;
    }

    @Override public boolean expired(Context c, String uid) { return false; }

    @Override public String username(Context c, String uid) {
        return Nextendo.user(uid) ? NextendoJson.text(OnlineStore.read(c, ID, uid), OpenPakAccount.NAME, 64) : null;
    }

    @Override public long pid(Context c, String uid) {
        return Nextendo.user(uid) ? OpenPakAccount.pid(OnlineStore.read(c, ID, uid)) : 0;
    }

    @Override public String friendCode(Context c, String uid) {
        return Nextendo.user(uid) ? NextendoJson.str(OnlineStore.read(c, ID, uid), OpenPakAccount.FRIEND_CODE, 32) : null;
    }

    @Override public boolean sharedAccount(Context c, String uid) {
        long p = pid(c, uid);
        if (p == 0) return false;
        int n = 0;
        for (String other : OnlineStore.users(c, ID)) if (pid(c, other) == p) n++;
        return n > 1;
    }

    @Override public OnlineStatus.Reason refused(Context c, String uid) { return null; }

    @Override public String country(Context c, String uid) {
        String own = Nextendo.user(uid) ? OpenPakAccount.normalizeCountry(NextendoJson.str(OnlineStore.read(c, ID, uid), OpenPakAccount.COUNTRY, 2)) : null;
        return own != null ? own : Nextendo.country(c, uid);
    }

    @Override public void country(Context c, String uid, String cc) { Nextendo.country(c, uid, cc); }

    @Override public boolean showPlaying(Context c, String uid) {
        return Nextendo.user(uid) && prefs(c).getBoolean("show_playing." + ID + "." + uid, false);
    }

    @Override public boolean showPlaying(Context c, String uid, boolean on) {
        return Nextendo.user(uid) && prefs(c).edit().putBoolean("show_playing." + ID + "." + uid, on).commit();
    }

    @Override public NextendoText.Reach reach(Context c) {
        boolean network = true;
        ConnectivityManager cm = c.getSystemService(ConnectivityManager.class);
        try { network = cm == null || cm.getActiveNetwork() != null; }
        catch (SecurityException e) { Log.w(TAG, "network state: " + e.getClass().getSimpleName()); }
        return NextendoText.reach(network, NextendoApi.unansweredAt, System.currentTimeMillis());
    }

    @Override public boolean granted(Context c, String uid, String scope) { return signedIn(c, uid); }

    // ---- Status, prepare & launch ----

    @Override public OnlineStatus status(Context c, String uid, String titleId) {
        Map<String, Object> r = OnlineStore.read(c, ID, uid);
        boolean hasAccount = OpenPakAccount.bearer(r) != null;
        long left = OpenPakAccount.nexToken(r) != null ? 24 * 3600_000L : 0;
        return OnlineStatus.decideForProvider(ID, enabled(), hasAccount, Nextendo.onlinePlay(titleId),
                false, false, null, OnlineStore.installed(c, titleId), left, null, Nextendo.latestVersion(titleId));
    }

    @Override public boolean busy() { return BUSY.get(); }

    @Override public void prepare(Context c, String uid, String titleId, Consumer<OnlineStatus> done) {
        Context app = c.getApplicationContext();
        long now = System.currentTimeMillis();
        if (!enabled() || !Nextendo.launcherProcess(app) || !signedIn(app, uid)) {
            OnlineStatus st = status(app, uid, titleId);
            UI.post(() -> done.accept(st));
            return;
        }
        boolean netDue = netConfigDue(app, now);
        boolean needId = OpenPakAccount.nexToken(OnlineStore.read(app, ID, uid)) == null;
        if ((!netDue && !needId) || !BUSY.compareAndSet(false, true)) {
            OnlineStatus st = status(app, uid, titleId);
            UI.post(() -> done.accept(st));
            return;
        }
        new Thread(() -> {
            try {
                OpenPakAccount a = core(app);
                if (needId) a.fetchSwitchIdentity(uid);
                if (netDue) refreshNetProfile(app, a);
            } catch (RuntimeException e) {
                Log.w(TAG, "openpak prepare: " + e.getClass().getSimpleName());
            } finally {
                BUSY.set(false);
            }
            OnlineStatus st = status(app, uid, titleId);
            UI.post(() -> done.accept(st));
        }, "openpak-prepare").start();
    }

    @Override public List<String> envLines(Context c, String uid, String titleId) {
        if (!enabled() || !Nextendo.user(uid)) return Collections.emptyList();
        Map<String, Object> r = OnlineStore.read(c, ID, uid);
        long p = OpenPakAccount.pid(r);
        String tok = OpenPakAccount.nexToken(r);
        if (p <= 0 || tok == null || tok.isEmpty()) return Collections.emptyList();
        List<String> out = new ArrayList<>();
        out.add(OnlineEnv.ONLINE + "=1");
        out.add(OnlineEnv.PROVIDER + "=" + ID);
        out.add(OnlineEnv.PID + "=" + p);
        out.add(OnlineEnv.TOKEN + "=" + tok);
        String cc = country(c, uid);
        if (cc != null) out.add(OnlineEnv.COUNTRY + "=" + cc);
        addNetProfileLines(c, out);
        return out;
    }

    private static boolean netConfigDue(Context app, long now) {
        File f = OnlineStore.plain(app, ID, NET_CFG_FILE);
        if (f == null || !f.isFile()) return true;
        if (now - f.lastModified() > NET_CFG_TTL_MS) return true;
        String raw = OnlineStore.readPlain(f, 32_768);
        Map<String, Object> j = raw == null ? null : NextendoJson.object(raw);
        return j == null || NextendoJson.num(j, "schema", 0) < NET_CFG_SCHEMA;
    }

    private static void refreshNetProfile(Context app, OpenPakAccount acct) {
        long minVer = prefs(app).getLong(CEILING_PREF, 0);
        OpenPakAccount.NetProfile np = acct.fetchNetProfile(minVer);
        if (np == null) return;
        Map<String, Object> saved = new LinkedHashMap<>();
        saved.put("schema", NET_CFG_SCHEMA);
        saved.put("server_host", np.serverHost);
        if (np.natHost != null) saved.put("nat_host", np.natHost);
        saved.put("ceiling_version", np.ceilingVersion);
        String sfxCsv = OpenPakAccount.joinRedirectTokens(np.suffixes, 128, 3500);
        String exactCsv = OpenPakAccount.joinRedirectTokens(np.exact, 128, 7500);
        if (!sfxCsv.isEmpty()) saved.put("redirect_suffixes", sfxCsv);
        if (!exactCsv.isEmpty()) saved.put("redirect_exact", exactCsv);
        saved.put("fetched_at", System.currentTimeMillis());
        try {
            OnlineStore.writePlain(OnlineStore.plain(app, ID, NET_CFG_FILE), NextendoJson.write(saved));
            if (np.caPem != null) {
                OnlineStore.writePlain(OnlineStore.plain(app, ID, CA_FILE), np.caPem);
            }
            if (np.ceilingVersion > minVer) {
                prefs(app).edit().putLong(CEILING_PREF, np.ceilingVersion).commit();
            }
        } catch (IOException e) {
            Log.w(TAG, "openpak net profile not cached: " + e.getClass().getSimpleName());
        }
    }

    private static void addNetProfileLines(Context c, List<String> out) {
        String raw = OnlineStore.readPlain(OnlineStore.plain(c, ID, NET_CFG_FILE), 32_768);
        if (raw != null) {
            Map<String, Object> j = NextendoJson.object(raw);
            String server = NextendoJson.str(j, "server_host", 128);
            String nat = NextendoJson.str(j, "nat_host", 128);
            if (RustendoAccount.validHostOrIp(server)) out.add(OnlineEnv.SERVER + "=" + server);
            if (RustendoAccount.validHostOrIp(nat)) out.add(OnlineEnv.NAT + "=" + nat);
            String sfx = OpenPakAccount.sanitizeRedirectCsv(NextendoJson.str(j, "redirect_suffixes", 4096), 128, 3500);
            String exact = OpenPakAccount.sanitizeRedirectCsv(NextendoJson.str(j, "redirect_exact", 8192), 128, 7500);
            if (!sfx.isEmpty()) out.add(OnlineEnv.REDIRECT_SUFFIXES + "=" + sfx);
            if (!exact.isEmpty()) out.add(OnlineEnv.REDIRECT_EXACT + "=" + exact);
        }
        File caFile = OnlineStore.plain(c, ID, CA_FILE);
        if (caFile != null && caFile.isFile() && caFile.length() > 64) {
            out.add(OnlineEnv.CA_FILE + "=" + caFile.getAbsolutePath());
        }
    }

    // ---- Auth lifecycle ----

    @Override public void signIn(Activity a, String uid, Consumer<String> done) {
        if (!Nextendo.user(uid) || !Nextendo.launcherProcess(a)) { done.accept(Nextendo.MISMATCH); return; }
        CredentialsSignInSheet.show(a, this, this, uid, done);
    }

    private static CredentialsSignInSheet.Result mapResult(OpenPakAccount.SignInResult res) {
        if (res == null) return CredentialsSignInSheet.Result.failed();
        CredentialsSignInSheet.Status st;
        switch (res.status) {
            case OK: st = CredentialsSignInSheet.Status.OK; break;
            case TWO_FACTOR_REQUIRED: st = CredentialsSignInSheet.Status.TWO_FACTOR_REQUIRED; break;
            case CREDENTIALS: st = CredentialsSignInSheet.Status.CREDENTIALS; break;
            case TWO_FACTOR_WRONG: st = CredentialsSignInSheet.Status.TWO_FACTOR_WRONG; break;
            case RATE_LIMITED: st = CredentialsSignInSheet.Status.RATE_LIMITED; break;
            case DELETION_PENDING: st = CredentialsSignInSheet.Status.DELETION_PENDING; break;
            case NETWORK: st = CredentialsSignInSheet.Status.NETWORK; break;
            default: st = CredentialsSignInSheet.Status.FAILED; break;
        }
        return new CredentialsSignInSheet.Result(st, res.challenge);
    }

    @Override public void signInCredentials(Context app, String uid, String emailOrHandle, char[] password, Consumer<CredentialsSignInSheet.Result> done) {
        if (!BUSY.compareAndSet(false, true)) {
            Arrays.fill(password, '\0');
            done.accept(new CredentialsSignInSheet.Result(CredentialsSignInSheet.Status.RATE_LIMITED, null));
            return;
        }
        new Thread(() -> {
            OpenPakAccount.SignInResult res;
            try {
                OpenPakAccount acct = core(app);
                res = acct.signIn(uid, emailOrHandle, password, "Peanuts Native on " + Build.MODEL);
                if (res.ok()) refreshNetProfile(app, acct);
            } catch (RuntimeException e) {
                Arrays.fill(password, '\0');
                Log.w(TAG, "openpak sign-in: " + e.getClass().getSimpleName());
                res = new OpenPakAccount.SignInResult(OpenPakAccount.SignInStatus.NETWORK, null, 0);
            } finally {
                BUSY.set(false);
            }
            CredentialsSignInSheet.Result out = mapResult(res);
            UI.post(() -> done.accept(out));
        }, "openpak-signin").start();
    }

    @Override public void signInTwoFactor(Context app, String uid, String challenge, String codeOrRecovery, Consumer<CredentialsSignInSheet.Result> done) {
        if (!BUSY.compareAndSet(false, true)) {
            done.accept(new CredentialsSignInSheet.Result(CredentialsSignInSheet.Status.RATE_LIMITED, null));
            return;
        }
        new Thread(() -> {
            OpenPakAccount.SignInResult res;
            try {
                OpenPakAccount acct = core(app);
                res = acct.signInSecondFactor(uid, challenge, codeOrRecovery);
                if (res.ok()) refreshNetProfile(app, acct);
            } catch (RuntimeException e) {
                Log.w(TAG, "openpak 2fa: " + e.getClass().getSimpleName());
                res = new OpenPakAccount.SignInResult(OpenPakAccount.SignInStatus.NETWORK, null, 0);
            } finally {
                BUSY.set(false);
            }
            CredentialsSignInSheet.Result out = mapResult(res);
            UI.post(() -> done.accept(out));
        }, "openpak-2fa").start();
    }

    @Override public boolean waitingForBrowser() { return false; }
    @Override public void cancelSignIn() {}

    @Override public void signOut(Context c, String uid, Runnable done) {
        if (!Nextendo.user(uid)) { if (done != null) done.run(); return; }
        OnlineArea.forget(uid);
        Context app = c.getApplicationContext();
        new Thread(() -> {
            OpenPakAccount a = core(app);
            String bearer = a.signOut(uid);
            prefs(app).edit().remove("show_playing." + ID + "." + uid).commit();
            if (done != null) UI.post(done);
            a.revoke(bearer);
        }, "openpak-signout").start();
    }

    // ---- Social calls ----

    @Override public NextendoAccount.Answer friendsLists(Context c, String uid) { return core(c).friendsLists(uid); }
    @Override public NextendoAccount.Answer friendsBlocked(Context c, String uid) {
        return new NextendoAccount.Answer(NextendoAccount.Outcome.NOT_GRANTED, null, null);
    }
    @Override public NextendoAccount.Answer friendsRecent(Context c, String uid) {
        return new NextendoAccount.Answer(NextendoAccount.Outcome.NOT_GRANTED, null, null);
    }
    @Override public NextendoAccount.Answer friendsSend(Context c, String uid, String code, Confirmed confirm) {
        return core(c).friendSend(uid, code, confirm);
    }
    @Override public NextendoAccount.Answer friendsAct(Context c, String uid, String action, long pid, Confirmed confirm) {
        return core(c).friendAct(uid, action, pid, confirm);
    }
    @Override public NextendoAccount.Answer friendsFavorite(Context c, String uid, long pid, boolean on, Confirmed confirm) {
        return new NextendoAccount.Answer(NextendoAccount.Outcome.NOT_GRANTED, null, null);
    }
    @Override public NextendoAccount.Answer playHistory(Context c, String uid) {
        return new NextendoAccount.Answer(NextendoAccount.Outcome.NOT_GRANTED, null, null);
    }
    @Override public NextendoAccount.Answer profileCountry(Context c, String uid, String cc, Confirmed confirm) {
        return new NextendoAccount.Answer(NextendoAccount.Outcome.NOT_GRANTED, null, null);
    }

    @Override public BeatResult beat(Context c, String uid, String titleId, String givenToken, String givenIdToken) {
        if (!signedIn(c, uid)) return new BeatResult(NextendoAccount.Outcome.SIGNED_OUT, null, null);
        return new BeatResult(NextendoAccount.Outcome.OK, null, null);
    }

    @Override public NextendoAccount.Outcome endSession(Context c, String uid) { return NextendoAccount.Outcome.OK; }

    @Override public OnlineLiveCounts liveCounts(Context c, String uid) {
        if (!enabled()) return OnlineLiveCounts.EMPTY;
        long now = System.currentTimeMillis();
        if (liveCachedAt != 0 && now - liveCachedAt < LIVE_COUNTS_TTL_MS) return liveCached;
        OnlineLiveCounts got = OnlineLiveCounts.fromTitleMap(core(c).fetchLiveCounts());
        liveCached = got;
        liveCachedAt = now;
        return got;
    }
}
