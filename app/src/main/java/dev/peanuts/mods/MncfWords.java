package dev.peanuts.mods;

import java.util.Locale;

/**
 * Why a cheat does not run on a build its file has no code for (MncfBuild's reasons: Mistel's spec, Appendix B, and Peanuts' own runtime: and own-only), in
 * the player's words for the page and the in-game tab: what stops it here, in a sentence, without the format's terms (UI-RULES.md 5). The reason itself goes to
 * the log. No Android classes: CheatLoaderJvmTest reads them.
 */
public final class MncfWords {
    private MncfWords() {}

    /** The reason a player keeps a cheat to the version its file is for (CheatSources.ownOnly); "own-only:&lt;that version&gt;" names it */
    public static final String OWN_ONLY = "own-only";

    /** Why a cheat does not run here */
    public static String reason(String reason) {
        String r = reason == null ? "" : reason, token = r.contains(":") ? r.substring(0, r.indexOf(':')) : r, detail = r.contains(":") ? r.substring(r.indexOf(':') + 1) : "";
        switch (token) {
            case OWN_ONLY: return "You keep it to the version it was made for" + (detail.isEmpty() ? "" : ", " + detail) + ".";
            case "pattern-not-found": return "Its place was not found in this version of the game.";
            case "pattern-ambiguous": return "Its place was found more than once in this version of the game, so it is not clear which one it is.";
            case "expect-mismatch": return "Other code is at its place in this version of the game, not the code it was made for.";
            case "build-unknown": return "It is made only for the version its file is for: its place cannot be found again in another one.";
            case "outside": return "Its place lies outside the game.";
            case "module-unknown": return "It changes a part of the game this version does not have.";
            case "region-unknown": return "It writes a part of the game's memory Peanuts does not know.";
            case "invalid": return "It does nothing: it has no change to make.";
            case "runtime": return runtime(detail);
            default: return "It cannot run in this version of the game.";
        }
    }

    /** The runtime's reasons: runtime:rewritten (section 11.3), and Peanuts' own (MncfBuild.runtimeReason) */
    static String runtime(String why) {
        switch (why.toLowerCase(Locale.ROOT)) {
            case "rewritten": return "Peanuts rewrote this place of the game's code while building it, so this cheat cannot change it.";
            case "module": return "It changes a part of the game other than its main code, which Peanuts cannot do yet.";
            case "region": return "It writes a part of the game's memory Peanuts cannot reach yet.";
            case "address": return "It writes a fixed address, which the Switch does not have.";
            case "too-long": return "Its code is longer than Peanuts can run yet.";
            default: return "It cannot run in this version of the game.";
        }
    }
}
