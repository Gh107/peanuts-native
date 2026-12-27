package dev.peanuts.online;

/**
 * the environment keys that turn online play on or carry the Nextendo account (engine/peanuts/net/README.md). Only the launcher writes them, from its own
 * sign-in and the player's choice for this start (Play together, peanuts-docs/multiplayer/PLAY-TOGETHER.md, contracts 1 and 3). A line that names one in env.txt,
 * env-&lt;id&gt;.txt, Settings › Advanced, a game's own lines or a pack's is refused (GameActivity.guard), so no file a game or a pack brings can start networking or
 * stand in for the account. Plain Java, for the JVM test.
 */
public final class OnlineEnv {
    private OnlineEnv() {}

    /** Neutral launcher-only keys written by active online providers (PlayMode -> engine/peanuts/net). */
    public static final String ONLINE = "PN_ONLINE", PROVIDER = "PN_ONLINE_PROVIDER", PID = "PN_ONLINE_PID",
            TOKEN = "PN_ONLINE_TOKEN", ID_TOKEN = "PN_ONLINE_ID_TOKEN", COUNTRY = "PN_ONLINE_COUNTRY",
            SERVER = "PN_ONLINE_SERVER", NAT = "PN_ONLINE_NAT", CA_FILE = "PN_ONLINE_CA_FILE", PIN = "PN_ONLINE_PIN",
            REDIRECT_SUFFIXES = "PN_ONLINE_REDIRECT_SUFFIXES", REDIRECT_EXACT = "PN_ONLINE_REDIRECT_EXACT";

    /** Legacy Nextendo-specific keys (kept for parked Nextendo compatibility and refused by GameActivity.guard). */
    public static final String NEXTENDO_PID = "PN_NEXTENDO_PID", NEXTENDO_TOKEN = "PN_NEXTENDO_TOKEN", NEXTENDO_COUNTRY = "PN_NEXTENDO_COUNTRY";

    /** PN_ONLINE, every PN_ONLINE_* key, and every legacy PN_NEXTENDO_* key are launcher-only. */
    public static boolean launcherOnly(String key) {
        return key.startsWith("PN_ONLINE") || key.startsWith("PN_NEXTENDO_");
    }
}
