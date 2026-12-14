package dev.peanuts.app;

import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * PEANUTS: the run log's version lines (RunVersions) on the JVM: the game versions with labels and the one run, the pack's maker against this app's version, a
 * folder DLC row's title ID and version, which DLC file was given to the game (index and file, another copy, no aoc row). Prints "ok N"; run by
 * dm/tools/tests/test_android_run_versions.py
 */
public final class RunVersionsJvmTest {
    private static int n;

    private static void eq(Object want, Object got) {
        if (!want.equals(got)) throw new AssertionError("want <" + want + ">\n got  <" + got + ">");
        n++;
    }

    public static void main(String[] a) {
        java.util.function.LongFunction<String> label = v -> v == 327680 ? "1.3.0" : null;
        eq("[nxlaunch] game versions: base, update 196608, update 327680 (1.3.0); runs 327680 (1.3.0)", RunVersions.game(List.of(0L, 196608L, 327680L), "327680", label));
        eq("[nxlaunch] game versions: none with game code found; runs 0 (base)", RunVersions.game(List.of(), "0", label));
        eq("[nxlaunch] game versions: base; runs program/1", RunVersions.game(List.of(0L), "program/1", label));

        eq("[nxlaunch] pack: made for version 327680 (1.3.0), main build ABCD, made by app 0.1.10 (this app), tools 1a2b",
                RunVersions.pack("327680", label, List.of("main=ABCD"), "app 0.1.10", "1a2b", "0.1.10"));
        eq("[nxlaunch] pack: made for version 327680 (1.3.0), main build ABCD, made by app 0.1.9 (another app version: this one is 0.1.10)",
                RunVersions.pack("327680", label, List.of("main=ABCD"), "app 0.1.9", "", "0.1.10"));
        eq("[nxlaunch] pack: made for version 0 (base), no build row, made by other tools (no made_by row)", RunVersions.pack("0", label, List.of(), "", null, "0.1.10"));

        RunVersions.Dlc row = RunVersions.fromRow("dlc/0100A1B2C3D41001/65536/base/program/0/romfs");
        eq("0100A1B2C3D41001 65536 1", RunVersions.hex(row.titleId) + " " + row.version + " " + row.index);
        RunVersions.Dlc flat = RunVersions.fromRow("dlc/0100a1b2c3d41002/romfs");
        eq("0100A1B2C3D41002 -1 2", RunVersions.hex(flat.titleId) + " " + flat.version + " " + flat.index);
        eq(true, RunVersions.fromRow("romfs") == null);

        // a .nup game: add-on 1 in the game's own file given; a second copy of add-on 1 in a DLC NSP not; add-on 3 has no aoc row
        RunVersions.Dlc own = new RunVersions.Dlc(0x0100A1B2C3D41001L, 65536, "Pass", "Game.nup");
        RunVersions.Dlc copy = new RunVersions.Dlc(0x0100A1B2C3D41001L, 0, null, "Pass [v0].nsp");
        RunVersions.Dlc extra = new RunVersions.Dlc(0x0100A1B2C3D41003L, 131072, "Costume", "Costume.nsp");
        Map<String, String> links = new LinkedHashMap<>();
        links.put("1.nup", "/storage/emulated/0/ROMs/switch/Game.nup");
        List<String> l = RunVersions.dlc(List.of(own, copy, extra), links, Set.of(1, 2));
        eq(4, l.size());
        eq("[nxlaunch] DLC files: 3, 1 given to the game; the pack names add-on 1, 2", l.get(0));
        eq("[nxlaunch] DLC 0100A1B2C3D41001 v65536 \"Pass\" (add-on 1) in Game.nup: given to the game", l.get(1));
        eq("[nxlaunch] DLC 0100A1B2C3D41001 v0 (add-on 1) in Pass [v0].nsp: not given: another copy of add-on 1 was", l.get(2));
        eq("[nxlaunch] DLC 0100A1B2C3D41003 v131072 \"Costume\" (add-on 3) in Costume.nsp: not given: the pack has no aoc row for add-on 3 (Build again after adding DLC)", l.get(3));

        // a folder game: the row's folder linked by its index
        Map<String, String> fl = new LinkedHashMap<>();
        fl.put("1", "/sdcard/Switch/Game/dlc/0100A1B2C3D41001/65536/base/program/0/romfs");
        eq("[nxlaunch] DLC 0100A1B2C3D41001 v65536 (add-on 1) in dlc/0100A1B2C3D41001/65536/base/program/0/romfs: given to the game", RunVersions.dlc(List.of(row), fl, Set.of(1)).get(1));
        eq(List.of("[nxlaunch] DLC files: none; the pack names no DLC"), RunVersions.dlc(List.of(), Map.of(), Set.of()));
        System.out.println("ok " + n);
    }
}
