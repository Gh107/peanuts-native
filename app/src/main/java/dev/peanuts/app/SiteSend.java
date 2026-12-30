package dev.peanuts.app;

import android.app.Activity;
import android.content.Context;
import android.text.InputType;
import android.util.Log;
import android.widget.ArrayAdapter;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.Spinner;
import android.widget.Toast;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStreamWriter;
import java.io.Writer;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.Map;
import java.util.UUID;
import java.util.zip.GZIPOutputStream;

/**
 * Send report (BuildConfig.NX_SITE_LINK): the sheet that writes one report about a game into the outbox (SiteOutbox) for SiteUpload to send. Opened from
 * the in-game session card (the game's process), Settings › Help › Send log, the "Game stopped" notice and a failed build's notification. It asks the
 * rating, what went wrong, when, how often and since when, and notes; the log is attached (always for Playable and Won't start, which the site requires),
 * after LogDigest.redact and an e-mail, IP and serial pass, its last 64 MB at most, gzipped. "What is sent" shows that text. Nothing leaves the phone
 * here: the sender does that, and only for a linked user.
 */
public final class SiteSend {
    private SiteSend() {}

    /** What a report starts from; the entry point fills what it knows */
    public static final class Draft {
        public String uid, titleId, game, gameVersion, kind, when, head, logName, notes;   // notes: a start the player can edit
        public File log;
        public Double fps;
        public int rating = 2;   // 1 Won't start, 2 Playable, 3 Perfect: where the choice starts
    }

    // The site's lists as bundled (peanuts-web src/lib/options.ts): the site refuses any other text. The sheet takes the site's own (GET /api/v1/options,
    // kept in files/site/options.json and asked again after an hour) when it has them; these until then
    static final String[] RATINGS = {"Won't start", "Playable", "Perfect"};
    static final String[] KINDS = {"The game closes or crashes", "The game freezes (the picture stops; say whether sound goes on)", "Black or blank screen",
            "Objects, characters, water or sky are black, missing or invisible", "Flicker, glow, particles or effects look wrong", "Text, menus or videos look wrong",
            "It runs slowly, stutters or the frame rate drops", "The game runs too fast or too slow (its speed, not the frame rate)",
            "The device gets hot, or the app says it is too hot", "Sound (crackling, missing, out of sync)", "Controls, gyro or touch",
            "Saves (not saved, lost, or will not load)", "The companion on the second screen", "The game will not build", "Something else (say what in the notes)"};
    static final String[] WHENS = {"When the game starts, before its title screen", "In the game's menus", "While playing", "After playing for a while (minutes or hours)",
            "After coming back to the game (from Home, or closing and opening the lid)", "While building", "Other (say when in the notes)"};
    static final String[] OFTENS = {"Every time", "Sometimes", "Once so far"};
    static final String[] REGRESSIONS = {"It never worked, or this is the first try", "It worked in an older app version (say which in the notes)",
            "It worked before a game update", "It worked before I changed a setting, the driver or a mod", "I don't know"};
    static final long PREVIEW = 64L << 10, OPTIONS_MS = 3600_000L;

    /** Whether the sheet opens for this user now: the build has it and the user is linked */
    public static boolean can(Context c, String uid) { return SiteLink.linked(c, uid); }

    /** Whether Send report shows for this user: the build has it and it is a Peanuts user (linked, or open links first) */
    public static boolean offered(String uid) { return SiteLink.on() && SiteLink.user(uid); }

    static final String LINK_FIRST = "Link this user to peanuts-native.dev to send reports. It takes one sign-in.";

    /**
     * Send report from an entry point: the sheet for a linked user; an unlinked one goes through the link first and the sheet opens for the same draft once
     * the token came. A cancelled or failed link sends nothing and opens nothing else
     */
    public static void open(Activity a, Draft d) {
        if (!offered(d.uid) || d.titleId == null) return;
        if (can(a, d.uid)) sheet(a, d);
        else SiteLink.link(a, d.uid, LINK_FIRST, () -> { if (!a.isFinishing() && !a.isDestroyed()) sheet(a, d); });
    }

    /** Fills game_version and fps from the run's own records (SiteRules.gameVersion, SiteRules.fps) where the entry point left them out; off the main thread */
    static void fill(Context c, Draft d) {
        if (d.gameVersion == null || d.gameVersion.isEmpty()) {
            d.gameVersion = SiteRules.gameVersion(runsLine(d.log), fileVersion(c, d.titleId));
        }
        if (d.fps == null && d.log != null) {
            File dir = dev.peanuts.ingame.Session.dir(c);
            String s = SiteRules.sessionOf(d.log.getName(), dir.list());
            if (s != null) try {
                JSONObject j = new JSONObject(new String(java.nio.file.Files.readAllBytes(new File(dir, s).toPath()), StandardCharsets.UTF_8));
                d.fps = SiteRules.fps(j.optDouble("fps_avg", -1), j.optLong("played_s", 0));
            } catch (IOException | JSONException e) {
                Log.w(SiteLink.TAG, "session report: " + e.getClass().getSimpleName());   // the report goes without its frame rate
            }
        }
    }

    /** The version the game's own file names (its NACP), null when it cannot be read; off the main thread */
    public static String fileVersion(Context c, String titleId) {
        try { for (Game g : Game.load(c)) if (g.titleId.equalsIgnoreCase(titleId)) return GameMeta.version(new File(g.gameDir)); }
        catch (RuntimeException e) { Log.w(SiteLink.TAG, "game version: " + e.getClass().getSimpleName()); }
        return null;
    }

    /** The run log's "game versions" line (RunVersions.game, in the log's head), null when there is none */
    private static String runsLine(File log) {
        if (log == null || !log.isFile()) return null;
        try (BufferedReader r = new BufferedReader(new InputStreamReader(new FileInputStream(log), StandardCharsets.UTF_8))) {
            String l;
            for (int n = 0; n < 2000 && (l = r.readLine()) != null; n++) if (l.contains("[nxlaunch] game versions: ")) return l;
        } catch (IOException e) {
            Log.w(SiteLink.TAG, "run log: " + e.getClass().getSimpleName());
        }
        return null;
    }

    /** The user a launcher entry point sends for (SiteLink.uidFor) */
    public static String uidFor(Context c, String titleId) { return SiteLink.uidFor(c, titleId); }

    /**
     * A failed build's Send report: a one-time random value for its notification (kept in the app's preferences, one at a time). Anything may start the
     * launcher with the extras, so the sheet opens only for the value this app made, once
     */
    public static String buildNonce(Context c, String titleId) {
        byte[] b = new byte[16];
        new java.security.SecureRandom().nextBytes(b);
        String v = SiteRules.hex(b);
        c.getSharedPreferences(NONCES, Context.MODE_PRIVATE).edit().putString("send_build", titleId.toUpperCase(java.util.Locale.ROOT) + ":" + v).commit();
        return v;
    }

    static boolean takeBuildNonce(Context c, String titleId, String value) {
        android.content.SharedPreferences p = c.getSharedPreferences(NONCES, Context.MODE_PRIVATE);
        String kept = p.getString("send_build", null);
        if (kept == null || value == null || !java.security.MessageDigest.isEqual(kept.getBytes(StandardCharsets.UTF_8),
                (titleId.toUpperCase(java.util.Locale.ROOT) + ":" + value).getBytes(StandardCharsets.UTF_8))) return false;
        p.edit().remove("send_build").commit();
        return true;
    }

    private static final String NONCES = "peanuts_site_send";

    /** The newest run log of a game (LogProvider), for the entry points outside this package */
    public static File newestLog(Context c, String titleId) { return LogProvider.newest(c, titleId); }

    public static void sheet(Activity a, Draft d) {
        if (!can(a, d.uid) || d.titleId == null) return;
        String[][] o = options(a);
        String[] kinds = o[0], whens = o[1], oftens = o[2], regressions = o[3];
        dev.peanuts.ui.Sheet.Body box = new dev.peanuts.ui.Sheet.Body(a);
        box.note("To peanuts-native.dev, as " + SiteLink.rowText(a, d.uid).replaceFirst("^Linked as ", "") + ". About " + (d.game == null ? d.titleId : d.game) + ".");
        int[] rating = {Math.max(1, Math.min(3, d.rating))};
        CheckBox attach = new CheckBox(a);
        attach.setText("Attach the log");
        Runnable lock = () -> {
            boolean need = rating[0] == 1 || rating[0] == 2;   // the site needs the log for these
            if (need) attach.setChecked(true);
            attach.setEnabled(!need && (d.log != null || d.head != null));
        };
        box.group(dev.peanuts.ui.Sheet.heading(a, "How does it run?"));
        box.under(dev.peanuts.ui.Sheet.tabs(a, o[4], rating[0] - 1, i -> { rating[0] = i + 1; lock.run(); }));
        Spinner kind = choice(a, box, "What is wrong", kinds, d.kind), when = choice(a, box, "When", whens, d.when),
                often = choice(a, box, "How often", oftens, null), regression = choice(a, box, "Did it work before?", regressions, null);
        EditText notes = new EditText(a);
        notes.setHint("Notes: what you did, what you saw");
        notes.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES);
        notes.setMinLines(2);
        if (d.notes != null) notes.setText(d.notes);
        box.group(notes);
        attach.setChecked(d.log != null || d.head != null);
        box.group(attach);
        lock.run();
        box.under(Ui.button(a, "What is sent", Ui.Kind.QUIET, v -> preview(a, d, attach.isChecked())));
        android.app.AlertDialog dlg = Ui.sheet(a, "Send report", box).setPositiveButton("Send", null).setNegativeButton("Cancel", null).show();
        dlg.getButton(android.app.AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            if (rating[0] < 3 && d.log == null && d.head == null) { dev.peanuts.ui.Toasts.makeText(a, "Playable and Won't start reports need a log, and this game has none yet.", Toast.LENGTH_LONG).show(); return; }
            String note = notes.getText().toString();
            boolean withLog = attach.isChecked() && (d.log != null || d.head != null);
            String[] picked = {pick(kind, kinds), pick(when, whens), pick(often, oftens), pick(regression, regressions)};
            dlg.dismiss();
            Context app = a.getApplicationContext();
            new Thread(() -> {
                String said;
                try {
                    List<String> dropped = queue(app, d, rating[0], picked, note, withLog);
                    said = dropped.isEmpty() ? "The report goes to peanuts-native.dev as soon as the phone is online."
                            : "The report goes as soon as the phone is online. An older report that was still waiting was dropped (three wait at most).";
                } catch (IOException | JSONException e) {
                    Log.w(SiteLink.TAG, "send report: " + e.getClass().getSimpleName());
                    said = "The report could not be saved on the phone. Check the free space and try again.";
                }
                String s = said;
                a.runOnUiThread(() -> dev.peanuts.ui.Toasts.makeText(app, s, Toast.LENGTH_LONG).show());
            }, "site-send").start();
        });
    }

    /** The sheet's lists {kinds, whens, oftens, regressions, rating labels by value}: the site's kept answer, else the bundled ones; asks the site again after an hour */
    static String[][] options(Context c) {
        File f = new File(SiteLink.dir(c), "options.json");
        String[][] o = null;
        try { if (f.isFile()) o = SiteRules.options(Json.parse(new String(java.nio.file.Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8))); }
        catch (IOException | IllegalArgumentException e) { Log.w(SiteLink.TAG, "kept options: " + e.getClass().getSimpleName()); }
        if (!f.isFile() || System.currentTimeMillis() - f.lastModified() > OPTIONS_MS) {
            Context app = c.getApplicationContext();
            new Thread(() -> {
                try {
                    SiteApi.Reply r = SiteLink.api(app).call("GET", "/api/v1/options", null, null, null, null, null);
                    if (r.code != 200 || SiteRules.options(r.json) == null) return;
                    String kept = f.isFile() ? new String(java.nio.file.Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8) : "";
                    if (!r.str("version").isEmpty() && kept.contains("\"version\":\"" + r.str("version") + "\"")) { if (!f.setLastModified(System.currentTimeMillis())) Log.w(SiteLink.TAG, "options: time not set"); return; }
                    File tmp = new File(f.getPath() + ".tmp");
                    if (!f.getParentFile().isDirectory() && !f.getParentFile().mkdirs()) return;
                    java.nio.file.Files.write(tmp.toPath(), SiteRules.json(r.json).getBytes(StandardCharsets.UTF_8));
                    if (!tmp.renameTo(f)) Log.w(SiteLink.TAG, "options: not kept");
                } catch (IOException e) {
                    Log.w(SiteLink.TAG, "options: " + e.getClass().getSimpleName());
                }
            }, "site-options").start();
        }
        return o != null ? o : new String[][] {KINDS, WHENS, OFTENS, REGRESSIONS, RATINGS};
    }

    private static Spinner choice(Activity a, dev.peanuts.ui.Sheet.Body box, String label, String[] items, String preset) {
        String[] all = new String[items.length + 1];
        all[0] = "Not set";
        System.arraycopy(items, 0, all, 1, items.length);
        Spinner s = new Spinner(a);
        ArrayAdapter<String> ad = new ArrayAdapter<>(a, android.R.layout.simple_spinner_item, all);
        ad.setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item);
        s.setAdapter(ad);
        if (preset != null) s.setSelection(Math.max(0, java.util.Arrays.asList(all).indexOf(preset)));
        box.group(dev.peanuts.ui.Sheet.heading(a, label));
        box.under(s);
        return s;
    }

    private static String pick(Spinner s, String[] items) { int i = s.getSelectedItemPosition(); return i <= 0 ? null : items[i - 1]; }

    /** Writes the job (and the log's copy) into the outbox and wakes the sender; the older jobs dropped to make room */
    static List<String> queue(Context c, Draft d, int rating, String[] picked, String notes, boolean withLog) throws IOException, JSONException {
        fill(c, d);
        String app = BuildConfig.VERSION_NAME;
        JSONObject report = new JSONObject(SiteRules.json(SiteRules.report(d.titleId.toUpperCase(java.util.Locale.ROOT), app, rating, null, d.gameVersion, d.fps,
                picked[0], picked[1], picked[2], picked[3], notes, null, UUID.randomUUID().toString())));
        JSONObject job = new JSONObject().put("uid", d.uid).put("game", d.game == null ? d.titleId : d.game).put("log_name", d.logName == null ? "run.log" : d.logName)
                .put("tries", 0).put("after", 0).put("report", report);
        SiteOutbox box = new SiteOutbox(SiteUpload.outbox(c));
        String id = SiteOutbox.newId(System.currentTimeMillis());
        File part = new File(box.dir, id + ".part");
        try {
            if (withLog) {
                if (!box.dir.isDirectory() && !box.dir.mkdirs()) throw new IOException("cannot make the outbox");
                // at most LOG_UNPACKED_MAX of text, and smaller again until its gzip fits the site's body limit
                for (long cap = SiteRules.LOG_UNPACKED_MAX, n = 0; n++ < 4; ) {
                    try (GZIPOutputStream gz = new GZIPOutputStream(new java.io.FileOutputStream(part)); Writer w = new OutputStreamWriter(gz, StandardCharsets.UTF_8)) { redacted(d, cap, w); }
                    long next = SiteRules.logCap(cap, part.length());
                    if (next == cap) break;
                    cap = next;
                }
            }
            List<String> dropped = box.put(id, job.toString(), withLog ? o -> java.nio.file.Files.copy(part.toPath(), o) : null);
            SiteUpload.kick(c);
            return dropped;
        } finally {
            if (part.exists() && !part.delete()) part.deleteOnExit();
        }
    }

    /** The log as it is sent: the head text, then the log's end up to max bytes in all (from a whole line), each line redacted */
    static void redacted(Draft d, long max, Writer w) throws IOException {
        long headBytes = 0;
        if (d.head != null) for (String l : d.head.split("\n", -1)) { String x = SiteRules.scrub(LogDigest.redact(l, Integer.MAX_VALUE)) + "\n"; headBytes += x.length(); w.write(x); }
        if (d.log == null || !d.log.isFile()) return;
        try (FileInputStream in = new FileInputStream(d.log)) {
            long skip = Math.max(0, d.log.length() - Math.max(0, max - headBytes));
            if (in.skip(skip) != skip) throw new IOException("short log");
            BufferedReader r = new BufferedReader(new InputStreamReader(in, StandardCharsets.UTF_8), 1 << 16);
            if (skip > 0) r.readLine();   // a cut line
            for (String l; (l = r.readLine()) != null; ) w.write(SiteRules.scrub(LogDigest.redact(l, Integer.MAX_VALUE)) + "\n");
        }
    }

    /** What is sent: the report's log text after the privacy passes (its last part when it is long) */
    private static void preview(Activity a, Draft d, boolean withLog) {
        new Thread(() -> {
            fill(a, d);
            StringBuilder t = new StringBuilder("Sent: the game (" + d.titleId + (d.gameVersion == null ? "" : ", version " + d.gameVersion) + "), "
                    + (d.fps == null ? "" : "its frame rate (" + Math.round(d.fps) + " fps on average this run), ") + "this app's version ("
                    + BuildConfig.VERSION_NAME + "), your answers and notes, and this phone as the site keeps it:\n");
            // soc goes as Android reports it (the site maps it to a name): labelled so the raw id does not look wrong beside the site's
            try { for (Map.Entry<String, Object> e : SiteLink.profile(a).entrySet()) t.append("  ").append("soc".equals(e.getKey()) ? "chip id" : e.getKey()).append(": ").append(e.getValue()).append('\n'); }
            catch (IOException e) { t.append("  (could not be read)\n"); }
            t.append("  device_name: ").append(android.os.Build.MODEL).append(" (sent when this user linked)\n");
            if (!withLog || (d.log == null && d.head == null)) t.append("\nNo log.");
            else {
                java.io.StringWriter w = new java.io.StringWriter();
                String text;
                try { redacted(d, PREVIEW, w); text = w.toString(); } catch (IOException e) { text = "The log could not be read."; }
                long size = d.log == null ? 0 : d.log.length();
                t.append("\nThe log, as ").append(d.logName == null ? "run.log" : d.logName)
                        .append(size > PREVIEW ? " (" + dev.peanuts.build.BuildLogBundle.size(Math.min(size, SiteRules.LOG_UNPACKED_MAX)) + " at most; its end is shown here):\n\n" : ":\n\n")
                        .append(text.isEmpty() ? "(empty)" : text);
            }
            a.runOnUiThread(() -> { if (!Ui.gone(a)) new dev.peanuts.ui.Sheet(a).setTitle("What is sent").setMessage(t.toString()).setPositiveButton("OK", null).show(); });
        }, "site-preview").start();
    }
}
