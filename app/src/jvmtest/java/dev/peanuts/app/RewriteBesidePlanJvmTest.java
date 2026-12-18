package dev.peanuts.app;

import java.util.List;

/** PEANUTS (issue #120): RewriteBesidePlan on the JVM (packer/tests/test_android_rewrite_beside.py). Prints "name value" lines; the Python test checks them. */
public class RewriteBesidePlanJvmTest {
    static void out(String name, Object v) { System.out.println(name + " " + v); }

    public static void main(String[] a) {
        String lib = "/data/app/x/lib/arm64/libpython3.14.so";
        out("16gb", RewriteBesidePlan.allowed(false, false, lib, 4, 15400, 0, "pending", "pending", null));
        out("16gb_off", RewriteBesidePlan.allowed(false, false, lib, 4, 15400, 0, "pending", "pending", "0"));
        out("16gb_on", RewriteBesidePlan.allowed(false, false, lib, 4, 15400, 0, "pending", "pending", "1"));
        out("12gb", RewriteBesidePlan.allowed(false, false, lib, 3, 11400, 0, "pending", "pending", null));
        out("11gb_4_workers", RewriteBesidePlan.allowed(false, false, lib, 4, 11400, 0, "pending", "pending", null));   // BuildMemory keeps 4 workers from 10 GB on
        out("total_unknown", RewriteBesidePlan.allowed(false, false, lib, 4, 0, 0, "pending", "pending", null));
        out("8gb", RewriteBesidePlan.allowed(false, false, lib, 2, 7400, 0, "pending", "pending", null));
        out("killed_before", RewriteBesidePlan.allowed(false, false, lib, 4, 15400, 1, "pending", "pending", null));
        out("checking", RewriteBesidePlan.allowed(true, false, lib, 4, 15400, 0, "pending", "pending", null));
        out("simulated", RewriteBesidePlan.allowed(false, true, lib, 4, 15400, 0, "pending", "pending", null));
        out("no_python", RewriteBesidePlan.allowed(false, false, null, 4, 15400, 0, "pending", "pending", null));
        out("split_done", RewriteBesidePlan.allowed(false, false, lib, 4, 15400, 0, "done", "pending", null));
        out("both_done", RewriteBesidePlan.allowed(false, false, lib, 4, 15400, 0, "done", "done", null));
        out("measured_8gb_4500_free", RewriteBesidePlan.allowed(false, false, lib, 2, 7400, 4500, 0, "pending", "pending", null, "1"));
        out("measured_8gb_3900_free", RewriteBesidePlan.allowed(false, false, lib, 2, 7400, 3900, 0, "pending", "pending", null, "1"));
        out("measured_free_unknown", RewriteBesidePlan.allowed(false, false, lib, 2, 7400, 0, 0, "pending", "pending", null, "1"));
        out("measured_killed_before", RewriteBesidePlan.allowed(false, false, lib, 2, 7400, 9000, 1, "pending", "pending", null, "1"));
        out("measured_switch_0", RewriteBesidePlan.allowed(false, false, lib, 2, 7400, 9000, 0, "pending", "pending", "0", "1"));
        out("measured_off_8gb_9000_free", RewriteBesidePlan.allowed(false, false, lib, 2, 7400, 9000, 0, "pending", "pending", null, "0"));
        out("workers", RewriteBesidePlan.measuredWorkers(4500, 2) + "," + RewriteBesidePlan.measuredWorkers(3950, 2) + "," + RewriteBesidePlan.measuredWorkers(3949, 2)
                + "," + RewriteBesidePlan.measuredWorkers(20000, 4) + "," + RewriteBesidePlan.measuredWorkers(1000, 4) + "," + RewriteBesidePlan.measuredWorkers(-1, 4));
        List<String> c = RewriteBesidePlan.command("/system/bin/linker64 /data/x/python/bin/nxpack_worker", "/w/ondevice/rewrite-beside.pid",
                "/repo/scripts/pack_android.py", new String[] {"/g.nup", "--version", "65536", "--code-only"});
        out("cmd_shell", c.get(0) + "|" + c.get(1) + "|" + c.get(3));
        out("cmd_worker", c.get(4) + "|" + c.get(5) + "|" + c.get(6));
        out("cmd_tool", c.get(8) + "|" + String.join(",", c.subList(9, c.size())));
        out("cmd_boot_runs_tool", c.get(7).contains("runpy.run_path(sys.argv[0], run_name='__main__')"));
        out("cmd_no_worker", RewriteBesidePlan.command("", "/p", "/t", new String[0]));
    }
}
