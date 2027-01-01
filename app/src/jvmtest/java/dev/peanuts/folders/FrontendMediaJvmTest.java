// a frontend's pictures (FrontendMedia) on the JVM; tests/test_frontend_media.py compiles and runs it
package dev.peanuts.folders;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.util.Arrays;
import java.util.List;

/**
 * The frontend layouts as they are on a device (one argument, a scratch folder; prints "ok" or throws): Cocoon's downloaded_media as it is on an AYN Thor
 * (names with the title ID, an update's ID, a size, a pinned shortcut), ES-DE's (names as the game files, a subfolder, no ID), the folder picked at any of
 * its three levels, the order of types, and a picture that names another game never taken for this one.
 */
public final class FrontendMediaJvmTest {
    private static final String MK = "0100152000022000", ACNH = "01006F8002326000", BDSP = "0100000011D90000", ZA = "0100F43008C44000";

    private static void same(Object want, Object got, String what) {
        if (want == null ? got != null : !want.equals(got)) throw new AssertionError(what + ": want <" + want + ">, got <" + got + ">");
    }

    private static File put(File dir, String path) throws IOException {
        File f = new File(dir, path);
        f.getParentFile().mkdirs();
        Files.write(f.toPath(), new byte[] {1});
        return f;
    }

    private static String found(File sys, List<String> types, String id, String title, String... names) {
        File f = FrontendMedia.find(new FrontendMedia.Index(sys, types), id, title, Arrays.asList(names));
        return f == null ? null : sys.toPath().relativize(f.toPath()).toString().replace('\\', '/');
    }

    public static void main(String[] args) throws IOException {
        File root = new File(args[0]);

        // Cocoon: <data>/downloaded_media/switch/<type>/<file name>.png|jpg
        File cocoon = new File(root, "Cocoon");
        File cs = new File(cocoon, "downloaded_media/switch");
        put(cs, "icon/Mario Kart 8 Deluxe [0100152000022800][v1507328] (4.52 GB).png");   // the update's file: the same game
        put(cs, "icon/Second [0400ABCDEF012800][v65536].png");   // a Switch 2 game's update
        put(cs, "hero/Mario Kart 8 Deluxe [0100152000022000][v0] (6.77 GB).png");
        put(cs, "icon/Pokemon Brilliant Diamond [0100000011D90000][v0].png");
        put(cs, "screenshot_title/Pokemon Brilliant Diamond [0100000011D90000][v0].jpg");
        put(cs, "icon/pinned_dev_nxnative_android_peanuts_game-0100F43008C44000.jpg");
        put(cs, "icon/Animal Crossing New Horizons [Nook Inc Silk Rug] [01006F800232712D][v0].png");   // a DLC's file
        put(cs, "icon/Animal Crossing New Horizons [01006F8002326000][v0].png");
        put(cs, "icon/notes.txt");
        same(cs, FrontendMedia.systemDir(cocoon), "the frontend's own folder picked");
        same(cs, FrontendMedia.systemDir(new File(cocoon, "downloaded_media")), "downloaded_media picked");
        same(cs, FrontendMedia.systemDir(cs), "the switch folder picked");
        same(null, FrontendMedia.systemDir(root), "a folder with no frontend's pictures");
        same("Cocoon", FrontendMedia.layout(cs), "Cocoon's layout");
        same("icon/Mario Kart 8 Deluxe [0100152000022800][v1507328] (4.52 GB).png", found(cs, FrontendMedia.COVER, MK, "Mario Kart 8 Deluxe"), "a cover named with the update's ID");
        same("icon/Second [0400ABCDEF012800][v65536].png", found(cs, FrontendMedia.COVER, "0400ABCDEF012000", "Other name"), "a Switch 2 game's cover by its ID");
        same("hero/Mario Kart 8 Deluxe [0100152000022000][v0] (6.77 GB).png", found(cs, FrontendMedia.BANNER, MK, "Mario Kart 8 Deluxe"), "Cocoon's hero is the banner");
        same("screenshot_title/Pokemon Brilliant Diamond [0100000011D90000][v0].jpg", found(cs, FrontendMedia.BANNER, BDSP, "Pokémon Brilliant Diamond"), "no hero: the title screen");
        same("icon/pinned_dev_nxnative_android_peanuts_game-0100F43008C44000.jpg", found(cs, FrontendMedia.COVER, ZA, "Pokémon Legends: Z-A"), "a pinned shortcut by its ID");
        same("icon/Animal Crossing New Horizons [01006F8002326000][v0].png", found(cs, FrontendMedia.COVER, ACNH, "Animal Crossing: New Horizons"), "the game's own ID before its DLC's");
        same(null, found(cs, FrontendMedia.COVER, "0100A3D008C5C000", "Mario Kart 8 Deluxe"), "another game's ID never matches by title");
        same(null, found(cs, FrontendMedia.BANNER, ACNH, "Animal Crossing: New Horizons"), "no banner of that game");

        // ES-DE: ES-DE/downloaded_media/switch/<type>/<file name>.png|jpg, a game in a subfolder in the same subfolder
        File esde = new File(root, "ES-DE");
        File es = new File(esde, "downloaded_media/switch");
        put(es, "covers/Super Mario Odyssey.png");
        put(es, "miximages/Super Mario Odyssey.png");
        put(es, "fanart/Super Mario Odyssey.jpg");
        put(es, "screenshots/Super Mario Odyssey.png");
        put(es, "covers/Zelda/The Legend of Zelda - Tears of the Kingdom (EU).png");
        put(es, "titlescreens/The Legend of Zelda - Tears of the Kingdom (EU).png");
        put(es, "covers/Splatoon 3 [0100C2500FC20000].png");
        same(es, FrontendMedia.systemDir(esde), "ES-DE's folder picked");
        same("ES-DE", FrontendMedia.layout(es), "ES-DE's layout");
        same("covers/Super Mario Odyssey.png", found(es, FrontendMedia.COVER, "0100000000010000", "SUPER MARIO ODYSSEY™", "Super Mario Odyssey"), "the box front by the game file's name");
        same("fanart/Super Mario Odyssey.jpg", found(es, FrontendMedia.BANNER, "0100000000010000", "x", "Super Mario Odyssey"), "fanart before a screenshot");
        same("covers/Zelda/The Legend of Zelda - Tears of the Kingdom (EU).png", found(es, FrontendMedia.COVER, "0100F2C0115B6000", "The Legend of Zelda: Tears of the Kingdom"), "a subfolder, by the title");
        same("titlescreens/The Legend of Zelda - Tears of the Kingdom (EU).png", found(es, FrontendMedia.BANNER, "0100F2C0115B6000", "The Legend of Zelda: Tears of the Kingdom"), "the title screen as the banner");
        same(null, found(es, FrontendMedia.COVER, "0100C2500FC21000", "Splatoon 3"), "a name with another ID is not this game's, by title or not");
        same("covers/Splatoon 3 [0100C2500FC20000].png", found(es, FrontendMedia.COVER, "0100c2500fc20000", ""), "the ID in any case");

        File neo = new File(root, "NeoStation");
        File ns = new File(neo, "media/switch");
        put(ns, "box2d/Démo A [0100ABCD00002000].png");
        put(ns, "fanarts/Démo A [0100ABCD00002000].webp");
        put(ns, "screenshots/Démo A [0100ABCD00002000].png");
        put(ns, "screenshots/Demo B.jpg");
        same(ns, FrontendMedia.systemDir(neo), "NeoStation's user-data folder picked");
        same(ns, FrontendMedia.systemDir(new File(neo, "media")), "NeoStation's media folder picked");
        same(ns, FrontendMedia.systemDir(ns), "NeoStation's Switch folder picked");
        same("NeoStation", FrontendMedia.layout(ns), "NeoStation's layout");
        same("box2d/Démo A [0100ABCD00002000].png",
                found(ns, FrontendMedia.COVER, "0100ABCD00002000", "Different title"), "NeoStation cover by the exported title ID");
        same("fanarts/Démo A [0100ABCD00002000].webp",
                found(ns, FrontendMedia.BANNER, "0100ABCD00002000", "Démo: A"), "NeoStation fanart before screenshots");
        same("screenshots/Demo B.jpg", found(ns, FrontendMedia.BANNER, "0100ABCD00004000", "Demo B"),
                "NeoStation screenshot when fanart is missing");
        File screenshotsOnly = new File(root, "screenshots-only/media/switch");
        put(screenshotsOnly, "screenshots/Demo B.jpg");
        same("NeoStation", FrontendMedia.layout(screenshotsOnly), "NeoStation with only screenshots scraped");
        put(screenshotsOnly, "covers/Demo B.png");
        same("ES-DE", FrontendMedia.layout(screenshotsOnly), "ES-DE with covers and screenshots under media/switch");
        File esScreenshots = new File(esde, "custom/downloaded_media/switch");
        put(esScreenshots, "screenshots/Demo B.jpg");
        same("ES-DE", FrontendMedia.layout(esScreenshots), "ES-DE with only screenshots scraped");

        File art = new File(root, "Art/switch");
        put(art, "cartridges/Action/Example.webp");
        same(art, FrontendMedia.systemDir(art.getParentFile()), "only cartridges");
        same("cartridges/Action/Example.webp", found(art, FrontendMedia.CARD, MK, "", "Example"), "local cartridge by filename");
        same(null, found(art, FrontendMedia.COVER, MK, "", "Example"), "a cartridge never becomes a shortcut");
        put(art, "physicalmedia/" + ACNH + ".jpeg");
        same("physicalmedia/" + ACNH + ".jpeg", found(art, FrontendMedia.CARD, ACNH, ""), "physical media");

        // the IDs a game's update and DLC carry
        same(MK, FrontendMedia.owner("0100152000022800"), "an update's game");
        same(ACNH, FrontendMedia.owner("01006F800232712D"), "a DLC's game");
        same(ACNH, FrontendMedia.owner("01006F8002327800"), "a DLC numbered 800 is still a DLC");
        same(MK, FrontendMedia.owner(MK), "a game is its own");
        same("pokemonlegendsza", FrontendMedia.plain("Pokémon Legends: Z-A"), "accents and signs left out");
        same("pokemonlegendsza", FrontendMedia.plain("Pokemon Legends Z-A [0100F43008C44000][v0] (4.02 GB)"), "brackets left out");
        System.out.println("ok");
    }
}
