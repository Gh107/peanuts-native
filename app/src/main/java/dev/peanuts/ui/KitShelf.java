package dev.peanuts.ui;

import android.content.Context;

import java.io.File;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;

import dev.peanuts.build.PnkFeedClient;
import dev.peanuts.build.PnkStore;

/**
 * What Settings, App, Build kits and Companions list, and what a game's page says of its kit and companion: one {@link Item} for each, read from the feed or the
 * catalog as it was fetched last, from what is installed, and from the library. The state decides the line, its colour and the button ({@link KitRow}).
 */
final class KitShelf {
    private KitShelf() {}

    /** Where a kit or a companion stands, in the order the lists show them */
    enum State {
        UPDATE,      // a newer one is there
        SIGNED,      // the player's kit is from a file, and the signed one is there now (a companion: the catalog has it now)
        SOURCE,      // a repository the player added has a kit (KitSources), and there is no signed one: the first, or a newer one than the player's file
        BUILD,       // the kit changed since the game was built
        RUNNING,     // a newer companion is there, but the game runs
        WAITS,       // the newest needs a newer app, the one here stays in use
        APP,         // every version needs a newer app
        GET,         // not on this device yet
        FILE,        // from a file, nobody signed one
        KEPT,        // from a file, and the player keeps it though a signed one is there
        HELD,        // the player went back or skipped the newer one
        DONE,        // up to date
        UNBUILT,     // a companion goes beside a built game
        ADD,         // a companion of a game that is not in the library
        NONE         // the game has none
    }

    static final class Item {
        final boolean companion;
        final String titleId, name;
        final boolean mine;
        State state = State.NONE;
        String have, next;      // the version in use and the one offered or waiting, null for none
        String app;             // the app version it needs, in the release's words, null when nothing says it
        long size;              // of the one offered
        boolean here;           // the one offered is downloaded already
        dev.peanuts.build.KitRun.Says says;   // how far the kit in use, or else the one offered, was tried with the player's game version, seen from this phone; null when nothing says it
        PnkFeedClient.FeedEntry entry;      // a kit's
        dev.peanuts.build.KitSources.Kit source;   // the one State.SOURCE offers
        CompanionPort.Item catalog;         // a companion's newest release
        File root;                          // where the game's companion goes, null without a built game
        String pack;                        // the installed companion's package
        boolean unread;                     // the catalog was not read, so nothing says that the game has no companion

        Item(boolean companion, String titleId, String name, boolean mine) { this.companion = companion; this.titleId = titleId; this.name = name; this.mine = mine; }
        String key() { return (companion ? "c:" : "k:") + titleId; }
        /** Something here can be removed: an installed kit or companion, not the tables the app brings itself */
        boolean removable() { return companion ? have != null : have != null && (entry == null || entry.installed); }
        boolean updates() { return state == State.UPDATE || state == State.SIGNED || state == State.RUNNING || state == State.SOURCE && have != null; }
        boolean waits() { return state == State.WAITS || state == State.APP; }
        boolean file() { return state == State.FILE || state == State.KEPT || state == State.SIGNED || state == State.SOURCE && have != null; }
    }

    /** The player's games as Home shows them: the scan's, and what only upstream's list knows, a game the scan did not see or the build it did not find. Reads files */
    static List<LibraryScanner.Title> library(Context c) {
        List<Upstream.Entry> known = Upstream.games(c);
        List<LibraryScanner.Title> out = GamePictures.games(Library.titlesNow(), known);
        for (int k = 0; k < out.size(); k++) {
            LibraryScanner.Title t = out.get(k);
            if (t.packDir == null) for (Upstream.Entry e : known) {
                if (!t.titleId.equalsIgnoreCase(e.titleId) || e.packDir == null || !new File(e.packDir).isDirectory()) continue;
                LibraryScanner.Title x = new LibraryScanner.Title(t.titleId);   // a copy: the scan's own stays as it was read
                x.name = t.name;
                x.home = t.home;
                x.packDir = new File(e.packDir);
                x.status = e.ready ? LibraryScanner.Status.READY : t.status;
                out.set(k, x);
                break;
            }
        }
        return out;
    }

    /** The library's title of a game, null for a game the player does not have. Reads files only when the scan has no build of it */
    static LibraryScanner.Title titleOf(Context c, String titleId) {
        LibraryScanner.Title t = GameSheet.titleOf(titleId);
        if (t == null || t.packDir == null) for (LibraryScanner.Title x : library(c)) if (x.titleId.equalsIgnoreCase(titleId)) return x;
        return t;
    }

    /** The game version the player has, as its kit names it ("1.4.1"): the one it was built with, else the newest file's; null when the kit names none. Reads files */
    static String gameVersion(LibraryScanner.Title t) {
        if (t == null) return null;
        long v = t.version();
        if (t.packDir != null) try {
            for (String l : java.nio.file.Files.readAllLines(new File(t.packDir, "pack.tsv").toPath())) if (l.startsWith("version\t")) v = Long.parseLong(l.substring(8).trim());
        } catch (java.io.IOException | RuntimeException e) { /* no pack: the file's */ }
        String d = t.profileBuilds.get(v);
        return d != null ? d : t.supportedBuilds.get(v);
    }

    // ---- Build kits ----

    /** Where a game's kit stands. have: the version in use (installed, or the app's own tables'), null for none; file: it is from a file nobody signed */
    static State kit(PnkFeedClient.FeedEntry e, String have, boolean file, boolean changed) {
        if (file) return e != null && e.hasUpdate ? State.SIGNED : changed ? State.BUILD : e != null && e.compatible ? State.KEPT : State.FILE;
        if (have == null) return e == null ? State.NONE : e.compatible ? State.GET : State.APP;
        if (e != null && e.hasUpdate) return State.UPDATE;
        if (changed) return State.BUILD;
        if (e != null && e.newest() != null && PnkStore.compareVersions(e.newest().version, have) > 0) return State.HELD;
        if (e != null && e.waiting() != null && PnkStore.compareVersions(e.waiting().version, have) > 0) return State.WAITS;
        return State.DONE;
    }

    /** Whether a source's kit is offered: to a game without any kit that the app has no tables of its own for, or over an older file. Never over a signed one */
    static boolean offers(State now, String have, String version, boolean own) {
        return now == State.NONE ? !own : now == State.FILE && have != null && PnkStore.compareVersions(version, have) > 0;
    }

    /** The item of a game's kit as the last feed has it. Reads files: off the main thread */
    static Item kitOf(Context c, PnkFeedClient.FeedEntry e, String titleId, String name, LibraryScanner.Title t) {
        Item i = new Item(false, titleId, name, t != null);
        PnkStore.InstalledKit k = PnkStore.installedMeta(c, titleId);
        i.entry = e;
        i.have = k != null ? k.version : e != null ? e.installedVersion : null;
        i.state = kit(e, i.have, k != null && k.tierLevel >= 2, t != null && t.status == LibraryScanner.Status.READY && t.packDir != null && PnkStore.changedSince(c, titleId, t.packDir));
        dev.peanuts.build.KitSources.Kit s = dev.peanuts.build.KitSources.find(c, titleId);
        if (e == null && s != null && offers(i.state, i.have, s.version, Upstream.profiles().containsKey(titleId))) {
            i.state = State.SOURCE;
            i.source = s;
            i.next = s.version;
        }
        if (e == null) return i;
        PnkFeedClient.KitVersion v = i.waits() ? e.waiting() : e.newest();
        if (v != null) { i.next = v.version; i.size = v.sizeBytes; i.app = v.minAppVersion; i.here = PnkFeedClient.isAhead(c, titleId, v); }
        PnkFeedClient.KitVersion use = null;
        if (k == null || k.tierLevel < 2) for (PnkFeedClient.KitVersion x : e.versions) if (x.version.equals(i.have)) use = x;
        if (use != null && !i.waits() && !i.updates()) i.app = use.minAppVersion;   // the one in use says its own
        PnkFeedClient.KitVersion says = use != null ? use : i.have == null ? v : null;
        if (says != null) i.says = says.says(gameVersion(t), KitPhone.of(c, titleId));
        return i;
    }

    static List<Item> kits(Context c) {
        PnkFeedClient.FeedSnapshot feed = PnkFeedClient.readCachedSnapshot(c);
        KitsUi.cacheSnapshot(feed);
        Map<String, PnkFeedClient.FeedEntry> byId = new HashMap<>();
        for (PnkFeedClient.FeedEntry e : feed.entries) if (!"fixes".equals(e.titleId)) byId.put(e.titleId, e);
        List<Item> out = new ArrayList<>();
        Set<String> seen = new HashSet<>();
        for (LibraryScanner.Title t : library(c)) {
            String id = t.titleId.toUpperCase(Locale.ROOT);
            if (!seen.add(id)) continue;
            PnkFeedClient.FeedEntry e = byId.get(id);
            Item i = kitOf(c, e, id, t.name.isEmpty() ? e != null ? e.name : id : t.name, t);
            if (i.state == State.NONE && Upstream.profiles().containsKey(id)) i.state = State.DONE;   // the app's own tables, no kit of it released yet
            out.add(i);
        }
        for (PnkStore.InstalledKit k : PnkStore.listInstalled(c))   // a kit that waits for its game
            if (seen.add(k.titleId.toUpperCase(Locale.ROOT))) out.add(kitOf(c, byId.get(k.titleId.toUpperCase(Locale.ROOT)), k.titleId.toUpperCase(Locale.ROOT), k.name, null));
        for (PnkFeedClient.FeedEntry e : feed.entries) if (byId.containsKey(e.titleId) && seen.add(e.titleId)) out.add(kitOf(c, e, e.titleId, e.name, null));
        return sorted(out);
    }

    // ---- Companions ----

    private static Map<String, List<CompanionPort.Item>> catalog;   // as it was fetched last in this process
    private static long catalogAt;

    static long catalogAt() { return catalogAt; }

    /** The catalog's releases by title ID: the ones fetched before, or fetched now; null when it cannot be reached and none were */
    static synchronized Map<String, List<CompanionPort.Item>> catalog(boolean again) {
        if (catalog != null && !again) return catalog;
        String[] err = new String[1];
        Map<String, List<CompanionPort.Item>> now = CompanionPort.fetchVersions(err);
        for (List<CompanionPort.Item> l : now.values()) {   // a release under an older package name would go beside the companion as a second one, and the host loads one of the two
            String pkg = l.isEmpty() ? null : l.get(0).packageName;
            l.removeIf(r -> !r.packageName.equals(pkg));
        }
        if (err[0] == null) { catalog = now; catalogAt = System.currentTimeMillis(); }
        return err[0] == null || !again ? catalog : null;
    }

    /** Where a game's companion stands. unverified: it is from a file the catalog did not have */
    static State companion(String have, boolean unverified, String newest, boolean built, boolean mine, java.util.function.BooleanSupplier runs) {
        if (have != null) {
            if (unverified) return newest != null ? State.SIGNED : State.FILE;
            if (newest != null && dev.peanuts.companion.Catalog.compareVersions(newest, have) > 0) return runs.getAsBoolean() ? State.RUNNING : State.UPDATE;
            return State.DONE;
        }
        return newest == null ? State.NONE : built ? State.GET : mine ? State.UNBUILT : State.ADD;
    }

    static Item companionOf(Context c, List<CompanionPort.Item> releases, String titleId, String name, LibraryScanner.Title t) {
        Item i = new Item(true, titleId, name, t != null);
        i.catalog = releases == null || releases.isEmpty() ? null : releases.get(0);
        i.root = t == null || t.packDir == null ? null : t.companionRoot();
        if (i.root != null) {
            i.pack = dev.peanuts.settings.CompanionSection.packageFor(i.root, titleId);
            if (i.pack == null && i.catalog != null) i.pack = i.catalog.packageName;
            if (i.pack != null) CompanionPort.repair(i.root, i.pack, c);   // an install the system stopped half way is ended or taken back before it is read
            i.have = i.pack == null ? null : CompanionPort.installedVersion(i.root, i.pack);
        }
        boolean unverified = i.have != null && !CompanionPort.installedVerified(i.root, i.pack);
        i.state = companion(i.have, unverified, i.catalog == null ? null : i.catalog.version, i.root != null, t != null, () -> dev.peanuts.companion.Installer.gameRunning(c));
        if (i.state == State.SIGNED && dev.peanuts.PeanutsPrefs.companionKept(c, titleId).equals(i.catalog.version)) i.state = State.KEPT;
        if (i.catalog != null) { i.next = i.catalog.version; i.size = i.catalog.size; }
        return i;
    }

    static List<Item> companions(Context c, Map<String, List<CompanionPort.Item>> all) {
        List<Item> out = new ArrayList<>();
        Set<String> seen = new HashSet<>();
        for (LibraryScanner.Title t : library(c)) {
            String id = t.titleId.toUpperCase(Locale.ROOT);
            if (!seen.add(id)) continue;
            Item i = companionOf(c, all == null ? null : all.get(id), id, t.name.isEmpty() ? id : t.name, t);
            i.unread = all == null;
            out.add(i);
        }
        Map<String, String> names = all == null ? new HashMap<>() : CompanionPort.names(c);
        if (all != null) for (Map.Entry<String, List<CompanionPort.Item>> e : all.entrySet()) {
            String id = e.getKey(), known = names.get(id);
            if (!e.getValue().isEmpty() && seen.add(id)) out.add(companionOf(c, e.getValue(), id, known != null ? known : e.getValue().get(0).gameName, null));
        }
        return sorted(out);
    }

    /** The player's games first, what asks for something before what rests, then by name */
    private static List<Item> sorted(List<Item> l) {
        l.sort((x, y) -> x.mine != y.mine ? (x.mine ? -1 : 1) : x.mine && x.state != y.state ? x.state.compareTo(y.state) : x.name.compareToIgnoreCase(y.name));
        return l;
    }

    // ---- What a row says ----

    /** A version as the player reads it: a kit made from an older .zip has none (OldKit gives it 0.0.0), nor has a companion put beside the game by hand ("?") */
    static String number(String version) { return "0.0.0".equals(version) ? "Older .zip" : "?".equals(version) ? "unknown" : version; }

    static String line(Item i) {
        if (i.state == null) return "";   // not read yet
        String size = i.size > 0 ? ", " + dev.peanuts.build.BuildLogBundle.size(i.size) : "";
        switch (i.state) {
            case UPDATE: return i.next + " is ready" + size;
            case SIGNED: return i.companion ? "From a file. The catalog has it now" : "From a file. The signed kit is here now";
            case SOURCE: return (i.have == null ? "In " : i.next + " is in ") + i.source.source + ", not signed";
            case BUILD: return "Build again to use it";
            case RUNNING: return i.next + " is ready. Close the game first";
            case WAITS: return i.next + (i.app == null ? " waits for the next app" : " waits for app " + i.app);
            case APP: return i.app == null ? "Needs a newer app" : "Needs app " + i.app;
            case GET: return i.here ? "Downloaded, not in use yet" : (i.companion ? "Not installed" : "Not on this device yet") + size;
            case FILE: return i.companion ? "From a file, not checked" : "From a file, not signed";
            case KEPT: return "From a file. You keep it";
            case HELD: return "You keep this one. " + i.next + " is out";
            case DONE: return i.have == null ? "Comes with the app" : "Up to date";
            case UNBUILT: return "Build the game first";
            case ADD: return "Add the game first" + size;
            default: return i.companion ? i.unread ? "Catalog not loaded. Check the connection" : "No companion for this game yet" : "No build kit for this game yet";
        }
    }

    /** The line's colour: yellow for what waits for the player, green for what is fine, quiet for the rest */
    static int ink(Item i) {
        if (i.state == null) return dev.peanuts.app.R.color.pn_text_2;
        switch (i.state) {
            case UPDATE: case SIGNED: case SOURCE: case BUILD: case RUNNING: case APP: return dev.peanuts.app.R.color.pn_accent;
            case DONE: return dev.peanuts.app.R.color.pn_leaf;
            default: return dev.peanuts.app.R.color.pn_text_2;
        }
    }
}
