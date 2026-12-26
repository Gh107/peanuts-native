// a test of the fork's own classes (which display is a screen of the device and which a TV, GitHub issue #358)
package dev.peanuts.screens;

/** ScreenRole on the JVM (no argument; prints "ok" or throws) */
public final class ScreenRoleJvmTest {
    private static void check(int got, int want, String what) {
        if (got != want) throw new AssertionError(what + ": got " + ScreenRole.name(got) + ", want " + ScreenRole.name(want));
    }

    private static void yes(boolean got, String what) { if (!got) throw new AssertionError(what + ": got false, want true"); }

    private static void no(boolean got, String what) { if (got) throw new AssertionError(what + ": got true, want false"); }

    private static void near(double got, double want, String what) {
        if (Math.abs(got - want) > 0.05) throw new AssertionError(what + ": got " + got + ", want " + want);
    }

    private static void size(int[] got, int[] want, String what) {
        String g = got == null ? "window" : got[0] + "x" + got[1], w = want == null ? "window" : want[0] + "x" + want[1];
        if (!g.equals(w)) throw new AssertionError(what + ": got " + g + ", want " + w);
    }

    public static void main(String[] args) {
        final int D = ScreenRole.DEVICE, T = ScreenRole.TV, N = ScreenRole.NONE;
        // The AYN Thor's Screen-2: built in, whatever else it tells
        check(ScreenRole.of(ScreenRole.INTERNAL, false, true, 4.5, false, false, false), D, "Thor Screen-2");
        check(ScreenRole.of(ScreenRole.INTERNAL, false, false, 0, false, false, false), D, "a built-in screen without a maker or size");
        // A TV or monitor on USB-C or HDMI
        check(ScreenRole.of(ScreenRole.EXTERNAL, false, true, 55, false, false, false), T, "a 55 inch TV");
        check(ScreenRole.of(ScreenRole.EXTERNAL, false, true, 13.8, false, false, false), T, "a monitor that reports no size (Android's 160 dpi fallback for 1080p)");
        check(ScreenRole.of(ScreenRole.EXTERNAL, false, true, 0, false, false, false), T, "no size at all");
        check(ScreenRole.of(ScreenRole.EXTERNAL, false, false, 0, false, false, false), T, "no maker, no size");
        // A clip-on screen on a cable (the Retroid Pocket 5's Dual Screen Add-On)
        check(ScreenRole.of(ScreenRole.EXTERNAL, false, true, 3.9, false, true, false), D, "a small screen on a cable, the player put the companion there");
        check(ScreenRole.of(ScreenRole.EXTERNAL, false, true, 9.0, false, true, false), D, "up to 9 inches");
        check(ScreenRole.of(ScreenRole.EXTERNAL, false, true, 9.2, false, true, false), T, "above 9 inches: a TV that shows the companion");
        // A projector reports its panel, 152 x 86 mm: as small as a clip-on screen, so the size alone never makes one the device's own
        check(ScreenRole.of(ScreenRole.EXTERNAL, false, true, 6.9, false, false, false), T, "a projector");
        check(ScreenRole.of(ScreenRole.EXTERNAL, false, true, 0, true, false, false), D, "Swap screens on: a cable screen of unknown size is the clip-on one");
        check(ScreenRole.of(ScreenRole.EXTERNAL, false, true, 10.3, true, false, false), D, "Swap screens on: also when the fallback density makes it look large");
        // Wireless, simulated and virtual displays
        check(ScreenRole.of(ScreenRole.WIFI, false, false, 6, false, false, false), T, "Smart View or Miracast (the report in #358)");
        check(ScreenRole.of(ScreenRole.OVERLAY, false, false, 6, false, false, false), T, "a simulated display (Developer options)");
        check(ScreenRole.of(ScreenRole.VIRTUAL, false, false, 0, false, false, false), N, "another app's virtual display: no game, no page there");
        check(ScreenRole.of(ScreenRole.VIRTUAL, false, false, 0, false, false, true), D, "the emulator's extra display stands in for Screen-2");
        check(ScreenRole.of(ScreenRole.VIRTUAL, true, false, 0, false, false, true), N, "private comes first");
        check(ScreenRole.of(ScreenRole.EXTERNAL, true, true, 55, false, false, false), N, "a private display (screen recording) is never used");
        check(ScreenRole.of(ScreenRole.INTERNAL, true, true, 4, false, false, false), N, "private, even built in");
        // The type not readable: the public facts decide
        check(ScreenRole.of(ScreenRole.UNKNOWN, false, false, 6, false, false, false), N, "no maker: a Wi-Fi TV or a cast, left alone");
        check(ScreenRole.of(ScreenRole.UNKNOWN, false, false, 0, false, false, true), D, "the emulator's extra display");
        check(ScreenRole.of(ScreenRole.UNKNOWN, false, true, 4.5, false, true, false), D, "a maker, a small size and the companion there: a screen of the device");
        check(ScreenRole.of(ScreenRole.UNKNOWN, false, true, 27, false, false, false), T, "a maker and a large size: a monitor");
        // a copy of the default display (the AYN Odin 2's display 4, #774 and #1049): left alone; a real second screen still counts
        yes(ScreenRole.copyOfDefault(ScreenRole.INTERNAL, "Built-in Screen", 1080, 1920, "Built-in Screen", 1080, 1920), "Odin 2 display 4: same name, same size");
        yes(ScreenRole.copyOfDefault(ScreenRole.INTERNAL, "Built-in Screen", 1920, 1080, "Built-in Screen", 1080, 1920), "the same size turned");
        yes(ScreenRole.copyOfDefault(ScreenRole.UNKNOWN, "Built-in Screen", 1080, 1920, "Built-in Screen", 1080, 1920), "the type not readable");
        no(ScreenRole.copyOfDefault(ScreenRole.INTERNAL, "Built-in Screen", 1240, 1080, "Built-in Screen", 1920, 1080), "Thor Screen-2: another size, even with the same name");
        no(ScreenRole.copyOfDefault(ScreenRole.INTERNAL, "Built-in Screen 2", 1080, 1920, "Built-in Screen", 1080, 1920), "another name, the same size");
        no(ScreenRole.copyOfDefault(ScreenRole.EXTERNAL, "Built-in Screen", 1080, 1920, "Built-in Screen", 1080, 1920), "a screen on a cable is never a copy");
        no(ScreenRole.copyOfDefault(ScreenRole.INTERNAL, null, 1080, 1920, null, 1080, 1920), "no name");
        no(ScreenRole.copyOfDefault(ScreenRole.INTERNAL, "Built-in Screen", 0, 0, "Built-in Screen", 0, 0), "no size");
        // Sizes
        near(ScreenRole.inches(1920, 1080, 40, 40), 55.07, "1080p at 40 dpi");
        near(ScreenRole.inches(1240, 1080, 369, 369), 4.46, "the Thor's Screen-2");
        near(ScreenRole.inches(1920, 1080, 0, 0), 0, "no dots per inch");
        near(ScreenRole.inches(1920, 1080, -1, -1), 0, "a missing EDID size");
        near(ScreenRole.inches(0, 1080, 400, 400), 0, "no width");
        near(ScreenRole.inches(1920, 1080, 320.842f, 318.976f), 6.88, "the projector T749-fHD720");
        near(ScreenRole.inches(1920, 1080, 401, 401), 5.49, "a real 5.5 inch clip-on screen");
        // The game surface on a TV or monitor
        size(ScreenRole.tvSurface(3840, 2160, true), new int[] {1920, 1080}, "a 4K TV");
        size(ScreenRole.tvSurface(2560, 1440, true), new int[] {1920, 1080}, "a 1440p monitor");
        size(ScreenRole.tvSurface(3440, 1440, true), new int[] {2580, 1080}, "an ultrawide monitor keeps its shape");
        size(ScreenRole.tvSurface(1920, 1080, true), null, "a 1080p TV: the window's size");
        size(ScreenRole.tvSurface(2560, 1080, true), null, "1080 lines already");
        size(ScreenRole.tvSurface(1280, 720, true), null, "a 720p TV");
        size(ScreenRole.tvSurface(3840, 2160, false), null, "a device screen: the window's size");
        size(ScreenRole.tvSurface(2161, 1081, true), new int[] {2160, 1080}, "even width");
        System.out.println("ok");
    }
}
