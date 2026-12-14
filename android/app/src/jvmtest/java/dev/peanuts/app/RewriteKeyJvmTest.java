package dev.peanuts.app;

import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.stream.Stream;

/**
 * RewriteKey on the JVM, driven by dm/tools/tests/test_android_rewritekey.py. One run:
 * <pre>
 * &lt;tree&gt; &lt;module file&gt; &lt;game dir in the tree, ending in /&gt; &lt;module name&gt; &lt;REWRITER files...&gt;  → one key a line, the current rewriter's first
 * </pre>
 * The tree stands for the APK's tools.zip: every file under it by its relative path. With -Dpack.game=&lt;file&gt;, that file is the pack's copy of game.tsv. With
 * -Dkit.dir=&lt;folder&gt;, a remote APK's check: the folder stands for the game's build kit (its files by relative path), placed over the tools as PackCheck does
 * (RewriteKey.placed).
 */
public final class RewriteKeyJvmTest {
    public static void main(String[] a) throws IOException {
        Path root = Paths.get(a[0]), mod = Paths.get(a[1]);
        Map<String, byte[]> tools = files(root);
        String kit = System.getProperty("kit.dir");
        if (kit != null) tools = RewriteKey.placed(tools, a[2], files(Paths.get(kit)));
        String[] rewriter = java.util.Arrays.copyOfRange(a, 4, a.length);
        String pg = System.getProperty("pack.game");
        byte[] packGame = pg == null ? null : Files.readAllBytes(Paths.get(pg));
        List<String> keys = RewriteKey.keys(tools, rewriter, a[2], a[3], h -> {
            try (InputStream in = Files.newInputStream(mod)) {
                byte[] b = new byte[1 << 12]; int k;
                while ((k = in.read(b)) > 0) h.update(b, 0, k);
            }
        }, packGame);
        for (String k : keys) System.out.println(k);
    }

    private static Map<String, byte[]> files(Path root) throws IOException {
        Map<String, byte[]> out = new HashMap<>();
        try (Stream<Path> s = Files.walk(root)) {
            for (Path p : (Iterable<Path>) s::iterator) if (Files.isRegularFile(p)) out.put(root.relativize(p).toString().replace('\\', '/'), Files.readAllBytes(p));
        }
        return out;
    }
}
