package dev.peanuts.online;

import android.app.Activity;
import android.content.Context;

import java.util.Collections;
import java.util.List;
import java.util.Set;
import java.util.function.Consumer;

/**
 * Contract for an online service provider in Peanuts Online (for example Rustendo or legacy Nextendo).
 * UI pages, {@code PlayMode}, and {@code OnlineBeat} talk only to this interface and gate controls on
 * {@link #has(OnlineCapability)}.
 */
public interface OnlineProvider {
    String id();
    String displayName();
    String defaultBaseUrl();
    String baseUrl(Context c);
    String hostLabel(Context c);
    /** Peanuts icon name (from {@code scripts/icons.py}) for this provider. */
    default String iconName() { return "globe"; }
    /** Attribution line shown subtly on the account passport (null when none is required). */
    String attributionLine();

    boolean enabled();
    boolean configured(Context c);
    /** Whether the user can start setup (configured client ID, or custom-server entry is supported). */
    default boolean canConnect(Context c) { return enabled() && (configured(c) || has(OnlineCapability.CUSTOM_SERVER)); }
    Set<OnlineCapability> capabilities();
    default boolean has(OnlineCapability cap) { return capabilities().contains(cap); }

    boolean offered(String titleId);
    boolean tested(String titleId);

    // ---- Account state (local reads, safe on the UI thread) ----
    boolean signedIn(Context c, String uid);
    boolean expired(Context c, String uid);
    String username(Context c, String uid);
    long pid(Context c, String uid);
    String friendCode(Context c, String uid);
    boolean sharedAccount(Context c, String uid);
    OnlineStatus.Reason refused(Context c, String uid);
    String country(Context c, String uid);
    void country(Context c, String uid, String cc);
    boolean showPlaying(Context c, String uid);
    boolean showPlaying(Context c, String uid, boolean on);
    NextendoText.Reach reach(Context c);
    boolean granted(Context c, String uid, String scope);

    // ---- Status & launch ----
    OnlineStatus status(Context c, String uid, String titleId);
    void prepare(Context c, String uid, String titleId, Consumer<OnlineStatus> done);
    /** Whether a renewal or a sign-in runs in this process: prepare answers at once then, without a new one */
    default boolean busy() { return false; }
    List<String> envLines(Context c, String uid, String titleId);

    // ---- Auth lifecycle ----
    void signIn(Activity a, String uid, Consumer<String> done);
    boolean waitingForBrowser();
    void cancelSignIn();
    void signOut(Context c, String uid, Runnable done);

    // ---- Optional incremental OAuth consent ----
    default boolean supportsIncrementalConsent() { return false; }
    default List<String> missingScopes(Context c, String uid) { return Collections.emptyList(); }
    default void upgradePermissions(Activity a, String uid, Consumer<String> done) { signIn(a, uid, done); }
    default boolean permissionNoticeDismissed(Context c, String uid, List<String> missing) { return true; }
    default void dismissPermissionNotice(Context c, String uid, List<String> missing) {}

    // ---- Optional custom server configuration ----
    default String customServerUrl(Context c) { return ""; }
    default String customClientId(Context c) { return ""; }
    default void setCustomServer(Context c, String url, String clientId) {}
    default void clearCustomServer(Context c) {}

    // ---- Blocking social/profile/session calls (call off the UI thread) ----
    NextendoAccount.Answer friendsLists(Context c, String uid);
    NextendoAccount.Answer friendsBlocked(Context c, String uid);
    NextendoAccount.Answer friendsRecent(Context c, String uid);
    NextendoAccount.Answer friendsSend(Context c, String uid, String code, Confirmed confirm);
    NextendoAccount.Answer friendsAct(Context c, String uid, String action, long pid, Confirmed confirm);
    NextendoAccount.Answer friendsFavorite(Context c, String uid, long pid, boolean on, Confirmed confirm);
    NextendoAccount.Answer playHistory(Context c, String uid);
    NextendoAccount.Answer profileCountry(Context c, String uid, String cc, Confirmed confirm);

    /** Live online player and lobby counts for this provider (call off the UI thread). */
    default OnlineLiveCounts liveCounts(Context c, String uid) { return OnlineLiveCounts.EMPTY; }
    /** Current lobby membership reported by the provider for this user (call off the UI thread). */
    default OnlineLobby myLobby(Context c, String uid) { return OnlineLobby.NONE; }
    /** Unique supported game count from the latest feed catalog (union with verified provider catalog when available). */
    default int catalogGameCount(Context c) { return OnlineProviders.feedGameCount(this); }

    /** A session heartbeat result with optional renewed tokens and friends snapshot to pass into the running host. */
    final class BeatResult {
        final NextendoAccount.Outcome outcome;
        final String renewedToken;
        final String renewedIdToken;
        final String friendsSpec;
        BeatResult(NextendoAccount.Outcome outcome, String renewedToken, String renewedIdToken) {
            this(outcome, renewedToken, renewedIdToken, null);
        }
        BeatResult(NextendoAccount.Outcome outcome, String renewedToken, String renewedIdToken, String friendsSpec) {
            this.outcome = outcome;
            this.renewedToken = renewedToken;
            this.renewedIdToken = renewedIdToken;
            this.friendsSpec = friendsSpec;
        }
    }

    BeatResult beat(Context c, String uid, String titleId, String givenToken, String givenIdToken);
    default BeatResult beat(Context c, String uid, String titleId, String givenToken, String givenIdToken,
                            String presenceDesc, String presenceAppFieldB64) {
        return beat(c, uid, titleId, givenToken, givenIdToken);
    }
    NextendoAccount.Outcome endSession(Context c, String uid);
}
