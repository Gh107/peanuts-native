package dev.peanuts.mods;

import android.app.Activity;
import android.app.AlertDialog;
import android.app.Phone;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.widget.Toast;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Set;
import java.util.TreeSet;
import java.util.function.BooleanSupplier;
import java.util.stream.Collectors;
import java.util.stream.Stream;

import dev.peanuts.settings.ModsSection;

/**
 * A mod that needs its mod kit, from Add mod and from the launcher: the player's answer reaches the install, and a page that goes away while it asks ends it
 * (tests/test_mod_share.py). Real here: ModShareActivity, ModKitGet, KitImportUi, ModImportUi and everything under them that needs no Android; Android and the pages are
 * stand-ins, which close a destroyed page's dialogs as Android does, without Dialog.dismiss. One case a process: an install that never ends holds them all
 */
public final class ModShareKitJvmTest {
    static final String TITLE = "0100152000022000", GAME = "Example Kart", ASKS = "Pack needs its mod kit", ADD = "Add mod", NO = "Without the kit nothing was changed.";
    static final int REQ_KIT = 91;
    static File home, mods, kit, shared;

    /** The launcher's page, as MainActivity gives a picker's file on: the page made again gets what the one before it asked for */
    public static final class Launcher extends Activity {
        @Override protected void onActivityResult(int request, int result, Intent data) {
            super.onActivityResult(request, result, data);
            dev.peanuts.ui.LibrarySettings.result(this, request, result, data);
        }
        String installs() {
            return ModsSection.installShared(this, TITLE, GAME, home.getPath(), home.getPath() + "/pack", shared, false, "Pack.zip", (d, t, n) -> {}, (ok, message) -> ended = message, null);
        }
        static volatile String ended;
    }

    public static void main(String[] a) throws Exception {
        File d = new File(a[1]);
        Context.files = new File(d, "files");
        Context.assets = new File(d, "assets");
        home = new File(d, "game");
        mods = new File(home, "mods");
        kit = new File(d, "kit.zip");
        shared = new File(d, "Pack.zip");
        Set<String> before = tree();
        switch (a[0]) {
            case "file": file(); break;
            case "no file": noFile(before); break;
            case "asked": asked(before, true); break;
            case "closed": asked(before, false); break;
            case "picker": picker(before, false); break;
            case "picker, stopped page ended": picker(before, true); break;
            case "answered": answered(); break;
            case "launcher asked": launcherAsked(before); break;
            case "launcher picker": launcherPicker(); break;
            case "launcher closed": launcherClosed(before); break;
            default: throw new IllegalArgumentException(a[0]);
        }
        if (Phone.failed != null) throw new AssertionError("on the main thread", Phone.failed);
        System.out.println("ok");
        System.exit(0);   // the stand-ins' main thread
    }

    // ---- Add mod ----

    /** Use a kit file…: the file reaches the install, which goes on with it */
    static void file() throws Exception {
        Activity page = share();
        add(page);
        click(page, ASKS, "Use a kit file…");
        Phone.picks(page, REQ_KIT, Activity.RESULT_OK, picked());
        installed(page);
    }

    /** The picker closed without a file: the question is there again, and Cancel ends the install */
    static void noFile(Set<String> before) throws Exception {
        Activity page = share();
        add(page);
        click(page, ASKS, "Use a kit file…");
        Phone.picks(page, REQ_KIT, Activity.RESULT_CANCELED, null);
        click(page, ASKS, "Cancel");
        until("Not added", () -> title(page).equals("Not added"));
        is(text(page).endsWith(NO), text(page));
        free(before);
    }

    /** The page goes under the question. Made again, it starts over, and the mod is installed from it */
    static void asked(Set<String> before, boolean again) throws Exception {
        Activity page = share();
        add(page);
        until(ASKS, () -> title(page).equals(ASKS));
        until("the install's thread sleeps", ModShareKitJvmTest::sleeps);
        for (int i = 0; i < 5; i++) { Thread.sleep(20); is(sleeps(), "the install's thread sleeps until the answer, it does not look for it"); }
        Activity next = again ? Phone.relaunch(page, null) : null;
        if (!again) Phone.close(page);
        free(before);
        until("the end is said", () -> said(NO));
        if (!again) return;
        is(!said("The mod is still being added"), "it is not being added");
        add(next);
        click(next, ASKS, "Use a kit file…");
        Phone.picks(next, REQ_KIT, Activity.RESULT_OK, picked());
        installed(next);
    }

    /** The page goes under the file picker, at once or while it is stopped (Android's "Don't keep activities"). Made again it gets the file and starts over: the kit is there then */
    static void picker(Set<String> before, boolean stopped) throws Exception {
        Activity page = share();
        add(page);
        click(page, ASKS, "Use a kit file…");
        Phone.awaits(page, REQ_KIT);
        Intent file = picked();
        Activity next;
        if (stopped) {
            Bundle b = Phone.end(page);
            free(before);
            next = Phone.again(page, b, file);
        } else next = Phone.relaunch(page, file);
        free(before);
        is(!said("The mod is still being added"), "it is not being added");
        until("the kit is taken", () -> said("Mod kit 1.0.0 checked."));
        add(next);
        click(next, "Pack's mod kit", "Use 1.0.0");   // the kit is here now: only whether to look for a newer one is asked
        installed(next);
    }

    /** An answer that was given counts, also when the page goes right after it: the install goes on, and the page made again says so */
    static void answered() throws Exception {
        kitHere();
        Activity page = share();
        add(page);
        until("Pack's mod kit", () -> title(page).equals("Pack's mod kit"));
        Activity[] next = new Activity[1];
        Phone.on(() -> { Phone.top(page).click("Use 1.0.0"); next[0] = Phone.relaunched(page, null); });
        is(said("The mod is still being added"), "the page made again says that the install goes on");
        is(next[0].isFinishing(), "and goes");
        until("the install's end", () -> said("Installed Pack with mod kit 1.0.0."));
        there();
    }

    // ---- The launcher ----

    static void launcherAsked(Set<String> before) throws Exception {
        Launcher page = launcher();
        until(ASKS, () -> title(page).equals(ASKS));
        Phone.relaunch(page, null);
        free(before);
        is(Launcher.ended.endsWith(NO), Launcher.ended);
    }

    /** The launcher's page is made again under the picker: the file comes to the new one, and the install goes on with it */
    static void launcherPicker() throws Exception {
        Launcher page = launcher();
        click(page, ASKS, "Use a kit file…");
        Phone.awaits(page, REQ_KIT);
        Phone.relaunch(page, picked());
        until("the install's end", () -> Launcher.ended != null);
        is(Launcher.ended.startsWith("Installed Pack with mod kit 1.0.0."), Launcher.ended);
        there();
    }

    /** The launcher is closed under the picker: no page is left for a file */
    static void launcherClosed(Set<String> before) throws Exception {
        Launcher page = launcher();
        click(page, ASKS, "Use a kit file…");
        Phone.awaits(page, REQ_KIT);
        Phone.close(page);
        free(before);
        is(Launcher.ended.endsWith(NO), Launcher.ended);
    }

    // ---- Steps ----

    static Activity share() throws Exception { return Phone.start(new ModShareActivity(), new Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, new Uri(shared)).setType("application/zip")); }

    static Launcher launcher() throws Exception {
        Launcher l = Phone.start(new Launcher(), new Intent("main"));
        String[] no = new String[1];
        Phone.on(() -> no[0] = l.installs());
        is(no[0] == null, no[0]);
        return l;
    }

    static void add(Activity page) throws Exception {
        until(ADD, () -> title(page).equals(ADD) && text(page).contains("is a mod for " + GAME));
        click(page, ADD, "Add");
    }

    static Intent picked() { return new Intent("").setData(new Uri(kit)); }

    static void click(Activity page, String title, String button) throws Exception {
        until(title, () -> title(page).equals(title));
        Phone.on(() -> Phone.top(page).click(button));
    }

    static void installed(Activity page) throws Exception {
        until("Mod added", () -> title(page).equals("Mod added") || title(page).equals("Not added"));
        is(text(page).startsWith("Installed Pack with mod kit 1.0.0."), text(page));
        there();
        click(page, "Mod added", "OK");
        until("the page's end", page::isDestroyed);
    }

    static void there() throws Exception {
        is(tree().contains("Pack/romfs/Course/pack.bin"), "as the kit lays it out: " + tree());
        until("the section is free", () -> ModsSection.whyNotAdd() == null && ModImportHold.holds == 0);
        left();
    }

    /** The install ended without the mod: another one can start, the game's mods are as they were, and nothing of the try is left */
    static void free(Set<String> before) throws Exception {
        until("the install's end (\"" + ModsSection.whyNotAdd() + "\")", () -> ModsSection.whyNotAdd() == null);
        is(tree().equals(before), "the game's mods: " + tree());
        until("the hold's end", () -> ModImportHold.holds == 0);
        left();
    }

    static void left() {
        for (String n : Context.files.list()) is(!n.startsWith("mod_stage_") && (!n.startsWith("mod_share_") || Phone.pages() > 0), "left in the cache: " + n);   // a page that asks holds its copy
    }

    /** The install's thread waits to be woken, with no time set */
    static boolean sleeps() {
        for (Thread t : Thread.getAllStackTraces().keySet()) if (t.getName().equals("peanuts-mod-extract")) return t.getState() == Thread.State.WAITING;
        return false;
    }

    /** The mod's kit in the app's cache, and no yes to downloads: the question then is whether to look for a newer one */
    static void kitHere() throws Exception {
        try (java.io.InputStream in = Files.newInputStream(kit.toPath())) { dev.peanuts.build.Kits.importFile(new Context(), in); }
    }

    static String title(Activity page) { AlertDialog d = Phone.top(page); return d == null ? "" : d.title; }
    static String text(Activity page) { AlertDialog d = Phone.top(page); return d == null ? "" : d.text(); }
    static boolean said(String part) { synchronized (Toast.SHOWN) { for (String s : Toast.SHOWN) if (s.contains(part)) return true; } return false; }

    /** The game's mods, file by file, with what the one that was there before holds */
    static Set<String> tree() throws IOException {
        Set<String> out = new TreeSet<>();
        try (Stream<Path> s = Files.walk(mods.toPath())) {
            for (Path p : s.filter(Files::isRegularFile).collect(Collectors.toList()))
                out.add(mods.toPath().relativize(p).toString().replace('\\', '/') + (p.startsWith(mods.toPath().resolve("Other")) ? " " + new String(Files.readAllBytes(p), StandardCharsets.UTF_8) : ""));
        }
        return out;
    }

    static void is(boolean ok, String why) { if (!ok) throw new AssertionError(why); }

    static void until(String what, BooleanSupplier ok) throws Exception {
        long end = System.nanoTime() + Integer.getInteger("wait", 20) * 1_000_000_000L;
        while (true) {
            boolean[] is = new boolean[1];
            Phone.on(() -> is[0] = ok.getAsBoolean());
            if (Phone.failed != null) throw new AssertionError("on the main thread", Phone.failed);
            if (is[0]) return;
            if (System.nanoTime() > end) throw new AssertionError("never came: " + what + ". The install: " + ModsSection.whyNotAdd() + " " + where());
            Thread.sleep(10);
        }
    }

    /** Where the install's thread is */
    static String where() {
        StringBuilder s = new StringBuilder();
        Thread.getAllStackTraces().forEach((t, at) -> { if (t.getName().equals("peanuts-mod-extract")) for (StackTraceElement e : at) if (e.getClassName().startsWith("dev.peanuts")) s.append("\n    waits in ").append(e); });
        return s.toString();
    }
}
