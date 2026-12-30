package dev.peanuts.online;

/**
 * Features an {@link OnlineProvider} can advertise. The launcher UI and launch checks enable each surface only when the
 * active provider declares the matching capability, so backends with smaller APIs degrade cleanly without dead controls.
 */
public enum OnlineCapability {
    OAUTH_SIGN_IN,
    FRIENDS,
    FAVORITE_FRIENDS,
    BLOCK_LIST,
    RECENT_PLAYERS,
    PLAY_HISTORY,
    PRESENCE,
    COUNTRY_FLAG,
    DYNAMIC_NET_CONFIG,
    LIVE_COUNTS,
    CLOUD_SAVES,
    CUSTOM_SERVER,
    SIGNED_CATALOG,
    IN_GAME_FRIENDS,
    CURRENT_LOBBY
}
