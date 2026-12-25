package dev.peanuts.build;

/**
 * How far a build kit was tried on Android with one version of its game: the kit says it for each (kit.toml's status), and the feed passes it on. Not what a
 * kit is allowed to do: that is its signature.
 */
public enum KitStage {
    VERIFIED("Tested", "The game was built from this kit and played on Android."),
    SUPPORTED("Played", "The game was played on Android, but only for a short time or before it had this kit."),
    EXPERIMENTAL("Experimental", "The game starts on Android. Nobody has played further than that yet."),
    UNTESTED("Untested", "Nobody has told us of a run on Android yet."),
    BROKEN("Does not run", "The game was tried on Android and does not run yet.");   // of one GPU and driver (KitRun), and of a game version when every report says so

    /** The word a player reads, and what it means */
    public final String word, words;

    KitStage(String word, String words) { this.word = word; this.words = words; }

    /** A word this app does not know, from a later kit, promises nothing */
    static KitStage of(String status) {
        for (KitStage s : values()) if (s.name().equalsIgnoreCase(status)) return s;
        return UNTESTED;
    }

    /** Too little was tried to put it in place without a question */
    public boolean asks() { return this == EXPERIMENTAL || this == UNTESTED || this == BROKEN; }
}
