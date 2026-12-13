// PEANUTS: a test of the fork's own classes (Peanuts Local: the words of the Play together sheet and its pages)
package dev.peanuts.local;

/** LocalText on the JVM (no argument; prints "ok" or throws): the canvas boards' words, and which explanation each room's state gets */
public final class LocalTextJvmTest {
    private static void eq(Object got, Object want, String what) {
        if (got == null ? want != null : !got.equals(want)) throw new AssertionError(what + ": got " + got + ", want " + want);
    }

    private static final String MK8D = "0100152000022000";

    public static void main(String[] args) {
        LdnGames.profile = id -> MK8D.equals(id) ? "tested Mario Kart|Wireless Play|race" : "";   // its game.tsv local_play row (test_local_ldn_games.py checks it)
        String[] mk = LdnGames.play(MK8D);

        // P1: the sheet
        eq(LocalText.where("Mario Kart 8 Deluxe"), "Mario Kart 8 Deluxe, on this Wi-Fi", "under the title");
        eq(LocalText.HOST_LINE, "Others on your Wi-Fi join you", "the Host row's line (P1)");
        eq(LocalText.nearby(0), null, "no room: no line");
        eq(LocalText.nearby(1), "1 room nearby", "one room");
        eq(LocalText.nearby(3), "3 rooms nearby", "rooms");
        eq(LocalText.READY_NOTE, "Every device needs the game ready and its own save. Playing over the internet comes later.", "P1's sentence");

        // P2 and T4: Host a room
        eq(LocalText.modsOn(0), "None on", "no mods");
        eq(LocalText.modsOn(2), "2 on", "two on");
        eq(LocalText.hostSteps(mk), "After the game starts, open its local play. In Mario Kart: Wireless Play. The room stays open while the game runs. If this "
                + "screen turns off, everyone leaves the room.", "P2's steps, Mario Kart");
        eq(LocalText.hostSteps(null), "After the game starts, open its local play. The room stays open while the game runs. If this screen turns off, everyone "
                + "leaves the room.", "P2's steps, any other game");
        eq(LocalText.hostNow(mk), "After the game starts, open Wireless Play and make a room. Players see it in Peanuts as soon as the game runs.", "T4");
        eq(LocalText.hostNow(null), "After the game starts, open its local play and make a room. Players see it in Peanuts as soon as the game runs.", "T4, other");
        eq(LocalText.address("a.b"), "Address a.b", "the address line");

        // P3, P4 and T3: Join a room
        eq(LocalText.players(2, 8), "2 of 8 players", "players");
        eq(LocalText.players(0, 0), "Room not open yet", "a room the game has not opened");
        eq(LocalText.otherVersion("4.0.0", "4.0.1"), "Other version: 4.0.0. Yours: 4.0.1", "P3 with both versions");
        eq(LocalText.otherVersion(null, "4.0.1"), "Other version", "the host's version not known");
        eq(LocalText.otherVersion("4.0.0", null), "Other version", "ours not known");
        eq(LocalText.otherVersion("4.0.1", "4.0.1"), "Other version", "the same version with another build: no numbers");
        eq(LocalText.empty("Mario Kart 8 Deluxe"), "When someone hosts Mario Kart 8 Deluxe on this Wi-Fi, their room shows up here.", "P4's empty state");

        // P6: why a room cannot be joined
        LocalText.Why w = LocalText.why(RoomCompat.OTHER_VERSION, "Lena", "Mario Kart 8 Deluxe", true, true, "4.0.0", "4.0.1", 2, 8, false);
        eq(w.title, "Lena's room plays version 4.0.0", "other version");
        eq(w.text, "Yours is 4.0.1. Everyone in a room needs the same version of the game. Import the same update on both devices, then build again.", "P6");
        eq(w.again, false, "no Try again");
        w = LocalText.why(RoomCompat.OTHER_VERSION, "Lena", null, true, true, null, "4.0.1", 2, 8, false);
        eq(w.title, "Lena's room plays another version", "other version without d");
        eq(w.text.startsWith("Everyone in a room needs the same version"), true, "no numbers without d");
        w = LocalText.why(RoomCompat.OK, "Lena", null, true, true, null, null, 8, 8, false);
        eq(w.title, "Lena's room is full", "full");
        eq(w.text, "8 of 8 players. When someone leaves, the room shows up as open again.", "P6 full");
        eq(LocalText.why(RoomCompat.OK, "Lena", null, true, true, null, null, 2, 8, false), null, "a room that can be joined");
        eq(LocalText.why(RoomCompat.OK, "Lena", null, true, true, null, null, 0, 0, false), null, "a room not open yet can be joined");
        eq(LocalText.why(RoomCompat.OTHER_MODS, "Kai", null, true, true, null, null, 3, 8, false).title, "Kai's room has other mods on", "other mods");
        w = LocalText.why(RoomCompat.OTHER_GAME, "Mia", "Some Game", true, false, null, null, 1, 4, false);
        eq(w.title, "Build Some Game first", "another game in the library, not built");
        eq(w.text, "Mia's room plays Some Game. Build it on its game page, then join.", "build first");
        eq(LocalText.why(RoomCompat.OTHER_GAME, "Mia", "Some Game", true, true, null, null, 1, 4, false).title, "Mia's room plays Some Game", "another game, built");
        eq(LocalText.why(RoomCompat.OTHER_GAME, "Tim", "Some Game", false, false, null, null, 1, 4, false).title, "Some Game is not in your games", "not in your games");
        eq(LocalText.why(RoomCompat.OTHER_GAME, "Tim", null, false, false, null, null, 1, 4, false).title, "Tim's room plays a game you don't have", "unknown game");
        eq(LocalText.why(RoomCompat.NOT_BUILT, "Lena", "Mario Kart 8 Deluxe", true, false, null, null, 1, 8, false).title, "Build Mario Kart 8 Deluxe first",
                "this game not built");
        eq(LocalText.why(RoomCompat.OTHER_PROTOCOL, "Kai", null, false, false, null, null, 0, 0, true).title, "Kai's room needs a newer Peanuts", "newer protocol");
        eq(LocalText.why(RoomCompat.OTHER_PROTOCOL, "Kai", null, false, false, null, null, 0, 0, false).title, "Kai's room runs an older Peanuts", "older protocol");
        w = LocalText.unreached("Lena");
        eq(w.title, "Couldn't reach Lena's room", "join failed");
        eq(w.text, "Both devices need to be on the same Wi-Fi. Some Wi-Fi networks keep devices apart, often guest ones. A phone's hotspot works.", "P6 reach");
        eq(w.again, true, "Try again");
        eq(LocalText.unreached(null).title, "Couldn't reach the room", "a room by its code");
        eq(LocalText.UNREACHABLE, "Couldn't reach the room. " + LocalText.REACH, "the reach sentence with the shown words");

        // P7 and T3: a room
        String[] s = LocalText.joinSteps(mk, "Lena", "Mia");
        eq(s.length, 3, "three steps");
        eq(s[0], "Start the game here.", "step 1");
        eq(s[1], "In Mario Kart, open Wireless Play and look for rooms.", "step 2, Mario Kart");
        eq(s[2], "Pick Lena's session. Your name in the race is Mia.", "step 3, Mario Kart");
        s = LocalText.joinSteps(null, null, "Mia");
        eq(s[1], "In the game, open its local play and look for rooms.", "step 2, any game");
        eq(s[2], "Pick the host's session. Your name in the game is Mia.", "step 3, a room by its code");
        eq(LocalText.joinNow(mk, "Lena"), "After the game starts, open Wireless Play and pick Lena's session.", "T3");
        eq(LocalText.notOpen(mk, "Lena"), "Lena has not created the room in Wireless Play yet. You can start now: it shows up in your game as soon as Lena does.",
                "P7 and T3, a room not open yet, Mario Kart");
        eq(LocalText.notOpen(null, "Lena"), "Lena has not created the room in the game's local play yet. You can start now: it shows up in your game as soon as "
                + "Lena does.", "the same, any game");
        eq(LocalText.codeRoom("C008M"), "Room C008M", "a room by its code");

        // the Players tab before a room (a start without choosing)
        eq(LocalText.codeAdded("C008M"), "Room C008M added. It shows up when the game looks for rooms.", "a typed code");
        eq(LocalText.mark(RoomCompat.OK), null, "a room that shows up: no reason");
        eq(LocalText.mark(RoomCompat.OTHER_MODS), "Other mods", "other mods");
        eq(LocalText.mark(RoomCompat.OTHER_VERSION), "Other version", "other version");
        for (RoomCompat k : RoomCompat.values()) if (k != RoomCompat.OK) eq(LocalText.mark(k) != null && LocalText.mark(k).length() <= 14, true, "a short mark for " + k);
        for (String t : new String[] {LocalText.READY_TITLE, LocalText.READY_LINE, LocalText.SAME_WIFI, LocalText.PLAY_ALONE, LocalText.CODE_SUB})
            eq(t.contains("Mario") || t.contains("Wireless"), false, "no game's own words: " + t);
        eq(LocalText.joinSteps(mk, "Lena", "Sam")[1], "In Mario Kart, open Wireless Play and look for rooms.", "P7 unchanged");

        // P10
        eq(LocalText.NO_WIFI_STEPS.length, 3, "three steps");
        for (String[] st : LocalText.NO_WIFI_STEPS) eq(st.length, 2, "a title and a sentence");
        System.out.println("ok");
    }
}
