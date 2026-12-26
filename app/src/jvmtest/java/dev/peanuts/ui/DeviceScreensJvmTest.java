// DeviceScreens on the JVM (tests/test_screens_page.py); prints "ok <n>" or throws
package dev.peanuts.ui;

import java.util.ArrayList;
import java.util.List;

public final class DeviceScreensJvmTest {
    private static int n;

    private static void eq(Object want, Object got) {
        n++;
        if (!String.valueOf(want).equals(String.valueOf(got))) throw new AssertionError("\nwant: " + want + "\n got: " + got);
    }

    private static void yes(boolean b, String what) { n++; if (!b) throw new AssertionError(what); }

    /** The screens of the picture (not the body, a stand or a fold): word > group, back to front */
    private static String screens(DeviceScreens.Kind k, DeviceScreens.State s) {
        List<String> out = new ArrayList<>();
        for (DeviceScreens.Box b : DeviceScreens.picture(k, s)) if (b.word != null) out.add(b.word + " > " + b.group);
        return String.join(", ", out);
    }

    private static DeviceScreens.State state() {
        DeviceScreens.State s = new DeviceScreens.State();
        s.beside = true;   // the defaults: Companion beside the game on, no TV
        return s;
    }

    public static void main(String[] a) {
        DeviceScreens.Kind TWO = DeviceScreens.Kind.TWO_SCREENS, PHONE = DeviceScreens.Kind.PHONE, FOLD = DeviceScreens.Kind.FOLDABLE;

        // the kind: a second screen first, then a hinge with a nearly square screen, a gamepad built in, the screen's size
        eq(TWO, DeviceScreens.kind(true, true, true, 900, 1600));
        eq(FOLD, DeviceScreens.kind(false, true, false, 673, 841));   // a book foldable open
        eq(PHONE, DeviceScreens.kind(false, true, false, 411, 914));   // Android's emulator (a hinge sensor on every phone), a foldable closed, a flip open
        eq(DeviceScreens.Kind.HANDHELD, DeviceScreens.kind(false, false, true, 400, 860));
        eq(DeviceScreens.Kind.TABLET, DeviceScreens.kind(false, false, false, 600, 960));
        eq(PHONE, DeviceScreens.kind(false, false, false, 411, 914));

        // two screens: the game on top, the companion below; Swap screens trades them; no TV
        DeviceScreens.State s = state();
        eq("Game > Second screen, Companion > Companion, No TV > TV", screens(TWO, s));
        yes(DeviceScreens.line(TWO, s).contains("game is on the top screen and its companion on the bottom one"), "two screens, the line");
        s.swap = true;
        List<DeviceScreens.Box> p = DeviceScreens.picture(TWO, s);
        yes(p.get(0).look == DeviceScreens.Look.GAME && p.get(0).t > 0.5f && p.get(1).look == DeviceScreens.Look.COMPANION && p.get(1).t < 0.1f, "swapped: the game below");
        yes(DeviceScreens.line(TWO, s).contains("on the bottom screen and its companion on the top one"), "swapped, the line");
        s.swap = false;

        // a TV: what Android sends it; Play on the TV: the game there, the companion below, the top screen off; Companion: the companion there
        s.tv = true;
        eq("Game > Second screen, Companion > Companion, Android > TV", screens(TWO, s));
        s.tvPlay = true;
        eq("Off > TV, Companion > Companion, Game > TV", screens(TWO, s));
        s.tvCompanion = true;   // Play on the TV comes first (CompanionDisplayController.companionDisplay)
        eq("Off > TV, Companion > Companion, Game > TV", screens(TWO, s));
        s.tvPlay = false;
        eq("Game > Second screen, Android > Second screen, Companion > TV", screens(TWO, s));
        yes(DeviceScreens.line(TWO, s).endsWith("its companion on the TV."), "the companion on the TV, the line");

        // a clip-on screen sits above the built-in one: games start on the built-in screen below it, Swap screens puts them on the clip-on screen
        s = state();
        s.clipOn = true;
        p = DeviceScreens.picture(TWO, s);
        yes(p.get(0).look == DeviceScreens.Look.GAME && p.get(0).t > 0.4f && p.get(1).look == DeviceScreens.Look.COMPANION && p.get(1).t < 0.1f, "clip-on: the game below, the companion above");
        eq("While you play, the game is on the bottom screen and its companion on the top one.", DeviceScreens.line(TWO, s));
        s.swap = true;
        p = DeviceScreens.picture(TWO, s);
        yes(p.get(0).look == DeviceScreens.Look.GAME && p.get(0).t < 0.1f && p.get(0).says.startsWith("Top screen"), "clip-on, swapped: the game above");
        eq("While you play, the game is on the top screen and its companion on the bottom one.", DeviceScreens.line(TWO, s));
        s.tv = true;
        s.tvPlay = true;   // the built-in screen goes black, wherever it sits
        p = DeviceScreens.picture(TWO, s);
        yes(p.get(0).look == DeviceScreens.Look.OFF && p.get(0).t > 0.4f && p.get(1).look == DeviceScreens.Look.COMPANION && p.get(1).t < 0.1f, "clip-on, Play on the TV");
        eq("While you play, the game is on the TV and its companion on the top screen. The bottom screen is off.", DeviceScreens.line(TWO, s));

        // one screen: the game and the companion beside it (BesideLayout's side by side), or the game alone
        s = state();
        eq("Game > Display, Companion > Companion, No TV > TV", screens(PHONE, s));
        p = DeviceScreens.picture(PHONE, s);
        eq(DeviceScreens.Look.SHELL, p.get(0).look);
        float gw = p.get(1).r - p.get(1).l, cw = p.get(2).r - p.get(2).l;
        yes(p.get(2).l > p.get(1).r - 0.001f && gw > cw * 1.3f, "the game at the left and bigger, the companion beside it");
        yes(DeviceScreens.line(PHONE, s).startsWith("With a controller connected"), "beside, the line");
        s.beside = false;
        eq("Game > Display, No TV > TV", screens(PHONE, s));
        yes(DeviceScreens.line(PHONE, s).contains("in-game menu"), "the game alone: the in-game menu opens the companion");
        s.beside = true;
        // a foldable stacks them (the game on top) and has its fold
        p = DeviceScreens.picture(FOLD, s);
        yes(p.get(2).t > p.get(1).b - 0.001f && Math.abs((p.get(1).r - p.get(1).l) - (p.get(2).r - p.get(2).l)) < 0.001f, "a foldable: the companion below the game");
        yes(p.get(3).look == DeviceScreens.Look.FOLD, "a foldable has its fold");
        // a TV on a phone: Play on the TV takes the phone's whole screen for the companion, Companion leaves the game alone on it
        s.tv = true;
        s.tvPlay = true;
        eq("Companion > Companion, Game > TV", screens(PHONE, s));
        eq("While you play, the game is on the TV and its companion on this phone.", DeviceScreens.line(PHONE, s));
        s.tvPlay = false;
        s.tvCompanion = true;
        eq("Game > Display, Companion > TV", screens(PHONE, s));
        eq("While you play, the game is on this phone and its companion on the TV.", DeviceScreens.line(PHONE, s));
        // a screen without an answer yet, and the pictures of the question (ScreenAsk)
        s.tvCompanion = false;
        s.tvPlay = s.tvAsk = true;
        yes(DeviceScreens.line(PHONE, s).startsWith("When a game plays, Peanuts asks what the TV shows"), "not answered, the line");
        s.tvAsk = false;
        s.noCompanion = true;
        eq("Off > Display, Game > TV", screens(PHONE, s));
        s.tvPlay = false;
        s.beside = false;
        s.tvSame = true;
        eq("Game > Display, Game > TV", screens(PHONE, s));

        // every box inside the picture, every screen with words to say and a group of Screens
        for (DeviceScreens.Kind k : DeviceScreens.Kind.values()) for (int bits = 0; bits < 64; bits++) {
            DeviceScreens.State x = new DeviceScreens.State();
            x.swap = (bits & 1) != 0; x.tv = (bits & 2) != 0; x.tvPlay = (bits & 4) != 0; x.tvCompanion = (bits & 8) != 0; x.beside = (bits & 16) != 0; x.clipOn = (bits & 32) != 0;
            int companions = 0;
            for (DeviceScreens.Box b : DeviceScreens.picture(k, x)) {
                yes(b.l >= 0 && b.t >= 0 && b.r <= 1 && b.b <= 1 && b.l < b.r && b.t < b.b, k + " " + b + " inside the picture");
                if (b.word != null) yes(b.group != null && b.says != null && !b.says.isEmpty(), k + " " + b + " leads somewhere and says what it is");
                if (b.look == DeviceScreens.Look.COMPANION) companions++;
                if (b.group != null) yes(b.group.equals(DeviceScreens.SECOND) ? k == TWO : true, k + " " + b + ": Second screen only where there is one");
            }
            yes(companions == 1 || (companions == 0 && k != TWO && !x.beside && !(x.tv && (x.tvPlay || x.tvCompanion))), k + " " + bits + ": the companion once");
            String line = DeviceScreens.line(k, x);
            yes(!line.contains("—") && !line.contains("–") && !line.contains("·"), "no dashes or dots: " + line);
        }

        // the line for the rows a device without a second screen leaves out
        eq("null", String.valueOf(DeviceScreens.missing(TWO)));
        eq("Bottom screen, Games without a companion, Swap screens and Match main screen brightness are for a second screen built into the device. This phone has none.", DeviceScreens.missing(PHONE));

        System.out.println("ok " + n);
    }
}
