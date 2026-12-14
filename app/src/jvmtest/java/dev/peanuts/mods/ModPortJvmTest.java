package dev.peanuts.mods;   // PEANUTS: a mod port's file formats and extra cups (ModPort, Msbt, Bntx, Bflan, Bflyt)

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * ModPort's formats on the JVM, driven by tests/test_mod_importer.py (PortFormats). args[0]: an empty folder. Prints "ok" or throws. The files are made up
 * here in the layouts the game's own have (an MSBT with hash buckets, a BNTX with its string table, name dictionary and relocation table, a BFLAN with a
 * texture pattern curve), never game data: written back unchanged they must come out byte for byte, and what is added must read back.
 */
public final class ModPortJvmTest {
    static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    static ByteBuffer le(int n) { return ByteBuffer.allocate(n).order(ByteOrder.LITTLE_ENDIAN); }

    static byte[] utf16(String s) { return s.getBytes(StandardCharsets.UTF_16LE); }

    /** The game's font size tag (0x0E, group 0, type 2, 2 bytes of parameter: the size in percent) */
    static String size(int percent) { return new String(new char[] {0x0E, 0, 2, 2, (char) percent}); }

    // ---- MSBT ----

    static int hash(String label, int buckets) {
        int h = 0;
        for (byte c : label.getBytes(StandardCharsets.UTF_8)) h = h * 0x492 + (c & 0xff);
        return Integer.remainderUnsigned(h, buckets);
    }

    /** An MSBT file: labels in their hash buckets (the game's 101, or fewer), texts in order, an ATR1 of attrSize bytes per text when attrSize >= 0 */
    static byte[] msbt(Map<String, String> texts, int buckets, int attrSize) {
        List<String> labels = List.copyOf(texts.keySet());
        ByteArrayOutputStream e = new ByteArrayOutputStream();
        ByteBuffer heads = le(4 + 8 * buckets).putInt(buckets);
        for (int b = 0; b < buckets; b++) {
            int count = 0, at = 4 + 8 * buckets + e.size();
            for (int i = 0; i < labels.size(); i++) {
                if (hash(labels.get(i), buckets) != b) continue;
                byte[] n = labels.get(i).getBytes(StandardCharsets.UTF_8);
                e.write(n.length); e.write(n, 0, n.length); e.write(le(4).putInt(i).array(), 0, 4);
                count++;
            }
            heads.putInt(count).putInt(at);
        }
        ByteArrayOutputStream lbl = new ByteArrayOutputStream();
        lbl.write(heads.array(), 0, heads.capacity()); lbl.write(e.toByteArray(), 0, e.size());
        ByteArrayOutputStream txt = new ByteArrayOutputStream();
        ByteBuffer idx = le(4 + 4 * labels.size()).putInt(labels.size());
        int off = idx.capacity();
        ByteArrayOutputStream strs = new ByteArrayOutputStream();
        for (String l : labels) { idx.putInt(off); byte[] s = utf16(texts.get(l)); strs.write(s, 0, s.length); strs.write(0); strs.write(0); off += s.length + 2; }
        txt.write(idx.array(), 0, idx.capacity()); txt.write(strs.toByteArray(), 0, strs.size());
        ByteArrayOutputStream o = new ByteArrayOutputStream();
        int sections = attrSize >= 0 ? 3 : 2;
        o.write(new byte[0x20], 0, 0x20);
        section(o, "LBL1", lbl.toByteArray());
        if (attrSize >= 0) {
            ByteBuffer a = le(8 + attrSize * labels.size()).putInt(labels.size()).putInt(attrSize);
            for (int i = 0; i < labels.size() * attrSize; i++) a.put((byte) (i + 1));
            section(o, "ATR1", a.array());
        }
        section(o, "TXT2", txt.toByteArray());
        byte[] out = o.toByteArray();
        ByteBuffer h = ByteBuffer.wrap(out).order(ByteOrder.LITTLE_ENDIAN);
        h.put("MsgStdBn".getBytes(StandardCharsets.US_ASCII)).putShort((short) 0xFEFF).putShort((short) 0).put((byte) 1).put((byte) 3)
                .putShort((short) sections).putShort((short) 0).putInt(out.length);
        return out;
    }

    static void section(ByteArrayOutputStream o, String magic, byte[] body) {
        o.write(magic.getBytes(StandardCharsets.US_ASCII), 0, 4);
        o.write(le(12).putInt(body.length).array(), 0, 12);
        o.write(body, 0, body.length);
        while (o.size() % 16 != 0) o.write(0xAB);
    }

    static void testMsbt() throws IOException {
        Map<String, String> t = new LinkedHashMap<>();
        t.put("1301", "Mushroom Cup"); t.put("1401", "Mario Kart Stadium"); t.put("1501", "\u000e\u0000\u0002LMario Kart Stadium"); t.put("1461", "Wii");
        t.put("1601", size(76) + "Big Name" + size(100));
        for (int attr : new int[] {-1, 0, 4}) {
            byte[] b = msbt(t, 101, attr);
            check(Arrays.equals(Msbt.read(b).write(), b), "MSBT read and written unchanged is byte for byte (ATR1 " + attr + ")");
            Msbt m = Msbt.read(b);
            check(m.add("1401", utf16("CTGP Track")), "add sets a label the file has");
            check(m.add("12301", utf16("Extra Cup")) && m.add("12401", utf16("Extra Track")) && m.add("12501", utf16("Big Extra Track")), "new labels are added");
            check(!m.add("", utf16("x")), "an empty label is refused");
            byte[] w = m.write();
            Msbt r = Msbt.read(w);
            check(new String(r.get("12301"), StandardCharsets.UTF_16LE).equals("Extra Cup") && new String(r.get("12501"), StandardCharsets.UTF_16LE).equals("Big Extra Track"),
                    "added labels read back");
            check(new String(r.get("1401"), StandardCharsets.UTF_16LE).equals("CTGP Track") && Arrays.equals(r.get("1501"), utf16(t.get("1501"))), "the file's own labels stay");
            check(Arrays.equals(r.tag("1601", 0), utf16(size(76))) && Arrays.equals(r.tag("1601", 1), utf16(size(100))) && r.tag("1601", 2).length == 0
                    && r.tag("1401", 0).length == 0 && r.tag("9999", 0) == null, "a text's control tags by number");
            check(Arrays.equals(r.plain("1601"), utf16("Big Name")) && Arrays.equals(r.plain("1401"), utf16("CTGP Track")) && r.plain("9999") == null, "a text without its tags");
            Map<String, String> all = new LinkedHashMap<>(t);
            all.put("1401", "CTGP Track"); all.put("12301", "Extra Cup"); all.put("12401", "Extra Track"); all.put("12501", "Big Extra Track");
            byte[] expect = msbt(all, 101, attr);
            if (attr > 0) {   // the new texts' attributes are empty
                ByteBuffer e = ByteBuffer.wrap(expect).order(ByteOrder.LITTLE_ENDIAN);
                int atr = 0x20 + 16 + ((ByteBuffer.wrap(expect).order(ByteOrder.LITTLE_ENDIAN).getInt(0x24) + 15) & ~15) + 16;
                for (int i = t.size() * attr; i < (t.size() + 3) * attr; i++) e.put(atr + 8 + i, (byte) 0);
            }
            check(Arrays.equals(w, expect), "labels go into their hash buckets, texts at the end (ATR1 " + attr + ")");
        }
    }

    // ---- BNTX ----

    /** One BNTX texture: name, format, width/height, image */
    record Tex(String name, int format, int size, byte[] image) {}

    /**
     * A BNTX file laid out as the game's are, written by hand: header, NX header, memory pool space, texture list, string table (file name first), name
     * dictionary, BRTI blocks (0x2A8 each), image data aligned to 0x1000, relocation table. dic and rlt are the expected dictionary nodes {bit, left,
     * right} and relocation entries, worked out by hand for these names.
     */
    static byte[] bntx(List<Tex> tex, int[][] dic, int[][] mainRlt, int[][] dataRlt) {
        int n = tex.size(), infos = 0x198, str = (infos + 8 * n + 7) & ~7;
        ByteBuffer o = le(0x40000);
        o.position(str + 0x18);
        int[] at = new int[n + 1];
        List<String> names = new java.util.ArrayList<>();
        names.add("__Combined");
        for (Tex t : tex) names.add(t.name);
        for (int i = 0; i <= n; i++) {
            at[i] = o.position();
            byte[] s = names.get(i).getBytes(StandardCharsets.UTF_8);
            o.putShort((short) s.length).put(s).put((byte) 0);
            if ((o.position() & 1) != 0) o.put((byte) 0);
        }
        int dicAt = (o.position() + 7) & ~7;
        o.position(dicAt);
        o.putInt(0x4349445F).putInt(n);
        for (int i = 0; i <= n; i++) o.putInt(dic[i][0]).putShort((short) dic[i][1]).putShort((short) dic[i][2]).putLong(i == 0 ? str + 0x14 : at[i]);
        int first = o.position();
        o.putInt(str, 0x5254535F).putInt(str + 4, first - str).putInt(str + 8, first - str).putInt(str + 0x10, n + 1);
        int end = first + 0x2A8 * n, brtd = ((end + 0x10 + 0xFFF) & ~0xFFF) - 0x10;
        int data = brtd + 0x10;
        for (int i = 0; i < n; i++) {
            int b = first + 0x2A8 * i;
            Tex t = tex.get(i);
            o.putInt(b, 0x49545242).putInt(b + 4, i + 1 < n ? 0x2A8 : brtd - b).putInt(b + 8, i + 1 < n ? 0x2A8 : brtd - b);
            o.put(b + 0x10, (byte) 1).put(b + 0x11, (byte) 2).putShort(b + 0x16, (short) 1).putShort(b + 0x18, (short) 1).putInt(b + 0x1C, t.format).putInt(b + 0x20, 0x20)
                    .putInt(b + 0x24, t.size).putInt(b + 0x28, t.size).putInt(b + 0x2C, 1).putInt(b + 0x30, 1).putInt(b + 0x34, 0x10007)
                    .putInt(b + 0x50, t.image.length).putInt(b + 0x54, 0x200).putInt(b + 0x58, 0x05040302).putInt(b + 0x5C, 1)
                    .putLong(b + 0x60, at[i + 1]).putLong(b + 0x68, 0x20).putLong(b + 0x70, b + 0x2A0).putLong(b + 0x80, b + 0xA0).putLong(b + 0x88, b + 0x1A0);
            o.putLong(b + 0x2A0, data);
            o.position(data);
            o.put(t.image);
            data = (data + t.image.length + 0x1FF) & ~0x1FF;
        }
        int rlt = (data + 0xFFF) & ~0xFFF;
        o.putInt(brtd, 0x44545242).putInt(brtd + 8, rlt - brtd);
        o.position(rlt);
        o.putInt(0x544C525F).putInt(rlt).putInt(2).putInt(0);
        o.putLong(0).putInt(0).putInt(end).putInt(0).putInt(mainRlt.length);
        o.putLong(0).putInt(brtd).putInt(rlt - brtd).putInt(mainRlt.length).putInt(dataRlt.length);
        for (int[][] list : new int[][][] {mainRlt, dataRlt}) for (int[] e : list) o.putInt(e[0]).putShort((short) e[1]).put((byte) e[2]).put((byte) e[3]);
        int size = o.position();
        o.put(0, "BNTX".getBytes(StandardCharsets.US_ASCII)).putInt(8, 0x40000).putShort(0xC, (short) 0xFEFF).put(0xE, (byte) 12).put(0xF, (byte) 0x40)
                .putInt(0x10, at[0] + 2).putShort(0x16, (short) str).putInt(0x18, rlt).putInt(0x1C, size);
        o.putInt(0x20, 0x2020584E).putInt(0x24, n).putLong(0x28, infos).putLong(0x30, brtd).putLong(0x38, dicAt).putLong(0x40, 0x58);
        for (int i = 0; i < n; i++) o.putLong(infos + 8 * i, first + 0x2A8 * i);
        return Arrays.copyOf(o.array(), size);
    }

    /** The texture a BNTX file's name dictionary finds for name (the game's lookup), -1 when none */
    static int lookup(byte[] b, String name) {
        ByteBuffer x = ByteBuffer.wrap(b).order(ByteOrder.LITTLE_ENDIAN);
        int dic = (int) x.getLong(0x38) + 8;
        byte[] k = name.getBytes(StandardCharsets.UTF_8);
        int parent = 0, child = x.getShort(dic + 4) & 0xffff;
        while (x.getInt(dic + 16 * parent) < x.getInt(dic + 16 * child)) {
            parent = child;
            int bit = x.getInt(dic + 16 * child);
            boolean one = bit >> 3 < k.length && ((k[k.length - 1 - (bit >> 3)] >> (bit & 7)) & 1) != 0;
            child = x.getShort(dic + 16 * child + (one ? 6 : 4)) & 0xffff;
        }
        int s = (int) x.getLong(dic + 16 * child + 8);
        return new String(b, s + 2, x.getShort(s) & 0xffff, StandardCharsets.UTF_8).equals(name) ? child - 1 : -1;
    }

    /** The pointer positions a BNTX file's relocation table names */
    static java.util.Set<Integer> relocated(byte[] b) {
        ByteBuffer x = ByteBuffer.wrap(b).order(ByteOrder.LITTLE_ENDIAN);
        int r = x.getInt(0x18), sections = x.getInt(r + 8), e = r + 0x10 + 0x18 * sections, total = 0;
        for (int s = 0; s < sections; s++) total += x.getInt(r + 0x10 + 0x18 * s + 0x14);
        java.util.Set<Integer> out = new java.util.TreeSet<>();
        for (int i = 0; i < total; i++) {
            int p = x.getInt(e + 8 * i), structs = x.getShort(e + 8 * i + 4) & 0xffff, ptrs = b[e + 8 * i + 6] & 0xff, pad = b[e + 8 * i + 7] & 0xff;
            for (int s = 0; s < structs; s++) for (int k = 0; k < ptrs; k++) out.add(p + 8 * ((ptrs + pad) * s + k));
        }
        return out;
    }

    static byte[] image(int size, int seed) { byte[] b = new byte[size]; for (int i = 0; i < size; i++) b[i] = (byte) (seed + i * 7); return b; }

    static void testBntx() {
        // one texture "T^h": the dictionary's node splits on bit 3 ('h' = 0x68); main pointers 0x28 0x38 0x40 0x198 0x1E0 0x1F0 BRTI+0x60/68/70/80/88
        byte[] one = bntx(List.of(new Tex("T^h", 0x701, 16, image(0x200, 1))), new int[][] {{-1, 1, 0}, {3, 0, 1}},
                new int[][] {{0x28, 2, 1, 45}, {0x38, 2, 2, 70}, {0x1E0, 2, 1, 1}, {0x258, 1, 3, 0}}, new int[][] {{0x30, 2, 1, 140}});
        check(Arrays.equals(Bntx.write(one, null, null, 0, null), one), "BNTX written unchanged is byte for byte");
        check(Bntx.find(one, "T^h") > 0 && lookup(one, "T^h") == 0, "the hand-made file reads");
        byte[] source = bntx(List.of(new Tex("Big^h", 0x2006, 32, image(0x300, 9))), new int[][] {{-1, 1, 0}, {3, 0, 1}},
                new int[][] {{0x28, 2, 1, 45}, {0x38, 2, 2, 70}, {0x1E0, 2, 1, 1}, {0x258, 1, 3, 0}}, new int[][] {{0x30, 2, 1, 140}});
        check(Bntx.addTexture(one, "T^h", source, "Big^h") == null, "a texture the file has is not added again");
        check(Bntx.addTexture(one, "New^s", source, "Missing") == null, "a texture the source lacks is not added");
        byte[] two = Bntx.addTexture(one, "U^s", source, "Big^h");
        check(two != null && Arrays.equals(Bntx.write(two, null, null, 0, null), two), "a file with an added texture is laid out the same way");
        ByteBuffer x = ByteBuffer.wrap(two).order(ByteOrder.LITTLE_ENDIAN);
        int t = Bntx.find(two, "T^h"), u = Bntx.find(two, "U^s");
        check(t > 0 && u > 0 && x.getInt(0x24) == 2 && lookup(two, "T^h") == 0 && lookup(two, "U^s") == 1, "both textures are found, by list and dictionary");
        check(x.getInt(u + 0x1C) == 0x2006 && x.getInt(u + 0x24) == 32 && x.getInt(u + 0x50) == 0x300, "the new texture has the source's description");
        int tData = (int) x.getLong((int) x.getLong(t + 0x70)), uData = (int) x.getLong((int) x.getLong(u + 0x70));
        check(Arrays.equals(Arrays.copyOfRange(two, tData, tData + 0x200), image(0x200, 1)) && Arrays.equals(Arrays.copyOfRange(two, uData, uData + 0x300), image(0x300, 9)),
                "both images are there");
        check(tData % 0x200 == 0 && uData % 0x200 == 0 && (x.getLong(0x30) + 0x10) % 0x1000 == 0, "images and data are aligned");
        // every pointer the file has is relocated, and nothing else: header 3, list 2, dictionary 3, 5 per BRTI; into the data: header 1, 1 mip each
        java.util.Set<Integer> expect = new java.util.TreeSet<>(List.of(0x28, 0x30, 0x38, 0x40, 0x198, 0x1A0));
        int dic = (int) x.getLong(0x38);
        for (int i = 0; i < 3; i++) expect.add(dic + 16 + 16 * i);
        for (int b : new int[] {t, u}) for (int f : new int[] {0x60, 0x68, 0x70, 0x80, 0x88, 0x2A0}) expect.add(b + f);
        check(relocated(two).equals(expect), "the relocation table names every pointer: " + relocated(two) + " vs " + expect);
        for (int p : expect) check(x.getLong(p) > 0 && x.getLong(p) < two.length, "pointer at " + p + " points into the file");
        // a texture of another size in the place of one of the file's: copied in place it does not fit, replaced it is under the old name
        check(!Bntx.copyTexture(one.clone(), "T^h", source, "Big^h") && Bntx.replaceTexture(one, "Missing", source, "Big^h") == null && Bntx.replaceTexture(one, "T^h", source, "Missing") == null,
                "another size does not fit in place; no such texture: not replaced");
        byte[] rep = Bntx.replaceTexture(one, "T^h", source, "Big^h");
        ByteBuffer r = ByteBuffer.wrap(rep).order(ByteOrder.LITTLE_ENDIAN);
        int rt = Bntx.find(rep, "T^h"), rData = (int) r.getLong((int) r.getLong(rt + 0x70));
        check(r.getInt(rt + 0x24) == 32 && lookup(rep, "T^h") == 1 && Arrays.equals(Arrays.copyOfRange(rep, rData, rData + 0x300), image(0x300, 9)) && Bntx.find(rep, "-^h") > 0,
                "the new texture has the old one's name, by list and dictionary");
        check(Arrays.equals(Bntx.write(rep, null, null, 0, null), rep), "a file with a replaced texture is laid out the same way");
    }

    // ---- BFLAN ----

    /** A BFLAN file: a pat1 section, then pai1 with textures, a pane's visibility curve (hermite, 12-byte keys) and a material's texture pattern curve */
    static byte[] bflan(List<String> textures, float[][] pattern) {
        ByteArrayOutputStream pai = new ByteArrayOutputStream();
        int namesAt = 0x14 + 4 * textures.size();
        ByteArrayOutputStream names = new ByteArrayOutputStream();
        ByteBuffer offs = le(4 * textures.size());
        for (String s : textures) { offs.putInt(namesAt - 0x14 + names.size()); byte[] b = s.getBytes(StandardCharsets.UTF_8); names.write(b, 0, b.length); names.write(0); }
        while ((namesAt + names.size()) % 4 != 0) names.write(0);
        int entOff = namesAt + names.size();
        byte[] e1 = entry("P_Glow_00", 0, "FLVI", 2, new float[][] {{0, 0, 0}, {12, 1, 0}});
        byte[] e2 = entry("P_CupIcon_00", 1, "FLTP", 1, pattern);
        ByteBuffer h = le(0x14).putInt(0x31696170).putInt(entOff + 8 + e1.length + e2.length).putShort((short) 23).putShort((short) 0)
                .putShort((short) textures.size()).putShort((short) 2).putInt(entOff);
        pai.write(h.array(), 0, 0x14); pai.write(offs.array(), 0, offs.capacity()); pai.write(names.toByteArray(), 0, names.size());
        pai.write(le(8).putInt(entOff + 8).putInt(entOff + 8 + e1.length).array(), 0, 8);
        pai.write(e1, 0, e1.length); pai.write(e2, 0, e2.length);
        byte[] pat = le(0x24).putInt(0x31746170).putInt(0x24).putShort((short) 3).putShort((short) 1).putInt(0x1C).putInt(0x20).putInt(0x206E6141).putInt(0x206E6147).array();
        ByteBuffer f = le(0x14 + pat.length + pai.size());
        f.putInt(0x4E414C46).putShort((short) 0xFEFF).putShort((short) 0x14).putInt(0x08000000).putInt(f.capacity()).putShort((short) 2).putShort((short) 0);
        f.put(pat).put(pai.toByteArray());
        return f.array();
    }

    static byte[] entry(String name, int type, String tag, int curve, float[][] keys) {
        ByteBuffer e = le(32 + 4 + 8 + 4 + 12 + keys.length * (curve == 1 ? 8 : 12));
        e.put(Arrays.copyOf(name.getBytes(StandardCharsets.UTF_8), 28)).put((byte) 1).put((byte) type).putShort((short) 0).putInt(36);
        e.put(tag.getBytes(StandardCharsets.US_ASCII)).put((byte) 1).put(new byte[3]).putInt(12);
        e.put((byte) (curve == 1 ? 1 : 0)).put((byte) 0).put((byte) curve).put((byte) 0).putShort((short) keys.length).putShort((short) 0).putInt(12);
        for (float[] k : keys) { e.putFloat(k[0]); if (curve == 1) e.putShort((short) k[1]).putShort((short) 0); else e.putFloat(k[1]).putFloat(k[2]); }
        return e.array();
    }

    static void testBflan() throws IOException {
        List<String> tex = List.of("ym_A^h", "ym_B^h");
        byte[] b = bflan(tex, new float[][] {{0, 1}, {1, 0}});
        check(Arrays.equals(Bflan.read(b).write(), b), "BFLAN read and written unchanged is byte for byte");
        Bflan f = Bflan.read(b);
        check(!f.patternKey("P_Glow_00", 25, "ym_C^h") && !f.patternKey("P_None", 25, "ym_C^h"), "only a pane's texture pattern curve takes a key");
        check(f.patternKey("P_CupIcon_00", 25, "ym_C^h") && f.patternKey("P_CupIcon_00", 26, "ym_A^h") && f.patternKey("P_CupIcon_00", 1, "ym_C^h"), "keys are added");
        byte[] w = f.write();
        ByteBuffer x = ByteBuffer.wrap(w).order(ByteOrder.LITTLE_ENDIAN);
        check(x.getInt(0xC) == w.length && Arrays.equals(Arrays.copyOfRange(w, 0x14, 0x14 + 0x24), Arrays.copyOfRange(b, 0x14, 0x14 + 0x24)), "the file's size is new, pat1 stays");
        byte[] expect = bflan(List.of("ym_A^h", "ym_B^h", "ym_C^h"), new float[][] {{0, 1}, {1, 2}, {25, 2}, {26, 0}});
        ByteBuffer.wrap(expect).order(ByteOrder.LITTLE_ENDIAN).putShort(0x14 + 0x24 + 8, (short) 26);   // the animation runs to the last frame
        check(Arrays.equals(w, expect), "the texture joins the list, the keys stay in frame order, the animation is long enough");
        // a pane moves as in another animation: its curves are that one's, the rest stays; not a pane that picks a texture, not one only one of them has
        byte[] other = b.clone();
        int key = new String(b, StandardCharsets.ISO_8859_1).indexOf("  @A");   // P_Glow_00's key at frame 12 (a float)
        ByteBuffer.wrap(other).order(ByteOrder.LITTLE_ENDIAN).putFloat(key, 20);
        Bflan m = Bflan.read(b);
        check(m.movePane(Bflan.read(other), "P_Glow_00") && Arrays.equals(m.write(), other), "the pane's curves are the other animation's");
        check(!m.movePane(Bflan.read(other), "P_CupIcon_00") && !m.movePane(Bflan.read(other), "P_None") && Arrays.equals(m.write(), other), "no other pane's");
    }

    // ---- BFLYT ----

    static byte[] sec(String magic, byte[] body) {
        return le(8 + body.length).put(magic.getBytes(StandardCharsets.US_ASCII)).putInt(8 + body.length).put(body).array();
    }

    /** A pane's common part (0x54 bytes from its magic): visible, its name, at x, y, its size */
    static ByteBuffer paneHead(String magic, String name, int size, float x, float y) {
        ByteBuffer b = le(size).put(magic.getBytes(StandardCharsets.US_ASCII)).putInt(size).put((byte) 1).put((byte) 0).put((byte) 0xff).put((byte) 0);
        b.put(Arrays.copyOf(name.getBytes(StandardCharsets.UTF_8), 24)).put(new byte[8]).putFloat(x).putFloat(y).putFloat(0).put(new byte[12]).putFloat(1).putFloat(1).putFloat(100).putFloat(20);
        return b;
    }

    static byte[] pan1(String name) { return paneHead("pan1", name, 0x54, 0, 0).array(); }

    /** A text pane as the game's are: its text (UTF-16, 0-terminated, padded to 4) at 0xA8, the end of the section */
    static byte[] txt1(String name, int mat, int font, String text) {
        byte[] u = (text + "\0").getBytes(StandardCharsets.UTF_16LE);
        ByteBuffer b = paneHead("txt1", name, 0xA8 + ((u.length + 3) & ~3), -270, 0);
        b.putShort(0x54, (short) 62).putShort(0x56, (short) u.length).putShort(0x58, (short) mat).putShort(0x5A, (short) font).put(0x5C, (byte) 1);
        b.putInt(0x64, 0xA8).putInt(0x68, 0x191919ff).putFloat(0x70, 44.53f).putFloat(0x74, 55.48f).putFloat(0x88, -4);
        b.position(0xA8);
        b.put(u);
        return b.array();
    }

    static byte[] fnl1(String... fonts) {
        ByteArrayOutputStream names = new ByteArrayOutputStream();
        ByteBuffer offs = le(4 + 4 * fonts.length).putShort((short) fonts.length).putShort((short) 0);
        for (String f : fonts) { offs.putInt(4 * fonts.length + names.size()); byte[] b = f.getBytes(StandardCharsets.UTF_8); names.write(b, 0, b.length); names.write(0); }
        while (names.size() % 4 != 0) names.write(0);
        ByteArrayOutputStream body = new ByteArrayOutputStream();
        body.write(offs.array(), 0, offs.capacity()); body.write(names.toByteArray(), 0, names.size());
        return sec("fnl1", body.toByteArray());
    }

    /** Materials of 44 bytes (name, no texture, black and white colours), the last one marked by its bytes */
    static byte[] mat1(String... names) {
        ByteBuffer b = le(4 + 4 * names.length + 44 * names.length).putShort((short) names.length).putShort((short) 0);
        for (int i = 0; i < names.length; i++) b.putInt(12 + 4 * names.length + 44 * i);
        for (int i = 0; i < names.length; i++) b.put(Arrays.copyOf(names[i].getBytes(StandardCharsets.UTF_8), 28)).putInt(0).putInt(0x08040200).putInt(i).putInt(-1);
        return sec("mat1", b.array());
    }

    static byte[] flyt(byte[]... sections) {
        int size = 0x14;
        for (byte[] s : sections) size += s.length;
        ByteBuffer b = le(size).putInt(0x54594C46).putShort((short) 0xFEFF).putShort((short) 0x14).putInt(0x08000000).putInt(size).putShort((short) sections.length).putShort((short) 0);
        for (byte[] s : sections) b.put(s);
        return b.array();
    }

    static final byte[] PAS = sec("pas1", new byte[0]), PAE = sec("pae1", new byte[0]);

    static void testBflyt(File dir) throws IOException {
        byte[] top = flyt(sec("lyt1", new byte[12]), fnl1("other.bffnt", "turbo.bffnt"), mat1("W_A", "W_B"), pan1("RootPane"), PAS, pan1("N_Btn_00"), PAS,
                paneHead("prt1", "L_Single_00", 0x60, 0, 170).array(), PAE, PAE, sec("grp1", new byte[4]));
        byte[] btn = flyt(fnl1("turbo.bffnt"), mat1("W_Base", "T_BtnText_00"), pan1("RootPane"), PAS, txt1("T_BtnText_00", 1, 0, "Single Player"), PAE);
        Bflyt t = Bflyt.read(top), s = Bflyt.read(btn);
        byte[] out = t.addText(s, "T_BtnText_00", "T_PortBy_00", 616, -346, 26, "Port by davdxpx", false);
        check(out != null, "a text pane joins the layout");
        ByteBuffer x = ByteBuffer.wrap(out).order(ByteOrder.LITTLE_ENDIAN);
        check(x.getInt(0xC) == out.length && x.getShort(0x10) == 12, "the file's size and section count are new");
        Bflyt o = Bflyt.read(out);
        int[] p = o.pane("T_PortBy_00");
        check(p != null && out[p[0]] == 't', "the new pane is a text pane");
        byte[] u = "Port by davdxpx\0".getBytes(StandardCharsets.UTF_16LE);
        check(Arrays.equals(Arrays.copyOfRange(out, p[0] + 0xA8, p[0] + 0xA8 + u.length), u) && p[2] == 0xA8 + ((u.length + 3) & ~3)
                && x.getShort(p[0] + 0x56) == u.length && x.getShort(p[0] + 0x54) == 62, "its text, its length and its buffer");
        check(x.getShort(p[0] + 0x58) == 2 && x.getShort(p[0] + 0x5A) == 1, "its material is the new one, its font this layout's index of the same font");
        check(x.getFloat(p[0] + 0x2C) == 616 && x.getFloat(p[0] + 0x30) == -346 && out[p[0] + 9] == 0x0A && out[p[0] + 0x5C] == 2
                && x.getFloat(p[0] + 0x74) == 26 && x.getInt(p[0] + 0x68) == -1 && x.getInt(p[0] + 0x6C) == -1 && x.getFloat(p[0] + 0x88) == -4,
                "placed by its right bottom corner, text to the right, its height, white, the source's other fields kept");
        byte[] tail = Arrays.copyOfRange(top, top.length - 8 - 12, top.length);   // the root's pae1, then grp1
        check(Arrays.equals(Arrays.copyOfRange(out, p[0] + p[2], out.length), tail) && Arrays.equals(Arrays.copyOfRange(out, p[0] - 8, p[0]), PAE),
                "drawn last: after the root's last child, before the root's end");
        int mat = 0x14 + 20 + fnl1("other.bffnt", "turbo.bffnt").length;   // after lyt1 and fnl1
        check(Arrays.equals(Arrays.copyOfRange(out, 0x14, mat), Arrays.copyOfRange(top, 0x14, mat)), "the sections before the materials stay");
        check(x.getShort(mat + 8) == 3 && x.getInt(mat + 4) == 8 + 4 + 12 + 3 * 44 && x.getInt(mat + 12 + 8) == 24 + 2 * 44,
                "three materials, the table one longer");
        int last = mat + x.getInt(mat + 12 + 8);
        check(new String(out, last, 11, StandardCharsets.UTF_8).equals("T_PortBy_00") && x.getInt(last + 36) == 1, "the new material is source's under the pane's name");
        check(t.addText(s, "T_None", "T_X", 0, 0, 26, "x", false) == null && o.addText(s, "T_BtnText_00", "T_PortBy_00", 0, 0, 26, "x", false) == null
                && Bflyt.read(flyt(mat1("W_A"), pan1("RootPane"), PAS, PAE)).addText(s, "T_BtnText_00", "T", 0, 0, 26, "x", false) == null,
                "refused: no such source pane, a name the layout has, a layout without a font list");
        // a font the layout does not list joins its list; a left line the host fills: empty, its left bottom corner, room for 40 characters
        byte[] two = Bflyt.read(flyt(fnl1("other.bffnt"), mat1("W_A"), pan1("RootPane"), PAS, PAE)).addText(s, "T_BtnText_00", "T_SongName_00", -92, 74, 26, "", true);
        check(two != null, "a left text pane with a new font joins the layout");
        ByteBuffer y = ByteBuffer.wrap(two).order(ByteOrder.LITTLE_ENDIAN);
        byte[] fonts = fnl1("other.bffnt", "turbo.bffnt");
        check(y.getShort(0x14 + 8) == 2 && y.getInt(0x14 + 4) == fonts.length && Arrays.equals(Arrays.copyOfRange(two, 0x14, 0x14 + fonts.length), fonts), "the font list with the new font");
        int[] lp = Bflyt.read(two).pane("T_SongName_00");
        check(lp != null && y.getShort(lp[0] + 0x5A) == 1 && two[lp[0] + 9] == 0x09 && two[lp[0] + 0x5C] == 1 && y.getShort(lp[0] + 0x56) == 2
                && y.getFloat(lp[0] + 0x4C) == 40 * y.getFloat(lp[0] + 0x70), "the new font's index, left bottom, text to the left, empty, room for 40 characters");

        // a pane takes its place, rotation, scale and size from the other layout's pane of its name; nothing else changes
        byte[] small = flyt(pan1("RootPane"), PAS, paneHead("pic1", "P_A", 0x60, 5, 6).array(), paneHead("pic1", "P_B", 0x60, 1, 2).array(), PAE);
        byte[] big = flyt(pan1("RootPane"), PAS, paneHead("pic1", "P_A", 0x68, -955, -125).putFloat(0x44, 0.6f).putFloat(0x4C, 720).array(), PAE);
        byte[] placed = Bflyt.read(small).placePane(Bflyt.read(big), "P_A");
        int[] pa = Bflyt.read(placed).pane("P_A"), was = Bflyt.read(big).pane("P_A");
        check(Arrays.equals(Arrays.copyOfRange(placed, pa[0] + 0x2C, pa[0] + 0x54), Arrays.copyOfRange(big, was[0] + 0x2C, was[0] + 0x54)), "the pane's new place and size");
        System.arraycopy(small, pa[0] + 0x2C, placed, pa[0] + 0x2C, 0x28);
        check(Arrays.equals(placed, small), "the rest stays");
        check(Bflyt.read(small).placePane(Bflyt.read(big), "P_B") == null && Bflyt.read(big).placePane(Bflyt.read(small), "P_B") == null, "a pane only one of them has: no change");

        // the recipe rows: the game's menu archive with both layouts, a mod that ships one
        File mod = new File(dir, "flytmod"), game = new File(dir, "flytgame");
        File pmod = new File(dir, "panemod"), pgame = new File(dir, "panegame");
        write(new File(pmod, "romfs/UI/cmn/menu.sarc"), sarc(Map.of("mn_Bg.szs", Sarc.yaz0Stored(sarc(Map.of("blyt/bg.bflyt", big))))));
        write(new File(pgame, "UI/cmn/menu.sarc"), sarc(Map.of("mn_Bg.szs", Sarc.yaz0Stored(sarc(Map.of("blyt/bg.bflyt", small))))));
        ModPort panes = ModPort.parse("t.tsv", "name\tX\nmatch\tromfs\npane\tromfs/UI/cmn/menu.sarc\tmn_Bg.szs\tP_A\npane\tromfs/UI/cmn/menu.sarc\tmn_Bg.szs\tP_B\n");
        Sarc bg = Sarc.read(panes.edits(pmod, path -> Files.readAllBytes(new File(pgame, path).toPath())).get("romfs/UI/cmn/menu.sarc"));
        check(Arrays.equals(Sarc.yaz0(Sarc.read(bg.get("mn_Bg.szs").data).get("blyt/bg.bflyt").data), Bflyt.read(small).placePane(Bflyt.read(big), "P_A")), "the pane rows");
        write(new File(mod, "romfs/UI/cmn/menu.sarc"), sarc(Map.of("x.szs", new byte[] {1})));
        write(new File(game, "UI/cmn/menu.sarc"), sarc(Map.of("mn_Top.szs", Sarc.yaz0Stored(sarc(Map.of("blyt/top.bflyt", top))), "mn_Btn.szs", sarc(Map.of("blyt/btn.bflyt", btn)))));
        ModPort port = ModPort.parse("t.tsv", "name\tX\nmatch\tromfs\ntextpane\tromfs/UI/cmn/menu.sarc\tmn_Top.szs\tT_PortBy_00\tmn_Btn.szs\tT_BtnText_00\t616\t-346\t26\tPort by davdxpx\n");
        Map<String, byte[]> edits = port.edits(mod, path -> { File f = new File(game, path); return f.isFile() ? Files.readAllBytes(f.toPath()) : null; });
        Sarc menu = Sarc.read(edits.get("romfs/UI/cmn/menu.sarc"));
        check(Arrays.equals(Sarc.yaz0(Sarc.read(menu.get("mn_Top.szs").data).get("blyt/top.bflyt").data), out), "the recipe row adds the same pane");
        check(Arrays.equals(Sarc.read(menu.get("mn_Btn.szs").data).get("blyt/btn.bflyt").data, btn), "the source layout stays");
        ModPort.parse("t.tsv", "name\tX\nmatch\ty\ntextpane\ta\tb\tT\tc\tP\t1\t2\t26\t\tleft\n");
        for (String bad : new String[] {"textpane\ta\tb\tT\tc\tP\t1\t2\t26\t\tright\n", "textpane\ta\tb\tT\tc\tP\t1\t2\t26\t\n", "textpane\ta\tb\tT\tc\tP\t1\t2\t26\n", "textpane\ta\tb\tT\tc\tP\tx\t2\t26\tt\n", "textpane\ta\tb\tT\tc\tP\t1\t2\t-26\tt\n"}) {
            boolean refused = false;
            try { ModPort.parse("t.tsv", "name\tX\nmatch\ty\n" + bad); } catch (IOException e) { refused = true; }
            check(refused, "not a recipe: " + bad);
        }
    }

    /** member: the game's inner archive is the mod's of that name, whole; the game's others stay; the same bytes: no edit */
    static void testMember(File dir) throws IOException {
        File mod = new File(dir, "membermod"), game = new File(dir, "membergame");
        byte[] theirs = Sarc.yaz0Stored(sarc(Map.of("blyt/l.bflyt", new byte[] {9, 9}))), ours = Sarc.yaz0Stored(sarc(Map.of("blyt/l.bflyt", new byte[] {1})));
        write(new File(mod, "romfs/UI/cmn/race.sarc"), sarc(Map.of("rc_L.szs", theirs, "x.szs", new byte[] {5})));
        write(new File(game, "UI/cmn/race.sarc"), sarc(Map.of("rc_L.szs", ours, "other.szs", new byte[] {8})));
        ModPort.GameFiles files = path -> { File f = new File(game, path); return f.isFile() ? Files.readAllBytes(f.toPath()) : null; };
        ModPort p = ModPort.parse("t.tsv", "name\tX\nmatch\tromfs\nmember\tromfs/UI/cmn/race.sarc\trc_L.szs\nmember\tromfs/UI/cmn/race.sarc\tnone.szs\n");
        Sarc race = Sarc.read(p.edits(mod, files).get("romfs/UI/cmn/race.sarc"));
        check(Arrays.equals(race.get("rc_L.szs").data, theirs) && Arrays.equals(race.get("other.szs").data, new byte[] {8}) && race.get("x.szs") == null && race.get("none.szs") == null,
                "the mod's inner archive, whole; the game's others stay; none of the mod's others comes along");
        write(new File(game, "UI/cmn/race.sarc"), sarc(Map.of("rc_L.szs", theirs)));
        check(p.edits(mod, files).get("romfs/UI/cmn/race.sarc") == null, "the same bytes: no edit");
        boolean refused = false;
        try { ModPort.parse("t.tsv", "name\tX\nmatch\ty\nmember\ta\n"); } catch (IOException e) { refused = true; }
        check(refused, "not a recipe: a member row without its inner archive");
        // menutext: the main menu's pane and the game text it shows go into the cups table, after the tracks
        String cupsRows = "cup\t12301\tI\tA\tB\tC\tD\ntrack\tA\t1\t-\tx\ntrack\tB\t1\t-\tx\ntrack\tC\t1\t-\tx\ntrack\tD\t1\t-\tx\n";
        String table = new String(ModPort.parse("t.tsv", "name\tX\nmatch\ty\nmenutext\tT_PortBy_00\t12600\n" + cupsRows).cups(), StandardCharsets.UTF_8);
        check(table.endsWith("track\tD\t1\t-\tx\nmenutext\tT_PortBy_00\t12600\n"), "the menutext row ends the cups table: " + table);
        for (String bad : new String[] {"menutext\tT_A\t1\nmenutext\tT_B\t2\n", "menutext\tT x\t1\n", "menutext\tT_A\tx\n", "menutext\tT_A\n"}) {
            refused = false;
            try { ModPort.parse("t.tsv", "name\tX\nmatch\ty\n" + cupsRows + bad); } catch (IOException e) { refused = true; }
            check(refused, "not a recipe: " + bad);
        }
    }

    /** song rows: a line a language for each row, its references filled in as one line; a row with a missing text is left out */
    static void checkSongs(File mod, File game) throws IOException {
        ModPort p = ModPort.parse("t.tsv", "name\tX\nmatch\tromfs\nsong\tWU_OCEAN\tB\tN\t{game Common.msbt 1461 plain} {mod Pack.msbt 500143 plain}\t{mod Pack.msbt 700012}\n"
                + "song\tCT_30\tA\tF\t{mod Pack.msbt 999999}\tx\n");
        Map<String, byte[]> edits = p.edits(mod, path -> { File f = new File(game, path); return f.isFile() ? Files.readAllBytes(f.toPath()) : null; });
        String[] lines = new String(edits.get(ModPort.SONGS), StandardCharsets.UTF_8).split("\n");
        check(lines.length == 2 && lines[0].startsWith("EUde\tWU_OCEAN\tB\tN\t") && lines[1].startsWith("USen\tWU_OCEAN\tB\tN\t") && lines[0].split("\t").length == 6
                && lines[0].split("\t")[4].endsWith("Cow Hill") && lines[0].split("\t")[5].equals("Extra Cup"), "a line a language, the row with a missing text left out: " + String.join("|", lines));
        check(edits.size() == 1, "song rows change no archive");
        for (String bad : new String[] {"song\tWU OCEAN\tA\tN\tt\tc\n", "song\tX\tC\tN\tt\tc\n", "song\tX\tA\tL\tt\tc\n", "song\tX\tA\tN\t\tc\n", "song\tX\tA\tN\tt\n"}) {
            boolean refused = false;
            try { ModPort.parse("t.tsv", "name\tX\nmatch\ty\n" + bad); } catch (IOException e) { refused = true; }
            check(refused, "not a recipe: " + bad);
        }
    }

    // ---- recipe, cups table, the install's edits ----

    static byte[] sarc(Map<String, byte[]> files) {
        ByteArrayOutputStream names = new ByteArrayOutputStream(), data = new ByteArrayOutputStream();
        int[] nameAt = new int[files.size()], start = new int[files.size()], end = new int[files.size()];
        int i = 0;
        for (Map.Entry<String, byte[]> e : files.entrySet()) {
            nameAt[i] = names.size() / 4;
            byte[] n = e.getKey().getBytes(StandardCharsets.UTF_8);
            names.write(n, 0, n.length);
            do names.write(0); while (names.size() % 4 != 0);
            while (data.size() % 0x80 != 0) data.write(0);
            start[i] = data.size();
            data.write(e.getValue(), 0, e.getValue().length);
            end[i++] = data.size();
        }
        int head = 0x14 + 12 + 16 * files.size() + 8 + names.size(), dataOff = (head + 0x7F) & ~0x7F;
        ByteBuffer o = le(dataOff + data.size());
        o.putInt(0x43524153).putShort((short) 0x14).putShort((short) 0xFEFF).putInt(o.capacity()).putInt(dataOff).putShort((short) 0x100).putShort((short) 0);
        o.putInt(0x54414653).putShort((short) 0xC).putShort((short) files.size()).putInt(0x65);
        for (i = 0; i < files.size(); i++) o.putInt(i).putInt(0x01000000 | nameAt[i]).putInt(start[i]).putInt(end[i]);
        o.putInt(0x544E4653).putShort((short) 8).putShort((short) 0).put(names.toByteArray());
        o.position(dataOff);
        o.put(data.toByteArray());
        return o.array();
    }

    static final String RECIPE = String.join("\n", "name\tTrack Pack", "match\tromfs/Course/CT_30",
            "cup\t12301\tExtraMushroom\tCT_30\tCT_31\tCT_32\tCT_33",
            "track\tCT_30\t12401\t-\tGu_MarioCircuit", "track\tCT_31\t12402\t1462\tGu_WaterPark", "track\tCT_32\t12403\t-\tCnsw_37", "track\tCT_33\t12404\t-\tGu_Cake",
            "text\tromfs/UI/*/message.sarc\tCommon.msbt\t12301\t{mod Pack.msbt 700012}",
            "text\tromfs/UI/*/message.sarc\tCommon.msbt\t12401\t{game Common.msbt 1461} {mod Pack.msbt 500143}",
            "text\tromfs/UI/*/message.sarc\tCommon.msbt\t12501\t{tag Common.msbt 1501 0}{game Common.msbt 1461} {mod Pack.msbt 500143 plain}{tag Common.msbt 1501 1}",
            "text\tromfs/UI/*/message.sarc\tCommon.msbt\t12502\t{tag Common.msbt 1501}{mod Pack.msbt 500143}",   // a tag without its number: skipped
            "newtexture\tromfs/UI/cmn/menu.sarc\tmn_L_CupSlctBtn_00.szs\tU^s\tromfs/UI/cmn/menu.sarc\tBig^h",
            "frame\tromfs/UI/cmn/menu.sarc\tmn_L_CupSlctBtn_00.szs\tP_CupIcon_00\t25\tU^s", "");

    static void testRecipe(File dir) throws IOException {
        ModPort p = ModPort.parse("t.tsv", RECIPE);
        check(new String(p.cups(), StandardCharsets.UTF_8).equals("# Track Pack: extra cups (cup <name label> <icon name> <4 track folders>, track <folder> <name label> <prefix label or -> <sound bank track>)\n"
                + "cup\t12301\tExtraMushroom\tCT_30\tCT_31\tCT_32\tCT_33\ntrack\tCT_30\t12401\t-\tGu_MarioCircuit\ntrack\tCT_31\t12402\t1462\tGu_WaterPark\n"
                + "track\tCT_32\t12403\t-\tCnsw_37\ntrack\tCT_33\t12404\t-\tGu_Cake\n"), "the cups table: cup rows, then their tracks");
        check(ModPort.parse("t.tsv", "name\tX\nmatch\ty\n").cups() == null, "no cup rows, no cups table");
        for (String bad : new String[] {"cup\t12301\tI\tA\tB\tC\tD\ntrack\tA\t1\t-\tx\ntrack\tB\t1\t-\tx\ntrack\tC\t1\t-\tx\n",   // a folder without a track row
                "cup\t12301\tI\tA\tB\tC\tD\ntrack\tA\t1\t-\tx\ntrack\tB\t1\t-\tx\ntrack\tC\t1\t-\tx\ntrack\tD\t1\t-\tx\ntrack\tE\t1\t-\tx\n",   // a track in no cup
                "cup\t12301\tI\tA\tA\tC\tD\ntrack\tA\t1\t-\tx\ntrack\tC\t1\t-\tx\ntrack\tD\t1\t-\tx\n",   // a folder twice
                "frame\ta\tb\tP\tx\tT\n", "cup\t1\tA\tB\tC\tD\n", "newtexture\ta\tb\tc\td\n"}) {
            boolean refused = false;
            try { ModPort.parse("t.tsv", "name\tX\nmatch\ty\n" + bad); } catch (IOException e) { refused = true; }
            check(refused, "not a recipe: " + bad);
        }
        // the install's edits: a mod with its own archives, the game's own archives
        File mod = new File(dir, "mod"), game = new File(dir, "game");
        Map<String, String> modText = new LinkedHashMap<>();
        modText.put("700012", "Extra Cup"); modText.put("500143", size(80) + "Cow Hill" + size(80)); modText.put("500243", "\u000e\u0000\u0002LCow Hill");
        write(new File(mod, "romfs/Course/CT_30/course_model.szs"), new byte[] {1});
        for (String lang : new String[] {"EUde", "USen"}) {
            write(new File(mod, "romfs/UI/" + lang + "/message.sarc"), sarc(Map.of("Pack.msbt", msbt(modText, 13, -1))));
            Map<String, String> own = new LinkedHashMap<>();
            own.put("1301", "Mushroom " + lang); own.put("1461", "Wii");
            own.put("1501", lang.equals("EUde") ? size(76) + "Stadion" + size(100) : "Stadium");   // the game's opening text, with size tags or none
            write(new File(game, "UI/" + lang + "/message.sarc"), sarc(Map.of("Common.msbt", msbt(own, 101, -1), "Menu.msbt", msbt(Map.of("1", "Start"), 101, -1))));
        }
        int[][] dic1 = {{-1, 1, 0}, {3, 0, 1}}, rlt1 = {{0x28, 2, 1, 45}, {0x38, 2, 2, 70}, {0x1E0, 2, 1, 1}, {0x258, 1, 3, 0}}, data1 = {{0x30, 2, 1, 140}};
        byte[] theirs = bntx(List.of(new Tex("Big^h", 0x2006, 32, image(0x300, 9))), dic1, rlt1, data1);
        byte[] mine = bntx(List.of(new Tex("T^h", 0x701, 16, image(0x200, 1))), dic1, rlt1, data1);
        byte[] anim = bflan(List.of("ym_A^h", "ym_B^h"), new float[][] {{0, 1}, {1, 0}});
        write(new File(mod, "romfs/UI/cmn/menu.sarc"), sarc(Map.of("mn_L_CupSlctBtn_00.szs", Sarc.yaz0Stored(sarc(Map.of("timg/__Combined.bntx", theirs))))));
        Map<String, byte[]> layout = new LinkedHashMap<>();
        layout.put("blyt/x.bflyt", new byte[] {7}); layout.put("anim/x.bflan", anim); layout.put("timg/__Combined.bntx", mine);
        write(new File(game, "UI/cmn/menu.sarc"), sarc(Map.of("mn_L_CupSlctBtn_00.szs", Sarc.yaz0Stored(sarc(layout)), "other.szs", new byte[] {8})));
        ModPort.GameFiles files = path -> { File f = new File(game, path); return f.isFile() ? Files.readAllBytes(f.toPath()) : null; };
        check(p.edits(mod, null).isEmpty(), "without the game's files: no edits and no cups table");
        Map<String, byte[]> out = p.edits(mod, files);
        check(Arrays.equals(out.get(ModPort.CUPS), p.cups()), "the cups table is written with the edits");
        for (String lang : new String[] {"EUde", "USen"}) {
            Msbt m = Msbt.read(Sarc.read(out.get("romfs/UI/" + lang + "/message.sarc")).get("Common.msbt").data);
            check(new String(m.get("12301"), StandardCharsets.UTF_16LE).equals("Extra Cup") && new String(m.get("12401"), StandardCharsets.UTF_16LE).equals("Wii " + modText.get("500143"))
                    && new String(m.get("12501"), StandardCharsets.UTF_16LE).equals(lang.equals("EUde") ? size(76) + "Wii Cow Hill" + size(100) : "Wii Cow Hill")
                    && m.get("12502") == null && new String(m.get("1301"), StandardCharsets.UTF_16LE).equals("Mushroom " + lang),
                    "new labels in " + lang + ", the game's own kept");
        }
        Sarc menu = Sarc.read(out.get("romfs/UI/cmn/menu.sarc"));
        check(Arrays.equals(menu.get("other.szs").data, new byte[] {8}), "the menu archive's other files stay");
        Sarc lay = Sarc.read(menu.get("mn_L_CupSlctBtn_00.szs").data);
        byte[] tex = Sarc.yaz0(lay.get("timg/__Combined.bntx").data);
        check(Bntx.find(tex, "T^h") > 0 && Bntx.find(tex, "U^s") > 0 && lookup(tex, "U^s") == 1, "the layout's textures have the new one");
        byte[] expect = bflan(List.of("ym_A^h", "ym_B^h", "U^s"), new float[][] {{0, 1}, {1, 0}, {25, 2}});
        ByteBuffer.wrap(expect).order(ByteOrder.LITTLE_ENDIAN).putShort(0x14 + 0x24 + 8, (short) 25);
        check(Arrays.equals(Sarc.yaz0(lay.get("anim/x.bflan").data), expect), "the cup icon frame 25 shows the new texture");
        check(Arrays.equals(lay.get("blyt/x.bflyt").data, new byte[] {7}), "the layout itself stays");
        checkSongs(mod, game);
    }

    static void write(File f, byte[] b) throws IOException {
        Files.createDirectories(f.getParentFile().toPath());
        Files.write(f.toPath(), b);
    }

    public static void main(String[] args) throws Exception {
        testMsbt();
        testBntx();
        testBflan();
        testBflyt(new File(args[0]));
        testMember(new File(args[0]));
        testRecipe(new File(args[0]));
        System.out.println("ok");
    }
}
