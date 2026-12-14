// PEANUTS: the shaders a files mod brings (ModShaders) on the JVM; tests/test_mod_shaders_java.py compiles and runs it
package dev.peanuts.mods;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.List;

/** ModShaders on the JVM (tests/test_mod_shaders_java.py): which mods still need their shaders translated, the start's line, the wait's text. Prints "ok" */
public final class ModShadersJvmTest {
    private static final String V = "64c452c06378";

    static void check(boolean c, String what) { if (!c) throw new AssertionError(what); }

    static File mod(File root, String name, int order, boolean enabled, boolean romfs) throws IOException {
        File d = new File(root, name);
        d.mkdirs();
        Files.write(new File(d, "mod.json").toPath(), ("{\"name\": \"" + name + "\", \"enabled\": " + enabled + ", \"order\": " + order + ", \"kind\": \"files\"}").getBytes(StandardCharsets.UTF_8));
        if (romfs) { new File(d, "romfs/Course").mkdirs(); Files.write(new File(d, "romfs/Course/model.szs").toPath(), new byte[] {1}); }
        return d;
    }

    static List<String> names(List<ModStore.Mod> mods) { List<String> out = new ArrayList<>(); for (ModStore.Mod m : mods) out.add(m.dir.getName()); return out; }

    public static void main(String[] args) throws IOException {
        File root = Files.createTempDirectory("mod_shaders_jvm").toFile();
        File a = mod(root, "a-tracks", 0, true, true), b = mod(root, "b-skins", 1, true, true);
        mod(root, "c-off", 2, false, true); mod(root, "d-cheats", 3, true, false);
        List<ModStore.Mod> mods = ModStore.list(root, "0100152000022000");

        check(names(ModShaders.todo(mods, V)).equals(List.of("a-tracks", "b-skins")), "enabled mods with files, in their order: " + names(ModShaders.todo(mods, V)));
        check(ModShaders.envLine(mods, V) == null, "no line before any library");

        ModShaders.dir(a, V).mkdirs();
        Files.write(ModShaders.lib(a, V).toPath(), new byte[] {1});
        ModShaders.dir(b, V).mkdirs();
        Files.write(new File(ModShaders.dir(b, V), ModShaders.NONE).toPath(), new byte[] {1});
        check(ModShaders.todo(mods, V).isEmpty(), "a library or the answer none: done");
        check(names(ModShaders.todo(mods, "000000000000")).equals(List.of("a-tracks", "b-skins")), "another shader version asks again");
        check(ModShaders.lib(a, V).getPath().endsWith("a-tracks" + File.separator + "shaders" + File.separator + "v-" + V + File.separator + "dmsh_vk.lib"), "where the library is");

        Files.write(ModShaders.lib(b, V).toPath(), new byte[] {1});
        check(ModShaders.envLine(mods, V).equals("DM_VK_SHLIB_MODS=" + ModShaders.lib(a, V).getPath() + ":" + ModShaders.lib(b, V).getPath()), "first mod first: " + ModShaders.envLine(mods, V));
        List<ModStore.Mod> offA = new ArrayList<>(mods);
        offA.get(0).enabled = false;
        check(ModShaders.envLine(offA, V).equals("DM_VK_SHLIB_MODS=" + ModShaders.lib(b, V).getPath()), "a mod switched off gives nothing");

        check(ModShaders.progressText(null).equals("Getting ready."), "before the log");
        check(ModShaders.progressText("== mod: Track Pack\n").equals("Track Pack: finding its shaders."), "a mod begun");
        String log = "== mod: Track Pack\nsplit: J=4\nprogress: 449/1123\n";
        check(ModShaders.progressText(log).equals("Track Pack: finding its shaders, 39 %."), ModShaders.progressText(log));
        log += "mod shaders: 11,997 shaders\nprogress 0 1190 translate\nprogress 440 1190 translate\n";
        check(ModShaders.progressText(log).equals("Track Pack: translating its new shaders, 1,190 of them, 36 %."), ModShaders.progressText(log));
        log += "== mod: Skins\n";
        check(ModShaders.progressText(log).equals("Skins: finding its shaders."), "the next mod starts over");
        check(ModShaders.waitText(true).endsWith("Then the game starts.") && !ModShaders.waitText(false).contains("game starts"), "the line under it");
        check(ModShaders.logFile(new File("files"), "0100152000022000").getPath().endsWith("0100152000022000.log"), "the log");
        System.out.println("ok");
    }
}
