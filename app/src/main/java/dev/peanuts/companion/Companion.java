package dev.peanuts.companion;

import android.app.Activity;
import android.hardware.display.DisplayManager;
import android.view.Display;

import dev.peanuts.settings.CompanionSection;
import dev.peanuts.screens.Screens;
import dev.peanuts.PeanutsPrefs;
import dev.peanuts.ui.GameScreen;

/**
 * Peanuts Native: the companion screen of a running game, shown on a second display (the AYN Thor's "Screen-2") as a Presentation owned by the
 * game's activity, in the game's own process (":game"), so the host's memory and input are a function call away. GameActivity calls start() once its
 * window is up and stop() when it is destroyed (the two hooks); without a second display nothing is shown and the game is unchanged.
 *
 * Taking the display at all is gated on the host's companion runtime (crates/rt-companion/src/host/runtime.rs, Bridge.rtState): with no companion package for this title
 * (or one that failed to load), the second display is left alone entirely, exactly as it is without Peanuts - Android's own launcher/home stays on it
 * - unless the developer readout is explicitly turned on (PeanutsPrefs.developerReadout). RT_PENDING (the host has not decided yet, usually because the
 * game's main module has not loaded) is polled until it resolves or the game ends.
 *
 * All per-session display, Presentation, CompanionScreen, and dialog state lives on an Activity-scoped {@link CompanionDisplayController}.
 */
public final class Companion {
    public static final String TAG = "peanuts";
    /** To the launcher's bottom screen (BottomScreen, the main process): the second display is the companion's, or will not be */
    public static final String STATE = "dev.peanuts.COMPANION_STATE";

    private static CompanionDisplayController active;

    private Companion() {}

    /** Starts the game hold and, once the host has decided whether a companion loaded, shows it (or leaves the display alone). Keeps trying as displays come and go. */
    public static void start(Activity game, String gameName) {
        if (game == null) return;
        if (active != null && active.owns(game) && !active.isStopped()) return;
        if (active != null && active.isDetached()) {
            CompanionDisplayController controller = new CompanionDisplayController(game, gameName, active);
            active = controller;
            controller.rebindStart();
            return;
        }
        if (active != null) active.stop();
        CompanionDisplayController controller = new CompanionDisplayController(game, gameName);
        active = controller;
        controller.start();
    }

    public static void stop() {
        CompanionDisplayController controller = active;
        active = null;
        if (controller != null) controller.stop();
    }

    /** Stops the active controller only if it belongs to {@code game}, so an older Activity's teardown cannot clobber a newer one. */
    public static void stop(Activity game) {
        CompanionDisplayController controller = active;
        if (controller == null || !controller.owns(game)) return;
        active = null;
        controller.stop();
    }

    /** Detaches Activity-bound windows for a config-change relaunch without stopping GameHold or resetting session state. */
    public static void detachForConfigChange(Activity game) {
        CompanionDisplayController controller = active;
        if (controller == null || !controller.owns(game)) return;
        controller.detachForConfigChange();
    }

    /** Safety teardown fired when a detached controller is never rebound after a config-change relaunch. */
    static void stopIfDetached(CompanionDisplayController controller) {
        if (controller == null || active != controller || !controller.isDetached()) return;
        active = null;
        controller.stop();
    }

    /** GameActivity.prewarmTick: the host is preparing shaders before the game starts (or has not said yet) */
    public static void preparing(boolean on) {
        CompanionDisplayController controller = active;
        if (controller != null) controller.preparing(on);
    }

    /** The running game's title ID (null between games): CompanionPage asks it for the game's CRT filter */
    static String runningTitleId() {
        CompanionDisplayController controller = active;
        return controller != null ? controller.runningTitleId() : null;
    }

    /** The game left the foreground (GameActivity.onStop): the companion's window is taken off the second display until {@link #back}. */
    public static void away() {
        CompanionDisplayController controller = active;
        if (controller != null) controller.away();
    }

    /** Activity-scoped variant of {@link #away()}: ignores calls from an Activity that no longer owns the active controller. */
    public static void away(Activity game) {
        CompanionDisplayController controller = active;
        if (controller != null && controller.owns(game)) controller.away();
    }

    /** The game is in front again (GameActivity.onStart): the companion is shown again when this run had it. */
    public static void back(Activity game) {
        CompanionDisplayController controller = active;
        if (controller != null && controller.owns(game)) controller.back();
    }

    /** The game is the top activity again (GameActivity.onTopResumedActivityChanged): back from Recents, or a tap on its display. */
    public static void gameOnTop(Activity game) {
        CompanionDisplayController controller = active;
        if (controller != null && controller.owns(game)) controller.gameOnTop();
    }

    /** Whether the built-in display's companion activity (CompanionScreen, Swap screens or a game on the TV) should be up now */
    static boolean screenWanted() {
        CompanionDisplayController controller = active;
        return controller != null && controller.screenWanted();
    }

    static boolean screenPage() {
        CompanionDisplayController controller = active;
        return controller != null && controller.screenPage();
    }

    /** When this run started (SystemClock.elapsedRealtime): the stats page's run clock (GameScreen) */
    public static long startedAt() {
        CompanionDisplayController controller = active;
        return controller != null ? controller.startedAt() : 0L;
    }

    static void refocusGame() {
        CompanionDisplayController controller = active;
        if (controller != null) controller.refocusGame();
    }

    static void screenGone() {
        CompanionDisplayController controller = active;
        if (controller != null) controller.screenGone();
    }

    static boolean gameKey(android.view.KeyEvent e) {
        CompanionDisplayController controller = active;
        return controller != null && controller.gameKey(e);
    }

    static boolean gameMotion(android.view.MotionEvent e) {
        CompanionDisplayController controller = active;
        return controller != null && controller.gameMotion(e);
    }

    static void screenTouched() {
        CompanionDisplayController controller = active;
        if (controller != null) controller.screenTouched();
    }

    static void gameBack() {
        CompanionDisplayController controller = active;
        if (controller != null) controller.gameBack();
    }

    /**
     * A four-finger tap on the game's screen (GameActivity.fourFingerTap): the second display's companion or Peanuts' page is hidden, and Android's own screen is
     * there (the AYN Thor's launcher on Screen-2) until the next four-finger tap, which shows it again.
     */
    public static Boolean toggleScreen(Activity game) {
        CompanionDisplayController controller = active;
        return controller != null && controller.owns(game) ? controller.toggleScreen() : null;
    }

    /** Whether the second display shows the companion or Peanuts' page now (what {@link #toggleScreen} would hide); null when toggleScreen could do nothing. The adb control's game command */
    public static Boolean screenShown(Activity game) {
        CompanionDisplayController controller = active;
        return controller != null && controller.owns(game) ? controller.screenShown() : null;
    }

    /** The active dual-screen mode for {@code game}; null when there is no active controller owned by {@code game}. */
    public static DualScreenMode currentMode(Activity game) {
        CompanionDisplayController controller = active;
        return controller != null && controller.owns(game) ? controller.currentMode() : null;
    }

    static Display secondDisplay(Activity game, DisplayManager dm) {
        return CompanionDisplayController.secondDisplay(game, dm);
    }

    /** The second display for the game's in-game menu on the bottom screen (dev.peanuts.app.InGamePanel), as secondDisplay */
    public static Display second(Activity game, DisplayManager dm) {
        return CompanionDisplayController.secondDisplay(game, dm);
    }

    /** Whether the companion may show beside the game (CompanionBeside) */
    static boolean besideFree(Activity game) {
        CompanionDisplayController controller = active;
        return controller != null && controller.owns(game) && controller.besideFree();
    }

    /** Whether the in-game menu has a Companion row for this game (InGamePanel): one is installed and loads (its Second screen is not Off), and the device has
     *  no second screen of its own to show it on */
    public static boolean inMenu(Activity game) {
        String id = CompanionDisplayController.titleId(game);
        return !hasSecondDisplay(game)
                && !CompanionSection.secondScreen(game, id).equals(CompanionSection.OFF)
                && CompanionDisplayController.companionInstalled(game, id);
    }

    /** Why the in-game menu's Companion row cannot open the page now, for the row to show; null: it can ({@link #openHere}) */
    public static String notHere(Activity game) {
        CompanionDisplayController controller = active;
        return controller != null && controller.owns(game) ? controller.notHere() : "Not now";
    }

    /** The in-game menu's Companion row, once its menu is closed: the page over the game until Back or B */
    public static void openHere(Activity game) {
        CompanionDisplayController controller = active;
        if (controller != null && controller.owns(game)) controller.openHere();
    }

    /** Whether the game has a companion a TV can show (ScreenAsk): installed, its Second screen not Off */
    public static boolean forTv(Activity game) {
        String id = CompanionDisplayController.titleId(game);
        return !CompanionSection.secondScreen(game, id).equals(CompanionSection.OFF) && CompanionDisplayController.companionInstalled(game, id);
    }

    /** GameActivity.start: the host runs, so the game may move to a TV from now on */
    public static void hostUp(Activity game) {
        CompanionDisplayController controller = active;
        if (controller != null && controller.owns(game)) controller.hostUp();
    }

    /** The in-game menu's TV row: what the connected screen shows is asked */
    public static void askScreen(Activity game) {
        CompanionDisplayController controller = active;
        if (controller != null && controller.owns(game)) controller.askAgain();
    }

    /** Whether the device has a second screen of its own now (dev.peanuts.screens.Screens; a TV or a cast does not count): the in-game menu's Companion row is for a
     * device without one (inMenu), and Settings show their second-screen rows only with one. True when the displays cannot be read: the old default */
    public static boolean hasSecondDisplay(android.content.Context c) {
        try {
            DisplayManager dm = (DisplayManager) c.getSystemService(android.content.Context.DISPLAY_SERVICE);
            return dm == null || Screens.deviceScreen(c, dm, Display.DEFAULT_DISPLAY) != null;
        } catch (RuntimeException e) { return true; }
    }

    /** The game's launch environment: PN_COMPANION=off when the title's Second screen is Off, so the host loads no companion at all (crates/rt-companion/src/host/runtime.rs start) */
    public static void env(android.content.Context c, String titleId, java.util.List<String> env) {
        if (!CompanionSection.secondScreen(c, titleId).equals(CompanionSection.OFF)) return;
        for (String s : env) if (s.startsWith("PN_COMPANION=")) return;
        env.add("PN_COMPANION=off");
    }
}
