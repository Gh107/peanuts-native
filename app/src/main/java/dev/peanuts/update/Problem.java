package dev.peanuts.update;

import java.io.IOException;
import java.net.ConnectException;
import java.net.NoRouteToHostException;
import java.net.SocketException;
import java.net.SocketTimeoutException;
import java.net.UnknownHostException;
import java.util.Locale;

import javax.net.ssl.SSLException;

/**
 * Why an app update did not go on, in the player's words: what did not finish, what is left as it was, and what to do next. The raw reason is for the log
 * ({@link #detail}). Whatever it is, the installed app stays as it is. No Android classes (UpdateJvmTest).
 */
public final class Problem extends IOException {
    private static final long serialVersionUID = 1L;

    /** What the player can do about it: the page's main button */
    public enum Next {
        /** Try the same step again */ RETRY,
        /** Start the download from its beginning */ AGAIN,
        /** Get the APK from the release page in the browser */ PAGE,
        /** Android's storage settings */ STORAGE,
        /** Download although the network is metered */ ANYWAY
    }

    public enum Why {
        OFFLINE("No internet", "The download goes on where it stopped when you are online again.", Next.RETRY),
        CHECK_OFFLINE("No internet", "The app could not ask GitHub for a newer version. Connect, then check again.", Next.RETRY),
        SLOW("GitHub did not answer", "The connection is too slow or GitHub is busy. The download goes on where it stopped.", Next.RETRY),
        SECURE("No secure connection", "Open a page in the browser first: the Wi-Fi may want a sign-in. Check the date and time of this device too.", Next.RETRY),
        HOST("This network sent the download somewhere else", "Nothing was taken from there. The Wi-Fi may want a sign-in: open a page in the browser, then try again.", Next.RETRY),
        BUSY("GitHub limits downloads from this network", "Try again later, or use another network.", Next.RETRY),
        SERVER("GitHub has a problem", "What is downloaded so far is kept. Try again in a few minutes.", Next.RETRY),
        GONE("This version is not there any more", "Check for updates again, or open the release page.", Next.PAGE),
        LIST("The answer could not be read", "This network may have answered in GitHub's place, for example a Wi-Fi sign-in. Open a page in the browser, then check again.", Next.RETRY),
        METERED("This network may cost money", "Nothing of the download is lost. Connect to Wi-Fi and go on, or download now.", Next.ANYWAY),
        NO_SPACE("Not enough space", "Free up space, then go on.", Next.STORAGE),
        NOT_WRITTEN("The download could not be saved", "Restart the device if this comes again.", Next.RETRY),
        MISMATCH("The download is damaged", "It is not the file the release lists, so it was deleted and not installed.", Next.AGAIN),
        NO_CHECKSUM("This release cannot be checked", "It lists no checksum, so the app does not install it. Get it from the release page.", Next.PAGE),
        TOO_BIG("This release is too big", "The app downloads up to 1 GB. Get it from the release page.", Next.PAGE),
        CANCELLED("Download stopped", "What is downloaded so far is kept.", Next.RETRY),

        OTHER_APP("This is not Peanuts Native", "The file is another app, so it was not installed.", Next.PAGE),
        OTHER_SIGNER("Signed by someone else", "This file does not have the key this app was signed with, so it was not installed. Your app, games and saves are as they were.", Next.PAGE),
        OLDER("This is not newer", "Android does not install an older version over a newer one. Your app stays as it is.", Next.PAGE),
        ANDROID("This version does not run here", "It needs a newer Android version or another device. Your app stays as it is.", Next.PAGE),
        GAME_RUNS("A game is running", "Installing closes the app. Save in the game and close it, then install.", Next.RETRY),
        BUILD_RUNS("A build is running", "Installing closes the app. Wait until the build is done, or pause it in Builds, then install.", Next.RETRY),
        NOT_ALLOWED("Installing is not allowed yet", "Android asks once: allow Peanuts Native to install apps. The download is kept.", Next.RETRY),
        ABORTED("Not installed", "You or Android closed the question. The download is kept, so you can install it any time.", Next.RETRY),
        BLOCKED("Android blocked the installation", "Play Protect, another security app or the owner of this device stopped it. The download is kept.", Next.PAGE),
        CONFLICT("It does not fit the installed app", "Your app, games and saves are as they were. Do not uninstall the app to get around this: that can delete them. Report it on the release page.", Next.PAGE),
        INVALID("Android could not read the file", "It was not installed. Download it again.", Next.AGAIN),
        TIMEOUT("Android did not finish in time", "The download is kept. Try again.", Next.RETRY),
        INSTALLER("Not installed", "Android gave no reason. The download is kept. Try again, or restart the device first.", Next.RETRY);

        public final String title, text;
        public final Next next;
        Why(String title, String text, Next next) { this.title = title; this.text = text; this.next = next; }
    }

    public final Why why;
    /** The sentence for the player: the Why's own, with a number or a time where one is known */
    public final String text;
    /** For the log only */
    public final String detail;

    public Problem(Why why, String detail) { this(why, why.text, detail); }

    Problem(Why why, String text, String detail) {
        super(why + (detail == null || detail.isEmpty() ? "" : ": " + detail));
        this.why = why; this.text = text; this.detail = detail;
    }

    /** NO_SPACE, with how much is missing */
    static Problem space(long need, long free) {
        return new Problem(Why.NO_SPACE, "The update needs " + mb(need) + " free, and " + mb(free) + " are. Free up " + mb(Math.max(1 << 20, need - free)) + ", then go on.", need + " needed, " + free + " free");
    }

    /** BUSY, with the time GitHub allows the next request ("X-RateLimit-Reset" or "Retry-After", as Unix seconds; 0 when it did not say) */
    static Problem busy(long until, long now, String detail) {
        long min = until <= 0 ? 0 : Math.max(1, (until - now + 59) / 60);
        return min == 0 || min > 24 * 60 ? new Problem(Why.BUSY, detail)
                : new Problem(Why.BUSY, "Try again in " + (min == 1 ? "a minute" : min < 60 ? min + " minutes" : min < 90 ? "an hour" : (min + 30) / 60 + " hours") + ", or use another network.", detail);
    }

    /** A network failure as a Problem; check: while asking for the list (nothing is being downloaded) */
    public static Problem of(Throwable e, boolean check) {
        if (e instanceof Problem) return (Problem) e;
        String d = e.getClass().getSimpleName() + (e.getMessage() == null ? "" : ": " + e.getMessage());
        if (e instanceof SSLException) return new Problem(Why.SECURE, d);
        if (e instanceof SocketTimeoutException) return check ? new Problem(Why.CHECK_OFFLINE, d) : new Problem(Why.SLOW, d);
        if (e instanceof UnknownHostException || e instanceof ConnectException || e instanceof NoRouteToHostException || e instanceof SocketException || e instanceof IOException && !check)
            return new Problem(check ? Why.CHECK_OFFLINE : Why.OFFLINE, d);
        if (check) return new Problem(e instanceof IOException ? Why.CHECK_OFFLINE : Why.LIST, d);
        return new Problem(Why.NOT_WRITTEN, d);
    }

    public static String mb(long bytes) { return bytes >= 1L << 30 ? String.format(Locale.US, "%.1f GB", bytes / 1073741824.0) : Math.max(1, Math.round(bytes / 1048576.0)) + " MB"; }
}
