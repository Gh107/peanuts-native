package dev.peanuts.app;

import android.content.Context;

import java.util.Map;

/** This phone's GPU and the driver a game starts with, for the test stages of build kits (KitPhone) and a test report (KitReport). No host and no Vulkan driver is loaded */
public final class GpuHere {
    private GpuHere() {}

    /** The GPU's name as GLES gives it, null until the launcher's start has asked (GpuGl.probe) */
    public static String name() { return GpuGl.name(); }

    /** The phone's model, "Samsung SM-S938B" */
    public static String device() { return SiteRules.model(android.os.Build.MANUFACTURER, android.os.Build.MODEL); }

    /** The VkDriverId of the driver the game starts with, as a readiness check kept it; 0 before one has asked it */
    public static int driverId(Context c, String titleId) {
        try { return Integer.parseInt(Prefs.driverFacts(c, Prefs.driverChoice(c, titleId)).getOrDefault("driver.id", "0").trim()); } catch (NumberFormatException e) { return 0; }
    }

    /** Whether the game starts with the phone's own driver */
    public static boolean ownDriver(Context c, String titleId) { return Recommend.SYSTEM.equals(Prefs.driverChoice(c, titleId)); }

    /** The driver's name and version for a report: the picked one's own, else what the phone's says */
    public static String label(Context c, String titleId) {
        GpuDriver.Info i = GpuDriver.selected(c, titleId);
        if (i != null) return i.label();
        Map<String, String> f = Prefs.driverFacts(c, Recommend.SYSTEM);
        String w = Readiness.driverWord(f), info = f.getOrDefault("driver.info", "");
        return w != null ? w : info;
    }
}
