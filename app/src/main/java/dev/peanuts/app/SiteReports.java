package dev.peanuts.app;

import android.app.Activity;
import android.app.AlertDialog;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.app.job.JobService;
import android.content.ComponentName;
import android.content.Context;
import android.content.SharedPreferences;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.MotionEvent;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * My reports (Settings › App › Account, BuildConfig.NX_SITE_LINK): the linked user's reports on peanuts-native.dev with their review, case and replies,
 * and the retests this app version may answer ("Try again in a game": Fixed or Still broken, kept in a retest box of their own beside the outbox so they survive being offline). The
 * answers of GET /api/v1/me/reports and /me/retests are kept in the site folder (files/site/&lt;uid&gt;.reports.json, .retests.json), asked again when the
 * app opens, when the screen opens and on a pull. Report updates (off by default) is a daily job (own id, any network) that shows one notice when a report
 * got a reply, a review or a fix since the last check (SiteRules.changes); the screen counts as seen. What was seen and which retests the site took
 * are kept in the site folder too (&lt;uid&gt;.seen.json, &lt;uid&gt;.answered.json), which no backup carries.
 */
public final class SiteReports extends JobService {
    static final int JOB = 0x73697402;
    private static final String CHANNEL = "site_updates", PREFS = "peanuts_site";
    private static final int REQ_NOTIFY = 97;   // nobody reads the answer: the next notice shows or does not
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static boolean opened;

    private static SharedPreferences prefs(Context c) { return c.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE); }

    // ---- When the lists are asked ----

    /** Once a process: the default user's name, badges and reports are asked again, and the daily check follows the setting */
    static void appOpened(Context c) {
        if (!SiteLink.on() || opened) return;
        opened = true;
        Context app = c.getApplicationContext();
        schedule(app);
        String uid = dev.peanuts.users.UsersPort.defaultUid(app);
        if (!SiteLink.linked(app, uid)) return;
        new Thread(() -> { SiteLink.refresh(app, uid); fetch(app, uid); }, "site-reports").start();
    }

    /** Report updates: the daily check is on */
    static boolean daily(Context c) { return prefs(c).getBoolean("daily", false); }

    /** Turns Report updates on or off; on asks for the notification permission (Android 13 and later) */
    static void daily(Activity a, boolean on) {
        prefs(a).edit().putBoolean("daily", on).apply();
        if (on && android.os.Build.VERSION.SDK_INT >= 33 && a.checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) != android.content.pm.PackageManager.PERMISSION_GRANTED)
            a.requestPermissions(new String[] {android.Manifest.permission.POST_NOTIFICATIONS}, REQ_NOTIFY);
        schedule(a);
    }

    /** The daily job as the setting says; a pending one keeps its time. Not persisted: the app's next start schedules it again after a restart */
    static void schedule(Context c) {
        JobScheduler js = c.getSystemService(JobScheduler.class);
        if (js == null) return;
        if (!SiteLink.on() || !daily(c)) { js.cancel(JOB); return; }
        if (js.getPendingJob(JOB) != null) return;
        js.schedule(new JobInfo.Builder(JOB, new ComponentName(c, SiteReports.class)).setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY).setPeriodic(24 * 3600_000L).build());
    }

    @Override public boolean onStartJob(JobParameters p) {
        if (!SiteLink.on()) { schedule(this); return false; }   // a build without the site link: the job goes
        new Thread(() -> {
            try { check(this); }
            catch (RuntimeException e) { Log.w(SiteLink.TAG, "report updates: " + e.getClass().getSimpleName()); }
            finally { jobFinished(p, false); }
        }, "site-report-updates").start();
        return true;
    }

    @Override public boolean onStopJob(JobParameters p) { return false; }   // the next day's check

    /** Every linked user on this phone: the lists asked again, one notice when something changed since the last check */
    private static void check(Context c) {
        String[] files = SiteLink.dir(c).list();
        if (!SiteLink.on() || !daily(c)) { schedule(c); return; }
        if (files == null) return;
        for (String f : files) {
            String uid = f.endsWith(".acct") ? f.substring(0, f.length() - 5) : null;
            if (!SiteLink.linked(c, uid) || !fetch(c, uid)) continue;
            List<String> news = SiteRules.changes(seen(c, uid), SiteRules.marks(cached(c, uid, "reports")));
            markSeen(c, uid);
            if (!news.isEmpty()) tell(c, uid, news);
        }
    }

    private static void tell(Context c, String uid, List<String> news) {
        NotificationManager nm = c.getSystemService(NotificationManager.class);
        if (nm == null) return;
        nm.createNotificationChannel(new NotificationChannel(CHANNEL, "Report updates from peanuts-native.dev", NotificationManager.IMPORTANCE_DEFAULT));
        String text = String.join("\n", news.subList(0, Math.min(news.size(), 8))) + (news.size() > 8 ? "\nand " + (news.size() - 8) + " more" : "");
        android.content.Intent open = new android.content.Intent(c, MainActivity.class).addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK);
        nm.notify(CHANNEL, uid.hashCode(), new Notification.Builder(c, CHANNEL).setSmallIcon(android.R.drawable.stat_notify_chat)
                .setContentTitle("Your reports on peanuts-native.dev").setContentText(news.get(0)).setStyle(new Notification.BigTextStyle().bigText(text))
                .setContentIntent(android.app.PendingIntent.getActivity(c, 0, open, android.app.PendingIntent.FLAG_IMMUTABLE)).setAutoCancel(true).build());
    }

    // ---- The lists ----

    /** GET /api/v1/me/reports and /me/retests into the site folder; false when the reports did not come. Off the main thread */
    static boolean fetch(Context c, String uid) {
        String token = SiteLink.record(c, uid).optString("token");
        if (token.isEmpty()) return false;
        try {
            SiteApi api = SiteLink.api(c);
            SiteApi.Reply r = api.call("GET", "/api/v1/me/reports?limit=50", token, SiteLink.signer(uid), null, null, null);
            if (r.act() == SiteRules.Act.RELINK) { SiteLink.forget(c, uid); return false; }
            if (r.code != 200 || r.json == null) return false;
            keep(c, uid, "reports", SiteRules.json(r.json));
            SiteApi.Reply t = api.call("GET", "/api/v1/me/retests", token, SiteLink.signer(uid), null, null, null);
            if (t.code == 200 && t.json != null) keep(c, uid, "retests", SiteRules.json(t.json));
            else if (t.code == 404) keep(c, uid, "retests", "{\"retests\":[]}");   // a site without retests yet
            return true;
        } catch (IOException e) {
            Log.w(SiteLink.TAG, "my reports: " + e.getClass().getSimpleName());
            return false;
        }
    }

    private static File file(Context c, String uid, String what) { return new File(SiteLink.dir(c), uid + "." + what + ".json"); }

    private static void keep(Context c, String uid, String what, String json) throws IOException {
        File f = file(c, uid, what), tmp = new File(f.getPath() + ".tmp");
        Files.write(tmp.toPath(), json.getBytes(StandardCharsets.UTF_8));
        if (!tmp.renameTo(f)) throw new IOException("cannot replace " + what);
    }

    /** The kept answer (parsed), null when none or it does not read */
    static Object cached(Context c, String uid, String what) {
        if (!SiteLink.user(uid)) return null;
        try { return Json.parse(new String(Files.readAllBytes(file(c, uid, what).toPath()), StandardCharsets.UTF_8)); }
        catch (IOException | IllegalArgumentException e) { return null; }
    }

    private static Object seen(Context c, String uid) { return cached(c, uid, "seen"); }

    private static void markSeen(Context c, String uid) {
        try { keep(c, uid, "seen", SiteRules.json(SiteRules.marks(cached(c, uid, "reports")))); }
        catch (IOException e) { Log.w(SiteLink.TAG, "my reports seen: " + e.getClass().getSimpleName()); }
    }

    /** The retests the site took from this phone (201, or 409 answered before) */
    private static Set<String> answered(Context c, String uid) { return new HashSet<>(SiteRules.strings(cached(c, uid, "answered"))); }

    /** SiteUpload: the site took the answer to this retest */
    static synchronized void answered(Context c, String uid, String reportId) {
        Set<String> done = answered(c, uid);
        if (!done.add(reportId)) return;
        try { keep(c, uid, "answered", SiteRules.json(new java.util.TreeSet<>(done))); }
        catch (IOException e) { Log.w(SiteLink.TAG, "retest answered: " + e.getClass().getSimpleName()); }
    }

    /** The report ids of answers still in the retest box: their cards stay away while the answer waits */
    private static Set<String> waiting(Context c, String uid) {
        Set<String> out = new HashSet<>();
        File[] all = SiteUpload.retests(c).listFiles((d, n) -> n.endsWith(SiteOutbox.JOB) || n.endsWith(SiteOutbox.SENDING));
        if (all != null) for (File f : all) {
            try {
                JSONObject j = new JSONObject(new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8));
                if (uid.equals(j.optString("uid"))) out.add(String.valueOf(j.optLong("report_id")));
            } catch (IOException | JSONException e) { /* renamed or gone meanwhile */ }
        }
        return out;
    }

    /** The retests this app version may answer for the user (SiteRules.retests) */
    static List<Map<String, String>> due(Context c, String uid) {
        Set<String> skip = answered(c, uid);
        skip.addAll(waiting(c, uid));
        return SiteRules.retests(cached(c, uid, "retests"), BuildConfig.VERSION_NAME, skip);
    }

    /** The game page's Try again: the retest due for this game, null when none */
    static Map<String, String> dueFor(Context c, String uid, String titleId) {
        if (!SiteLink.linked(c, uid) || titleId == null) return null;
        for (Map<String, String> r : due(c, uid)) if (r.get("title_id").equalsIgnoreCase(titleId)) return r;
        return null;
    }

    // ---- Try again: Fixed or Still broken ----

    /** The answer goes into the retest box (it waits for the network; the card stays away meanwhile), and the card goes; Still broken then offers a new report with the log */
    static void answer(Activity a, String uid, Map<String, String> rt, boolean fixed, Runnable after) {
        try {
            JSONObject job = new JSONObject().put("uid", uid).put("game", rt.get("game_name")).put("tries", 0).put("after", 0)
                    .put("report_id", Long.parseLong(rt.get("report_id"))).put("retest", new JSONObject(SiteRules.json(SiteRules.retestAnswer(fixed, BuildConfig.VERSION_NAME))));
            new SiteOutbox(SiteUpload.retests(a), SiteUpload.RETESTS_MAX).put(SiteOutbox.newId(System.currentTimeMillis()), job.toString(), null);
            SiteUpload.kick(a);
        } catch (IOException | JSONException | NumberFormatException e) {
            Log.w(SiteLink.TAG, "retest answer: " + e.getClass().getSimpleName());
            dev.peanuts.ui.Toasts.makeText(a, "The answer could not be kept. Try again.", Toast.LENGTH_LONG).show();
            return;
        }
        if (after != null) after.run();
        if (fixed) { dev.peanuts.ui.Toasts.makeText(a, "Thanks. peanuts-native.dev gets your answer when the phone is online.", Toast.LENGTH_LONG).show(); return; }
        new dev.peanuts.ui.Sheet(a).setTitle("Still broken").setMessage("Thanks. Your answer goes to peanuts-native.dev. A new report with this game's newest log helps the most.")
                .setPositiveButton("Send a report", (d, w) -> {
                    SiteSend.Draft sd = new SiteSend.Draft();
                    sd.uid = uid;
                    sd.titleId = rt.get("title_id");
                    sd.game = rt.get("game_name");
                    sd.rating = 1;
                    sd.log = SiteSend.newestLog(a, sd.titleId);
                    sd.logName = sd.log == null ? null : sd.log.getName();
                    SiteSend.open(a, sd);
                }).setNegativeButton("Not now", null).show();
    }

    /** The question as a sheet (the game page's Try again row) */
    static void ask(Activity a, String uid, Map<String, String> rt, Runnable after) {
        new dev.peanuts.ui.Sheet(a).setTitle("Try again in " + rt.get("game_name"))
                .setMessage("Your report about this game is marked fixed in " + BuildConfig.VERSION_NAME + ", the version you have. Play it, then say whether it works now.")
                .setPositiveButton("Fixed", (d, w) -> answer(a, uid, rt, true, after))
                .setNegativeButton("Still broken", (d, w) -> answer(a, uid, rt, false, after))
                .setNeutralButton("Later", null).show();
    }

    // ---- The screen ----

    /** A scroll whose pull down from the top asks the lists again */
    private static final class Pull extends ScrollView {
        private final Runnable go;
        private float from = -1;
        Pull(Context c, Runnable go) { super(c); this.go = go; setFillViewport(true); }
        @Override public boolean dispatchTouchEvent(MotionEvent e) {
            int act = e.getActionMasked();
            if (act == MotionEvent.ACTION_DOWN) from = getScrollY() == 0 ? e.getY() : -1;
            else if (act == MotionEvent.ACTION_UP && from >= 0 && getScrollY() == 0 && e.getY() - from > Ui.dp(getContext(), 96)) { from = -1; go.run(); }
            else if (act == MotionEvent.ACTION_CANCEL) from = -1;
            return super.dispatchTouchEvent(e);
        }
    }

    /** My reports: what the app kept at once, then the site's lists again (pull down, or Refresh) */
    static void show(Activity a, String uid) {
        if (!SiteLink.linked(a, uid)) { new dev.peanuts.ui.Sheet(a).setMessage("Link this user to peanuts-native.dev first: Settings, App, Account.").setPositiveButton("OK", null).show(); return; }
        dev.peanuts.ui.Sheet.Body box = new dev.peanuts.ui.Sheet.Body(a);
        boolean[] busy = {false};
        Runnable[] refresh = new Runnable[1];
        Pull sv = new Pull(a, () -> refresh[0].run());
        sv.addView(box, new ScrollView.LayoutParams(ScrollView.LayoutParams.MATCH_PARENT, ScrollView.LayoutParams.WRAP_CONTENT));
        AlertDialog d = Ui.sheet(a, "My reports", sv).setPositiveButton("Close", null).setNeutralButton("Refresh", null).show();
        refresh[0] = () -> {
            if (busy[0]) return;
            busy[0] = true;
            fill(a, uid, box, "Asking peanuts-native.dev…", refresh[0]);
            new Thread(() -> {
                boolean ok = fetch(a, uid);
                if (ok) markSeen(a, uid);
                UI.post(() -> { busy[0] = false; if (d.isShowing()) fill(a, uid, box, ok ? null : "peanuts-native.dev could not be reached. This is what the app had.", refresh[0]); });
            }, "site-my-reports").start();
        };
        d.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(v -> refresh[0].run());
        refresh[0].run();
    }

    private static void fill(Activity a, String uid, dev.peanuts.ui.Sheet.Body box, String state, Runnable again) {
        box.removeAllViews();
        box.note(state != null ? state : "Pull down or tap Refresh to ask again.");
        for (Map<String, String> rt : due(a, uid)) {
            box.group(dev.peanuts.ui.Sheet.heading(a, "Try again in " + rt.get("game_name")));
            box.note("Your report is marked fixed in " + BuildConfig.VERSION_NAME + ", the version you have. Play it, then say whether it works now.");
            box.row(new Ui.Setting(a, "✅", "Fixed", v -> answer(a, uid, rt, true, () -> fill(a, uid, box, state, again))).chevron(a).view);
            box.row(new Ui.Setting(a, "🐞", "Still broken", v -> answer(a, uid, rt, false, () -> fill(a, uid, box, state, again))).value("You can send a new report with the log").chevron(a).view);
        }
        Object answer = cached(a, uid, "reports");
        Object list = answer instanceof Map ? ((Map<?, ?>) answer).get("reports") : null;
        if (!(list instanceof List) || ((List<?>) list).isEmpty()) {
            box.text(answer == null ? "No reports here yet." : "You have sent no reports yet. Send one from a game's Send, or from Settings, Help, Send log.");
            return;
        }
        for (Object o : (List<?>) list) {
            if (!(o instanceof Map)) continue;
            Map<?, ?> r = (Map<?, ?>) o;
            box.group(dev.peanuts.ui.Sheet.heading(a, s(r, "game").isEmpty() ? s(r, "title_id") : s(r, "game")));
            int rating = r.get("rating") instanceof Number ? ((Number) r.get("rating")).intValue() : 0;
            StringBuilder t = new StringBuilder(rating >= 1 && rating <= 3 ? SiteSend.RATINGS[rating - 1] : "Report");
            t.append(", ").append(s(r, "created_at").length() >= 10 ? s(r, "created_at").substring(0, 10) : s(r, "created_at"));
            t.append(", app ").append(s(r, "app_version"));
            t.append("\nReview: ").append(s(r, "review_label").isEmpty() ? "Not reviewed" : s(r, "review_label"));
            Object st = r.get("status");
            if (st instanceof Map) {
                if (!s((Map<?, ?>) st, "case_status").isEmpty()) t.append("\nCase: ").append(s((Map<?, ?>) st, "case_status"));
                List<String> fixed = SiteRules.strings(((Map<?, ?>) st).get("fixed_in"));
                if (!fixed.isEmpty()) t.append("\nFixed in ").append(String.join(", ", fixed));
            }
            if (Boolean.TRUE.equals(r.get("hidden"))) t.append("\nHidden on the site");
            box.text(t);
            Object rs = r.get("replies");
            if (rs instanceof List) for (Object x : (List<?>) rs) {
                if (!(x instanceof Map)) continue;
                Map<?, ?> m = (Map<?, ?>) x;
                String by = Boolean.TRUE.equals(m.get("mine")) ? "You" : s(m, "by").isEmpty() ? "Someone" : s(m, "by") + (Boolean.TRUE.equals(m.get("team")) ? " (team)" : "");
                TextView n = box.note(by + ": " + s(m, "body"));
                n.setTextIsSelectable(true);
            }
        }
    }

    private static String s(Map<?, ?> m, String k) { Object v = m.get(k); return v == null ? "" : String.valueOf(v); }
}
