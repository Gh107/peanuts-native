package dev.peanuts.app;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.List;
import java.util.Map;

/**
 * The readiness check's decisions on the JVM (Readiness.java): requirement rows, facts, version compare, the host's needs, required against degraded, the log line and
 * the report. Run by packer/tests/test_android_readiness.py with {@code <facts file> <rows>}: the facts of a phone (the Honor PNM-N49's, as nxhost_vk_readiness wrote
 * them, or made-up ones) and a profile's rows as build.gradle hands them over. Prints "ok <n>" and exits 0, or the first failure and exits 1.
 */
public final class ReadinessJvmTest {
    private static int n;

    static void check(boolean ok, String what) {
        if (!ok) throw new AssertionError(what);
        n++;
    }

    static Readiness.Check find(List<Readiness.Check> l, String title) {
        for (Readiness.Check c : l) if (c.title.equals(title)) return c;
        return null;
    }

    public static void main(String[] a) throws Exception {
        int[] starts = {0};
        boolean[] running = {false};
        GameLaunchPolicy.startHost(() -> { starts[0]++; return 0; }, () -> running[0] = true);
        java.util.List<String> notes = new java.util.ArrayList<>();
        GameLaunchPolicy.optional("rumble", () -> { throw new IllegalStateException(); }, notes::add);
        check(running[0] && starts[0] == 1 && notes.size() == 1 && notes.get(0).startsWith("[RED]"), "optional setup");
        try {
            GameLaunchPolicy.startHost(() -> -1, () -> { throw new AssertionError(); });
            throw new AssertionError("rejected start");
        } catch (java.io.IOException expected) {
            check(expected.getMessage().contains("did not start"), "required start");
        }
        try {
            run(a);
        } catch (AssertionError e) {
            System.out.println("FAIL: " + e.getMessage());
            System.exit(1);
        }
        System.out.println("ok " + n);
    }

    static void run(String[] a) throws Exception {
        // Version and number compare
        check(Readiness.compare("1.4.295", "1.3") > 0 && Readiness.compare("1.3", "1.3.0") == 0 && Readiness.compare("1.2.199", "1.3") < 0, "dotted versions");
        check(Readiness.compare("49152", "49152") == 0 && Readiness.compare("32768", "49152") < 0 && Readiness.compare("0x10", "15") > 0, "numbers and hex");
        check(Readiness.compare("14.7", "14") > 0 && Readiness.compare("11.2", "14") < 0 && Readiness.compare("yes", "1") < 0, "decimals; text reads as 0");

        // Custom drivers (libadrenotools) only on a GPU whose reported vendor ID is Qualcomm's
        check(Readiness.customDriversFit(Map.of("gpu.vendor", "0x5143")) && !Readiness.customDriversFit(Map.of("gpu.vendor", "0x13b5"))
                && Readiness.customDriversFit(Map.of()) && Readiness.customDriversFit(null) && Readiness.customDriversFit(Map.of("gpu.vendor", "?")), "customDriversFit");

        // Rows: malformed ones skipped, title and why split at ": "
        List<Readiness.Req> rows = Readiness.parseReqs("required|ram_gib|14|Memory: needs a lot;bogus|x|1|y;degraded|sparse.format.bc6h|1|Sparse BC6H;required||1|no fact");
        check(rows.size() == 2 && rows.get(0).required && rows.get(0).title.equals("Memory") && rows.get(0).why.equals("needs a lot") && !rows.get(1).required
                && rows.get(1).title.equals("Sparse BC6H") && rows.get(1).why.isEmpty(), "parseReqs");
        check(Readiness.parseReqs(null).isEmpty() && Readiness.parseReqs("").isEmpty(), "no rows");

        // A phone with everything: every check passes
        String all = "vk.instance=1.4.0\nvk.api=1.4.295\nqueue.graphicsCompute=1\nfeature.timelineSemaphore=1\nfeature.dynamicRendering=1\next.VK_KHR_swapchain=1\n"
                + "ext.VK_KHR_map_memory2=1\next.VK_EXT_map_memory_placed=1\nfeature.memoryMapPlaced=1\nfeature.descriptorBindingSampledImageUpdateAfterBind=1\n"
                + "feature.descriptorBindingPartiallyBound=1\nfeature.runtimeDescriptorArray=1\nfeature.textureCompressionBC=1\nlimit.maxComputeSharedMemorySize=49152\nsparse.format.bc6h=1\n"
                + "gpu.name=Test GPU\ndriver.name=Test driver\ndriver.info=v1 = one\ndriver.id=8\ndriver.version=0x1\ndriver.custom=\n";
        Map<String, String> f = Readiness.merge(all, 14.66, 36);
        check(f.get("driver.info").equals("v1 = one") && f.get("ram_gib").equals("14.7") && f.get("android.sdk").equals("36"), "facts: the first '=' splits; the launcher's own");
        List<Readiness.Check> l = Readiness.evaluate(f, rows);
        check(!Readiness.any(l, Readiness.Status.FAIL) && !Readiness.any(l, Readiness.Status.WARNING), "all present: " + l);
        // #47 advertised placed maps fail their guest-buffer remap; a tested alias still works.
        List<Readiness.Check> brokenMaps = Readiness.evaluate(Readiness.merge(all + "memory.placedUsable=0\nmemory.placedProbe=failed placed remap (-5)\n", 14.66, 36), rows);
        check(Readiness.any(brokenMaps, Readiness.Status.FAIL) && brokenMaps.stream().anyMatch(c -> c.status == Readiness.Status.FAIL && c.message.contains("remap test failed")), "advertised but unusable maps fail");
        List<Readiness.Check> aliasMaps = Readiness.evaluate(Readiness.merge(all + "memory.placedUsable=0\nmemory.fdAlias=1\n", 14.66, 36), rows);
        check(!Readiness.any(aliasMaps, Readiness.Status.FAIL), "tested exported alias rescues failed placed maps");
        String nonPlacedMali = all.replace("ext.VK_EXT_map_memory_placed=1\nfeature.memoryMapPlaced=1\n", "");
        List<Readiness.Check> shadowMali = Readiness.evaluate(Readiness.merge(nonPlacedMali + "memory.placedUsable=0\nmemory.shadowPool=1\n", 14.66, 36), rows);
        check(!Readiness.any(shadowMali, Readiness.Status.FAIL)
                && find(shadowMali, "Memory map 2") != null && find(shadowMali, "Memory map 2").status == Readiness.Status.PASS
                && Readiness.of(shadowMali, Readiness.Status.WARNING).stream().filter(c -> c.title.equals("Placed memory maps") && c.message.contains("memory.shadowPool=1")).count() == 1
                && Readiness.summary("0123456789ABCDEF", Readiness.merge(nonPlacedMali + "memory.placedUsable=0\nmemory.shadowPool=1\n", 14.66, 36), shadowMali).contains(": WARN;"),
                "shadowPool rescues non-placed Mali cleanly with one warning: " + shadowMali);
        // The AHardwareBuffer alias: a pass where the HAL takes it by default, the shadow pool's warning where it does not
        String ahb = nonPlacedMali + "memory.placedUsable=0\nmemory.shadowPool=1\nmemory.ahbAlias=1\nmemory.ahbAliasProbe=passed bidirectional fixed alias and mprotect\n";
        List<Readiness.Check> ahbOn = Readiness.evaluate(Readiness.merge(ahb + "memory.ahbAliasDefault=1\n", 14.66, 36), rows);
        check(!Readiness.any(ahbOn, Readiness.Status.FAIL) && !Readiness.any(ahbOn, Readiness.Status.WARNING)
                && ahbOn.stream().anyMatch(c -> c.status == Readiness.Status.PASS && c.message.contains("memory.ahbAlias=1")), "the AHardwareBuffer alias passes where it is the default: " + ahbOn);
        List<Readiness.Check> ahbNoShadow = Readiness.evaluate(Readiness.merge(ahb.replace("memory.shadowPool=1\n", "") + "memory.ahbAliasDefault=1\n", 14.66, 36), rows);
        check(!Readiness.any(ahbNoShadow, Readiness.Status.FAIL) && !Readiness.any(ahbNoShadow, Readiness.Status.WARNING), "the alias passes without a shadow pool too: " + ahbNoShadow);
        List<Readiness.Check> ahbOff = Readiness.evaluate(Readiness.merge(ahb + "memory.ahbAliasDefault=0\n", 14.66, 36), rows);
        check(Readiness.of(ahbOff, Readiness.Status.WARNING).stream().filter(c -> c.message.contains("memory.shadowPool=1")).count() == 1
                && ahbOff.stream().noneMatch(c -> c.message.contains("memory.ahbAlias=1")), "not the default: the shadow pool's warning, as before: " + ahbOff);
        // No Vulkan device at all (nothing is drawn, for certain): exactly the host's rows that vka_dev.c's init_once stops on (#3203, #486), and an error line
        List<String> none = new java.util.ArrayList<>();
        for (Readiness.Req r : Readiness.HOST) {
            Map<String, String> without = Readiness.merge(all, 14.66, 36);
            without.remove(r.fact);
            if (Readiness.noDevice(without, Readiness.of(Readiness.evaluate(without, rows), Readiness.Status.FAIL))) none.add(r.fact);
        }
        check(none.equals(List.of("vk.instance", "vk.api", "queue.graphicsCompute", "feature.timelineSemaphore", "feature.dynamicRendering")), "noDevice: " + none);
        check(Readiness.noDevice(Map.of("error", "no Vulkan physical device"), List.of()) && !Readiness.noDevice(Map.of("unchecked", "no answer"), List.of()), "noDevice: the driver's error, not a check without an answer");
        // Below Vulkan 1.2 (Infinix X6833B: 1.1.177) a game cannot start: the notice says why and offers no Try anyway (GameActivity.readinessDecide)
        // what Automatic did, from the host's lines (crates/rt-scheduler rate_auto.rs status); no reason is made up
        String both = "fps=30 heat\nres=0.75 gpu";
        check("Now 30 fps, because the phone is hot.".equals(GameLaunchPolicy.autoText(both, "fps"))
                && "Drawn at 0.75x, because the graphics chip was too slow at full size in an earlier run.".equals(GameLaunchPolicy.autoText(both, "res"))
                && "Now 40 fps, because the graphics chip cannot keep more.".equals(GameLaunchPolicy.autoText("fps=40 gpu", "fps"))
                && "Now 45 fps.".equals(GameLaunchPolicy.autoText("fps=45", "fps")) && "Now 45 fps.".equals(GameLaunchPolicy.autoText("fps=45 other", "fps"))
                && GameLaunchPolicy.autoText("res=1", "res") == null && GameLaunchPolicy.autoText("res=1", "fps") == null
                && GameLaunchPolicy.autoText("", "fps") == null && GameLaunchPolicy.autoText(null, "res") == null, "Automatic in words");
        check("1.1.177".equals(GameLaunchPolicy.vulkanTooOld("1.1.177")) && GameLaunchPolicy.vulkanTooOld("1.2.0") == null && GameLaunchPolicy.vulkanTooOld("1.3.250") == null
                && GameLaunchPolicy.vulkanTooOld(null) == null && GameLaunchPolicy.vulkanTooOld("") == null && GameLaunchPolicy.vulkanTooOld("abc") == null
                && "1.0".equals(GameLaunchPolicy.vulkanTooOld("1.0")), "Vulkan below 1.2 only");
        String oldMsg = GameLaunchPolicy.readinessFailureMessage(java.util.Arrays.asList("Vulkan 1.3 GPU driver"), false, false, false, null, null, "1.1.177");
        check(oldMsg.contains("This GPU driver has Vulkan 1.1.177. Games need Vulkan 1.3, and below 1.2 a game cannot start at all.") && oldMsg.contains("a PanVK build may have it"), oldMsg);
        check(GameLaunchPolicy.readinessFailureMessage(java.util.Arrays.asList("Vulkan 1.3 GPU driver"), false, false, true, null, null, "1.1.128").contains("Pick a custom GPU driver with Vulkan 1.3"), "an Adreno: a custom driver");
        check(!GameLaunchPolicy.readinessFailureMessage(java.util.Arrays.asList("Vulkan 1.3 GPU driver"), false, false, false, null, null, null).contains("cannot start"), "1.2 and up: as before");
        String noMap2NoPlaced = nonPlacedMali.replace("ext.VK_KHR_map_memory2=1\n", "");
        List<Readiness.Check> shadowNoMap2 = Readiness.evaluate(Readiness.merge(noMap2NoPlaced + "memory.placedUsable=0\nmemory.shadowPool=1\n", 14.66, 36), rows);
        check(!Readiness.any(shadowNoMap2, Readiness.Status.FAIL) && Readiness.any(shadowNoMap2, Readiness.Status.WARNING), "shadowPool rescues missing map_memory2 + placed");
        List<Readiness.Check> shadowBrokenPlaced = Readiness.evaluate(Readiness.merge(all + "memory.placedUsable=0\nmemory.shadowPool=1\n", 14.66, 36), rows);
        check(!Readiness.any(shadowBrokenPlaced, Readiness.Status.FAIL)
                && Readiness.of(shadowBrokenPlaced, Readiness.Status.WARNING).stream().filter(c -> c.title.equals("Placed memory maps")).count() == 1,
                "shadowPool rescues broken advertised placed maps cleanly: " + shadowBrokenPlaced);
        List<Readiness.Check> shadowOffFails = Readiness.evaluate(Readiness.merge(nonPlacedMali + "memory.placedUsable=0\nmemory.shadowPool=0\n", 14.66, 36), rows);
        check(Readiness.any(shadowOffFails, Readiness.Status.FAIL) && find(shadowOffFails, "Placed memory maps").status == Readiness.Status.FAIL, "memory.shadowPool=0 still fails");
        // PEANUTS end
        check(Readiness.summary("0123456789ABCDEF", f, l).startsWith("[readiness] 0123456789ABCDEF: PASS; Test GPU, Vulkan 1.4.295; driver Test driver (v1 = one), driver ID 8"), "summary " + Readiness.summary("0123456789ABCDEF", f, l));

        // A GPU without BC formats (PowerVR BXM-8-256: #3330, #3365): the game starts, and the check says what is missing, whatever the game's own rows are
        l = Readiness.evaluate(Readiness.merge(all.replace("textureCompressionBC=1", "textureCompressionBC=0"), 14.66, 36), rows);
        check(!Readiness.any(l, Readiness.Status.FAIL) && find(l, "BC textures").status == Readiness.Status.WARNING && Readiness.summary("X", f, l).contains(": WARN;")
                && Readiness.summary("X", f, l).endsWith("missing (degraded): BC textures"), "no BC formats: " + l);

        // Missing: a required row fails, a degraded one warns, a degraded row of a failed fact is left out, a host need fails once per title
        f = Readiness.merge(all.replace("limit.maxComputeSharedMemorySize=49152", "limit.maxComputeSharedMemorySize=32768").replace("sparse.format.bc6h=1", "sparse.format.bc6h=0")
                .replace("ext.VK_EXT_map_memory_placed=1\nfeature.memoryMapPlaced=1\n", ""), 11.2, 36);
        List<Readiness.Req> game = Readiness.parseReqs("required|ram_gib|10|Memory: a;degraded|ram_gib|14|Memory: b;required|limit.maxComputeSharedMemorySize|49152|Compute shared memory: big;"
                + "degraded|sparse.format.bc6h|1|Sparse BC6H: coarser");
        l = Readiness.evaluate(f, game);
        Readiness.Check placed = find(l, "Placed memory maps");
        check(placed != null && placed.status == Readiness.Status.FAIL && placed.message.contains("not reported") && placed.message.startsWith("This device lacks it; this game needs it."), "placed maps fail: " + placed);
        check(Readiness.of(l, Readiness.Status.FAIL).stream().filter(c -> c.title.equals("Placed memory maps")).count() == 1, "one failure per title");
        Readiness.Check cs = find(l, "Compute shared memory");
        check(cs != null && cs.status == Readiness.Status.FAIL && cs.message.contains("reports 32768, needs 49152") && cs.message.contains("Big."), "shared memory fails: " + cs);
        Readiness.Check bc6 = find(l, "Sparse BC6H");
        check(bc6 != null && bc6.status == Readiness.Status.WARNING && bc6.message.startsWith("Missing: this game runs without it"), "degraded warns");
        check(l.stream().filter(c -> c.title.equals("Memory")).map(c -> c.status).collect(java.util.stream.Collectors.toList()).equals(List.of(Readiness.Status.PASS, Readiness.Status.WARNING)), "memory 11.2: required 10 passes, degraded 14 warns");
        String s = Readiness.summary("0123456789ABCDEF", f, l);
        check(s.contains(": FAIL;") && s.contains("missing (required): Placed memory maps, Compute shared memory") && s.contains("missing (degraded): Memory, Sparse BC6H"), "summary " + s);
        l = Readiness.evaluate(Readiness.merge(all, 8.0, 36), Readiness.parseReqs("required|ram_gib|10|Memory: a;degraded|ram_gib|14|Memory: b"));
        check(find(l, "Memory").status == Readiness.Status.FAIL && Readiness.of(l, Readiness.Status.WARNING).isEmpty(), "the degraded row of a failed fact is left out");

        // No Vulkan facts (no answer, or a host that cannot report): one warning, nothing called missing; the launcher's own facts still checked
        l = Readiness.evaluate(Readiness.merge(null, 15, 32), game);
        check(Readiness.of(l, Readiness.Status.FAIL).size() == 1 && find(l, "Android 13 or newer").status == Readiness.Status.FAIL && find(l, "GPU features").status == Readiness.Status.WARNING, "no facts: " + l);
        l = Readiness.evaluate(Readiness.merge("unchecked=the GPU check did not answer in 8 s\n", 15, 36), game);
        check(!Readiness.any(l, Readiness.Status.FAIL) && find(l, "GPU features").message.contains("did not answer"), "a timeout is no failure: " + l);
        // The driver answered and failed: one failure
        l = Readiness.evaluate(Readiness.merge("error=vkCreateInstance returned -9\nvk.instance=1.3.0\n", 15, 36), game);
        check(find(l, "GPU features").status == Readiness.Status.FAIL && find(l, "GPU features").message.contains("vkCreateInstance returned -9")
                && find(l, "Vulkan 1.3 loader").status == Readiness.Status.PASS && Readiness.of(l, Readiness.Status.FAIL).size() == 1, "an error line: " + l);

        // Status and the driver's environment
        check(Readiness.status("playable") == null && Readiness.status("") == null && Readiness.status("bring-up").status == Readiness.Status.WARNING, "status");
        String[] de = Readiness.driverEnv(List.of("DM_SAVE=/x", "DM_VK_DRIVER=/d/turnip", "DM_VK_HOOKDIR=/h", "DM_VK_DRIVER=system"));
        check(de.length == 3 && de[0].equals("DM_VK_DRIVER=/d/turnip") && de[2].equals("DM_VK_DRIVER=system"), "driverEnv keeps the order (the last wins)");
        // The game's environment for the check (GitHub #40): every line but the paths start sets, in order; unknown DM_ names and the nearest switch
        java.util.Set<String> paths = new java.util.HashSet<>(List.of("DM_SAVE", "DM_ROMFS", "HOME"));
        String[] ge = Readiness.gameEnv(List.of("DM_VK_DRIVER=/d/turnip", "DM_SAVE=/x", "FD_DEV_FEATURES=enable_tp_ubwc_flag_hint=1", "TU_DEBUG=startup", "HOME=/h", "DM_VK_DRIVER=system"), paths);
        check(String.join(",", ge).equals("DM_VK_DRIVER=/d/turnip,FD_DEV_FEATURES=enable_tp_ubwc_flag_hint=1,TU_DEBUG=startup,DM_VK_DRIVER=system"), "gameEnv: " + String.join(",", ge));
        // online play's keys never reach the check's environment, which is set in the game's process before start (OnlineEnv, GameActivity.guard)
        ge = Readiness.gameEnv(List.of("PN_ONLINE=1", "PN_NEXTENDO_SERVER=192.0.2.1", " PN_NEXTENDO_PIN=h=00", "PN_NET_TRACE=1", "DM_VK_DRIVER=system"), paths);
        check(String.join(",", ge).equals("PN_NET_TRACE=1,DM_VK_DRIVER=system"), "gameEnv without online play's keys: " + String.join(",", ge));
        java.util.Set<String> known = new java.util.HashSet<>(List.of("DM_VK_PSO_ASYNC", "DM_VK_DRIVER", "DM_LANG", "DM_OVERLAY"));
        check(Readiness.unknownSwitches(List.of("DM_VK_PS0_ASYNC=1", "DM_LANG=fr", "FD_DEV_FEATURES=x", "DM_VK_PS0_ASYNC=2", "DM_NOPE=1"), known).equals(List.of("DM_VK_PS0_ASYNC", "DM_NOPE")),
                "unknownSwitches: only DM_ names, once each");
        check("DM_VK_PSO_ASYNC".equals(Readiness.closest("DM_VK_PS0_ASYNC", known)) && Readiness.closest("DM_NOPE", known) == null, "closest");
        String ul = Readiness.unknownLine("DM_VK_PS0_ASYNC", "the game's settings", known);
        check(ul.startsWith("[RED] DM_VK_PS0_ASYNC (the game's settings) is not a switch of this build") && ul.contains("did you mean DM_VK_PSO_ASYNC?"), "unknownLine: " + ul);

        // The report: header, GPU, the checks, every fact
        String rep = Readiness.report("head", f, Readiness.evaluate(f, game));
        check(rep.startsWith("head\nGPU: Test GPU") && rep.contains("[FAIL] Compute shared memory") && rep.contains("-- facts --\n") && rep.contains("limit.maxComputeSharedMemorySize=32768"), "report");

        // Game settings' state chip: the driver in a few words from the kept facts, the GPU's name from GLES's renderer string
        check("Qualcomm 842.44".equals(Readiness.driverWord(Readiness.facts("driver.id=8\ndriver.version=0x8034a02c"))), "Qualcomm's driver version as its build string shows it");
        check("Turnip 26.1.0".equals(Readiness.driverWord(Readiness.facts("driver.id=18\ndriver.version=0x6801000"))), "Turnip's Mesa version (VK_DRIVER_ID_MESA_TURNIP = 18)");
        // the driver the overlay names: the one that runs, not the launcher's pick
        String qc = "driver.id=8\ndriver.version=0x8034a02c\ndriver.custom=\n", tu = "driver.id=18\ndriver.version=0x6801000\ndriver.custom=";
        check("Turnip (T30)".equals(Readiness.running(Readiness.facts(tu + "t30\n"), "t30", "Turnip (T30)", null)), "the pick runs: its own name");
        check("T".equals(Readiness.running(Readiness.facts(tu + "Turnip_v27__R3_\n"), "Turnip v27 (R3)", "T", null)), "the host writes a folder's other characters as _");
        check("Qualcomm 842.44".equals(Readiness.running(Readiness.facts(qc), "t30", "Turnip (T30)", null)), "Turnip picked, the system driver forced by DM_VK_DRIVER=system or a pick that did not load");
        check("Turnip 26.1.0".equals(Readiness.running(Readiness.facts(tu + "other\n"), "t30", "Turnip (T30)", null)), "another folder named by a line");
        check("Qualcomm 842.44".equals(Readiness.running(Readiness.facts(qc), null, null, null)), "no pick: the system driver");
        check(Readiness.running(Readiness.facts("driver.id=9\ndriver.custom=\n"), "t30", "Turnip (T30)", null) == null, "a system driver with no short name is never named as the pick");
        check("Turnip (T30)".equals(Readiness.running(Readiness.facts("unchecked=no answer\n"), "t30", "Turnip (T30)", "x")) && "x".equals(Readiness.running(null, null, null, "x")), "no facts: the pick");
        // the library in the picked folder did not load: the loader took the system's driver, the host still names the folder
        String fell = "driver.id=8\ndriver.version=0x8034a02c\ndriver.custom=t30\n";
        check("Qualcomm 842.44".equals(Readiness.running(Readiness.facts(fell), "t30", "Turnip (T30)", null)) && Readiness.customRuns(Readiness.facts(fell), "Turnip (T30)", null).isEmpty(), "Qualcomm's own driver is no Turnip");
        check("Qualcomm 842.44".equals(Readiness.running(Readiness.facts(fell), "t30", "Mesa build", "Qualcomm 842.44")), "the system driver's very version");
        check("Adreno 850 (v850)".equals(Readiness.running(Readiness.facts(fell), "t30", "Adreno 850 (v850)", "Qualcomm 744.1")), "a Qualcomm driver from another phone runs");
        check(Readiness.running(Readiness.facts("error=x\ndriver.custom=\n"), "t30", "Turnip (T30)", null) == null, "no device, and no custom driver opened: not the pick");
        check(Readiness.driverWord(Readiness.facts("driver.id=13\ndriver.version=0x6801000")) == null, "LLVMpipe (13) is not Turnip");
        check(Readiness.driverWord(Readiness.facts("driver.id=9\ndriver.version=0x1")) == null && Readiness.driverWord(Readiness.facts("")) == null, "another driver, or none known");
        check("Adreno 840".equals(Readiness.gpuName("Adreno (TM) 840")) && Readiness.gpuName(" ") == null && Readiness.gpuName(null) == null, "the GPU's name");

        // A real phone's facts against a real profile's rows (the test's arguments)
        if (a.length >= 2) {
            Map<String, String> real = Readiness.merge(new String(Files.readAllBytes(new File(a[0]).toPath()), StandardCharsets.UTF_8), 14.66, 36);
            check("Qualcomm 842.44".equals(Readiness.driverWord(real)), "the tested phone's driver: " + Readiness.driverWord(real));
            List<Readiness.Req> req = Readiness.parseReqs(a[1]);
            check(!req.isEmpty(), "the profile's rows parse");
            List<Readiness.Check> rl = Readiness.evaluate(real, req);
            System.out.println(Readiness.summary("profile", real, rl));
            for (Readiness.Check c : rl) System.out.println(c);
        }
    }
}
