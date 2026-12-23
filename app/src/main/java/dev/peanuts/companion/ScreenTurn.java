package dev.peanuts.companion;

/**
 * The second display's turn (GitHub issue #3405). Android 17 takes one Presentation a display and refuses the next with InvalidDisplayException, while the
 * companion's window used to come up over Peanuts' start page, which closed after it: the companion was refused and the page stayed for the whole run. The
 * page now gives way when Android refuses the companion, and the companion asks again until Android has taken the page's window off the display. An Android
 * that takes both windows refuses nothing, and there the companion still comes up over the page.
 * <p>
 * Plain Java, so the rule is tested on the JVM (ScreenTurnJvmTest).
 */
final class ScreenTurn {
    static final int GAP_MS = 100, TRIES = 20;   // two seconds: an app's window that closes, or Home's own as its activity stops, is gone well before

    private int asked;

    /** Nothing was refused since the last window came up */
    boolean first() { return asked == 0; }

    /** A window was refused → ask again in GAP_MS. taken: Android said the display is not to be had, though it is there; anything else is no matter of waiting */
    boolean again(boolean taken) {
        if (taken && asked < TRIES) { asked++; return true; }
        asked = 0;
        return false;
    }

    /** A window came up, or the wait is over for another reason */
    void done() { asked = 0; }

    /** Whether Android takes a Presentation off its display by itself when its app leaves the front (seen on Android 17 only). Showing the dialog again then
     *  brings no window back, so it is closed when the game leaves and made again. Before Android 17 the windows are hidden and shown: one made again came back black */
    static boolean windowsGo(int sdk) { return sdk >= 37; }
}
