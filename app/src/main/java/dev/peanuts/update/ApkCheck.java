package dev.peanuts.update;

import java.util.Collection;

/**
 * Whether a downloaded APK may go to Android's installer: this app, signed with the key this app was signed with, not older, and for this Android. Android checks
 * all of it again and decides; this says why in words first, and no APK of another signer is ever offered to it. No Android classes (UpdateJvmTest).
 */
public final class ApkCheck {
    private ApkCheck() {}

    /** What an APK says of itself (Install reads it); certs: the SHA-256 of its signing certificates, with those of its key's history; empty when not known */
    public static final class Facts {
        final String packageName;
        final long versionCode;
        final Collection<String> certs;
        public Facts(String packageName, long versionCode, Collection<String> certs) { this.packageName = packageName; this.versionCode = versionCode; this.certs = certs; }
    }

    /** Throws why apk (null: Android cannot read it, although its bytes are the release's) may not be installed over own */
    public static void check(Facts apk, Facts own) throws Problem {
        if (apk == null) throw new Problem(Problem.Why.ANDROID, "Android does not read the APK");
        if (!own.packageName.equals(apk.packageName)) throw new Problem(Problem.Why.OTHER_APP, apk.packageName);
        if (own.certs.isEmpty() || apk.certs.isEmpty() || java.util.Collections.disjoint(apk.certs, own.certs))
            throw new Problem(Problem.Why.OTHER_SIGNER, "certificates " + apk.certs + ", this app's " + own.certs);
        if (apk.versionCode < own.versionCode) throw new Problem(Problem.Why.OLDER, "version code " + apk.versionCode + ", installed " + own.versionCode);
    }

    /** PackageInstaller's status (its STATUS_ constants, whose numbers are fixed) as a Problem; null for success and for the question it asks first */
    public static Problem status(int status, String message) {
        String d = "status " + status + (message == null ? "" : ": " + message), m = message == null ? "" : message;
        boolean older = m.contains("VERSION_DOWNGRADE");
        switch (status) {
            case 0:    // STATUS_SUCCESS
            case -1:   // STATUS_PENDING_USER_ACTION
                return null;
            case 2: return new Problem(Problem.Why.BLOCKED, d);
            case 3: return new Problem(Problem.Why.ABORTED, d);
            case 4: return new Problem(older ? Problem.Why.OLDER : m.contains("OLDER_SDK") ? Problem.Why.ANDROID : Problem.Why.INVALID, d);
            case 5: return new Problem(m.contains("UPDATE_INCOMPATIBLE") || m.contains("SIGNATURE") ? Problem.Why.OTHER_SIGNER : older ? Problem.Why.OLDER : Problem.Why.CONFLICT, d);
            case 6: return new Problem(Problem.Why.NO_SPACE, "Android needs more space to install the update. The download is kept. Free up space, then go on.", d);
            case 7: return new Problem(older ? Problem.Why.OLDER : Problem.Why.ANDROID, d);
            case 8: return new Problem(Problem.Why.TIMEOUT, d);   // API 34
            default: return new Problem(Problem.Why.INSTALLER, d);
        }
    }
}
