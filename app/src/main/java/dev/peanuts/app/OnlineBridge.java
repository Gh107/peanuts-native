package dev.peanuts.app;

/** online play's way into the running host from dev.peanuts.online (Native is package-private here) */
public final class OnlineBridge {
    private OnlineBridge() {}

    /** A Nextendo game token renewed during the run, for the host's next sign-in (Native.nextendoToken); nothing without a loaded host. Never logged */
    public static void nextendoToken(String token) {
        if (token == null) return;
        try { Native.nextendoToken(token); } catch (UnsatisfiedLinkError e) { /* no host in this process */ }
    }

    /** A direct provider id_token renewed during the run, for the host's next sign-in (Native.onlineIdToken); nothing without a loaded host. Never logged */
    public static void onlineIdToken(String token) {
        if (token == null) return;
        try { Native.onlineIdToken(token); } catch (UnsatisfiedLinkError e) { /* no host in this process */ }
    }
}
