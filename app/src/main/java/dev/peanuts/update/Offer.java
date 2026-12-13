package dev.peanuts.update;

import java.util.function.Predicate;

/** A release newer than this app, as upstream's updater picked it (Updater.offer): its version, its notes, its APK, and the hosts its source allows for it */
public final class Offer {
    public final String tag, version, notes, sourceName, page;
    /** A pre-release: offered with Settings › App › Beta updates on only */
    public final boolean beta;
    public final ApkDownload.Want apk;
    final Predicate<String> apkHost;

    /** GitHub's own storage, where github.com sends a release's file today; only for the APK, never for a picture of the notes */
    static final String GITHUB_FILES = "https://release-assets.githubusercontent.com/";

    /** page: the source's releases in a browser (null: none). apkHost: whether an address is on a host the source allows for its files */
    public Offer(String tag, String version, String notes, String name, String url, long size, String sha256, String sourceName, String page,
                 boolean beta, Predicate<String> apkHost) {
        this.tag = tag; this.version = version; this.notes = notes; this.sourceName = sourceName; this.page = page; this.beta = beta;
        this.apk = new ApkDownload.Want(tag, name, url, size, sha256);
        this.apkHost = "GitHub".equals(sourceName) ? apkHost.or(u -> u.startsWith(GITHUB_FILES)) : apkHost;
    }
}
