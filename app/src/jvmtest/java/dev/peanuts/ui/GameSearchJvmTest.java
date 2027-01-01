// GameSearch on the JVM (tests/test_game_search.py, which hands over the app's game catalog as lines of title ID, name, also known as, versions);
// prints "ok <n>" or throws
package dev.peanuts.ui;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

public final class GameSearchJvmTest {
    private static int n;

    private static void eq(Object want, Object got) {
        n++;
        if (!String.valueOf(want).equals(String.valueOf(got))) throw new AssertionError("\nwant: " + want + "\n got: " + got);
    }

    private static GameSearch.Game g(String id, String name, String aka, long... versions) {
        return new GameSearch.Game(id, name, aka.isEmpty() ? null : Arrays.asList(aka.split(",")), versions);
    }

    private static final List<GameSearch.Game> SMALL = Arrays.asList(
            g("01006F8002326000", "Animal Crossing: New Horizons", "", 196608),
            g("010055D009F78000", "Fire Emblem: Three Houses", "FE3H", 131072),
            g("0100152000022000", "Mario Kart 8 Deluxe", "", 1507328, 1441792),
            g("0100000011D90000", "Pokémon Brilliant Diamond", "", 196608),
            g("01001F5010DFA000", "Pokémon Legends: Arceus", "", 65536),
            g("0100000000010000", "Super Mario Odyssey", "", 262144),
            g("01007EF00011E000", "The Legend of Zelda: Breath of the Wild", "", 786432, 1179648),
            g("0100F2C0115B6000", "The Legend of Zelda: Tears of the Kingdom", "", 393216));

    private static String find(List<GameSearch.Game> games, String q) {
        GameSearch.Found f = GameSearch.find(games, q);
        List<String> close = new ArrayList<>();
        for (GameSearch.Game c : f.close) close.add(c.name);
        return f.hits + (close.isEmpty() ? "" : " close " + close) + (f.idUnknown ? " unknown" : "");
    }

    private static String first(List<GameSearch.Game> games, String q) {
        GameSearch.Found f = GameSearch.find(games, q);
        return f.hits.isEmpty() ? "none" : f.hits.get(0).toString();
    }

    public static void main(String[] args) throws Exception {
        GameSearch.Game localized = new GameSearch.Game("0100000000010000", "\u30b2\u30fc\u30e0", java.util.List.of("\u0418\u0433\u0440\u0430"), null);
        eq(1, GameSearch.find(java.util.List.of(localized), "\u30b2\u30fc\u30e0").hits.size());
        eq(1, GameSearch.find(java.util.List.of(localized), "\u0438\u0433\u0440\u0430").hits.size());
        // folding: case, accents, apostrophes and marks
        eq("pokemon legends z a", GameSearch.fold("Pokémon Legends: Z-A"));
        eq("the legend of zelda links awakening", GameSearch.fold("The Legend of Zelda: Link's Awakening"));
        eq("mario and luigi", GameSearch.fold("Mario & Luigi"));
        // short names: initials of the name and of its parts, numbers and Roman numerals whole, a numeral also as its number
        eq("[SMO]", GameSearch.shortNames("Super Mario Odyssey"));
        eq("[MK8D]", GameSearch.shortNames("Mario Kart 8 Deluxe"));
        eq("[TLoZBotW, TLoZ, BotW]", GameSearch.shortNames("The Legend of Zelda: Breath of the Wild"));
        eq("[FFVII, FF7]", GameSearch.shortNames("FINAL FANTASY VII"));
        eq("[DQXIS, DQ11S]", GameSearch.shortNames("DRAGON QUEST XI S"));
        eq("[SM3DWBF]", GameSearch.shortNames("Super Mario 3D World + Bowser's Fury"));
        eq("[SMRPG]", GameSearch.shortNames("Super Mario RPG"));
        eq("[PS2]", GameSearch.shortNames("PICROSS S2"));
        eq("[XCXDE, XCX, DE]", GameSearch.shortNames("Xenoblade Chronicles X: Definitive Edition"));   // a lone X is a letter
        eq(1, GameSearch.osa("zelad", "zelda"));
        eq(2, GameSearch.osa("odysee", "odyssey"));

        // nothing for a blank query
        eq("[]", find(SMALL, "   "));
        // the name: words in any order, word starts first, then anywhere
        eq("[Mario Kart 8 Deluxe]", find(SMALL, "kart deluxe"));
        eq("[Mario Kart 8 Deluxe]", find(SMALL, "DELUXE mario"));
        eq("[The Legend of Zelda: Breath of the Wild, The Legend of Zelda: Tears of the Kingdom]", find(SMALL, "zelda"));
        eq("[Pokémon Brilliant Diamond, Pokémon Legends: Arceus]", find(SMALL, "pokemon"));
        eq("[Mario Kart 8 Deluxe, Super Mario Odyssey]", find(SMALL, "mario"));   // a name that starts with it first
        eq("[Mario Kart 8 Deluxe]", find(SMALL, "mariokart"));   // the name without its spaces
        // short names: the initials, a start of them from three letters, the also known as column
        eq("[Super Mario Odyssey (SHORT SMO)]", find(SMALL, "smo"));
        eq("[The Legend of Zelda: Breath of the Wild (SHORT BotW)]", find(SMALL, "BOTW"));
        eq("[The Legend of Zelda: Tears of the Kingdom (SHORT TotK)]", find(SMALL, "totk"));
        eq("[Mario Kart 8 Deluxe (SHORT MK8D)]", find(SMALL, "mk8"));
        eq("[Animal Crossing: New Horizons (SHORT ACNH)]", find(SMALL, "acnh"));
        eq("[Pokémon Legends: Arceus (SHORT PLA)]", find(SMALL, "pla"));
        eq("[Fire Emblem: Three Houses (AKA FE3H)]", find(SMALL, "fe3h"));
        // a title ID: the game's, its update's, a DLC's, the start of one
        eq("[Mario Kart 8 Deluxe (ID)]", find(SMALL, "0100152000022000"));
        eq("[Mario Kart 8 Deluxe (UPDATE)]", find(SMALL, "0100152000022800"));
        eq("[Mario Kart 8 Deluxe (DLC)]", find(SMALL, "0100152000023001"));
        eq("[Mario Kart 8 Deluxe (ID)]", find(SMALL, "01001520"));
        eq("[] unknown", find(SMALL, "0100ABCDEF012000"));
        eq("[] unknown", find(SMALL, "0400ABCDEF012000"));   // a Switch 2 game's
        List<GameSearch.Game> two = Arrays.asList(g("0400ABCDEF012000", "Second", "", 0));
        eq("[Second (ID)]", find(two, "0400ABCDEF012000"));
        eq("[Second (ID)]", find(two, "0400abcd"));
        // a file name: its title ID and its version
        eq("[Mario Kart 8 Deluxe (UPDATE v1441792)]", find(SMALL, "MK8D v1.2.0 [0100152000022800][v1441792].nsp"));
        eq("[Mario Kart 8 Deluxe (UPDATE)]", find(SMALL, "MK8D [0100152000022800] v1.2.0.nsp"));
        eq("[Mario Kart 8 Deluxe (UPDATE v1441792)]", find(SMALL, "Mario Kart 8 Deluxe [0100152000022800][v1441792].nsp"));
        GameSearch.Hit h = GameSearch.find(SMALL, "[0100152000022800][v1376256].nsp").hits.get(0);
        eq(false, h.game.builds(h.file));
        eq(true, h.game.builds(1441792));
        eq("[Mario Kart 8 Deluxe (ID v0)]", find(SMALL, "MK8D [0100152000022000][v0].xci"));
        // typos only apart, as close matches, and only when nothing else is found
        eq("[] close [The Legend of Zelda: Breath of the Wild, The Legend of Zelda: Tears of the Kingdom]", find(SMALL, "zelad"));
        eq("[] close [Super Mario Odyssey]", find(SMALL, "odysee"));
        eq("[]", find(SMALL, "xyz123"));
        eq("[] close [The Legend of Zelda: Breath of the Wild]", find(SMALL, "breth of the wild"));
        eq("[Pokémon Legends: Arceus (SHORT PLA)]", find(SMALL, "pla"));   // no close match beside a game found
        eq("[The Legend of Zelda: Breath of the Wild, The Legend of Zelda: Tears of the Kingdom]", find(SMALL, "legend zelda"));

        // the app's own catalog, as the test hands it over
        if (args.length > 0) {
            List<GameSearch.Game> all = new ArrayList<>();
            for (String line : Files.readAllLines(Paths.get(args[0]), StandardCharsets.UTF_8)) {
                String[] c = line.split("\t", -1);
                String[] v = c[3].isEmpty() ? new String[0] : c[3].split(",");
                long[] versions = new long[v.length];
                for (int i = 0; i < v.length; i++) versions[i] = Long.parseLong(v[i]);
                all.add(g(c[0], c[1], c[2], versions));
            }
            eq("Super Mario Odyssey (SHORT SMO)", first(all, "smo"));
            eq("Mario Kart 8 Deluxe (SHORT MK8D)", first(all, "mk8d"));
            eq("The Legend of Zelda: Tears of the Kingdom (SHORT TotK)", first(all, "totk"));
            eq("The Legend of Zelda: Breath of the Wild (SHORT BotW)", first(all, "botw"));
            eq("Animal Crossing: New Horizons (SHORT ACNH)", first(all, "acnh"));
            eq("Mario Kart 8 Deluxe", first(all, "kart deluxe"));
            eq("[Fire Emblem: Three Houses (AKA FE3H)]", GameSearch.find(all, "fe3h").hits);
            eq("[Pokémon Brilliant Diamond (AKA BDSP), Pokémon Shining Pearl (AKA BDSP)]", GameSearch.find(all, "bdsp").hits);
            eq("Super Mario RPG (SHORT SMRPG)", first(all, "smrpg"));
            eq("Mario Kart 8 Deluxe (UPDATE v1441792)", first(all, "[0100152000022800][v1441792]"));
            List<String> odysee = new ArrayList<>();
            for (GameSearch.Game c : GameSearch.find(all, "odysee").close) odysee.add(c.name);
            eq(true, odysee.contains("Super Mario Odyssey"));
            for (GameSearch.Game x : all) {   // every game is found by its own name and by its title ID, first
                eq(x.name, GameSearch.find(all, x.titleId).hits.get(0).game.name);
                boolean byName = false;
                for (GameSearch.Hit y : GameSearch.find(all, x.name).hits) byName |= y.game == x;
                eq(x.name + " true", x.name + " " + byName);
            }
        }
        System.out.println("ok " + n);
    }
}
