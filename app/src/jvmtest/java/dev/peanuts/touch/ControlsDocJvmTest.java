package dev.peanuts.touch;

import java.util.List;

/** ControlsDoc and Defaults on the JVM (no argument; prints "ok" or throws): the format's round trip, what reading refuses and why, the host bits, and the
 *  defaults P1 / P2 inside the view on screens of every shape. */
public final class ControlsDocJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    private static boolean near(float a, float b) { return Math.abs(a - b) < 0.01f; }

    private static String refused(String json) {
        try { ControlsDoc.read(json); } catch (IllegalArgumentException e) { return e.getMessage(); }
        throw new AssertionError("read: " + json);
    }

    private static String doc(String controls) {
        return "{\"format\": \"peanuts-controls\", \"version\": 1, \"screens\": {\"20x9\": {\"controls\": [" + controls + "]}}}";
    }

    public static void main(String[] args) {
        // ---- round trip: what is written reads back the same, numbers to 5 decimals
        ControlsDoc d = new ControlsDoc();
        d.name = "Mine \"quoted\"";
        d.look.colors.put("a", "#CD2D2D");
        d.look.opacity = 0.7f;
        List<ControlsDoc.Control> cs = Defaults.controls(true);
        cs.get(0).size = 2.5f; cs.get(1).shown = false; cs.get(9).presses = List.of("a", "b");
        cs.get(13).mode = "swipe";
        d.screens.put("20x9", cs);
        d.screens.put("9x20", Defaults.controls(false));
        String text = d.write();
        ControlsDoc back = ControlsDoc.read(text);
        check(back.name.equals(d.name) && back.look.colors.equals(d.look.colors) && Math.abs(back.look.opacity - 0.7f) < 1e-6 && Float.isNaN(back.look.size), "name and look come back");
        check(back.screens.keySet().equals(d.screens.keySet()), "both screens come back");
        check(back.screens.get("20x9").equals(cs) && back.screens.get("9x20").equals(Defaults.controls(false)), "every control comes back as it was");
        check(back.write().equals(text), "written again, the same text");
        check(text.contains("\"format\": \"peanuts-controls\"") && text.contains("\"version\": 1"), "the format is named");
        check(ControlsDoc.read(text.replace("\"name\":", "\"later\": {\"x\": [1, 2]}, \"name\":")).screens.size() == 2, "an unknown field is ignored");

        // ---- the format's limits
        check(refused("not json").equals("This file is not an on-screen controller layout."), "not JSON: the player's words");
        check(refused("{\"format\": \"something else\", \"version\": 1}").equals("This file is not an on-screen controller layout."), "another format");
        check(refused("[1, 2]").startsWith("This file is not"), "not an object");
        check(refused("{\"format\": \"peanuts-controls\", \"version\": 2}").contains("newer version"), "a newer version is refused, saying so");
        check(refused(doc("{\"id\": \"a\", \"x\": 1.2, \"y\": 0.5}")).contains("outside the screen"), "x past the screen");
        check(refused(doc("{\"id\": \"a\", \"x\": 0.5}")).contains("outside the screen"), "no y");
        check(refused(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5, \"size\": 4.5}")).contains("0.5 to 4.0"), "size above 4.0");
        check(refused(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5, \"size\": 0.4}")).contains("0.5 to 4.0"), "size below 0.5");
        check(ControlsDoc.read(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5, \"size\": 4.0}")).screens.get("20x9").get(0).size == 4f, "4.0 is in");
        check(refused(doc("{\"id\": \"zz\", \"x\": 0.5, \"y\": 0.5}")).contains("(zz)"), "an unknown id is named");
        check(refused(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5}, {\"id\": \"a\", \"x\": 0.2, \"y\": 0.5}")).contains("twice"), "an id twice");
        check(refused(doc("{\"id\": \"a\", \"kind\": \"stick\", \"x\": 0.5, \"y\": 0.5}")).contains("wrong kind"), "a kind that does not fit the id");
        check(refused(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5, \"presses\": [\"home\"]}")).contains("(home)"), "presses a button the host has no bit for");
        check(refused(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5, \"presses\": []}")).contains("presses nothing"), "presses nothing");
        check(refused(doc("{\"id\": \"extra1\", \"x\": 0.5, \"y\": 0.5}")).contains("presses nothing"), "an added button needs its presses");
        check(ControlsDoc.read(doc("{\"id\": \"extra1\", \"x\": 0.5, \"y\": 0.5, \"presses\": [\"a\", \"b\"]}")).screens.get("20x9").get(0).bits() == 3, "an added button pressing A and B");
        check(refused(doc("{\"id\": \"stick_l\", \"x\": 0.5, \"y\": 0.5, \"mode\": \"swipe\"}")).contains("mode"), "swipe is the right stick's only");
        check(ControlsDoc.read(doc("{\"id\": \"stick_r\", \"x\": 0.5, \"y\": 0.5, \"mode\": \"swipe\"}")).screens.get("20x9").get(0).mode.equals("swipe"), "the right stick swipes");
        check(refused(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5, \"shown\": \"yes\"}")).contains("shown"), "shown is true or false");
        // the D-pad's style: round unless the file says cross; only a cross is written, so a round D-pad's text is as before; a style this version does not know is round
        ControlsDoc.Control dr = ControlsDoc.read(doc("{\"id\": \"dpad\", \"x\": 0.2, \"y\": 0.7}")).screens.get("20x9").get(0);
        check(ControlsDoc.ROUND.equals(dr.style), "no style: round");
        ControlsDoc crossDoc = ControlsDoc.read(doc("{\"id\": \"dpad\", \"x\": 0.2, \"y\": 0.7, \"style\": \"cross\"}"));
        check(ControlsDoc.CROSS.equals(crossDoc.screens.get("20x9").get(0).style), "style cross is read");
        check(crossDoc.write().contains("\"style\": \"cross\"") && ControlsDoc.read(crossDoc.write()).screens.get("20x9").get(0).equals(crossDoc.screens.get("20x9").get(0)), "a cross is written and read back");
        check(!ControlsDoc.read(doc("{\"id\": \"dpad\", \"x\": 0.2, \"y\": 0.7}")).write().contains("style"), "round is not written");
        check(ControlsDoc.ROUND.equals(ControlsDoc.read(doc("{\"id\": \"dpad\", \"x\": 0.2, \"y\": 0.7, \"style\": \"wavy\"}")).screens.get("20x9").get(0).style), "an unknown style is round");
        check(ControlsDoc.read(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5, \"style\": \"cross\"}")).screens.get("20x9").get(0).style == null, "a button has no style");
        check(!dr.equals(crossDoc.screens.get("20x9").get(0)), "the style counts in equals (the same D-pad, round and cross)");
        // a cross's shape: its arm width, its reach across and up and down, its centre; written only when changed, read back, copied, out of 50 to 150 % refused
        ControlsDoc.Control asBefore = crossDoc.screens.get("20x9").get(0);
        check(asBefore.arm == 1 && asBefore.wide == 1 && asBefore.tall == 1 && !asBefore.centre && !crossDoc.write().contains("\"wide\"") && !crossDoc.write().contains("centre"), "a cross as before unless shaped");
        ControlsDoc shapedDoc = ControlsDoc.read(doc("{\"id\": \"dpad\", \"x\": 0.2, \"y\": 0.7, \"style\": \"cross\", \"arm\": 0.6, \"wide\": 1.4, \"tall\": 0.8, \"centre\": true}"));
        ControlsDoc.Control shaped = shapedDoc.screens.get("20x9").get(0);
        check(shaped.arm == 0.6f && shaped.wide == 1.4f && shaped.tall == 0.8f && shaped.centre, "the shape is read");
        check(ControlsDoc.read(shapedDoc.write()).screens.get("20x9").get(0).equals(shaped) && shaped.copy().equals(shaped) && !shaped.equals(asBefore), "the shape is written, copied and counts in equals");
        check(refused(doc("{\"id\": \"dpad\", \"x\": 0.2, \"y\": 0.7, \"wide\": 1.6}")).contains("50 to 150 %"), "a reach past 150 % is refused");
        check(refused(doc("{\"id\": \"dpad\", \"x\": 0.2, \"y\": 0.7, \"centre\": \"yes\"}")).contains("centre"), "centre is true or false");
        check(!ControlsDoc.read(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5, \"wide\": 1.4}")).write().contains("wide"), "a button has no shape");
        // a control's own look: color and opacity, written only when set, read back; a bad one refused with the player's words
        ControlsDoc.Control own = ControlsDoc.read(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5, \"color\": \"#2EB88A\", \"opacity\": 0.35}")).screens.get("20x9").get(0);
        check("#2EB88A".equals(own.color) && own.opacity == 0.35f, "its own color and opacity");
        ControlsDoc ownDoc = ControlsDoc.read(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5, \"color\": \"#2EB88A\", \"opacity\": 0.35}"));
        check(ControlsDoc.read(ownDoc.write()).screens.get("20x9").get(0).equals(own), "written and read back");
        ControlsDoc.Control plain = ControlsDoc.read(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5}")).screens.get("20x9").get(0);
        check(plain.color == null && Float.isNaN(plain.opacity) && !plain.equals(own), "none: as the others");
        check(!ControlsDoc.read(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5}")).write().contains("\"color\"") && !ControlsDoc.read(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5}")).write().contains("\"opacity\""), "not written when not set");
        check(refused(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5, \"color\": \"green\"}")).contains("colour"), "a control's colour is #RRGGBB");
        check(refused(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5, \"opacity\": 0.05}")).contains("10 to 100 %"), "a control's opacity is 10 to 100 %");
        check(refused(doc("{\"id\": \"a\", \"x\": 0.5, \"y\": 0.5, \"opacity\": \"half\"}")).contains("10 to 100 %"), "an opacity is a number");
        check(refused("{\"format\": \"peanuts-controls\", \"version\": 1, \"screens\": {\"wide\": {\"controls\": []}}}").contains("no size"), "a screen key is a shape");
        check(refused("{\"format\": \"peanuts-controls\", \"version\": 1, \"look\": {\"base\": \"red\"}}").contains("colour"), "a colour is #RRGGBB");
        check(refused("{\"format\": \"peanuts-controls\", \"version\": 1, \"look\": {\"opacity\": 3}}").contains("opacity"), "the opacity's range");
        StringBuilder many = new StringBuilder();
        for (int i = 1; i <= 25; i++) many.append(i > 1 ? ", " : "").append("{\"id\": \"extra").append(i).append("\", \"x\": 0.5, \"y\": 0.5, \"presses\": [\"a\"]}");
        check(refused(doc(many.toString())).contains("more than 24"), "at most 24 controls go to the host");
        check(ControlsDoc.read(doc(many.toString().substring(0, many.lastIndexOf(", {")) + ", {\"id\": \"home\", \"x\": 0.5, \"y\": 0.5}")).screens.get("20x9").size() == 25,
                "24 to the host and Home beside them");

        // ---- defaults: SPEC's places, Home and Capture hidden, a button presses itself
        ControlsDoc.Control a1 = Defaults.control("a", true), a2 = Defaults.control("a", false);
        check(a1.x == 0.962f && a1.y == 0.556f && a2.x == 0.885f && a2.y == 0.634f, "A's places in P1 and P2");
        check(Defaults.control("stick_r", true).x == 0.755f && Defaults.control("r3", false).y == 0.889f, "the right stick and R3");
        check(!Defaults.control("home", true).shown && !Defaults.control("capture", false).shown, "Home and Capture hidden");
        check(Defaults.controls(true).size() == ControlsDoc.IDS.length, "every id once");
        for (int i = 0; i < ControlsDoc.IDS.length; i++) check(Defaults.controls(true).get(i).id.equals(ControlsDoc.IDS[i]), "in the host's order");
        check(a1.bits() == 1 && Defaults.control("minus", true).bits() == 1 << 11 && Defaults.control("dpad", true).bits() == 0xF000L && Defaults.control("r3", true).bits() == 1 << 5,
                "the host bits (DM_BTN_*)");
        check(Defaults.control("extra1", true) == null, "an added button has no default");

        // ---- every default control inside the view, on each screen shape, at the overall sizes the panel offers
        int[][] screens = {{2400, 1080}, {1080, 2400}, {2048, 1536}, {1536, 2048}, {2316, 904}, {904, 2316}, {2176, 1812}, {1920, 720}, {1920, 1080}, {2960, 1080}};
        for (int[] s : screens)
            for (float scale : new float[] {0.6f, 1f, 1.5f}) {
                float u = 3f, px = u * scale * Math.min(1f, s[1] / u / 340f);
                List<ControlsDoc.Control> def = Defaults.controls(s[0] >= s[1], Defaults.band(s[1], px, 1), 1);
                float[][] at = ControlsDoc.place(def, s[0], s[1], px, true);
                int drawn = 0;
                for (int i = 0; i < def.size(); i++) {
                    if (at[2][i] == 0) continue;
                    drawn++;
                    String where = s[0] + "x" + s[1] + " at " + scale + ": " + def.get(i).id;
                    check(at[0][i] - at[2][i] >= -0.01f && at[0][i] + at[2][i] <= s[0] + 0.01f, where + " inside the view across");
                    check(at[1][i] - at[2][i] >= -0.01f && at[1][i] + at[2][i] <= s[1] + 0.01f, where + " inside the view down");
                }
                check(drawn == 15, "15 drawn, Home and Capture not");
            }
        // a tall landscape screen (2352x2172, u = 3): the shoulders stay in the old bottom band of 380 units, as before; a phone keeps the whole view
        float tallBand = Defaults.band(2172, 3f, 1), phoneBand = Defaults.band(1080, 3f * Math.min(1f, 1080 / 3f / 340f), 1);
        check(Math.abs(tallBand - 1140f / 2172f) < 1e-5f && phoneBand == 1f, "the band: 380 units on a tall screen, the whole view on a phone");
        float zlTall = Defaults.control("zl", true, tallBand, 1).y * 2172;
        check(zlTall > 1100 && zlTall < 1300, "ZL in the bottom band of a tall landscape screen, not at 17 % of the height");
        check(Defaults.control("zl", true, 1f, 1f).y == 0.169f && Defaults.control("zl", false, tallBand, 1).y == 0.838f, "a phone and a portrait view are as they were");
        // ---- a large screen: every default control larger, its place in thumb reach, nothing pushed out of its place (screens in inches, 135 units each)
        check(Defaults.size(824, 371) == 1f && Defaults.size(731, 411) == 1f, "a phone and a Thor: as they were");
        check(near(Defaults.size(6.2f * 135, 5.2f * 135), 1.156f) && near(Defaults.size(6.8f * 135, 4.2f * 135), 1.142f), "a foldable's inner screen and 8 inches");
        check(near(Defaults.size(9.3f * 135, 5.8f * 135), 1.566f) && Defaults.size(11.3f * 135, 7.1f * 135) == 1.75f && Defaults.size(27 * 135, 15 * 135) == 1.75f, "11 inches, 13 inches, a monitor");
        for (float[] in : new float[][] {{6.2f, 5.2f}, {5.2f, 6.2f}, {6.8f, 4.2f}, {4.2f, 6.8f}, {9.3f, 5.8f}, {5.8f, 9.3f}, {8.8f, 6.6f}, {11.3f, 7.1f}, {10.4f, 7.8f}, {7.8f, 10.4f}}) {
            float u = 2f;
            int w = Math.round(in[0] * 135 * u), h = Math.round(in[1] * 135 * u);
            boolean land = w >= h;
            float size = Defaults.size(w / u, h / u);
            List<ControlsDoc.Control> def = Defaults.controls(land, Defaults.band(h, u, size), size);
            float[][] at = ControlsDoc.place(def, w, h, u, true);
            for (int i = 0; i < def.size(); i++) {
                String where = in[0] + "x" + in[1] + " in: " + def.get(i).id;
                check(def.get(i).size == size, where + " at the screen's size");
                if (at[2][i] == 0) continue;
                check(at[0][i] - at[2][i] >= -0.01f && at[0][i] + at[2][i] <= w + 0.01f && at[1][i] - at[2][i] >= -0.01f && at[1][i] + at[2][i] <= h + 0.01f, where + " inside the view");
                for (int j = 0; j < i; j++) {
                    if (at[2][j] == 0) continue;
                    check(Math.hypot(at[0][i] - at[0][j], at[1][i] - at[1][j]) >= at[2][i] + at[2][j] - 0.5f, where + " clear of " + def.get(j).id);
                }
                String id = def.get(i).id;
                if (land && (id.equals("stick_l") || id.equals("a") || id.equals("dpad") || id.equals("stick_r"))) {   // from the nearer side and the bottom edge
                    double side = Math.min(at[0][i], w - at[0][i]) / u / 135, up = (h - at[1][i]) / u / 135;
                    check(side <= 2.8 && up >= 0.5 && up <= 3.2, where + String.format(" in thumb reach: %.2f in from the side, %.2f in up", side, up));
                }
            }
            // what the editor starts from is what is drawn, sizes included, and stays so once it is a layout of the player's own (placed, never the default again)
            ControlsDoc mine = new ControlsDoc();
            mine.screens.put("20x9", def);
            float[][] edited = ControlsDoc.place(ControlsDoc.read(mine.write()).screens.get("20x9"), w, h, u, false);
            check(near(edited[2][9], at[2][9]), "an edited layout keeps the size");
        }
        // a document nested far deeper than any layout is refused as an IllegalArgumentException, not a StackOverflowError
        StringBuilder deep = new StringBuilder();
        for (int i = 0; i < 100000; i++) deep.append('[');
        check(refused(deep.toString()).startsWith("This file is not"), "deep nesting refused");
        deep.setLength(0);
        for (int i = 0; i < 100000; i++) deep.append("{\"a\":");
        check(refused(deep.toString()).startsWith("This file is not"), "deep objects refused");
        // a placed control is never pushed: only the defaults are
        List<ControlsDoc.Control> two = List.of(ControlsDoc.control("a", 0.5f, 0.5f), ControlsDoc.control("b", 0.5f, 0.5f));
        check(ControlsDoc.place(two, 1000, 1000, 3, false)[0][1] == 500f, "placed: left where it is");
        check(ControlsDoc.place(two, 1000, 1000, 3, true)[0][1] != 500f, "default: pushed apart");
        // ---- Turbo and macro: read, written and kept; what they cannot be is refused
        String timed = "{\"format\":\"peanuts-controls\",\"version\":1,\"screens\":{\"20x9\":{\"controls\":[{\"id\":\"a\",\"x\":0.5,\"y\":0.5,%s}]}}}";
        ControlsDoc.Control tu = ControlsDoc.read(ControlsDoc.read(String.format(timed, "\"turbo\":10")).write()).screens.get("20x9").get(0);
        check(tu.turbo == 10 && tu.timed() && tu.allBits() == 1 && ControlsDoc.label(tu).equals("A»") && tu.copy().equals(tu), "turbo kept");
        String steps = "\"macro\":[{\"presses\":[\"a\",\"b\"],\"hold\":100,\"pause\":0,\"later\":1},{\"presses\":[\"x\"]},{\"presses\":[\"zl\"]}]";
        ControlsDoc.Control ma = ControlsDoc.read(ControlsDoc.read(String.format(timed, steps)).write()).screens.get("20x9").get(0);
        check(ma.macro.size() == 3 && ma.macro.get(0).hold == 100 && ma.macro.get(0).pause == 0 && ma.macro.get(1).hold == ControlsDoc.HOLD
                && ma.macro.get(1).pause == ControlsDoc.PAUSE && ma.bits() == 1 && ma.allBits() == (1 | 2 | 4 | 1 << 8), "a macro kept, its presses aside");
        check(Integer.valueOf(1).equals(ma.macro.get(0).extra.get("later")) && ControlsDoc.label(ma).equals("A+B›X…"), "a step's unknown field kept; its label: " + ControlsDoc.label(ma));
        ControlsDoc.Control mc = ma.copy();
        mc.macro.get(0).hold = 50;
        check(ma.macro.get(0).hold == 100 && !mc.equals(ma), "a copy is its own");
        ControlsDoc.Control sl = ControlsDoc.read(ControlsDoc.read(String.format(timed, "\"turbo\":5,\"turboSeconds\":10")).write()).screens.get("20x9").get(0);
        check(sl.turbo == 5 && sl.turboSeconds == 10 && sl.copy().equals(sl) && !sl.equals(tu) && tu.turboSeconds == 1, "a turbo over several seconds kept");
        check(!ControlsDoc.read(String.format(timed, "\"turbo\":10")).write().contains("turboSeconds"), "presses a second are written without the seconds");
        ControlsDoc.Control tg = ControlsDoc.read(ControlsDoc.read(String.format(timed, "\"toggle\":true")).write()).screens.get("20x9").get(0);
        check(tg.toggle && tg.timed() && tg.allBits() == 1 && tg.copy().equals(tg) && ControlsDoc.label(tg).equals("A\u2022"), "a toggle kept: " + ControlsDoc.label(tg));
        check(!ControlsDoc.read(String.format(timed, "\"toggle\":true," + steps)).screens.get("20x9").get(0).toggle && !tu.toggle, "a macro has none");
        check(!ControlsDoc.read(String.format(timed, "\"turbo\":10")).write().contains("toggle"), "written only when on");
        check(!ControlsDoc.read(String.format(timed, "\"shown\":true")).write().contains("turbo"), "a button without them is written as before");
        for (String bad : new String[] {"\"turbo\":31", "\"toggle\":1", "\"turbo\":61,\"turboSeconds\":2", "\"turbo\":1,\"turboSeconds\":0", "\"turbo\":1,\"turboSeconds\":61", "\"turbo\":-1", "\"turbo\":2.5", "\"turbo\":\"x\"", "\"macro\":[]", "\"macro\":{}", "\"macro\":[1]", "\"macro\":[{\"presses\":[]}]",
                "\"macro\":[{\"presses\":[\"q\"]}]", "\"macro\":[{\"presses\":[\"a\"],\"hold\":0}]", "\"macro\":[{\"presses\":[\"a\"],\"pause\":10001}]"})
            check(refused(String.format(timed, bad)).startsWith("This layout cannot be used"), "refused: " + bad);
        System.out.println("ok");
    }
}
