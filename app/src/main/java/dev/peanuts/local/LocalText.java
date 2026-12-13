package dev.peanuts.local;

/**
 * Peanuts Local's texts (CONTRACT C8, DESIGN 6, the canvas boards P1 to P10, T3 and T4), in one place for the Play together sheet, its pages, the rooms list and
 * the in-game Players tab. Where the shown words differ from the reach sentence's, the shown ones are used. Plain Java: LocalTextJvmTest.
 */
public final class LocalText {
    private LocalText() {}

    public static final String PLAY_TOGETHER = "Play together";
    /** The game page's tile (GamePage), after the game's areas, and what the bottom screen says about it */
    public static final String TILE = "Peanuts Local", TILE_LINE = "Play together on this Wi-Fi",
            TILE_TEXT = "Play this game with others on the same Wi-Fi. Start it with Play and use the game's own local play, or host or join a room here. "
                    + "Every device plays its own copy with its own save.";
    public static final String HOST = "Host a room", HOST_LINE = "Others on your Wi-Fi join you";
    public static final String JOIN = "Join a room";
    public static final String START = "Start game";
    public static final String IN_GAME = "In the game, open its local play. Everyone else joins from Peanuts on their device.";
    public static final String NO_ROOMS = "No rooms on this Wi-Fi yet";
    public static final String HOTSPOT = "Some Wi-Fi networks keep devices apart, often guest and public ones. A phone's hotspot works: one player turns it on and "
            + "everyone else connects to it.";
    public static final String REACH = "Both devices need to be on the same Wi-Fi. Some Wi-Fi networks keep devices apart, often guest ones. A phone's hotspot works.";
    public static final String UNREACHABLE = "Couldn't reach the room. " + REACH;
    public static final String FULL = "The room is full (8 players).";
    public static final String REMOVED = "Removed by the host.";

    /** A room of the list that cannot be reached: "Couldn't reach Lena's room" (C3) */
    public static String unreachable(String hostName) { return "Couldn't reach " + room(hostName); }

    /** "Lena's room" */
    public static String room(String hostName) { return hostName + "'s room"; }

    // ---- P1: the sheet ----

    /** Under the sheet's title: "Mario Kart 8 Deluxe, on this Wi-Fi" */
    public static String where(String game) { return game + ", on this Wi-Fi"; }

    public static final String READY_NOTE = "Every device needs the game ready and its own save. Playing over the internet comes later.";
    public static final String LINK_PLAY = "Link Play stays off for a game started from here.";

    /** Under the sheet's rows: Play alone is enough (a ready start, LocalGame); not said while Link Play is set, which then keeps the start */
    public static final String PLAY_ALONE = "Or just press Play, then create or join a room in the game.";
    public static final String CLOSE = "Close", BACK = "Back", TRY_AGAIN = "Try again";

    /** The Join row's line: this title's rooms on the network (RoomBrowser.nearby), null for none */
    public static String nearby(int rooms) { return rooms <= 0 ? null : rooms == 1 ? "1 room nearby" : rooms + " rooms nearby"; }

    // ---- P2 and T4: Host a room ----

    public static final String ROOM_CODE = "Room code";
    public static final String CODE_LINE = "Others pick your room under Join a room, or type this code. Same Wi-Fi only.";
    public static final String CODE_LINE_WIDE = "Others pick your room under Join a room, or type this code.";
    public static final String YOUR_NAME = "Your name", CHANGE = "Change", RENAME = "Rename";
    public static final String GAME_VERSION = "Game version", MODS = "Mods", PLAYERS = "Players", UP_TO = "Up to 8";
    public static final String SAME_NEEDED = "Others need the same game version and the same mods.";
    public static final String READY_TO_HOST = "Ready to host";
    public static final String KEEP_ON = "Keep the screens on while others play. The room ends for everyone when this game stops.";

    /** "Address " and the host's LAN address (small, under the code) */
    public static String address(String host) { return "Address " + host; }

    /** The mods and cheats on for a start: "None on", "2 on" */
    public static String modsOn(int n) { return n <= 0 ? "None on" : n + " on"; }

    /**
     * How a game names its local play, for the steps: {its short name, the mode, where the player's name shows}, e.g. {"Mario Kart", "Wireless Play",
     * "race"} (LdnGames.play); null: the general words
     */
    private static String mode(String[] play) { return play == null ? "its local play" : play[1]; }

    /** "In Mario Kart, open Wireless Play"; "In the game, open its local play" */
    private static String open(String[] play) { return play == null ? "In the game, open its local play" : "In " + play[0] + ", open " + play[1]; }

    /** P2: what the host does after Start game */
    public static String hostSteps(String[] play) {
        return "After the game starts, open its local play." + (play == null ? "" : " In " + play[0] + ": " + play[1] + ".")
                + " The room stays open while the game runs. If this screen turns off, everyone leaves the room.";
    }

    /** T4: the same beside the code on a wide screen */
    public static String hostNow(String[] play) {
        return "After the game starts, open " + mode(play) + " and make a room. Players see it in Peanuts as soon as the game runs.";
    }

    // ---- P3, P4 and T3: Join a room ----

    public static final String JOIN_SUB = "Rooms on this Wi-Fi";
    public static final String OTHER_GAMES = "Other games";
    public static final String LOOKING = "Looking for more rooms";
    public static final String CODE_FIELD = "Room code or address";
    public static final String CODE_HINT = "The host sees the code in the game's quick menu under Players, and under Host a room.";
    public static final String JOIN_BUTTON = "Join", CODE_BUTTON = "Join with code or address", CODE_SHORT = "Code";
    public static final String NOT_OPEN = "Room not open yet";

    /** Under "No rooms on this Wi-Fi yet" */
    public static String empty(String game) { return "When someone hosts " + game + " on this Wi-Fi, their room shows up here."; }

    /** A room's players: "2 of 8 players"; "Room not open yet" while the host's game has not opened it */
    public static String players(int count, int max) { return max <= 0 ? NOT_OPEN : count + " of " + max + " players"; }

    /** The list's state for another version: "Other version: 4.0.0. Yours: 4.0.1" when both are known and differ, else "Other version" */
    public static String otherVersion(String theirs, String ours) {
        return theirs != null && ours != null && !theirs.equals(ours) ? "Other version: " + theirs + ". Yours: " + ours : "Other version";
    }

    /** Why a room of the list cannot be joined, for its tap (P6): what stands in the way, and what to do */
    public static final class Why {
        public final String title, text;
        public final boolean again;   // a failed reach: Try again
        Why(String title, String text, boolean again) { this.title = title; this.text = text; this.again = again; }
    }

    /**
     * The explanation of a room's state. compat: RoomCompat's; host: the host's name; game: the room's game by name (null when not known); inLibrary and
     * built: that game here; theirs and ours: the display versions (null when not known); count and max: its players; newer: the room speaks a newer
     * protocol. Null when nothing stands in the way
     */
    public static Why why(RoomCompat compat, String host, String game, boolean inLibrary, boolean built, String theirs, String ours, int count, int max,
                          boolean newer) {
        String room = room(host), what = game != null ? game : "this game";
        switch (compat) {
            case OTHER_PROTOCOL:
                return newer ? new Why(room + " needs a newer Peanuts", "Update Peanuts on this device, then join.", false)
                        : new Why(room + " runs an older Peanuts", "The host needs to update Peanuts first.", false);
            case OTHER_GAME:
                if (!inLibrary) return new Why(game != null ? game + " is not in your games" : room + " plays a game you don't have",
                        "Everyone in a room needs the game. Add it to your games and build it, then join.", false);
                if (!built) return notBuilt(room, what);
                return new Why(room + " plays " + what, "Open " + what + "'s Play together to join this room.", false);
            case NOT_BUILT:
                return notBuilt(room, what);
            case OTHER_VERSION: {
                boolean both = theirs != null && ours != null && !theirs.equals(ours);
                return new Why(both ? room + " plays version " + theirs : room + " plays another version",
                        (both ? "Yours is " + ours + ". " : "") + "Everyone in a room needs the same version of the game. Import the same update on both devices, "
                                + "then build again.", false);
            }
            case OTHER_MODS:
                return new Why(room + " has other mods on", "Everyone in a room needs the same mods and cheats. Turn on the same ones as the host, or turn them "
                        + "off on both devices.", false);
            default:
                return max > 0 && count >= max ? new Why(room + " is full", count + " of " + max + " players. When someone leaves, the room shows up as open again.",
                        false) : null;
        }
    }

    private static Why notBuilt(String room, String game) {
        return new Why("Build " + game + " first", room + " plays " + game + ". Build it on its game page, then join.", false);
    }

    /** A room the probe could not reach (P6's join failed): Try again */
    public static Why unreached(String host) { return new Why(host == null ? "Couldn't reach the room" : unreachable(host), REACH, true); }

    // ---- P7 and T3: a room ----

    public static final String SAME_GAME = "Same game", READY = "Ready", SAME_VERSION = "Same version", SAME_MODS = "Same mods";
    public static final String REACHED = "Room reached", JUST_NOW = "Just now";

    /** In place of "Room reached" for a room the host's game has not opened: nothing answers there yet, and the start does not wait for it */
    public static String notOpen(String[] play, String host) {
        return host + " has not created the room in " + (play == null ? "the game's local play" : play[1]) + " yet. You can start now: it shows up in your "
                + "game as soon as " + host + " does.";
    }
    public static final String START_AND_JOIN = "Start game and join";
    public static final String CHECKED_AT_JOIN = "The game checks the version and the mods when you join.";
    public static final String HERE = "Start the game here.";

    /** A room joined by its code, before the list knows it: "Room C1CH2" */
    public static String codeRoom(String code) { return "Room " + code; }

    /** P7's second and third steps; host: the host's name (null: a room joined by its code); me: the player's name */
    public static String[] joinSteps(String[] play, String host, String me) {
        String where = play == null ? "game" : play[2];
        return new String[] {
            HERE,
            open(play) + " and look for rooms.",
            "Pick " + (host == null ? "the host" : host) + "'s session. Your name in the " + where + " is " + me + "."};
    }

    /** T3: the same in one sentence beside the list */
    public static String joinNow(String[] play, String host) {
        return "After the game starts, open " + mode(play) + " and pick " + (host == null ? "the host" : host) + "'s session.";
    }

    // ---- The quick menu's Players tab before a room, in a run started without choosing (LocalGame) ----

    /** The start's toast while it reads the mods' files (the first start after a mod changed): local play compares them between the devices */
    public static final String CHECKING_MODS = "Checking this game's mods for local play";

    /** The card on top: ready, nothing to choose first; the game's own local play makes the room or finds one */
    public static final String READY_TITLE = "Ready for local play", READY_LINE = "Create or join a room in the game's local play.";
    public static final String NO_WIFI_TITLE_SHORT = "No Wi-Fi";
    public static final String ROOMS_NEARBY = "Rooms nearby";
    public static final String CODE_SUB = "For a room the list does not show";
    public static final String SAME_WIFI = "Everyone needs the same Wi-Fi. If a room does not show up, a phone's hotspot works.";

    /** A room's mark in the list: it shows up in the game (Open), or why not */
    public static final String MARK_OPEN = "Open", MARK_FULL = "Full", MARK_NOT_OPEN = "Not open";

    /** The mark of a room this device cannot join (RoomCompat other than OK) */
    public static String mark(RoomCompat k) {
        switch (k) {
            case OTHER_MODS: return "Other mods";
            case OTHER_VERSION: return "Other version";
            case OTHER_PROTOCOL: return "Other Peanuts";
            case OTHER_GAME: return "Other game";
            case NOT_BUILT: return "Build first";
            default: return null;
        }
    }

    /** A room typed as its code or address: the game's room list shows it from now on */
    public static String codeAdded(String code) { return codeRoom(code) + " added. It shows up when the game looks for rooms."; }

    /** The host's room code in the tab: what it is for */
    public static final String CODE_FOR = "Your room code. Others type it under Join a room.";

    // ---- P10: Play without Wi-Fi ----

    public static final String NO_WIFI_TITLE = "Play without Wi-Fi";
    public static final String NO_WIFI_INTRO = "On the train or at a friend's place: one phone makes a hotspot, the others connect to it. No internet is used.";
    public static final String[][] NO_WIFI_STEPS = {
        {"One player turns on the hotspot", "Android settings, Network, Hotspot. Mobile data can stay off."},
        {"Everyone else connects to it", "Like any Wi-Fi, with its name and password."},
        {"Anyone hosts a room", "The hotspot phone or any other. If the room doesn't show up, type its code."}};
    public static final String NO_WIFI_NOTE = "The hotspot uses more battery. If the host's phone is also the hotspot, plug it in for long sessions.";
}
