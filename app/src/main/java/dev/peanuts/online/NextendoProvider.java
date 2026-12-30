package dev.peanuts.online;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.database.Cursor;
import android.net.ConnectivityManager;
import android.net.NetworkCapabilities;
import android.net.Uri;
import android.os.Binder;
import android.os.Bundle;
import android.os.Process;

/**
 * The launcher's process answers the game's process here (not exported: only this app's own processes reach it): a running online game's beats
 * (OnlineBeat) are made where the account lives, so every refresh of a sign-in stays in one process and two processes never spend the same refresh token.
 * call("beat", title ID, {uid, given}) and call("end", title ID, {uid}), answered at once ("OK"): the game's process ends right after it, so the offline goes
 * from a thread of this process; the answer's "outcome" is NextendoAccount.Outcome's name, a beat's "nx2" the
 * kept game token when it is not the one the running host was given. call("renew", title ID, {uid, provider, wait}): a start's own renewal, answered when it is done. call("token", scope, {uid, rejected}): an access token for another part of Peanuts (Nextendo.accessToken), "token".
 */
public final class NextendoProvider extends ContentProvider {
    static final String BEAT = "beat", END = "end", TOKEN = "token", RENEW = "renew", WAIT = "wait", LOBBY = "lobby", UID = "uid", PROVIDER = "provider",
            OUTCOME = "outcome", NX2 = "nx2", ID_TOKEN = "id_token", REJECTED = "rejected", GIVEN = "given", GIVEN_ID = "given_id",
            PRESENCE_DESC = "presence_desc", PRESENCE_APP_FIELD = "presence_app_field", FRIENDS_SPEC = "friends_spec",
            LOBBY_JSON = "lobby_json";

    /** Queries the launcher process for the user's current lobby without touching refresh tokens in {@code :game}. */
    public static OnlineLobby fetchLobby(android.content.Context c, String uid, String providerId) {
        if (c == null || !Nextendo.user(uid)) return OnlineLobby.NONE;
        Bundle extras = new Bundle();
        extras.putString(UID, uid);
        if (providerId != null && !providerId.isEmpty()) extras.putString(PROVIDER, providerId);
        try {
            Bundle b = c.getApplicationContext().getContentResolver().call(uri(c), LOBBY, "", extras);
            return b == null ? OnlineLobby.NONE : OnlineLobby.fromWireJson(b.getString(LOBBY_JSON));
        } catch (RuntimeException e) {
            android.util.Log.w("peanuts-online", "lobby: " + e.getClass().getSimpleName());
            return OnlineLobby.NONE;
        }
    }

    /** Its address for this app */
    static Uri uri(android.content.Context c) { return Uri.parse("content://" + c.getPackageName() + ".nextendo"); }

    @Override public boolean onCreate() { return true; }

    @Override public Bundle call(String method, String arg, Bundle extras) {
        if (Binder.getCallingUid() != Process.myUid()) return null;   // this app's own processes only
        try { return answer(method, arg, extras); }
        catch (RuntimeException e) { android.util.Log.w("peanuts-online", "provider " + method + ": " + e.getClass().getSimpleName()); return null; }   // never its message: Android would log it with the call
    }

    private Bundle answer(String method, String arg, Bundle extras) {
        String uid = extras == null ? null : extras.getString(UID);
        if (!Nextendo.user(uid) || getContext() == null) return null;
        String providerId = extras.getString(PROVIDER, NextendoAdapter.ID);
        OnlineProvider provider = OnlineProviders.byId(providerId);
        if (provider != null && (RENEW.equals(method) || !NextendoAdapter.ID.equals(provider.id()))) {
            return answerProvider(provider, method, arg, uid, extras);
        }
        NextendoAccount a = Nextendo.core(getContext());
        Bundle b = new Bundle();
        if (BEAT.equals(method)) {
            NextendoSession.Beat beat = NextendoSession.beat(a, uid, arg, extras.getString(GIVEN), Nextendo.showPlaying(getContext(), uid));
            b.putString(OUTCOME, beat.outcome.name());
            if (beat.renewed != null) b.putString(NX2, beat.renewed);
        } else if (END.equals(method)) {
            new Thread(() -> {
                NextendoAccount.Outcome o = NextendoSession.end(a, uid);   // after a beat still under way (NextendoSession's lock): offline is the last word
                if (o != NextendoAccount.Outcome.OK) android.util.Log.i("peanuts-online", "end: " + o);
            }, "nextendo-end").start();
            b.putString(OUTCOME, NextendoAccount.Outcome.OK.name());
        } else if (TOKEN.equals(method)) b.putString(TOKEN, Nextendo.accessTokenHere(getContext(), uid, arg, extras.getString(REJECTED)));
        else return null;
        return b;
    }

    /** How long a start waits: hardly at all without working internet or while the service does not answer (the renewal still goes on for the next start) */
    private long waitFor(OnlineProvider provider, long ms) {
        ConnectivityManager cm = getContext().getSystemService(ConnectivityManager.class);
        NetworkCapabilities n = cm == null ? null : cm.getNetworkCapabilities(cm.getActiveNetwork());
        boolean internet = n != null && n.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED);
        return internet && provider.reach(getContext()) == NextendoText.Reach.OK ? ms : Math.min(ms, 1_000);
    }

    private Bundle answerProvider(OnlineProvider provider, String method, String arg, String uid, Bundle extras) {
        Bundle b = new Bundle();
        if (BEAT.equals(method)) {
            OnlineProvider.BeatResult beat = provider.beat(getContext(), uid, arg, extras.getString(GIVEN), extras.getString(GIVEN_ID),
                    extras.getString(PRESENCE_DESC), extras.getString(PRESENCE_APP_FIELD));
            b.putString(OUTCOME, beat.outcome.name());
            if (beat.renewedToken != null) b.putString(NX2, beat.renewedToken);
            if (beat.renewedIdToken != null) b.putString(ID_TOKEN, beat.renewedIdToken);
            if (beat.friendsSpec != null) b.putString(FRIENDS_SPEC, beat.friendsSpec);
        } else if (END.equals(method)) {
            new Thread(() -> {
                NextendoAccount.Outcome o = provider.endSession(getContext(), uid);
                if (o != NextendoAccount.Outcome.OK) android.util.Log.i("peanuts-online", "end: " + o);
            }, "online-end").start();
            b.putString(OUTCOME, NextendoAccount.Outcome.OK.name());
        } else if (RENEW.equals(method)) {   // on the caller's binder thread: the start waits for it (PlayMode.hold)
            boolean ok = RenewWait.run(provider::busy, done -> provider.prepare(getContext(), uid, arg, s -> done.run()), waitFor(provider, extras.getLong(WAIT, 0)));
            b.putString(OUTCOME, ok ? NextendoAccount.Outcome.OK.name() : "still renewing");
        } else if (LOBBY.equals(method)) {
            OnlineLobby lobby = provider.has(OnlineCapability.CURRENT_LOBBY)
                    ? provider.myLobby(getContext(), uid) : OnlineLobby.NONE;
            if (lobby == null) lobby = OnlineLobby.NONE;
            b.putString(OUTCOME, NextendoAccount.Outcome.OK.name());
            b.putString(LOBBY_JSON, lobby.toWireJson());
        } else {
            return null;
        }
        return b;
    }

    @Override public Cursor query(Uri uri, String[] projection, String selection, String[] args, String sort) { return null; }
    @Override public String getType(Uri uri) { return null; }
    @Override public Uri insert(Uri uri, ContentValues values) { return null; }
    @Override public int delete(Uri uri, String selection, String[] args) { return 0; }
    @Override public int update(Uri uri, ContentValues values, String selection, String[] args) { return 0; }
}
