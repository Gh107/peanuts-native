package dev.peanuts.online;

import dev.peanuts.online.OnlineStatus.Reason;

import java.util.Arrays;

/** OnlineStatus.decide and its helpers on the JVM (tests/test_nextendo_account.py); OnlineEnv.launcherOnly has OnlineEnvJvmTest */
public final class OnlineStatusJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }
    private static final long H = 3600_000L;
    private static final OnlineStatus.Game GAME = new OnlineStatus.Game(true, Arrays.asList("4.0.1"), "4.0.1");
    private static final OnlineStatus.Game OFF = new OnlineStatus.Game(false, Arrays.asList("4.0.1"), "4.0.1");

    private static OnlineStatus d(boolean app, boolean in, String row, boolean read, OnlineStatus.Game g, String v, long left, Reason refused) {
        return OnlineStatus.decide(app, in, row, read, g, v, left, refused);
    }
    private static void is(OnlineStatus s, Reason r, String what) { check(s.reason == r, what + ": " + s); }

    public static void main(String[] args) {
        OnlineStatus ok = d(true, true, "tested", true, GAME, "4.0.1", 20 * H, null);
        is(ok, Reason.AVAILABLE, "all there");
        check(ok.offered && ok.tested && "4.0.1".equals(ok.requiredVersion), "offered, tested, the version");
        is(d(false, true, "tested", true, GAME, "4.0.1", 20 * H, null), Reason.NO_APPLICATION, "no client ID first");
        OnlineStatus none = d(true, true, "", true, GAME, "4.0.1", 20 * H, null);
        is(none, Reason.NOT_VERIFIED, "no online_play row");
        check(!none.offered && !none.tested, "a game without the row is not offered");
        check(!d(true, true, "0", true, GAME, "4.0.1", 20 * H, null).offered, "online_play 0");
        OnlineStatus untested = d(true, true, "maybe", true, GAME, "4.0.1", 20 * H, null);
        check(untested.offered && !untested.tested && untested.available(), "another word: offered, not tested yet");
        is(d(true, false, "tested", true, GAME, "4.0.1", 20 * H, null), Reason.SIGNED_OUT, "signed out");
        is(d(true, false, "tested", false, null, null, 0, null), Reason.SIGNED_OUT, "signed out comes before the catalog");
        is(d(true, true, "tested", false, null, "4.0.1", 20 * H, null), Reason.CATALOG_UNKNOWN, "no catalog read");
        is(d(true, true, "tested", true, null, "4.0.1", 20 * H, null), Reason.NOT_VERIFIED, "not in the catalog");
        is(d(true, true, "tested", true, OFF, "4.0.1", 20 * H, null), Reason.NOT_VERIFIED, "switched off in the catalog");
        is(d(true, true, "tested", true, GAME, null, 20 * H, null), Reason.BUILD_UNKNOWN, "the installed version not known");
        OnlineStatus up = d(true, true, "tested", true, GAME, "4.0.0", 20 * H, null);
        is(up, Reason.NEEDS_UPDATE, "another version");
        check("4.0.1".equals(up.requiredVersion), "the version it needs");
        is(d(true, true, "tested", true, GAME, "4.0.1.0", 20 * H, null), Reason.AVAILABLE, "4.0.1.0 is 4.0.1");
        is(d(true, true, "tested", true, GAME, "4.0.10", 20 * H, null), Reason.NEEDS_UPDATE, "4.0.10 is not 4.0.1");
        is(d(true, true, "tested", true, GAME, "4.0.1", 20 * H, Reason.DISCORD_NOT_LINKED), Reason.DISCORD_NOT_LINKED, "Discord");
        is(d(true, true, "tested", true, GAME, "4.0.1", 20 * H, Reason.APP_SUSPENDED), Reason.APP_SUSPENDED, "suspended");
        is(d(true, true, "tested", true, GAME, "4.0.0", 20 * H, Reason.APP_SUSPENDED), Reason.NEEDS_UPDATE, "the version before a refusal");
        is(d(true, true, "tested", true, GAME, "4.0.1", 4 * H - 1, null), Reason.NO_GAME_TOKEN, "less than 4 h of token");
        is(d(true, true, "tested", true, GAME, "4.0.1", 4 * H, null), Reason.AVAILABLE, "4 h of token");
        check(new OnlineStatus.Game(true, Arrays.asList("1.0.0", "1.0.1"), "").accepted.size() == 2
                && "1.0.0".equals(d(true, true, "tested", true, new OnlineStatus.Game(true, Arrays.asList("1.0.0", "1.0.1"), ""), "1.0.1", 20 * H, null).requiredVersion),
                "no recommended: the first accepted");

        check(OnlineStatus.refusal("discord_unlinked") == Reason.DISCORD_NOT_LINKED && OnlineStatus.refusal("unverified") == Reason.EMAIL_NOT_VERIFIED, "Discord, e-mail");
        check(OnlineStatus.refusal("suspended") == Reason.ACCOUNT_SUSPENDED && OnlineStatus.refusal("disabled") == Reason.ACCOUNT_CLOSED
                && OnlineStatus.refusal("unknown") == Reason.ACCOUNT_UNKNOWN && OnlineStatus.refusal(" Elsewhere ") == Reason.ONLINE_ELSEWHERE, "the account's state");
        check(OnlineStatus.refusal("app_suspended") == Reason.APP_SUSPENDED && OnlineStatus.refusal("app_blocked") == Reason.APP_BLOCKED, "the application turned away");
        check(OnlineStatus.refusal("") == null && OnlineStatus.refusal(null) == null && OnlineStatus.refusal("new_word") == null, "no known word");
        for (Reason r : Reason.values())
            check(r.refusal() == (OnlineStatus.refusal(r.name().toLowerCase(java.util.Locale.ROOT)) != null || r == Reason.APP_SUSPENDED || r == Reason.APP_BLOCKED
                    || r == Reason.EMAIL_NOT_VERIFIED || r == Reason.DISCORD_NOT_LINKED || r == Reason.ACCOUNT_SUSPENDED || r == Reason.ACCOUNT_CLOSED
                    || r == Reason.ACCOUNT_UNKNOWN || r == Reason.ONLINE_ELSEWHERE || r == Reason.ACCOUNT_REFUSED), r + ": a refusal of Nextendo's, or not");
        for (Reason r : new Reason[] {Reason.EMAIL_NOT_VERIFIED, Reason.ACCOUNT_SUSPENDED, Reason.ACCOUNT_CLOSED, Reason.ACCOUNT_UNKNOWN, Reason.ONLINE_ELSEWHERE, Reason.ACCOUNT_REFUSED, Reason.APP_BLOCKED})
            is(d(true, true, "tested", true, GAME, "4.0.1", 20 * H, r), r, r + " holds the start back");
        check("DE".equals(OnlineStatus.country("de", "fr", "US")), "the SIM's country first");
        check("FR".equals(OnlineStatus.country("", "fr", "US")), "then the mobile network's");
        check("US".equals(OnlineStatus.country(null, "", "US")), "then the region's");
        check(OnlineStatus.country(null, "", "419") == null, "no flag");

        // @latest resolution from Profile.builds and per-provider decideForProvider
        check("4.0.1".equals(OnlinePlayRow.latestBuildVersion("1441792 @4.0.0 main=aaa;1507328 @4.0.1 main=bbb")), "latest build picks highest version");
        check("2.4.0".equals(OnlinePlayRow.latestBuildVersion("524288 @2.4.0 main=bbb;458752 @2.3.0 main=aaa")), "latest build ignores order");
        check("1.0.0".equals(OnlinePlayRow.latestBuildVersion("0 @1.0.0 main=aaa")), "base v0 display version");
        check(OnlinePlayRow.latestBuildVersion("1441792 main=aaa") == null, "no @display returns null");
        check(OnlinePlayRow.latestBuildVersion("") == null && OnlinePlayRow.latestBuildVersion(null) == null, "empty builds");

        OnlinePlayRow latestRow = OnlinePlayRow.parse("rustendo:mk8dx@4.0.1 openpak@latest");
        check(latestRow.supports("rustendo") && latestRow.supports("openpak"), "both providers supported");
        check("mk8dx".equals(latestRow.slugFor("rustendo")) && latestRow.slugFor("openpak") == null, "slug preserved");
        check(latestRow.versionsFor("openpak").equals(Arrays.asList("latest")), "latest token parsed");
        check(latestRow.pinnedGame("openpak", "4.0.1").recommended.equals("4.0.1"), "latest resolves to profile version");
        check(latestRow.pinnedGame("openpak", null) == null, "latest without profile version falls back cleanly");
        check(!latestRow.legacyNextendoOnly(), "multi-provider row is not legacy nextendo");
        check(OnlinePlayRow.parse("nextendo").legacyNextendoOnly(), "nextendo is legacy");
        check(OnlinePlayRow.parse("tested").legacyNextendoOnly(), "tested without provider is legacy nextendo");
        check(OnlinePlayRow.parse("tested nextendo").legacyNextendoOnly(), "tested nextendo is legacy");
        check(!OnlinePlayRow.parse("0").legacyNextendoOnly(), "0 is not legacy nextendo");
        check(!OnlinePlayRow.parse("openpak@latest").legacyNextendoOnly(), "openpak is not legacy nextendo");

        OnlineStatus opOk = OnlineStatus.decideForProvider("openpak", true, true, "rustendo:mk8dx@4.0.1 openpak@latest",
                false, false, null, "4.0.1", 20 * H, null, "4.0.1");
        is(opOk, Reason.AVAILABLE, "openpak@latest matches latest");
        check("4.0.1".equals(opOk.requiredVersion), "openpak@latest requiredVersion");
        OnlineStatus opOld = OnlineStatus.decideForProvider("openpak", true, true, "rustendo:mk8dx@4.0.1 openpak@latest",
                false, false, null, "4.0.0", 20 * H, null, "4.0.1");
        is(opOld, Reason.NEEDS_UPDATE, "openpak@latest rejects older build");
        check("4.0.1".equals(opOld.requiredVersion), "openpak@latest names latest version needed");
        OnlineStatus opUnknownLatest = OnlineStatus.decideForProvider("openpak", true, true, "openpak@latest",
                false, false, null, "1.0.0", 20 * H, null, null);
        is(opUnknownLatest, Reason.AVAILABLE, "openpak@latest does not falsely block when profile has no display version");
        OnlineStatus rustNoPin = OnlineStatus.decideForProvider("rustendo", true, true, "rustendo",
                false, false, null, "2.3.0", 20 * H, null, "2.4.0");
        is(rustNoPin, Reason.AVAILABLE, "unpinned provider accepts any build");

        // Per-provider /tested suffix and backwards compatibility with standalone tested
        OnlinePlayRow partialTested = OnlinePlayRow.parse("rustendo:mk8dx@4.0.1/tested openpak@latest");
        check(partialTested.tested && partialTested.testedFor("rustendo") && !partialTested.testedFor("openpak"), "only rustendo tested");
        check("mk8dx".equals(partialTested.slugFor("rustendo")), "slug kept with /tested");
        check(partialTested.versionsFor("rustendo").equals(Arrays.asList("4.0.1")), "version kept with /tested");
        check(OnlineStatus.decideForProvider("rustendo", true, true, "rustendo:mk8dx@4.0.1/tested openpak@latest",
                false, false, null, "4.0.1", 20 * H, null, "4.0.1").tested, "decideForProvider rustendo tested");
        check(!OnlineStatus.decideForProvider("openpak", true, true, "rustendo:mk8dx@4.0.1/tested openpak@latest",
                false, false, null, "4.0.1", 20 * H, null, "4.0.1").tested, "decideForProvider openpak not tested");

        OnlinePlayRow bothTested = OnlinePlayRow.parse("rustendo:mk8dx@4.0.1/tested openpak@latest/tested");
        check(bothTested.testedFor("rustendo") && bothTested.testedFor("openpak"), "both providers tested");
        check("4.0.1".equals(bothTested.pinnedGame("openpak", "4.0.1").recommended), "@latest preserved with /tested");

        OnlinePlayRow legacyGlobal = OnlinePlayRow.parse("tested");
        check(legacyGlobal.tested && legacyGlobal.testedFor("nextendo"), "legacy global tested maps to nextendo");
        OnlinePlayRow multiGlobal = OnlinePlayRow.parse("tested rustendo openpak");
        check(multiGlobal.testedFor("rustendo") && multiGlobal.testedFor("openpak"), "global tested marks all providers");
        System.out.println("ok");
    }
}
