package dev.peanuts.online;

import android.app.Activity;
import android.content.Context;

import java.util.Collections;
import java.util.EnumSet;
import java.util.List;
import java.util.Set;
import java.util.function.Consumer;

/**
 * Thin {@link OnlineProvider} adapter around the parked {@link Nextendo} implementation.
 * While {@code -PnxNextendo} is off (the default), {@link #enabled()} returns {@code false}, no requests go to
 * {@code nextendo.network}, and stored {@code files/nextendo/} records stay untouched.
 */
public final class NextendoAdapter implements OnlineProvider {
    public static final String ID = "nextendo";
    public static final String DISPLAY = "Nextendo";
    public static final NextendoAdapter INSTANCE = new NextendoAdapter();

    private static final Set<OnlineCapability> CAPS = Collections.unmodifiableSet(EnumSet.of(
            OnlineCapability.OAUTH_SIGN_IN,
            OnlineCapability.FRIENDS,
            OnlineCapability.FAVORITE_FRIENDS,
            OnlineCapability.BLOCK_LIST,
            OnlineCapability.RECENT_PLAYERS,
            OnlineCapability.PLAY_HISTORY,
            OnlineCapability.PRESENCE,
            OnlineCapability.COUNTRY_FLAG,
            OnlineCapability.LIVE_COUNTS,
            OnlineCapability.SIGNED_CATALOG
    ));

    private NextendoAdapter() {}

    @Override public String id() { return ID; }
    @Override public String displayName() { return DISPLAY; }
    @Override public String defaultBaseUrl() { return Nextendo.BASE; }
    @Override public String baseUrl(Context c) { return Nextendo.BASE; }
    @Override public String hostLabel(Context c) { return "nextendo.network"; }
    @Override public String attributionLine() { return null; }

    @Override public boolean enabled() { return Nextendo.on(); }
    @Override public boolean configured(Context c) { return Nextendo.configured(); }
    @Override public Set<OnlineCapability> capabilities() { return CAPS; }

    @Override public boolean offered(String titleId) {
        if (!enabled()) return false;
        return OnlinePlayRow.parse(Nextendo.onlinePlay(titleId)).supports(ID);
    }

    @Override public boolean tested(String titleId) {
        return OnlinePlayRow.parse(Nextendo.onlinePlay(titleId)).testedFor(ID);
    }

    @Override public boolean signedIn(Context c, String uid) { return Nextendo.signedIn(c, uid); }
    @Override public boolean expired(Context c, String uid) { return Nextendo.expired(c, uid); }
    @Override public String username(Context c, String uid) { return Nextendo.username(c, uid); }
    @Override public long pid(Context c, String uid) { return Nextendo.pid(c, uid); }
    @Override public String friendCode(Context c, String uid) { return Nextendo.friendCode(c, uid); }
    @Override public boolean sharedAccount(Context c, String uid) { return Nextendo.sharedAccount(c, uid); }
    @Override public OnlineStatus.Reason refused(Context c, String uid) { return Nextendo.refused(c, uid); }
    @Override public String country(Context c, String uid) { return Nextendo.country(c, uid); }
    @Override public void country(Context c, String uid, String cc) { Nextendo.country(c, uid, cc); }
    @Override public boolean showPlaying(Context c, String uid) { return Nextendo.showPlaying(c, uid); }
    @Override public boolean showPlaying(Context c, String uid, boolean on) { return Nextendo.showPlaying(c, uid, on); }
    @Override public NextendoText.Reach reach(Context c) { return Nextendo.reach(c); }
    @Override public boolean granted(Context c, String uid, String scope) { return Nextendo.granted(c, uid, scope); }

    @Override public OnlineStatus status(Context c, String uid, String titleId) { return Nextendo.status(c, uid, titleId); }
    @Override public void prepare(Context c, String uid, String titleId, Consumer<OnlineStatus> done) { Nextendo.prepare(c, uid, titleId, done); }
    @Override public List<String> envLines(Context c, String uid, String titleId) { return Nextendo.envLines(c, uid, titleId); }

    @Override public void signIn(Activity a, String uid, Consumer<String> done) { Nextendo.signIn(a, uid, done); }
    @Override public boolean waitingForBrowser() { return Nextendo.waitingForBrowser(); }
    @Override public void cancelSignIn() { Nextendo.cancelSignIn(); }
    @Override public void signOut(Context c, String uid, Runnable done) { Nextendo.signOut(c, uid, done); }

    @Override public NextendoAccount.Answer friendsLists(Context c, String uid) { return NextendoFriends.lists(Nextendo.core(c), uid); }
    @Override public NextendoAccount.Answer friendsBlocked(Context c, String uid) { return NextendoFriends.blocked(Nextendo.core(c), uid); }
    @Override public NextendoAccount.Answer friendsRecent(Context c, String uid) { return NextendoFriends.recent(Nextendo.core(c), uid); }
    @Override public NextendoAccount.Answer friendsSend(Context c, String uid, String code, Confirmed confirm) { return NextendoFriends.send(Nextendo.core(c), uid, code, confirm); }
    @Override public NextendoAccount.Answer friendsAct(Context c, String uid, String action, long pid, Confirmed confirm) { return NextendoFriends.act(Nextendo.core(c), uid, action, pid, confirm); }
    @Override public NextendoAccount.Answer friendsFavorite(Context c, String uid, long pid, boolean on, Confirmed confirm) { return NextendoFriends.favorite(Nextendo.core(c), uid, pid, on, confirm); }
    @Override public NextendoAccount.Answer playHistory(Context c, String uid) { return NextendoHistory.mine(Nextendo.core(c), uid); }
    @Override public NextendoAccount.Answer profileCountry(Context c, String uid, String cc, Confirmed confirm) { return NextendoProfile.country(Nextendo.core(c), uid, cc, confirm); }

    @Override public BeatResult beat(Context c, String uid, String titleId, String givenToken, String givenIdToken) {
        NextendoSession.Beat b = NextendoSession.beat(Nextendo.core(c), uid, titleId, givenToken, Nextendo.showPlaying(c, uid));
        return new BeatResult(b.outcome, b.renewed, null);
    }

    @Override public NextendoAccount.Outcome endSession(Context c, String uid) {
        return NextendoSession.end(Nextendo.core(c), uid);
    }
}
