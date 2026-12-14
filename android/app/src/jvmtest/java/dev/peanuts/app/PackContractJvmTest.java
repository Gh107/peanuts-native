package dev.peanuts.app;

import java.io.File;
import java.io.IOException;
import java.util.Map;

/**
 * Pack.read and its Contract on the JVM, driven by dm/tools/tests/test_android_pack_contract.py: &lt;pack folder&gt; → the pack as the launcher reads it, then one line a
 * fact: "title &lt;title ID&gt;", "chain &lt;value&gt;", "packer &lt;value&gt;", "rewrite_key &lt;module&gt; &lt;key&gt;" for each key in order; "refused &lt;why&gt;" when Pack.read refuses it.
 */
public final class PackContractJvmTest {
    public static void main(String[] a) {
        Pack p;
        try { p = Pack.read(new File(a[0])); } catch (IOException e) { System.out.println("refused " + e.getMessage()); return; }
        System.out.println("title " + p.titleId);
        System.out.println("chain " + p.contract.chain);
        System.out.println("packer " + p.contract.packer);
        for (Map.Entry<String, String> e : p.contract.rewriteKeys.entrySet()) System.out.println("rewrite_key " + e.getKey() + " " + e.getValue());
    }
}
