package dev.peanuts.online;

import android.app.Activity;
import android.app.ActivityManager;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.net.ConnectivityManager;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

import java.io.File;
import java.io.IOException;
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.Collections;
import java.util.EnumSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.Consumer;

/**
 * Android integration for {@link RustendoAccount}: OAuth 2.0 + PKCE sign-in, encrypted per-user records in
 * {@link OnlineStore}, dynamic {@code network-config} + {@code tls-pins} caching, and neutral {@code PN_ONLINE_*}
 * launch lines. Supports opt-in custom HTTPS servers (and {@code http://127.0.0.1:<port>} for local testing).
 */
public final class RustendoProvider implements OnlineProvider {
    public static final String ID = "rustendo";
    public static final String DISPLAY = "Rustendo";
    public static final String ATTRIBUTION = "Service provided by Rustendo";
    public static final RustendoProvider INSTANCE = new RustendoProvider();

    private static final String TAG = "peanuts-online";
    private static final String SHOW_PLAYING_KEY = "showPlaying.rustendo.";
    private static final String NET_CFG_FILE = "network-config.json";
    private static final String CA_FILE = "ca.pem";
    private static final String PINS_FILE = "tls-pins.txt";
    private static final long NET_CFG_TTL_MS = 6 * 3600_000L;
    static final long MIN_TOKEN_MS = 15 * 60_000L;
    private static final long RENEW_BELOW_MS = 60 * 60_000L;
    private static final long ID_RENEW_BELOW_MS = 30 * 60_000L;
    private static final int BROWSER_MS = 5 * 60_000;
    private static final long FRONT_MS = 60_000L;
    private static final long NETWORK_RETRY_MS = 10_000L;
    private static final long FRIENDS_POLL_MS = 60_000L;
    private static final long LIVE_COUNTS_TTL_MS = 60_000L;
    private static final long SCOPES_SYNC_TTL_MS = 60_000L;
    private static final Map<String, Long> LAST_FRIENDS_SYNC = new java.util.concurrent.ConcurrentHashMap<>();
    private static final Map<String, Long> LAST_SCOPES_SYNC = new java.util.concurrent.ConcurrentHashMap<>();
    private static final Map<String, CachedLive> LIVE_CACHE = new java.util.concurrent.ConcurrentHashMap<>();
    private static final AtomicBoolean CATALOG_BUSY = new AtomicBoolean();

    private static final class CachedLive {
        final long at;
        final OnlineLiveCounts counts;
        CachedLive(long at, OnlineLiveCounts counts) { this.at = at; this.counts = counts; }
    }

    private static final Set<OnlineCapability> CAPS = Collections.unmodifiableSet(EnumSet.of(
            OnlineCapability.OAUTH_SIGN_IN,
            OnlineCapability.FRIENDS,
            OnlineCapability.BLOCK_LIST,
            OnlineCapability.RECENT_PLAYERS,
            OnlineCapability.PLAY_HISTORY,
            OnlineCapability.PRESENCE,
            OnlineCapability.COUNTRY_FLAG,
            OnlineCapability.DYNAMIC_NET_CONFIG,
            OnlineCapability.LIVE_COUNTS,
            OnlineCapability.CLOUD_SAVES,
            OnlineCapability.CUSTOM_SERVER,
            OnlineCapability.SIGNED_CATALOG,
            OnlineCapability.IN_GAME_FRIENDS,
            OnlineCapability.CURRENT_LOBBY
    ));

    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static final AtomicBoolean BUSY = new AtomicBoolean();
    private static final NextendoApi.Log LOG = (warn, text) -> { if (warn) Log.w(TAG, text); else Log.i(TAG, text); };

    private static volatile RustendoAccount core;
    private static volatile String coreKey = "";
    private static volatile NextendoSignIn signing;

    private RustendoProvider() {}

    @Override public String id() { return ID; }
    @Override public String displayName() { return DISPLAY; }
    @Override public String iconName() { return "rustendo"; }
    @Override public String defaultBaseUrl() { return RustendoAccount.DEFAULT_BASE; }
    @Override public String attributionLine() { return ATTRIBUTION; }
    @Override public Set<OnlineCapability> capabilities() { return CAPS; }

    @Override public boolean enabled() { return dev.peanuts.app.BuildConfig.RUSTENDO; }

    @Override public String customServerUrl(Context c) { return OnlineStore.customServerUrl(c, ID); }
    @Override public String customClientId(Context c) { return OnlineStore.customClientId(c, ID); }

    @Override public String baseUrl(Context c) {
        String custom = RustendoAccount.validateBaseUrl(customServerUrl(c));
        return custom != null ? custom : RustendoAccount.DEFAULT_BASE;
    }

    @Override public String hostLabel(Context c) { return RustendoAccount.hostLabel(baseUrl(c)); }

    private String effectiveClientId(Context c) {
        String custom = customClientId(c);
        if (!custom.isEmpty()) return custom;
        return dev.peanuts.app.BuildConfig.RUSTENDO_CLIENT_ID;
    }

    @Override public boolean configured(Context c) {
        return enabled() && !effectiveClientId(c).isEmpty();
    }

    @Override public void setCustomServer(Context c, String url, String clientId) {
        String cleanUrl = url == null || url.trim().isEmpty() ? "" : RustendoAccount.validateBaseUrl(url);
        if (url != null && !url.trim().isEmpty() && cleanUrl == null) {
            throw new IllegalArgumentException("invalid server url");
        }
        String cleanClient = clientId == null ? "" : clientId.trim();
        synchronized (RustendoProvider.class) {
            OnlineStore.setCustomServer(c, ID, cleanUrl, cleanClient);
            core = null;
            coreKey = "";
        }
    }

    @Override public void clearCustomServer(Context c) {
        synchronized (RustendoProvider.class) {
            OnlineStore.setCustomServer(c, ID, "", "");
            core = null;
            coreKey = "";
        }
    }

    RustendoAccount core(Context c) {
        Context app = c.getApplicationContext();
        String base = baseUrl(app);
        String cid = effectiveClientId(app);
        String key = base + "|" + cid;
        RustendoAccount cur = core;
        if (cur != null && key.equals(coreKey)) return cur;
        synchronized (RustendoProvider.class) {
            if (core == null || !key.equals(coreKey)) {
                NextendoApi api = new NextendoApi(base, cid, null, LOG, OnlineStore.waits(app, ID), System::currentTimeMillis);
                core = new RustendoAccount(api, OnlineStore.records(app, ID));
                coreKey = key;
            }
            return core;
        }
    }

    @Override public boolean offered(String titleId) {
        if (!enabled()) return false;
        return OnlinePlayRow.parse(Nextendo.onlinePlay(titleId)).supports(ID);
    }

    @Override public boolean tested(String titleId) {
        return OnlinePlayRow.parse(Nextendo.onlinePlay(titleId)).testedFor(ID);
    }

    @Override public boolean signedIn(Context c, String uid) {
        return RustendoAccount.refreshToken(OnlineStore.read(c, ID, uid)) != null;
    }

    @Override public boolean expired(Context c, String uid) {
        Map<String, Object> r = OnlineStore.read(c, ID, uid);
        return RustendoAccount.refreshToken(r) == null && name(r) != null;
    }

    @Override public String username(Context c, String uid) {
        Map<String, Object> r = OnlineStore.read(c, ID, uid);
        String n = name(r);
        if (RustendoAccount.refreshToken(r) == null && n == null) return null;
        return n == null ? "" : n;
    }

    private static String name(Map<String, Object> r) {
        String n = NextendoJson.str(r, RustendoAccount.NAME, 32);
        return n == null || n.isEmpty() ? null : n;
    }

    @Override public long pid(Context c, String uid) {
        return NextendoJson.num(OnlineStore.read(c, ID, uid), RustendoAccount.PID, 0);
    }

    @Override public String friendCode(Context c, String uid) {
        String f = NextendoJson.str(OnlineStore.read(c, ID, uid), RustendoAccount.FRIEND_CODE, 32);
        return f == null || f.isEmpty() ? null : f;
    }

    @Override public boolean sharedAccount(Context c, String uid) {
        long myPid = pid(c, uid);
        if (myPid <= 0) return false;
        for (String o : OnlineStore.users(c, ID)) {
            if (o.equals(uid)) continue;
            Map<String, Object> r = OnlineStore.read(c, ID, o);
            if (NextendoJson.num(r, RustendoAccount.PID, 0) == myPid && RustendoAccount.refreshToken(r) != null) return true;
        }
        return false;
    }

    @Override public OnlineStatus.Reason refused(Context c, String uid) {
        return RustendoAccount.refusal(OnlineStore.read(c, ID, uid), System.currentTimeMillis());
    }

    @Override public String country(Context c, String uid) {
        String cc = NextendoJson.str(OnlineStore.read(c, ID, uid), RustendoAccount.COUNTRY, 2);
        return cc != null && cc.matches("[A-Z]{2}") ? cc : Nextendo.phoneCountry(c);
    }

    @Override public void country(Context c, String uid, String cc) {
        if (!Nextendo.user(uid)) return;
        try {
            core(c).update(uid, false, r -> {
                if (cc != null && cc.matches("[A-Z]{2}")) r.put(RustendoAccount.COUNTRY, cc);
                else r.remove(RustendoAccount.COUNTRY);
            });
        } catch (IOException e) {
            Log.w(TAG, "rustendo flag not kept: " + e.getClass().getSimpleName());
        }
    }

    private static SharedPreferences choices(Context c) {
        return c.getSharedPreferences("peanuts_online_choices", Context.MODE_PRIVATE);
    }

    @Override public boolean showPlaying(Context c, String uid) {
        return Nextendo.user(uid) && choices(c).getBoolean(SHOW_PLAYING_KEY + uid, false);
    }

    @Override public boolean showPlaying(Context c, String uid, boolean on) {
        if (!Nextendo.user(uid) || !choices(c).edit().putBoolean(SHOW_PLAYING_KEY + uid, on).commit()) return false;
        if (!on) {
            RustendoAccount a = core(c);
            new Thread(() -> a.endPresence(uid), "rustendo-offline").start();
        }
        return true;
    }

    @Override public NextendoText.Reach reach(Context c) {
        boolean network = true;
        ConnectivityManager cm = c.getSystemService(ConnectivityManager.class);
        try { network = cm == null || cm.getActiveNetwork() != null; }
        catch (SecurityException e) { Log.w(TAG, "network state: " + e.getClass().getSimpleName()); }
        return NextendoText.reach(network, NextendoApi.unansweredAt, System.currentTimeMillis());
    }

    @Override public boolean granted(Context c, String uid, String scope) {
        return signedIn(c, uid) && RustendoAccount.granted(OnlineStore.read(c, ID, uid), scope);
    }

    @Override public boolean supportsIncrementalConsent() { return true; }

    @Override public List<String> missingScopes(Context c, String uid) {
        if (!signedIn(c, uid)) return Collections.emptyList();
        return RustendoAccount.missingScopes(OnlineStore.read(c, ID, uid));
    }

    @Override public boolean permissionNoticeDismissed(Context c, String uid, List<String> missing) {
        return OnlineStore.permissionNoticeDismissed(c, ID, uid, missing);
    }

    @Override public void dismissPermissionNotice(Context c, String uid, List<String> missing) {
        OnlineStore.dismissPermissionNotice(c, ID, uid, missing);
    }

    /** Refreshes active granted scopes from {@code GET /api/me} in the background (throttled per user). */
    void syncScopesAsync(Context c, String uid, Runnable onChanged) {
        if (!enabled() || !signedIn(c, uid)) return;
        long now = System.currentTimeMillis();
        Long prev = LAST_SCOPES_SYNC.get(uid);
        if (prev != null && now - prev < SCOPES_SYNC_TTL_MS) return;
        LAST_SCOPES_SYNC.put(uid, now);
        Context app = c.getApplicationContext();
        List<String> before = missingScopes(app, uid);
        new Thread(() -> {
            try {
                core(app).fetchProfile(uid);
                List<String> after = missingScopes(app, uid);
                if (!after.equals(before) && onChanged != null) UI.post(onChanged);
            } catch (RuntimeException e) {
                Log.w(TAG, "rustendo scope sync: " + e.getClass().getSimpleName());
            }
        }, "rustendo-scope-sync").start();
    }

    @Override public OnlineStatus status(Context c, String uid, String titleId) {
        long now = System.currentTimeMillis();
        Map<String, Object> r = OnlineStore.read(c, ID, uid);
        Map<String, Object> g = RustendoAccount.game(r);
        long left = g == null ? 0 : Math.max(0, NextendoJson.num(g, RustendoAccount.UNTIL, 0) - now);
        RustendoCatalog.Catalog cat = catalog(c);
        OnlineStatus.Game catGame = cat == null ? null : cat.game(titleId);
        return OnlineStatus.decideForProvider(ID, configured(c), RustendoAccount.refreshToken(r) != null,
                Nextendo.onlinePlay(titleId), false, cat != null, catGame,
                OnlineStore.installed(c, titleId), left, MIN_TOKEN_MS, RustendoAccount.refusal(r, now), Nextendo.latestVersion(titleId));
    }

    @Override public int catalogGameCount(Context c) {
        java.util.Set<String> ids = new java.util.LinkedHashSet<>(OnlineProviders.feedTitleIds(c, this));
        RustendoCatalog.Catalog cat = catalog(c);
        if (cat != null) ids.addAll(cat.supportedTitleIds());
        return ids.size();
    }

    private static RustendoCatalog.Catalog catalog(Context c) {
        File f = OnlineStore.plain(c, ID, RustendoCatalog.CATALOG_FILE);
        return f == null ? null : RustendoCatalog.read(f, System.currentTimeMillis());
    }

    private static boolean catalogDue(Context app, long now) {
        RustendoCatalog.Catalog cur = RustendoCatalog.read(OnlineStore.plain(app, ID, RustendoCatalog.CATALOG_FILE), now);
        return cur == null || cur.due(now);
    }

    private static void refreshCatalog(Context app, RustendoAccount acct) {
        if (!CATALOG_BUSY.compareAndSet(false, true)) return;
        try {
            long now = System.currentTimeMillis();
            File catFile = OnlineStore.plain(app, ID, RustendoCatalog.CATALOG_FILE);
            File jwksFile = OnlineStore.plain(app, ID, RustendoCatalog.JWKS_FILE);
            RustendoCatalog.Catalog kept = catFile == null ? null : RustendoCatalog.read(catFile, now);
            long keptGen = kept == null ? 0 : kept.generatedAt;
            String rawJwks = RustendoCatalog.readJwks(jwksFile);
            Map<String, java.security.interfaces.RSAPublicKey> cachedKeys =
                    rawJwks == null ? Collections.emptyMap() : RustendoCatalog.parseJwks(NextendoJson.object(rawJwks));
            RustendoCatalog.Catalog fresh = acct.fetchCatalog(cachedKeys, keptGen, json -> {
                try { RustendoCatalog.writeJwks(jwksFile, json); }
                catch (IOException e) { Log.w(TAG, "rustendo jwks not cached: " + e.getClass().getSimpleName()); }
            });
            if (fresh != null) {
                try { RustendoCatalog.write(catFile, fresh); }
                catch (IOException e) { Log.w(TAG, "rustendo catalog not cached: " + e.getClass().getSimpleName()); }
            }
        } finally {
            CATALOG_BUSY.set(false);
        }
    }

    @Override public boolean busy() { return BUSY.get(); }

    @Override public void prepare(Context c, String uid, String titleId, Consumer<OnlineStatus> done) {
        Context app = c.getApplicationContext();
        long now = System.currentTimeMillis();
        Map<String, Object> r = OnlineStore.read(app, ID, uid);
        Map<String, Object> g = RustendoAccount.game(r);
        boolean signed = RustendoAccount.refreshToken(r) != null;
        boolean tokenDue = signed && (g == null || NextendoJson.num(g, RustendoAccount.UNTIL, 0) - now < RENEW_BELOW_MS);
        boolean idDue = signed && (RustendoAccount.idToken(r, now) == null || NextendoJson.num(r, RustendoAccount.ID_UNTIL, 0) - now < ID_RENEW_BELOW_MS);
        boolean recheck = signed && !tokenDue && RustendoAccount.recheck(r, now);
        boolean netDue = enabled() && netConfigDue(app, titleId, now);
        boolean catDue = enabled() && catalogDue(app, now);
        RustendoAccount a = core(app);
        if (!enabled() || !Nextendo.launcherProcess(app) || (!tokenDue && !idDue && !recheck && !netDue && !catDue)
                || a.api.waiting() || !BUSY.compareAndSet(false, true)) {
            OnlineStatus s = status(app, uid, titleId);
            UI.post(() -> done.accept(s));
            return;
        }
        new Thread(() -> {
            try {
                if (tokenDue) a.gameToken(uid);   // first: a start waits for it, and each call below may take its whole timeout
                if (netDue) refreshNetConfig(app, a, uid, titleId);
                if (catDue) refreshCatalog(app, a);
                if (idDue) a.fetchIdToken(uid);
                if (tokenDue || idDue || recheck) a.checkOnline(uid);
            } catch (RuntimeException e) {
                Log.w(TAG, "rustendo renew: " + e.getClass().getSimpleName());
            } finally {
                BUSY.set(false);
            }
            OnlineStatus s = status(app, uid, titleId);
            UI.post(() -> done.accept(s));
        }, "rustendo-renew").start();
    }

    @Override public List<String> envLines(Context c, String uid, String titleId) {
        List<String> out = new ArrayList<>();
        OnlineStatus s = status(c, uid, titleId);
        if (!s.available()) return out;
        Map<String, Object> rec = OnlineStore.read(c, ID, uid);
        Map<String, Object> g = RustendoAccount.game(rec);
        if (g == null) return out;
        String tok = NextendoJson.str(g, RustendoAccount.NEX_TOKEN, 2048);
        long pid = NextendoJson.num(g, RustendoAccount.PID, 0);
        if (!RustendoAccount.validNexToken(tok) || pid <= 0) return out;
        out.add(OnlineEnv.ONLINE + "=1");
        out.add(OnlineEnv.PROVIDER + "=" + ID);
        out.add(OnlineEnv.PID + "=" + pid);
        out.add(OnlineEnv.TOKEN + "=" + tok);
        OnlineBeat.given = tok;
        String idTok = RustendoAccount.idToken(rec, System.currentTimeMillis());
        if (idTok != null) {
            out.add(OnlineEnv.ID_TOKEN + "=" + idTok);
            OnlineBeat.givenIdToken = idTok;
        } else {
            OnlineBeat.givenIdToken = null;
        }
        String cc = country(c, uid);
        if (cc != null) out.add(OnlineEnv.COUNTRY + "=" + cc);
        addNetConfigLines(c, titleId, out);
        return out;
    }

    // ---- Dynamic network config & TLS pins cache ----

    private static String netCfgFileName(String titleId) {
        String slug = OnlinePlayRow.parse(Nextendo.onlinePlay(titleId)).slugFor(ID);
        return slug == null ? NET_CFG_FILE : "network-config-" + slug + ".json";
    }

    private static boolean netConfigDue(Context app, String titleId, long now) {
        File f = OnlineStore.plain(app, ID, netCfgFileName(titleId));
        if (f == null || !f.isFile()) return true;
        return now - f.lastModified() > NET_CFG_TTL_MS;
    }

    private static void refreshNetConfig(Context app, RustendoAccount acct, String uid, String titleId) {
        String slug = OnlinePlayRow.parse(Nextendo.onlinePlay(titleId)).slugFor(ID);
        RustendoAccount.NetConfig nc = acct.fetchNetConfig(uid, slug);
        if (nc != null) {
            Map<String, Object> saved = new LinkedHashMap<>();
            if (nc.serverHost != null) saved.put("server_host", nc.serverHost);
            if (nc.natHost != null) saved.put("nat_host", nc.natHost);
            saved.put("fetched_at", System.currentTimeMillis());
            try {
                OnlineStore.writePlain(OnlineStore.plain(app, ID, netCfgFileName(titleId)), NextendoJson.write(saved));
                if (nc.caPem != null) {
                    OnlineStore.writePlain(OnlineStore.plain(app, ID, CA_FILE), nc.caPem);
                }
            } catch (IOException e) {
                Log.w(TAG, "rustendo net config not cached: " + e.getClass().getSimpleName());
            }
        }
        String pins = acct.fetchTlsPins();
        if (pins != null && !pins.isEmpty()) {
            try {
                OnlineStore.writePlain(OnlineStore.plain(app, ID, PINS_FILE), pins);
            } catch (IOException e) {
                Log.w(TAG, "rustendo tls pins not cached: " + e.getClass().getSimpleName());
            }
        }
    }

    private static void addNetConfigLines(Context c, String titleId, List<String> out) {
        File cfgFile = OnlineStore.plain(c, ID, netCfgFileName(titleId));
        if (cfgFile == null || !cfgFile.isFile()) cfgFile = OnlineStore.plain(c, ID, NET_CFG_FILE);
        String raw = OnlineStore.readPlain(cfgFile, 16_384);
        if (raw != null) {
            Map<String, Object> j = NextendoJson.object(raw);
            String server = NextendoJson.str(j, "server_host", 128);
            String nat = NextendoJson.str(j, "nat_host", 128);
            if (RustendoAccount.validHostOrIp(server)) out.add(OnlineEnv.SERVER + "=" + server);
            if (RustendoAccount.validHostOrIp(nat)) out.add(OnlineEnv.NAT + "=" + nat);
        }
        File caFile = OnlineStore.plain(c, ID, CA_FILE);
        if (caFile != null && caFile.isFile() && caFile.length() > 64) {
            out.add(OnlineEnv.CA_FILE + "=" + caFile.getAbsolutePath());
        }
        String pins = OnlineStore.readPlain(OnlineStore.plain(c, ID, PINS_FILE), 8192);
        if (pins != null && !pins.trim().isEmpty()) {
            out.add(OnlineEnv.PIN + "=" + pins.trim());
        }
    }

    // ---- OAuth browser sign-in & sign-out ----

    @Override public void signIn(Activity a, String uid, Consumer<String> done) {
        if (!configured(a)) { done.accept(Nextendo.NO_APPLICATION); return; }
        if (!Nextendo.user(uid) || !Nextendo.launcherProcess(a)) { done.accept(Nextendo.MISMATCH); return; }
        if (!BUSY.compareAndSet(false, true)) { done.accept(Nextendo.BUSY); return; }
        Context app = a.getApplicationContext();
        new Thread(() -> {
            String why;
            try { why = runSignIn(a, app, uid); }
            catch (IOException | RuntimeException e) { why = Nextendo.NETWORK; Log.w(TAG, "rustendo sign-in: " + e.getClass().getSimpleName()); }
            finally { BUSY.set(false); signing = null; }
            String answer = why;
            UI.post(() -> done.accept(answer));
        }, "rustendo-signin").start();
    }

    @Override public boolean waitingForBrowser() { return signing != null; }

    @Override public void cancelSignIn() {
        NextendoSignIn s = signing;
        if (s != null) s.cancel();
    }

    @Override public void signOut(Context c, String uid, Runnable done) {
        if (!Nextendo.user(uid)) { if (done != null) done.run(); return; }
        OnlineArea.forget(uid);
        Context app = c.getApplicationContext();
        new Thread(() -> {
            RustendoAccount a = core(app);
            String refresh = null;
            boolean cleared = false;
            try { refresh = a.signOut(uid); cleared = true; }
            catch (IOException e) { Log.w(TAG, "rustendo sign-out: " + e.getClass().getSimpleName()); }
            if (cleared) {
                choices(app).edit().remove(SHOW_PLAYING_KEY + uid).commit();
                OnlineStore.clearPermissionNoticeDismissed(app, ID, uid);
                LAST_SCOPES_SYNC.remove(uid);
            }
            if (done != null) UI.post(done);
            try { a.notRefreshing(uid, () -> OnlineStore.dropLock(app, ID, uid)); }
            catch (IOException | RuntimeException e) { Log.w(TAG, "rustendo lock: " + e.getClass().getSimpleName()); }
            if (refresh != null) a.revoke(refresh);
        }, "rustendo-signout").start();
    }

    private String runSignIn(Activity a, Context app, String uid) throws IOException {
        RustendoAccount acct = core(app);
        if (acct.api.waiting()) return Nextendo.WAIT;
        String base = baseUrl(app);
        String cid = effectiveClientId(app);
        long started = acct.signInGen(uid);
        try (NextendoSignIn si = new NextendoSignIn(new SecureRandom())) {
            signing = si;
            Uri page = Uri.parse(si.page(base, RustendoAccount.AUTHORIZE_PATH, cid, RustendoAccount.DEFAULT_SCOPES));
            UI.post(() -> {
                try { a.startActivity(Nextendo.browser(page)); }
                catch (RuntimeException e) { Log.w(TAG, "no browser: " + e.getClass().getSimpleName()); si.cancel(); }
            });
            NextendoSignIn.Result answer = si.await(BROWSER_MS, ok -> callbackPage(ok, app.getPackageName()));
            signing = null;
            if (answer.code == null) return answer.why;
            toFront(a);
            NextendoAccount.Answer t = exchangeInFront(acct, uid, started, answer.code, si.redirect, si.verifier);
            if (t.outcome == NextendoAccount.Outcome.SIGNED_OUT) return NextendoSignIn.CANCELLED;
            if (!t.ok()) {
                return t.outcome == NextendoAccount.Outcome.WAITING ? Nextendo.WAIT
                        : t.outcome == NextendoAccount.Outcome.NETWORK || t.outcome == NextendoAccount.Outcome.UNAVAILABLE ? Nextendo.NETWORK : Nextendo.NO_TOKENS;
            }
        }
        acct.fetchProfile(uid);
        NextendoAccount.Answer g = acct.gameToken(uid);
        acct.fetchIdToken(uid);
        acct.checkOnline(uid);
        refreshNetConfig(app, acct, uid, null);
        refreshCatalog(app, acct);
        OnlineStatus.Reason r = refused(app, uid);
        if (r != null) return Nextendo.NO_GAME_TOKEN + ":" + r.name();
        return g.ok() ? null : Nextendo.NO_GAME_TOKEN + ":" + g.outcome.name();
    }

    private static String callbackPage(boolean ok, String pkg) {
        String back = "intent://back#Intent;scheme=" + pkg + ";package=" + pkg + ";end";
        return "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">"
                + "<title>Peanuts</title><style>html,body{height:100%;margin:0}body{display:flex;align-items:center;justify-content:center;"
                + "background:#14110d;color:#f4eedf;font:16px/1.5 system-ui,sans-serif}div{max-width:26em;padding:2em;text-align:center}"
                + "h1{font-size:1.5em;margin:0 0 .4em}p{color:#c9bfa6;margin:0 0 1.6em}a{display:inline-block;padding:.8em 1.8em;border-radius:2em;"
                + "background:#ffd43b;color:#3b2611;font-weight:700;text-decoration:none}</style></head><body><div>"
                + (ok ? "<h1>Signed in to Rustendo</h1><p>Peanuts finishes the sign-in now. You can go back.</p>"
                      : "<h1>The sign-in didn't finish</h1><p>Nothing changed. Go back to Peanuts to try again.</p>")
                + "<a href=\"" + back + "\">Back to Peanuts</a></div></body></html>";
    }

    private static void toFront(Activity a) {
        UI.post(() -> {
            try { a.startActivity(new Intent(a, a.getClass()).addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)); }
            catch (RuntimeException e) { Log.w(TAG, "back to app: " + e.getClass().getSimpleName()); }
        });
    }

    private static boolean inFront() {
        ActivityManager.RunningAppProcessInfo i = new ActivityManager.RunningAppProcessInfo();
        ActivityManager.getMyMemoryState(i);
        return i.importance <= ActivityManager.RunningAppProcessInfo.IMPORTANCE_FOREGROUND;
    }

    /**
     * Incremental OAuth consent upgrade: re-opens {@code /oauth/authorize} with the full desired scope list.
     * Denying or cancelling keeps the existing session untouched; on success, tokens are overwritten without calling
     * {@code /oauth/revoke}.
     */
    @Override public void upgradePermissions(Activity a, String uid, Consumer<String> done) {
        if (!configured(a)) { done.accept(Nextendo.NO_APPLICATION); return; }
        if (!Nextendo.user(uid) || !Nextendo.launcherProcess(a) || !signedIn(a, uid)) { done.accept(Nextendo.MISMATCH); return; }
        if (!BUSY.compareAndSet(false, true)) { done.accept(Nextendo.BUSY); return; }
        Context app = a.getApplicationContext();
        new Thread(() -> {
            String why;
            try { why = runUpgrade(a, app, uid); }
            catch (IOException | RuntimeException e) { why = Nextendo.NETWORK; Log.w(TAG, "rustendo upgrade: " + e.getClass().getSimpleName()); }
            finally { BUSY.set(false); signing = null; }
            String answer = why;
            UI.post(() -> done.accept(answer));
        }, "rustendo-upgrade").start();
    }

    private String runUpgrade(Activity a, Context app, String uid) throws IOException {
        RustendoAccount acct = core(app);
        if (acct.api.waiting()) return Nextendo.WAIT;
        String base = baseUrl(app);
        String cid = effectiveClientId(app);
        long started = acct.signInGen(uid);
        long prevPid = pid(app, uid);
        try (NextendoSignIn si = new NextendoSignIn(new SecureRandom())) {
            signing = si;
            Uri page = Uri.parse(si.page(base, RustendoAccount.AUTHORIZE_PATH, cid, RustendoAccount.DEFAULT_SCOPES));
            UI.post(() -> {
                try { a.startActivity(Nextendo.browser(page)); }
                catch (RuntimeException e) { Log.w(TAG, "no browser: " + e.getClass().getSimpleName()); si.cancel(); }
            });
            NextendoSignIn.Result answer = si.await(BROWSER_MS, ok -> callbackPage(ok, app.getPackageName()));
            signing = null;
            if (answer.code == null) return answer.why;
            toFront(a);
            NextendoAccount.Answer t = exchangeInFront(acct, uid, started, answer.code, si.redirect, si.verifier, true);
            if (t.outcome == NextendoAccount.Outcome.SIGNED_OUT) return NextendoSignIn.CANCELLED;
            if (!t.ok()) {
                return t.outcome == NextendoAccount.Outcome.WAITING ? Nextendo.WAIT
                        : t.outcome == NextendoAccount.Outcome.NETWORK || t.outcome == NextendoAccount.Outcome.UNAVAILABLE ? Nextendo.NETWORK : Nextendo.NO_TOKENS;
            }
        }
        OnlineStore.clearPermissionNoticeDismissed(app, ID, uid);
        LAST_SCOPES_SYNC.put(uid, System.currentTimeMillis());
        acct.fetchProfile(uid);
        long newPid = pid(app, uid);
        if (prevPid > 0 && newPid > 0 && newPid != prevPid) {
            acct.dropGame(uid);
            acct.dropIdToken(uid);
            if (granted(app, uid, RustendoAccount.SCOPE_GAME)) {
                acct.gameToken(uid);
                acct.fetchIdToken(uid);
                acct.checkOnline(uid);
            }
        } else if (RustendoAccount.game(OnlineStore.read(app, ID, uid)) == null && granted(app, uid, RustendoAccount.SCOPE_GAME)) {
            acct.gameToken(uid);
            acct.fetchIdToken(uid);
            acct.checkOnline(uid);
        }
        return null;
    }

    private static NextendoAccount.Answer exchangeInFront(RustendoAccount acct, String uid, long started, String code, String redirect, String verifier) {
        return exchangeInFront(acct, uid, started, code, redirect, verifier, false);
    }

    private static NextendoAccount.Answer exchangeInFront(RustendoAccount acct, String uid, long started, String code, String redirect, String verifier, boolean upgrade) {
        long front = System.currentTimeMillis() + FRONT_MS;
        while (!inFront() && System.currentTimeMillis() < front) pause(250);
        long retry = System.currentTimeMillis() + NETWORK_RETRY_MS;
        while (true) {
            NextendoAccount.Answer t = acct.exchange(uid, started, code, redirect, verifier, RustendoAccount.DEFAULT_SCOPES, upgrade);
            if (t.outcome != NextendoAccount.Outcome.NETWORK || System.currentTimeMillis() > retry) return t;
            pause(500);
        }
    }

    private static void pause(long ms) {
        try { Thread.sleep(ms); } catch (InterruptedException e) { Thread.currentThread().interrupt(); }
    }

    // ---- Social, profile, and session ----

    @Override public NextendoAccount.Answer friendsLists(Context c, String uid) { return core(c).friendsLists(uid); }
    @Override public NextendoAccount.Answer friendsBlocked(Context c, String uid) { return core(c).friendsBlocked(uid); }
    @Override public NextendoAccount.Answer friendsRecent(Context c, String uid) { return core(c).friendsRecent(uid); }
    @Override public NextendoAccount.Answer friendsSend(Context c, String uid, String code, Confirmed confirm) { return core(c).friendSend(uid, code, confirm); }
    @Override public NextendoAccount.Answer friendsAct(Context c, String uid, String action, long pid, Confirmed confirm) { return core(c).friendAct(uid, action, pid, confirm); }
    @Override public NextendoAccount.Answer friendsFavorite(Context c, String uid, long pid, boolean on, Confirmed confirm) { return NextendoFriends.refused(); }
    @Override public NextendoAccount.Answer playHistory(Context c, String uid) { return core(c).playHistory(uid); }
    @Override public NextendoAccount.Answer profileCountry(Context c, String uid, String cc, Confirmed confirm) { return core(c).setCountry(uid, cc, confirm); }

    @Override public OnlineLiveCounts liveCounts(Context c, String uid) {
        if (!enabled()) return OnlineLiveCounts.EMPTY;
        boolean authedFriends = signedIn(c, uid) && granted(c, uid, RustendoAccount.SCOPE_FRIENDS);
        String key = baseUrl(c) + "|" + (authedFriends ? uid : "_public");
        long now = System.currentTimeMillis();
        CachedLive cached = LIVE_CACHE.get(key);
        if (cached != null && now - cached.at < LIVE_COUNTS_TTL_MS) return cached.counts;
        RustendoAccount acct = core(c);
        OnlineLiveCounts got = authedFriends ? acct.fetchLiveCounts(uid) : OnlineLiveCounts.EMPTY;
        if (got == null || (got.totalOnline == 0 && got.byTitle.isEmpty())) {
            got = acct.fetchPublicLiveCounts();
        }
        LIVE_CACHE.put(key, new CachedLive(now, got));
        return got;
    }

    @Override public OnlineLobby myLobby(Context c, String uid) {
        if (!enabled() || !signedIn(c, uid)) return OnlineLobby.NONE;
        return core(c).fetchMyLobby(uid);
    }

    /** Refreshes the verified catalog on the caller's background thread when it is missing or due. */
    void refreshCatalogIfDue(Context c) {
        Context app = c.getApplicationContext();
        if (!enabled() || !Nextendo.launcherProcess(app)) return;
        if (catalogDue(app, System.currentTimeMillis())) refreshCatalog(app, core(app));
    }

    @Override public BeatResult beat(Context c, String uid, String titleId, String givenToken, String givenIdToken) {
        return beat(c, uid, titleId, givenToken, givenIdToken, null, null);
    }

    @Override public BeatResult beat(Context c, String uid, String titleId, String givenToken, String givenIdToken,
                                     String presenceDesc, String presenceAppFieldB64) {
        BeatResult r = core(c).beat(uid, titleId, givenToken, givenIdToken, showPlaying(c, uid), presenceDesc, presenceAppFieldB64);
        String friendsSpec = null;
        long now = System.currentTimeMillis();
        Long prevSync = LAST_FRIENDS_SYNC.get(uid);
        boolean friendsDue = prevSync == null || now - prevSync >= FRIENDS_POLL_MS;
        if (r.outcome == NextendoAccount.Outcome.OK && friendsDue && granted(c, uid, RustendoAccount.SCOPE_FRIENDS)) {
            LAST_FRIENDS_SYNC.put(uid, now);
            try {
                NextendoAccount.Answer ans = friendsLists(c, uid);
                if (ans != null && ans.ok() && ans.reply != null && ans.reply.json != null) {
                    NextendoFriends.Lists lists = NextendoFriends.lists(ans.reply.json);
                    friendsSpec = NextendoFriends.toHostSpec(lists.friends);
                }
            } catch (RuntimeException e) {
                Log.w(TAG, "rustendo friends sync: " + e.getClass().getSimpleName());
            }
        }
        return friendsSpec == null ? r : new BeatResult(r.outcome, r.renewedToken, r.renewedIdToken, friendsSpec);
    }

    @Override public NextendoAccount.Outcome endSession(Context c, String uid) {
        return core(c).endPresence(uid);
    }

    // ---- Public cloud save bridge for dev.peanuts.cloud.RustendoCloudBackend ----

    public static final class CloudEntryData {
        public final String titleId;
        public final long sizeBytes;
        public final long modifiedEpochSec;
        public final String info;
        CloudEntryData(String titleId, long sizeBytes, long modifiedEpochSec, String info) {
            this.titleId = titleId;
            this.sizeBytes = sizeBytes;
            this.modifiedEpochSec = modifiedEpochSec;
            this.info = info;
        }
    }

    public static final class CloudResult<T> {
        public final boolean ok;
        public final T value;
        public final String outcome;
        public final int httpCode;
        public final String requiredScope;
        CloudResult(boolean ok, T value, String outcome, int httpCode) {
            this(ok, value, outcome, httpCode, null);
        }
        CloudResult(boolean ok, T value, String outcome, int httpCode, String requiredScope) {
            this.requiredScope = requiredScope;
            this.ok = ok;
            this.value = value;
            this.outcome = outcome;
            this.httpCode = httpCode;
        }
    }

    public static boolean cloudConfigured(Context c, String uid) {
        return INSTANCE.enabled() && INSTANCE.signedIn(c, uid) && INSTANCE.granted(c, uid, RustendoAccount.SCOPE_SAVES);
    }

    public static boolean cloudNeedsPermission(Context c, String uid) {
        return INSTANCE.enabled() && INSTANCE.signedIn(c, uid) && !INSTANCE.granted(c, uid, RustendoAccount.SCOPE_SAVES);
    }

    public static void upgradePermissionsFromCloud(Activity a, String uid, Runnable onUpdated) {
        OnlineAccount.upgradePermissions(a, INSTANCE, uid, onUpdated);
    }

    public static boolean cloudSignedIn(Context c, String uid) {
        return INSTANCE.enabled() && INSTANCE.signedIn(c, uid);
    }

    public static String cloudSubtitle(Context c, String uid) {
        if (!INSTANCE.enabled()) return "Disabled";
        if (!INSTANCE.signedIn(c, uid)) return "Sign in under Users";
        if (!INSTANCE.granted(c, uid, RustendoAccount.SCOPE_SAVES)) return OnlineText.CLOUD_SAVES_NEEDS_PERMISSION;
        String u = INSTANCE.username(c, uid);
        return u == null || u.isEmpty() ? INSTANCE.hostLabel(c) : u + " on " + INSTANCE.hostLabel(c);
    }

    public static CloudResult<List<CloudEntryData>> cloudList(Context c, String uid) {
        NextendoAccount.Answer a = INSTANCE.core(c).listSaves(uid);
        if (!a.ok()) return new CloudResult<>(false, null, a.outcome.name(), a.code(), a.requiredScope);
        List<RustendoAccount.SaveMeta> saves = RustendoAccount.parseSavesList(a.reply == null ? null : a.reply.json);
        if (saves == null) return new CloudResult<>(false, null, "invalid_listing", a.code());
        List<CloudEntryData> out = new ArrayList<>();
        for (RustendoAccount.SaveMeta m : saves) {
            out.add(new CloudEntryData(m.titleId, m.sizeBytes, m.modifiedEpochSec, m.info));
        }
        return new CloudResult<>(true, out, a.outcome.name(), a.code(), a.requiredScope);
    }

    public static CloudResult<Void> cloudDownload(Context c, String uid, String titleId, java.io.File target) {
        RustendoAccount.BinaryResult r = INSTANCE.core(c).downloadSave(uid, titleId, target);
        return new CloudResult<>(r.ok(), null, r.outcome.name(), r.httpCode, r.requiredScope);
    }

    public static CloudResult<Void> cloudUpload(Context c, String uid, String titleId, java.io.File archive, String infoHeader) {
        if (archive == null || archive.length() == 0 || archive.length() > RustendoAccount.MAX_SAVE_BYTES) {
            return new CloudResult<>(false, null, NextendoAccount.Outcome.REFUSED.name(), 400);
        }
        RustendoAccount.BinaryResult r = INSTANCE.core(c).uploadSaveResult(uid, titleId, archive, infoHeader);
        return new CloudResult<>(r.outcome == NextendoAccount.Outcome.OK, null, r.outcome.name(), r.httpCode, r.requiredScope);
    }

    public static CloudResult<Void> cloudDelete(Context c, String uid, String titleId) {
        RustendoAccount.BinaryResult r = INSTANCE.core(c).deleteSaveResult(uid, titleId);
        return new CloudResult<>(r.outcome == NextendoAccount.Outcome.OK, null, r.outcome.name(), r.httpCode, r.requiredScope);
    }
}
