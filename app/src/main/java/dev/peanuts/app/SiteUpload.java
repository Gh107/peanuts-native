package dev.peanuts.app;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.app.job.JobService;
import android.content.ComponentName;
import android.content.Context;
import android.util.Log;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.HashMap;
import java.util.Map;

/**
 * The only sender of reports to peanuts-native.dev: a job in the launcher's process (own job id, any network) that goes through the outbox (SiteOutbox),
 * claims each due job, signs every call at send time with its user's key, uploads the log (gzip) and then the report, and acts on the site's answer
 * (SiteRules.act): sent and dropped jobs go, the others wait with a growing back-off, a revoked link waits for the player to link again. The player is told
 * when a report was dropped. Scheduled again for the next due job.
 */
public final class SiteUpload extends JobService {
    static final int JOB = 0x73697401;
    private static final String CHANNEL = "site_reports";
    private static Thread worker;
    private static boolean again;   // a job was added while a pass ran (schedule() then stops the running job): one more pass right after

    /** Runs the sender now (when the network allows) or after delayMs */
    static void kick(Context c, long delayMs) {
        if (!SiteLink.on()) return;
        JobInfo.Builder b = new JobInfo.Builder(JOB, new ComponentName(c, SiteUpload.class)).setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY);
        if (delayMs > 0) b.setMinimumLatency(delayMs);
        c.getSystemService(JobScheduler.class).schedule(b.build());
    }

    static void kick(Context c) { kick(c, 0); }

    @Override public boolean onStartJob(JobParameters p) {
        synchronized (SiteUpload.class) {
            if (worker != null) { again = true; return false; }
            worker = new Thread(() -> {
                long next = -1;
                try { next = run(this); }
                catch (RuntimeException e) { Log.w(SiteLink.TAG, "reports: " + e.getClass().getSimpleName()); }
                finally {
                    boolean more;
                    synchronized (SiteUpload.class) { worker = null; more = again; again = false; }
                    jobFinished(p, false);
                    if (more) kick(this, 0); else if (next >= 0) kick(this, next);
                }
            }, "site-upload");
            worker.start();
        }
        return true;
    }

    @Override public boolean onStopJob(JobParameters p) { return true; }   // the claims go back when the next run starts (unclaimAll)

    /** One pass over the outbox; the wait until the next due job (ms), -1 when none waits for a linked user */
    static long run(Context c) {
        long next = -1;
        for (SiteOutbox box : new SiteOutbox[] {new SiteOutbox(outbox(c)), new SiteOutbox(retests(c), RETESTS_MAX)}) {
            long n = run(c, box);
            if (n >= 0) next = next < 0 ? n : Math.min(next, n);
        }
        return next;
    }

    private static long run(Context c, SiteOutbox box) {
        box.unclaimAll();
        long now = System.currentTimeMillis(), next = -1;
        for (String id : box.waiting()) {
            try {
                String text = box.claim(id);
                if (text == null) continue;
                JSONObject job = new JSONObject(text);
                String uid = job.optString("uid");
                if (!SiteLink.linked(c, uid)) { box.back(id, text); continue; }   // waits for a link (SiteLink.code kicks the sender)
                long after = job.optLong("after", 0);
                if (after > now) { box.back(id, text); next = next < 0 ? after - now : Math.min(next, after - now); continue; }
                SiteApi.Reply r = send(c, box, id, job, uid);
                SiteRules.Act a = r == null ? SiteRules.Act.BACK_OFF : job.optBoolean("log_too_large") && r.code == 413 ? SiteRules.Act.WAIT_DAY : r.act();
                int tries = job.optInt("tries", 0) + 1;
                if (job.has("retest") && r != null && (a == SiteRules.Act.DONE || r.code == 409)) {   // 409: answered already (from another phone)
                    SiteReports.answered(c, uid, String.valueOf(job.getLong("report_id")));   // first, so the card never shows between the two
                    box.done(id);
                    continue;
                }
                if (a == SiteRules.Act.DONE) { box.done(id); Log.i(SiteLink.TAG, "report sent: " + r.str("url")); continue; }
                if (job.has("retest") && (a == SiteRules.Act.DROP || a == SiteRules.Act.DROP_TELL || tries > SiteRules.MAX_TRIES)) {   // 404, 422: the site lists no such retest now. A quiet end; the card follows the site's list
                    box.done(id);
                    Log.i(SiteLink.TAG, "retest answer ended: " + (r == null ? "no answer" : r.code));
                    continue;
                }
                if (a == SiteRules.Act.DROP || a == SiteRules.Act.DROP_TELL || tries > SiteRules.MAX_TRIES) {
                    box.done(id);
                    String game = job.optString("game", "a game");
                    tell(c, "A report was not sent", a == SiteRules.Act.DROP_TELL ? "peanuts-native.dev does not list " + game + ", so the report about it was not sent."
                            : r != null && !r.error().isEmpty() ? "The report about " + game + " was not sent: " + r.error() : "The report about " + game + " could not be sent.");
                    continue;
                }
                if (a == SiteRules.Act.RELINK) {
                    SiteLink.forget(c, uid);
                    tell(c, "Link again to send reports", "peanuts-native.dev no longer accepts this phone's link. Link again in Settings, App, Account; the report waits.");
                }
                long wait = a == SiteRules.Act.RELINK ? 0 : SiteRules.waitMs(a, tries, r == null ? 0 : r.retryAfterS);
                job.put("tries", tries).put("after", now + wait);
                box.back(id, job.toString());
                if (a != SiteRules.Act.RELINK) next = next < 0 ? wait : Math.min(next, wait);
            } catch (IOException | JSONException e) {
                Log.w(SiteLink.TAG, "report " + id + ": " + e.getClass().getSimpleName());
                try { if (!new File(box.dir, id + SiteOutbox.JOB).isFile()) box.back(id, new String(Files.readAllBytes(new File(box.dir, id + SiteOutbox.SENDING).toPath()), StandardCharsets.UTF_8)); }
                catch (IOException x) { box.done(id); }
                next = next < 0 ? 60_000 : Math.min(next, 60_000);
            }
        }
        return next;
    }

    /** The launcher's start: a report still waits (the phone restarted, or the job was dropped by Android): the sender runs again */
    static void kickIfWaiting(Context c) {
        if (!SiteLink.on()) return;
        for (File d : new File[] {outbox(c), retests(c)}) {
            String[] all = d.list();
            if (all != null) for (String n : all) if (n.endsWith(SiteOutbox.JOB) || n.endsWith(SiteOutbox.SENDING)) { kick(c); return; }
        }
    }

    static File outbox(Context c) { return new File(SiteLink.dir(c), "outbox"); }

    /** Try again answers wait in a box of their own, so they never push a report out of the outbox */
    static File retests(Context c) { return new File(SiteLink.dir(c), "retests"); }

    static final int RETESTS_MAX = 10;

    /** The log (once: its id is kept in the job), then the report; no_device sends the profile again and the report once more. Null: no answer (network) */
    private static SiteApi.Reply send(Context c, SiteOutbox box, String id, JSONObject job, String uid) throws IOException, JSONException {
        SiteApi api = SiteLink.api(c);
        SiteApi.Signer key = SiteLink.signer(uid);
        try {
            SiteLink.syncDevice(c, uid, false);   // a new driver since the last report: the site's device row follows
            JSONObject retest = job.optJSONObject("retest");   // a Try again answer (SiteReports.answer)
            if (retest != null) {
                String dev = SiteLink.record(c, uid).optString("device_id"), path = "/api/v1/me/retests/" + job.getLong("report_id");
                if (!dev.isEmpty()) retest.put("device_id", dev);
                SiteApi.Reply r = api.call("POST", path, token(c, uid), key, retest.toString().getBytes(StandardCharsets.UTF_8), "application/json", null);
                if (r.code != 422 || dev.isEmpty()) return r;
                retest.remove("device_id");   // a device id the site no longer knows: once more without it
                return api.call("POST", path, token(c, uid), key, retest.toString().getBytes(StandardCharsets.UTF_8), "application/json", null);
            }
            File log = box.log(id);
            JSONObject report = job.getJSONObject("report");
            if (log != null && report.optString("log_id").isEmpty()) {
                Map<String, String> h = new HashMap<>();
                h.put("Content-Encoding", "gzip");
                h.put("X-Filename", job.optString("log_name", "run.log"));
                SiteApi.Reply r = api.call("POST", "/api/v1/logs", token(c, uid), key, Files.readAllBytes(log.toPath()), "text/plain", h);
                if (r.code == 413 && report.optInt("rating") < 3) {   // the site needs the log for these: the report waits, the player is told once
                    if (!job.optBoolean("log_too_large")) tell(c, "A report waits", "The log of the report about " + job.optString("game", "a game")
                            + " is too large for peanuts-native.dev. The report waits; send a new one with a shorter run's log.");
                    job.put("log_too_large", true);
                    return r;
                }
                if (r.code == 413) {   // Perfect needs no log: the report goes without it
                    if (!log.delete()) Log.w(SiteLink.TAG, "report " + id + ": the log copy stays");
                } else if (r.code != 201 || r.str("id").isEmpty()) return r;
                else report.put("log_id", r.str("id"));
                box.back(id, job.toString());   // the log is not sent twice, whatever happens next
                if (box.claim(id) == null) throw new IOException("the job went");
            }
            String dev = SiteLink.record(c, uid).optString("device_id");
            if (!dev.isEmpty()) report.put("device_id", dev);
            SiteApi.Reply r = api.call("POST", "/api/v1/reports", token(c, uid), key, report.toString().getBytes(StandardCharsets.UTF_8), "application/json", null);
            if (r.act() != SiteRules.Act.PUT_DEVICE) return r;
            SiteApi.Reply d = SiteLink.syncDevice(c, uid, true);
            if (d == null || d.code != 200) return d;
            report.put("device_id", SiteLink.record(c, uid).optString("device_id"));
            return api.call("POST", "/api/v1/reports", token(c, uid), key, report.toString().getBytes(StandardCharsets.UTF_8), "application/json", null);
        } catch (IOException e) {
            if (e.getMessage() != null && e.getMessage().equals("the job went")) throw e;
            Log.w(SiteLink.TAG, "report " + id + ": no answer (" + e.getClass().getSimpleName() + ")");
            return null;
        }
    }

    private static String token(Context c, String uid) { return SiteLink.record(c, uid).optString("token"); }

    /** A notice about a report (its own channel, so the player can turn these off alone) */
    static void tell(Context c, String title, String text) {
        NotificationManager nm = c.getSystemService(NotificationManager.class);
        if (nm == null) return;
        nm.createNotificationChannel(new NotificationChannel(CHANNEL, "Reports to peanuts-native.dev", NotificationManager.IMPORTANCE_DEFAULT));
        nm.notify(CHANNEL, (int) (System.currentTimeMillis() & 0x7fffffff), new Notification.Builder(c, CHANNEL).setSmallIcon(android.R.drawable.stat_notify_error)
                .setContentTitle(title).setContentText(text).setStyle(new Notification.BigTextStyle().bigText(text)).setAutoCancel(true).build());
    }
}
