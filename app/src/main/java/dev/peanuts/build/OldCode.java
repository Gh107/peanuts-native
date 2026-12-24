package dev.peanuts.build;

/**
 * Whether Home asks to rebuild a built game's code because an older app made it: the rewriter or the game's patches changed with an app update, so the pack
 * lacks what they do now (Mario vs. Donkey Kong's 30 fps). The game plays on as it is meanwhile, and nothing is rebuilt unasked. No Android classes
 * (packer/tests/test_android_old_code.py)
 */
public final class OldCode {
    private OldCode() {}

    /**
     * What becomes of a pack, as the log says it; only {@link #OLD} asks.
     * variant: a build with mods, which its own build remakes. profile: the pack's own profile is one the host reads (GenericProfile.current). kit: an installed .pnk kit, whose tables the code was made with and PackCheck.code does not know: it
     * would say false for ever; a changed kit asks by itself (PnkStore.changedSince). madeByApp: pack.tsv's made_by row names this app; other tools' packs are theirs to update.
     * code: PackCheck.code, null = cannot be told (the game file is gone, or a rewrite did not finish)
     */
    public static String verdict(boolean variant, boolean profile, boolean kit, boolean madeByApp, Boolean code) {
        return variant ? "left alone: a build with mods" : !profile ? OLD : kit ? "left to its build kit" : !madeByApp ? "left alone: made by other tools" : code == null ? "cannot be told: its game file or key is missing" : code ? "current" : OLD;
    }
    public static final String OLD = "made by an older app, a rebuild of its code is offered";

    /** The question's sentences */
    public static String ask(String name) {
        return "This app version makes the code of " + name + " differently than the one that built it. Rebuild code rewrites it and keeps what did not change. "
                + "Until then what is new for it in this version stays off, and a game that only a build kit knows may not start. Your game files and saves stay as they are.";
    }
}
