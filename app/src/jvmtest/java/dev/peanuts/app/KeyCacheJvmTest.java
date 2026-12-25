package dev.peanuts.app;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/**
 * RewriteKey.Accepts with KeyCache on the JVM (packer/tests/test_android_rewritekey.py runs it; one argument, a scratch folder; prints "ok" or throws):
 * the same answers as RewriteKey.keys; a second check of the same module and tools reads no module byte, also from a new cache over the same file (a new
 * start); a module whose size or time changed, another tool byte or another key in the pack is read again; a module that changed while it was read is not
 * kept; a damaged cache file, or one without the header, is ignored and written anew.
 */
public final class KeyCacheJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    static int reads;

    private static RewriteKey.Module module(File f) {
        return h -> { reads++; h.update(Files.readAllBytes(f.toPath())); };
    }

    private static String source(File f) { return "file|" + f.getAbsolutePath() + "|" + f.length() + "|" + f.lastModified(); }

    private static final String[] REWRITER = {"patch_nso.py", "nso.py"};
    private static final String GD = "games/0100000000000000/";

    private static Map<String, byte[]> tools(String patches) {
        Map<String, byte[]> t = new HashMap<>();
        t.put("packer/patch_nso.py", "current patch_nso".getBytes(StandardCharsets.UTF_8));
        t.put("packer/nso.py", "current nso".getBytes(StandardCharsets.UTF_8));
        t.put(RewriteKey.EQUIV + "nso.py.bbbbbbbbbbbb", "old nso".getBytes(StandardCharsets.UTF_8));
        t.put(GD + "game.tsv", "name\tTest\nbuild\t0\tmain=00\n".getBytes(StandardCharsets.UTF_8));
        t.put(GD + "patches.py", patches.getBytes(StandardCharsets.UTF_8));
        return t;
    }

    private static boolean accepts(KeyCache c, File mod, Map<String, byte[]> t, String key) throws IOException {
        return new RewriteKey.Accepts(c, () -> source(mod), t, REWRITER, GD, "main", module(mod), null).test(key);
    }

    public static void main(String[] a) throws Exception {
        File d = new File(a[0]);
        File mod = new File(d, "main"), store = new File(d, "rewrite-keys.tsv");
        Files.write(mod.toPath(), new byte[300 * 256]);
        mod.setLastModified(1_700_000_000_000L);
        Map<String, byte[]> t = tools("# patches\n");
        List<String> keys = RewriteKey.keys(t, REWRITER, GD, "main", module(mod), null);
        String own = keys.get(0), equiv = keys.get(1), other = "0".repeat(64) + " target=android";

        // what a pack of a .pnk kit notes: the rewriter's own files alone
        String made = RewriteKey.rewriter(t, REWRITER);
        check(made.equals(RewriteKey.rewriter(tools("# other patches\n"), REWRITER)), "a game's own files are not the rewriter");
        Map<String, byte[]> later = tools("# patches\n");
        later.put("packer/nso.py", "later nso".getBytes(StandardCharsets.UTF_8));
        check(!made.equals(RewriteKey.rewriter(later, REWRITER)), "another rewriter");

        // the same answers, and each module read once for every question
        reads = 0;
        KeyCache c = new KeyCache(store);
        RewriteKey.Accepts q = new RewriteKey.Accepts(c, () -> source(mod), t, REWRITER, GD, "main", module(mod), null);
        check(q.test(own) && q.test(equiv) && !q.test(other), "the answers of RewriteKey.keys");
        check(reads == 1, "one read for three questions: " + reads);
        check(store.isFile() && Files.readAllLines(store.toPath()).get(0).equals(KeyCache.HEADER), "kept in the file");

        // a new start: a new cache over the same file reads no module byte
        reads = 0;
        KeyCache c2 = new KeyCache(store);
        check(accepts(c2, mod, t, own) && accepts(c2, mod, t, equiv) && !accepts(c2, mod, t, other), "kept answers");
        check(reads == 0, "a kept answer reads no module byte: " + reads);

        // another key in the pack (a build since): read again
        String unseen = keys.get(keys.size() - 1);
        reads = 0;
        check(accepts(c2, mod, t, unseen), "another accepted key");
        check(reads == 1, "an answer not kept reads the module");

        // the module's time changed: read again, same bytes, same answer
        mod.setLastModified(1_700_000_100_000L);
        reads = 0;
        check(accepts(c2, mod, t, own), "same bytes, new time: still this rewriter's");
        check(reads == 1, "a new time reads the module again");

        // its size changed: read again, and the old key is no longer this module's
        Files.write(mod.toPath(), new byte[300 * 256 + 1]);
        mod.setLastModified(1_700_000_100_000L);
        reads = 0;
        check(!accepts(c2, mod, t, own), "another module: the old key is refused");
        check(reads == 1, "a new size reads the module again");
        String own2 = RewriteKey.keys(t, REWRITER, GD, "main", module(mod), null).get(0);

        // another tool byte (the profile's patches.py): read again
        Map<String, byte[]> t2 = tools("# patches, changed\n");
        reads = 0;
        check(!accepts(c2, mod, t2, own2), "another patches.py: another key");
        check(reads == 1, "another tool reads the module again");

        // a module that changes while it is read: its answer is not kept
        File moving = new File(d, "moving");
        Files.write(moving.toPath(), new byte[1000]);
        moving.setLastModified(1_700_000_000_000L);
        RewriteKey.Module touch = h -> { reads++; h.update(Files.readAllBytes(moving.toPath())); moving.setLastModified(1_700_000_200_000L); };
        String mk = RewriteKey.keys(t, REWRITER, GD, "main", h -> h.update(Files.readAllBytes(moving.toPath())), null).get(0);
        check(new RewriteKey.Accepts(c2, () -> source(moving), t, REWRITER, GD, "main", touch, null).test(mk), "answered");
        moving.setLastModified(1_700_000_000_000L);
        reads = 0;
        check(new RewriteKey.Accepts(new KeyCache(store), () -> source(moving), t, REWRITER, GD, "main", touch, null).test(mk), "answered again");
        check(reads == 1, "an answer read while the file changed was not kept");

        // no source (a module that cannot be told): answered, never kept
        reads = 0;
        check(new RewriteKey.Accepts(c2, () -> null, t, REWRITER, GD, "main", module(mod), null).test(own2), "answered without a source");
        check(new RewriteKey.Accepts(c2, () -> null, t, REWRITER, GD, "main", module(mod), null).test(own2), "and again");
        check(reads == 2, "without a source nothing is kept");

        // a damaged file and a file without the header: ignored, then written anew
        for (String bad : new String[] {KeyCache.HEADER + "\nnot\ta\tline\n" + "zz".repeat(32) + "\t1\n" + "ab".repeat(32) + "\t2\n\0\0\0", "# another\tformat 9\n" + "ab".repeat(32) + "\t1\n", ""}) {
            Files.write(store.toPath(), bad.getBytes(StandardCharsets.ISO_8859_1));
            reads = 0;
            KeyCache c3 = new KeyCache(store);
            check(accepts(c3, mod, t, own2), "a damaged file: answered from the module");
            check(reads == 1, "a damaged file keeps nothing");
            List<String> lines = Files.readAllLines(store.toPath());
            check(lines.get(0).equals(KeyCache.HEADER) && lines.size() == 2, "written anew: " + lines);
            reads = 0;
            check(accepts(new KeyCache(store), mod, t, own2) && reads == 0, "and read back");
        }

        // bounded: the least recently used go first
        KeyCache big = new KeyCache(new File(d, "big.tsv"));
        MessageDigest h = MessageDigest.getInstance("SHA-256");
        for (int i = 0; i < KeyCache.MAX + 10; i++) {
            StringBuilder id = new StringBuilder();
            for (byte b : h.digest(("" + i).getBytes(StandardCharsets.UTF_8))) id.append(String.format("%02x", b & 0xff));
            big.put(id.toString(), i % 2 == 0);
        }
        check(Files.readAllLines(new File(d, "big.tsv").toPath()).size() == KeyCache.MAX + 1, "at most MAX answers");
        System.out.println("ok");
    }
}
