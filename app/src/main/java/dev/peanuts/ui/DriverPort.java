package dev.peanuts.ui;

import android.content.Context;
import android.net.Uri;

import dev.peanuts.app.DriverFetch;
import dev.peanuts.app.DriverZip;
import dev.peanuts.app.GpuDriver;
import dev.peanuts.app.GpuGl;
import dev.peanuts.app.OfficialTurnipStore;
import dev.peanuts.app.Prefs;

import org.json.JSONObject;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.List;

/**
 * GPU driver helpers over dev.peanuts.app (GpuDriver, DriverFetch, DriverZip, GpuGl).
 */
final class DriverPort {
    private DriverPort() {}

    /** An installed driver: its folder and its meta.json's facts; info is GpuDriver.Info for it */
    static final class Driver {
        final File dir; final String name, version, vendor, author, description; final boolean recommended; final GpuDriver.Info info;
        Driver(GpuDriver.Info info) {
            this.info = info;
            dir = info.dir;
            name = str(info.name); version = str(info.version); vendor = str(info.vendor);
            recommended = GpuDriver.recommended(info);
            JSONObject m = meta(dir);
            author = m == null ? "" : m.optString("author", "").trim();
            description = m == null ? "" : m.optString("description", "").trim();
        }
    }

    static List<Driver> installed(Context c) {
        List<Driver> out = new ArrayList<>();
        for (GpuDriver.Info i : GpuDriver.installed(c)) out.add(new Driver(i));
        return out;
    }

    /** The picked driver's folder; null for the phone's own */
    static File selected(Context c) {
        GpuDriver.Info i = GpuDriver.selected(c);
        return i == null ? null : i.dir;
    }

    /** Picks a driver for every game without its own; null picks the phone's own */
    static void select(Context c, Driver d) {
        GpuDriver.select(c, d == null ? null : d.info);
    }

    static String gameChoice(Context c, String titleId) {
        return GpuDriver.choice(c, titleId);
    }

    static void gameChoice(Context c, String titleId, String choice) {
        GpuDriver.choice(c, titleId, choice);
    }

    /** A known bad build's line (GpuDriver.problemText, KnownDrivers), null for none */
    static String problem(Context c, Driver d) {
        return GpuDriver.problemText(c, d.info);
    }

    static String gameRecommendation(Context c, String titleId) {
        return Prefs.recommendedDriver(c, titleId);
    }

    static String systemChoice() {
        return GpuDriver.SYSTEM;
    }

    static String officialChoice() {
        return GpuDriver.OFFICIAL_TURNIP;
    }

    static boolean officialSelected(Context c) {
        return OfficialTurnipStore.isAppSelectedOfficial(c);
    }

    static OfficialTurnipStore.Status officialStatus(Context c) {
        return OfficialTurnipStore.status(c, false);
    }

    static OfficialTurnipStore.Status officialCheckRemote(Context c) {
        return OfficialTurnipStore.status(c, true);
    }

    static void selectOfficial(Context c, String titleId) {
        OfficialTurnipStore.selectOfficial(c, titleId);
    }

    static Driver installOfficial(Context c, OfficialTurnipStore.Status s) throws IOException {
        return installed(() -> OfficialTurnipStore.installUpdate(c, s));
    }

    static boolean rollbackOfficial(Context c) {
        return OfficialTurnipStore.rollback(c);
    }

    static void dismissOfficialUpdate(Context c, String tag) {
        OfficialTurnipStore.dismissUpdate(c, tag);
    }

    static void officialMaintenance(Context c) {
        OfficialTurnipStore.reconcilePending(c);
        OfficialTurnipStore.gcOldDirs(c);
    }

    static String officialDisplayTag(String raw) {
        return OfficialTurnipStore.displayTag(raw);
    }

    static boolean showOfficialCard(OfficialTurnipStore.Status s) {
        return OfficialTurnipStore.showOfficialCard(s);
    }

    /** Unpacks a driver zip (GpuDriver.install: meta.json read, every entry checked, an earlier one of its name replaced only once this one is in) */
    static Driver install(Context c, InputStream zip, String fallbackName) throws IOException {
        return installed(() -> GpuDriver.install(c, zip, fallbackName));
    }

    static Driver install(Context c, Uri uri) throws IOException {
        return installed(() -> GpuDriver.install(c, uri));
    }

    static Driver install(Context c, File zip) throws IOException {
        return installed(() -> GpuDriver.install(c, zip));
    }

    /** Deletes the driver's copy in the app; the phone's own driver when it was the pick */
    static void remove(Context c, Driver d) {
        boolean picked = d.dir.equals(selected(c));
        DriverZip.deleteTree(d.dir);
        if (picked) select(c, null);
    }

    /** The download sources: { GitHub owner/name, label } */
    static String[][] sources() {
        return DriverFetch.REPOS;
    }

    /** Driver zips in the app's own folder (Android/data/<app>/files/gpu_drivers/), by name only */
    static List<File> zips(Context c) { return GpuDriver.found(c); }

    static File zipFolder(Context c) { return GpuDriver.zipFolder(c); }

    /** The GPU's short name ("Adreno 740"), null until the launcher has asked GLES (it does at its start) */
    static String gpu() {
        try { return GpuGl.name(); } catch (RuntimeException e) { return null; }
    }

    private interface Call { GpuDriver.Info run() throws IOException; }

    /** An install's driver, or its reason as an IOException (a zip without meta.json, a path that leaves its folder, …) */
    private static Driver installed(Call call) throws IOException {
        try { return new Driver(call.run()); }
        catch (IOException e) { throw e; }
        catch (RuntimeException e) { throw new IOException(e.getMessage() != null ? e.getMessage() : e.getClass().getSimpleName(), e); }
    }

    private static String str(Object o) { return o == null ? "" : o.toString().trim(); }

    private static JSONObject meta(File dir) {
        try { return new JSONObject(new String(Files.readAllBytes(new File(dir, "meta.json").toPath()), StandardCharsets.UTF_8)); }
        catch (Exception e) { return null; }
    }
}
