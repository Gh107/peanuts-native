package dev.peanuts.ui;

/**
 * Peanuts Local on Home's game card (canvas board T2): the two lines under its Play together button. Plain Java (no Android classes):
 * PlayTogetherCardJvmTest runs it on the JVM.
 */
final class PlayTogetherCard {
    private PlayTogetherCard() {}

    /** Who it is for, and whether the game was played together and found working (dev.peanuts.local.LdnGames.tested) */
    static String line(boolean tested) {
        return "With others on this Wi-Fi or a phone's hotspot. " + (tested ? "Tested with 2 players." : "Not tested yet.");
    }

    /** The game's rooms nearby (CardRooms counts them): "1 room nearby: Lena's room" (name: that room's host), "3 rooms nearby", null for none */
    static String nearby(int n, String name) {
        if (n < 1) return null;
        return n == 1 ? "1 room nearby: " + name + "'s room" : n + " rooms nearby";
    }
}
