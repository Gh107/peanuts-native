package dev.peanuts.ctl;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;

import java.io.File;
import java.lang.reflect.Field;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.List;

/**
 * Upstream's launcher classes (dev.peanuts.app: MainActivity's pages, Game, GameSettings, Ondevice's Prepare card, Job, Prefs and the settings beside it).
 */
final class Up {
    private Up() {}

    static Object call(Class<?> k, Object self, String name, Class<?>[] types, Object... args) throws ReflectiveOperationException {
        Method m = k.getDeclaredMethod(name, types);
        m.setAccessible(true);
        try {
            return m.invoke(self, args);
        } catch (InvocationTargetException e) {
            Throwable c = e.getCause();
            if (c instanceof RuntimeException) throw (RuntimeException) c;
            throw new ReflectiveOperationException(name + ": " + c, c);
        }
    }

    /** A method without arguments of the object's own class */
    static Object call(Object self, String name) throws ReflectiveOperationException { return call(self.getClass(), self, name, new Class<?>[0]); }

    static Object get(Class<?> k, Object self, String field) throws ReflectiveOperationException {
        Field f = k.getDeclaredField(field);
        f.setAccessible(true);
        return f.get(self);
    }

    static Object get(Object self, String field) throws ReflectiveOperationException { return get(self.getClass(), self, field); }

    static void set(Class<?> k, Object self, String field, Object value) throws ReflectiveOperationException {
        Field f = k.getDeclaredField(field);
        f.setAccessible(true);
        f.set(self, value);
    }

    static String str(Object o) { return o == null ? "" : o.toString(); }

    // ---- The launcher's screen ----

    static boolean isMain(Activity a) { return a instanceof dev.peanuts.app.MainActivity; }
    static Intent mainIntent(Context c) throws ClassNotFoundException { return new Intent(c, dev.peanuts.app.MainActivity.class); }

    /** Home (false) or Settings (true): MainActivity.page. The Advanced page (upstream's, open over Settings or a game's page) is closed first: page() alone only
     *  clears its flag when the page under it is the one asked for, and the screen went on showing Advanced */
    static void page(Activity main, boolean settings) throws ReflectiveOperationException {
        dev.peanuts.app.MainActivity m = (dev.peanuts.app.MainActivity) main;
        if (m.advancedOpen) m.closeAdvanced();
        m.page(settings);
    }

    /** home, settings, game or advanced: the page MainActivity shows (advanced: upstream's Advanced page, over Settings or over a game's page) */
    static String pageOf(Activity main) throws ReflectiveOperationException {
        dev.peanuts.app.MainActivity m = (dev.peanuts.app.MainActivity) main;
        if (m.advancedOpen) return "advanced";
        if (m.settingsGame != null) return "game";
        return m.settingsPage ? "settings" : "home";
    }

    /** The game whose page shows (a Game), else null */
    static dev.peanuts.app.Game pageGame(Activity main) throws ReflectiveOperationException { return ((dev.peanuts.app.MainActivity) main).settingsGame; }

    static String tab() throws ReflectiveOperationException { return str(dev.peanuts.app.GameSettings.tab); }

    /** Opens a game's page (GameSettings.open: a tap on its tile), then its tab when one is named; the tabs a game without a profile has are Saves and Storage */
    static void openGame(Activity main, Object game, String tab) throws ReflectiveOperationException {
        dev.peanuts.app.MainActivity m = (dev.peanuts.app.MainActivity) main;
        dev.peanuts.app.GameSettings.open(m, (dev.peanuts.app.Game) game);
        if (tab == null || tab.equals(tab())) return;
        dev.peanuts.app.GameSettings.tab = tab;
        m.gameSettingsTop();
    }

    /** MainActivity.launch: Home's Play, with its checks and dialogs */
    static void launch(Activity main, Object game) throws ReflectiveOperationException {
        ((dev.peanuts.app.MainActivity) main).launch((dev.peanuts.app.Game) game);
    }

    /** MainActivity.needAccess(file): true when All files access is missing for it (the launcher then shows its prompt) */
    static boolean needAccess(Activity main, File f) throws ReflectiveOperationException {
        return ((dev.peanuts.app.MainActivity) main).needAccess(f);
    }

    // ---- The game list ----

    /** One entry of upstream's list */
    static final class Game {
        final dev.peanuts.app.Game raw; final String titleId, name, gameDir, packDir; final long used;
        Game(dev.peanuts.app.Game raw) {
            this.raw = raw;
            titleId = str(raw.titleId); name = str(raw.name); gameDir = str(raw.gameDir); packDir = str(raw.packDir);
            used = raw.used;
        }
    }

    static List<Game> games(Context c) throws ReflectiveOperationException {
        List<Game> out = new ArrayList<>();
        for (dev.peanuts.app.Game g : dev.peanuts.app.Game.load(c)) out.add(new Game(g));
        return out;
    }

    /** The list's entry of a title: the one played last when it holds the title twice; null when it is not in the list */
    static Game game(Context c, String titleId) throws ReflectiveOperationException {
        Game hit = null;
        for (Game g : games(c)) if (g.titleId.equalsIgnoreCase(titleId) && (hit == null || g.used > hit.used)) hit = g;
        return hit;
    }

    static boolean hasProfile(String titleId) throws ReflectiveOperationException { return dev.peanuts.app.Profile.of(titleId) != null; }

    /** Pack.isDump: a game Prepare can work from */
    static boolean isDump(File game) throws ReflectiveOperationException { return dev.peanuts.app.Pack.isDump(game); }

    // ---- Upstream's Prepare card (Ondevice.Panel) and its job ----

    /** The Prepare card of this activity, null when Home has not built one */
    static Object panel(Activity main) throws ReflectiveOperationException {
        dev.peanuts.app.Ondevice.Panel p = dev.peanuts.app.Ondevice.panel;
        return p != null && p.a == main ? p : null;
    }

    static Object panelJob(Object panel) throws ReflectiveOperationException { return ((dev.peanuts.app.Ondevice.Panel) panel).job; }

    /** Whether the card has read its job since Home came up */
    static boolean panelLooked(Object panel) throws ReflectiveOperationException { return ((dev.peanuts.app.Ondevice.Panel) panel).looked; }

    /** The card's first button as it reads now: Pause, Resume, Retry or Start; "" while it is hidden */
    static String panelButton(Object panel) throws ReflectiveOperationException {
        android.widget.Button go = ((dev.peanuts.app.Ondevice.Panel) panel).go;
        return go.getVisibility() == android.view.View.VISIBLE ? str(go.getText()) : "";
    }

    static boolean panelOffersAnyway(Object panel) throws ReflectiveOperationException {
        return ((dev.peanuts.app.Ondevice.Panel) panel).anyway.getVisibility() == android.view.View.VISIBLE;
    }

    static void panelGoOrPause(Object panel) throws ReflectiveOperationException { ((dev.peanuts.app.Ondevice.Panel) panel).goOrPause(); }

    /** The card's Prepare again without its question (the path the launcher's own start flag takes): checked off the main thread, then started or refused in a dialog */
    static void panelPrepareAgain(Object panel, File dump, String titleId) throws ReflectiveOperationException {
        ((dev.peanuts.app.Ondevice.Panel) panel).picked(dump, titleId, true, null, true, false, false);
    }

    /** What the card's Try anyway does after its warning was accepted: the job goes on with its checks relaxed, from where it stopped */
    static void panelTryAnyway(Object panel, Object job) throws ReflectiveOperationException {
        dev.peanuts.app.Job j = (dev.peanuts.app.Job) job;
        j.tryAnyway(true);
        try {
            j.save();
        } catch (java.io.IOException e) {
            throw new ReflectiveOperationException("save: " + e, e);
        }
        dev.peanuts.app.Ondevice.Panel p = (dev.peanuts.app.Ondevice.Panel) panel;
        p.show();
        p.startService(j);
    }

    /** The job the launcher shows (Job.remembered), read from its file; null when there is none or it does not read */
    static Object job(Context c) {
        try {
            File f = dev.peanuts.app.Job.remembered(c);
            return f == null || !f.isFile() ? null : dev.peanuts.app.Job.read(f);
        } catch (java.io.IOException | RuntimeException e) {
            return null;
        }
    }

    static String jobText(Object job, String method) throws ReflectiveOperationException { return str(call(job, method)); }

    /** Asks the Prepare service to pause its job, as the card's Pause does (PackService.ACTION_PAUSE; "adb" is who asked, for its log) */
    static void pausePack(Context c) throws ReflectiveOperationException {
        c.startService(new Intent(c, dev.peanuts.app.PackService.class)
                .setAction(dev.peanuts.app.PackService.ACTION_PAUSE)
                .putExtra(dev.peanuts.app.PackService.EXTRA_FROM, "adb"));
    }

    // ---- Settings ----

    static SharedPreferences prefs(Context c, String name) { return c.getSharedPreferences(name, Context.MODE_MULTI_PROCESS); }   // Prefs.open's mode: the game and the Prepare service read them too

    static String buildId() throws ReflectiveOperationException { return str(dev.peanuts.app.Prefs.buildId()); }

    static boolean prefsBool(String method, String titleId) throws ReflectiveOperationException {
        return Boolean.TRUE.equals(call(dev.peanuts.app.Prefs.class, null, method, new Class<?>[] {String.class}, titleId));
    }

    static boolean prefsBool(Context c, String method, String titleId) throws ReflectiveOperationException {
        return Boolean.TRUE.equals(call(dev.peanuts.app.Prefs.class, null, method, new Class<?>[] {Context.class, String.class}, c, titleId));
    }

    static int[] caps(boolean paced) throws ReflectiveOperationException {
        return (paced ? dev.peanuts.app.Prefs.PACE_CAPS : dev.peanuts.app.Prefs.FPS_CAPS).clone();
    }
    static int[] caps(boolean paced, String titleId) throws ReflectiveOperationException {
        return paced ? dev.peanuts.app.Prefs.paceCaps(titleId) : caps(false);
    }
    /** the caps the game's Frame rate cap row enables (Prefs.offeredCaps), as stored values: what Game settings, the in-game panel and the stats page enable */
    static int[] offeredCaps(Context c, String titleId) throws ReflectiveOperationException {
        return dev.peanuts.app.Prefs.offeredCaps(c, titleId).clone();
    }
    /** why a frame limit the game has is not offered (the display's limit, or a build without the game's clock: Prefs.screenNote), null when that is not the reason */
    static String screenWhy(Context c, String titleId, String value, int[] offered) throws ReflectiveOperationException {
        int v;
        try { v = Integer.parseInt(value.trim()); } catch (NumberFormatException e) { return null; }
        boolean has = false, on = false;
        for (int x : caps(true, titleId)) has |= x == v;
        for (int x : offered) on |= x == v;
        return has && !on ? dev.peanuts.app.Prefs.screenNote(c, titleId) : null;
    }

    /** The game's own environment lines (its Game settings) */
    static String gameEnv(Context c, String titleId) throws ReflectiveOperationException {
        return str(dev.peanuts.app.Prefs.gameEnv(c, titleId));
    }

    /** Why the game has no such row in its settings (null: it has one). The rows are ScreenMode's, ResScale's, the Upscaler's and the Frame rate cap's */
    static String rowMissing(Context c, String key, String titleId) throws ReflectiveOperationException {
        switch (key) {
            case "console_mode": {
                String fx = dev.peanuts.app.ScreenMode.fixed(titleId);
                return fx == null ? null : fx.isEmpty() ? "this game's Resolution sets the console mode" : fx;
            }
            case "res_scale":
                return null;   // every game has the row
            case "upscaler":
                if (dev.peanuts.app.Prefs.dlssGame(titleId)) return "this game's Upscaler row is the DLSS stand-in's";
                return dev.peanuts.app.Prefs.simpleRes(c, titleId) ? "this game's Resolution presets set the upscaler (Tester settings shows the row)" : null;
            case "fps_cap":
                return null;   // Game owned remains selectable; the allowed-cap list rejects unavailable rates
            case "hold60":   // GameSettings shows Hold 60 fps only for a game that runs whole steps a frame (Prefs.steps)
                return dev.peanuts.app.Prefs.steps(titleId) ? null : "only games that run whole steps a frame have Hold 60 fps";
            default: return null;
        }
    }

    /** Stores a checked change through the setter its row uses */
    static void apply(Context c, Settings.Change ch, String titleId) throws ReflectiveOperationException {
        switch (ch.key) {
            case "console_mode":
                if (ch.perGame) dev.peanuts.app.ScreenMode.set(c, titleId, (Integer) ch.value);
                else dev.peanuts.app.ScreenMode.global(c, (Integer) ch.value);
                break;
            case "res_scale":
                if (ch.perGame) dev.peanuts.app.ResScale.set(c, titleId, (Integer) ch.value);
                else dev.peanuts.app.ResScale.global(c, (Integer) ch.value);
                break;
            case "upscaler":
                if (ch.perGame) dev.peanuts.app.GameUpscaler.mode(c, titleId, (Integer) ch.value);
                else dev.peanuts.app.GameUpscaler.modeDefault(c, (Integer) ch.value);
                break;
            case "fps_cap":
                if (ch.perGame) dev.peanuts.app.Prefs.fpsCap(c, titleId, (Integer) ch.value);
                else dev.peanuts.app.Prefs.fpsCap(c, (Integer) ch.value);
                break;
            case "overlay": dev.peanuts.app.Prefs.overlay(c, (Boolean) ch.value); break;
            case "keep_screen_on": dev.peanuts.app.Prefs.keepScreenPreparing(c, (Boolean) ch.value); break;
            case "gpu_driver": {
                if (ch.perGame) {
                    String v = "system".equals(ch.value) ? dev.peanuts.app.GpuDriver.SYSTEM : (String) ch.value;   // the stored word for the phone's own driver (Recommend.SYSTEM)
                    dev.peanuts.app.GpuDriver.choice(c, titleId, v);
                } else {
                    dev.peanuts.app.GpuDriver.Info pick = null;
                    for (dev.peanuts.app.GpuDriver.Info i : dev.peanuts.app.GpuDriver.installed(c))
                        if (i.dir.getName().equals(ch.value)) pick = i;
                    dev.peanuts.app.GpuDriver.select(c, pick);   // null: the phone's own
                }
                break;
            }
            case "fast_cores":
                if (!ch.perGame) dev.peanuts.app.Prefs.pinThreadsDefault(c, (Boolean) ch.value);
                else if (ch.value == null) forget(c, "pin_threads", titleId);
                else dev.peanuts.app.Prefs.pinThreads(c, titleId, (Boolean) ch.value);
                break;
            case "hold60":
                if (ch.value == null) forget(c, "hold60", titleId);
                else dev.peanuts.app.Prefs.hold60(c, titleId, (Boolean) ch.value);
                break;
            case "bottom_screen_games":   // Settings > Library > Games without a companion (LibrarySettings): Android, Stats or Cover
                if ("android".equals(ch.value)) dev.peanuts.PeanutsPrefs.bottomScreenInGames(c, false);
                else {
                    dev.peanuts.PeanutsPrefs.bottomScreenInGames(c, true);
                    dev.peanuts.PeanutsPrefs.bottomScreenGamesPage(c, "cover".equals(ch.value) ? dev.peanuts.PeanutsPrefs.GAMES_COVER : dev.peanuts.PeanutsPrefs.GAMES_STATS);
                }
                break;
            case "menu_layout": dev.peanuts.PeanutsPrefs.menuLayoutPick(c, (Integer) ch.value); break;   // LayoutChoice's pick: the question is not asked after it
            case "display": dev.peanuts.app.GameSettings.setDisplay(c, titleId, (Integer) ch.value); break;
            default: throw new NoSuchMethodException(ch.key);
        }
    }

    /** One game's own choice of a launcher setting removed (Prefs.gameKey): the game follows the default again */
    private static void forget(Context c, String key, String titleId) throws ReflectiveOperationException {
        String k = str(dev.peanuts.app.Prefs.gameKey(key, titleId));
        prefs(c, "launcher").edit().remove(k).commit();
    }

    /** The installed GPU drivers' folder names (GpuDriver.installed), the names set gpu_driver takes */
    static List<String> drivers(Context c) throws ReflectiveOperationException {
        List<String> out = new ArrayList<>();
        for (dev.peanuts.app.GpuDriver.Info i : dev.peanuts.app.GpuDriver.installed(c)) out.add(i.dir.getName());
        return out;
    }

    /** Whether Display offers Fill for the game (GameSettings.fillable), and whether its Fill rows are untested on a device (Profile.aspectUntested) */
    static boolean fillable(Context c, String titleId) throws ReflectiveOperationException {   // for the pack's own main build (GameSettings.fillable, #362)
        return dev.peanuts.app.GameSettings.fillable(c, titleId);
    }

    static boolean fillUntested(String titleId) throws ReflectiveOperationException {
        dev.peanuts.app.Profile p = dev.peanuts.app.Profile.of(titleId);
        return p != null && p.aspectUntested;
    }

    /**
     * What the game (or, without a title ID, every game) starts with after a change of a new set key, the default worked out as the launcher does: the GPU
     * driver a game starts with is its own pick, else this phone's recommended one, else the main screen's (GpuDriver.selected); Display is
     * GameSettings.displayLabel's. null for the other keys.
     */
    static Object resolved(Context c, String key, String titleId) throws ReflectiveOperationException {
        switch (key) {
            case "gpu_driver": {
                dev.peanuts.app.GpuDriver.Info i = titleId == null ? dev.peanuts.app.GpuDriver.selected(c)
                        : dev.peanuts.app.GpuDriver.selected(c, titleId);
                return i == null ? "system" : i.dir.getName();
            }
            case "fast_cores":
                return (titleId == null ? dev.peanuts.app.Prefs.pinThreads(c) : dev.peanuts.app.Prefs.pinThreads(c, titleId)) ? "on" : "off";
            case "hold60": return dev.peanuts.app.Prefs.hold60(c, titleId) ? "on" : "off";
            case "bottom_screen_games":
                return !dev.peanuts.PeanutsPrefs.bottomScreenInGames(c) ? "android" : dev.peanuts.PeanutsPrefs.bottomScreenGamesPage(c);
            case "menu_layout": return Settings.MENU_LAYOUTS.get(dev.peanuts.PeanutsPrefs.menuLayout(c));   // the newer of the launcher's pick and the menu's own Layout
            case "display": {
                String l = str(dev.peanuts.app.GameSettings.displayLabel(c, titleId));
                return l.startsWith("Fill") ? "fill" : l.startsWith("Stretch") ? "stretch" : "fit";
            }
            default: return null;
        }
    }

    static String displayLabel(Context c, String titleId) throws ReflectiveOperationException {
        return str(dev.peanuts.app.GameSettings.displayLabel(c, titleId));
    }

    /** The GPU driver every game starts with unless it has its own: the picked driver's label, "system" for the phone's own */
    static String gpuDriver(Context c) throws ReflectiveOperationException {
        dev.peanuts.app.GpuDriver.Info info = dev.peanuts.app.GpuDriver.selected(c);
        return info == null ? "system" : str(info.label());
    }
}
