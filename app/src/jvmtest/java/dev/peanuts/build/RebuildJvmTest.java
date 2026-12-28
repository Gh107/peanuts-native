package dev.peanuts.build;

import android.content.Context;
import java.io.File;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Arrays;
import java.util.List;

/**
 * A game with a .pnk kit is built again on top of its old build (tests/test_kits.py runs it, once as an app that downloads its kits and once as one that carries
 * them; one argument, a scratch folder; prints "ok" or throws): what Prepare.needsShaderRepair asks of the old build's shaders before it does anything. In 0.2.3
 * the first question ended with "no build kit for ... on this phone", and no such game could be built again.
 */
public final class RebuildJvmTest {
    private static final String ID = "0100111100001000", MAIN = "11112222333344445555666677778888";
    private static final List<String> BUILT = Arrays.asList("main=" + MAIN + "00000000");

    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    private static void write(File root, String name, String text) throws Exception {
        File f = new File(root, name);
        Files.createDirectories(f.getParentFile().toPath());
        Files.write(f.toPath(), text.getBytes(StandardCharsets.UTF_8));
    }

    /** A shader library of the game with these keys (dmsh_abi_vk.h: 128-byte header, 64-byte entries) */
    private static File library(File root, long... keys) throws Exception {
        ByteBuffer b = ByteBuffer.allocate(128 + 64 * keys.length).order(ByteOrder.LITTLE_ENDIAN);
        b.putInt(0, 0x4B56534D).putInt(4, 1).putInt(72, keys.length).putInt(76, 128);
        for (int i = 0; i < 16; i++) b.put(40 + i, (byte) ID.charAt(i));
        for (int i = 0; i < keys.length; i++) b.putLong(128 + 64 * i, keys[i]).put(128 + 64 * i + 17, (byte) 1);
        File f = new File(root, "dmsh_vk.lib");
        Files.write(f.toPath(), b.array());
        return f;
    }

    private static void kit(Context c, String version, String map) throws Exception {
        File d = PnkStore.kitDir(PnkStore.dir(c), ID);
        write(d, ".installed.json", "{\"title_id\":\"" + ID + "\",\"id\":\"peanuts/" + ID + "\",\"name\":\"Game\",\"version\":\"" + version
                + "\",\"tier\":\"local\",\"tier_level\":2,\"signature_state\":\"unsigned\",\"engine_baseline\":4,\"compat_status\":\"playable\",\"content_sha256\":\"" + version + "\"}");
        write(d, "kit.toml", "format = \"pnk/1\"\n[game]\nprogram_id = \"" + ID + "\"\n[builds.\"1.0.0\"]\nmain = \"" + MAIN + "\"\nshaders = \"base\"\n");
        write(d, "profile/game.tsv", "title_id\t0x" + ID + "\nname\tGame\npackage\t1.0.0\nbuild\t1.0.0\t0\tmain=" + MAIN + "\n");
        write(d, "shaders/base/shader_map.tsv", map);
    }

    public static void main(String[] a) throws Exception {
        File root = new File(a[0]);
        Context c = new Context();
        c.files = new File(root, "files");
        check(PnkStore.shaderCount(PnkStore.dir(c), ID) == 0, "no estimate before kit installation");
        kit(c, "1.0.0", "a.bin\t0\tvs\t00000000000000aa\tmain\nb.bin\t0\tfs\t00000000000000bb\tmain\n");

        check(PnkStore.shaderCount(PnkStore.dir(c), ID) == 2, "the build plan counts both kit shaders");
        check(RuntimeShaderMap.matchesBuild(Kits.tables(c, ID), ID, BUILT), "the old build is of the kit's version of the game");
        check(!RuntimeShaderMap.matchesBuild(Kits.tables(c, ID), ID, Arrays.asList("main=" + "9".repeat(40))), "another version is told from it");
        check(RuntimeShaderMap.missingStatic(Kits.tables(c, ID), ID, library(root, 0xaa, 0xbb)) == 0, "a whole library is kept");
        check(RuntimeShaderMap.missingStatic(Kits.tables(c, ID), ID, library(root, 0xaa)) == 1, "a missing shader is found");
        check(!RuntimeShaderMap.compilesAtRunTime(Kits.tables(c, ID), ID), "no shader of it is compiled at run time");

        kit(c, "1.0.1", "a.bin\t0\tvs\t00000000000000aa\tmain\nc.bin\t0\tfs\t00000000000000cc\t/glslc_capture/c\n");   // an update of the kit
        check(RuntimeShaderMap.missingStatic(Kits.tables(c, ID), ID, library(root, 0xaa)) == 0, "the updated kit's tables, not the ones before");
        check(RuntimeShaderMap.compilesAtRunTime(Kits.tables(c, ID), ID), "nor is the run-time step skipped");
        System.out.println("ok");
    }
}
