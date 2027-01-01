// SPDX-License-Identifier: GPL-3.0-only
package dev.peanuts.app;

import java.io.IOException;

// Only the NX entry points needed by the host JVM, without the Android app.
public final class Nup {
    public static native long nxOpen(String path) throws IOException;
    public static native long nxSize(long handle);
}
