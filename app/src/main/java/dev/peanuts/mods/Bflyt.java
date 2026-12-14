package dev.peanuts.mods;   // PEANUTS: a mod port's text pane in a game's layout

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/**
 * A layout (BFLYT, little endian as on the Switch), for {@link ModPort}: a text pane joins a layout as a copy of another layout's text pane and its
 * material, with its own name, place, font height and text, in white, drawn last under the root pane. A font the layout does not list yet joins its
 * font list. The layout's other sections are written back as they were; the game's code knows nothing of the pane, so the layout shows it as it is. Or a pane
 * takes its place and size from another layout ({@link #placePane}). Plain Java.
 */
final class Bflyt {
    private static final int TXT1 = 0x31747874, PAN1 = 0x316E6170, PAS1 = 0x31736170, PAE1 = 0x31656170, MAT1 = 0x3174616D, FNL1 = 0x316C6E66;
    private static final int NAME = 0x0C, NAME_LEN = 24, MAT_NAME_LEN = 28;

    private final byte[] file;
    private final List<int[]> sections = new ArrayList<>();   // {offset, magic, size}

    private Bflyt(byte[] file) { this.file = file; }

    static Bflyt read(byte[] b) throws IOException {
        ByteBuffer x = le(b);
        if (b.length < 0x14 || x.getInt(0) != 0x54594C46 || (x.getShort(4) & 0xffff) != 0xFEFF) throw new IOException("not a little-endian BFLYT file");
        Bflyt f = new Bflyt(b);
        int n = x.getShort(0x10) & 0xffff, p = x.getShort(6) & 0xffff;
        for (int s = 0; s < n; s++) {
            if (p + 8 > b.length || x.getInt(p + 4) < 8 || p + x.getInt(p + 4) > b.length) throw new IOException("BFLYT: a section outside the file");
            f.sections.add(new int[] {p, x.getInt(p), x.getInt(p + 4)});
            p += x.getInt(p + 4);
        }
        return f;
    }

    /**
     * The layout with a new text pane called name: a copy of source's text pane called from and of its material (which must use no texture), its right
     * (left: its left) bottom corner at x, y from the layout's centre, its font height h, white, showing text (left: room for 40 characters, as the host
     * fills it). null when this layout already has a pane or material of that name, has no root pane or font list, or source has no such text pane.
     */
    byte[] addText(Bflyt source, String from, String name, float x, float y, float h, String text, boolean left) throws IOException {
        if (name.getBytes(StandardCharsets.UTF_8).length >= NAME_LEN || pane(name) != null || material(name) >= 0) return null;
        int[] t = source.pane(from);
        if (t == null || t[1] != TXT1) return null;
        ByteBuffer s = le(source.file);
        int at = t[0], strBytes = s.getShort(at + 0x56) & 0xffff, mat = s.getShort(at + 0x58) & 0xffff, font = s.getShort(at + 0x5A) & 0xffff, textAt = s.getInt(at + 0x64);
        // the copy keeps every field before the text, so nothing may follow it (no text ID, no per-character data)
        if (textAt < 0x84 || s.getInt(at + 0x80) != 0 || textAt + ((strBytes + 3) & ~3) != t[2]) return null;
        byte[] material = source.materialEntry(mat);
        String fontName = source.fontName(font);
        int[] mat1 = section(MAT1), root = section(PAN1), fnl1 = section(FNL1);
        if (material == null || (le(material).getInt(MAT_NAME_LEN) & 3) != 0 || fontName == null || fnl1 == null) return null;   // texture maps: their indexes are source's
        if (mat1 == null || root == null) return null;
        int ourFont = fonts().indexOf(fontName);
        byte[] newFnl1 = ourFont < 0 ? withFont(fnl1, fontName) : null;
        if (ourFont < 0) ourFont = fonts().size();
        int rootEnd = end(root);
        if (rootEnd < 0) return null;

        // the material: a copy under the pane's name, at the end of the list
        Arrays.fill(material, 0, MAT_NAME_LEN, (byte) 0);
        byte[] nb = name.getBytes(StandardCharsets.UTF_8);
        System.arraycopy(nb, 0, material, 0, nb.length);
        ByteBuffer m = le(file);
        int count = m.getShort(mat1[0] + 8) & 0xffff;
        ByteArrayOutputStream mats = new ByteArrayOutputStream();
        mats.write(file, mat1[0], 8);
        put16(mats, count + 1); put16(mats, m.getShort(mat1[0] + 10));
        for (int i = 0; i < count; i++) put(mats, m.getInt(mat1[0] + 12 + 4 * i) + 4);
        put(mats, mat1[2] + 4);
        mats.write(file, mat1[0] + 12 + 4 * count, mat1[2] - 12 - 4 * count);
        mats.write(material, 0, material.length);
        byte[] newMat1 = mats.toByteArray();
        le(newMat1).putInt(4, newMat1.length);

        // the pane: source's text pane with its own name, place, size, font, material, colour and text
        byte[] u = (text + "\0").getBytes(StandardCharsets.UTF_16LE);
        byte[] pane = Arrays.copyOf(Arrays.copyOfRange(source.file, at, at + textAt), textAt + ((u.length + 3) & ~3));
        System.arraycopy(u, 0, pane, textAt, u.length);
        ByteBuffer q = le(pane);
        q.putInt(4, pane.length);
        Arrays.fill(pane, NAME, NAME + NAME_LEN, (byte) 0);
        System.arraycopy(nb, 0, pane, NAME, nb.length);
        pane[8] |= 1;                                   // visible
        pane[9] = (byte) ((left ? 1 : 2) | 2 << 2);     // origin: right (left), bottom (of the parent's centre)
        float w = q.getFloat(0x70) * h / q.getFloat(0x74);
        q.putFloat(0x2C, x).putFloat(0x30, y).putFloat(0x34, 0).putFloat(0x38, 0).putFloat(0x3C, 0).putFloat(0x40, 0).putFloat(0x44, 1).putFloat(0x48, 1);
        q.putFloat(0x4C, w * (left ? Math.max(text.length(), 40) : text.length())).putFloat(0x50, h * 1.25f);
        q.putShort(0x54, (short) Math.max(q.getShort(0x54) & 0xffff, u.length)).putShort(0x56, (short) u.length);
        q.putShort(0x58, (short) count).putShort(0x5A, (short) ourFont);
        pane[0x5C] = (byte) (left ? 1 : 2);             // text position: right (left), vertical centre
        pane[0x5D] = 0;                                 // alignment: as the position
        q.putInt(0x68, -1).putInt(0x6C, -1);            // white, top and bottom
        q.putFloat(0x70, w).putFloat(0x74, h);

        ByteArrayOutputStream o = new ByteArrayOutputStream();
        int first = sections.get(0)[0];
        o.write(file, 0, first);
        for (int[] sec : sections) {
            if (sec == mat1) { o.write(newMat1, 0, newMat1.length); continue; }
            if (sec == fnl1 && newFnl1 != null) { o.write(newFnl1, 0, newFnl1.length); continue; }
            if (sec[0] == rootEnd) o.write(pane, 0, pane.length);
            o.write(file, sec[0], sec[2]);
        }
        int[] last = sections.get(sections.size() - 1);
        o.write(file, last[0] + last[2], file.length - last[0] - last[2]);
        byte[] out = o.toByteArray();
        le(out).putInt(0xC, out.length).putShort(0x10, (short) (sections.size() + 1));
        return out;
    }

    /** The layout with its pane called name at the place, rotation, scale and size source's pane of that name has; null when either has none */
    byte[] placePane(Bflyt source, String name) {
        int[] to = pane(name), from = source.pane(name);
        if (to == null || from == null || to[2] < 0x54 || from[2] < 0x54) return null;
        byte[] out = file.clone();
        System.arraycopy(source.file, from[0] + 0x2C, out, to[0] + 0x2C, 0x28);   // translation, rotation (3 floats each), scale, size (2 each)
        return out;
    }

    /** The pane section called name: {offset, magic, size}; null: none */
    int[] pane(String name) {
        for (int[] s : sections) {
            if (s[1] == PAS1 || s[1] == PAE1 || s[2] < NAME + NAME_LEN || !isPane(s[1])) continue;
            if (cstr(file, s[0] + NAME, NAME_LEN).equals(name)) return s;
        }
        return null;
    }

    private static boolean isPane(int magic) {
        String m = new String(le(4).putInt(magic).array(), StandardCharsets.US_ASCII);
        return m.matches("pan1|pic1|txt1|wnd1|bnd1|prt1|scr1|ali1");
    }

    private int[] section(int magic) {
        for (int[] s : sections) if (s[1] == magic) return s;
        return null;
    }

    /** The offset of the pae1 that closes the children of pane (the section after it must be its pas1); -1: it has none */
    private int end(int[] pane) {
        int i = sections.indexOf(pane), depth = 0;
        if (i + 1 >= sections.size() || sections.get(i + 1)[1] != PAS1) return -1;
        for (int k = i + 1; k < sections.size(); k++) {
            int[] s = sections.get(k);
            if (s[1] == PAS1) depth++;
            else if (s[1] == PAE1 && --depth == 0) return s[0];
        }
        return -1;
    }

    private int material(String name) {
        int[] s = section(MAT1);
        if (s == null) return -1;
        ByteBuffer x = le(file);
        int count = x.getShort(s[0] + 8) & 0xffff;
        for (int i = 0; i < count; i++) if (cstr(file, s[0] + x.getInt(s[0] + 12 + 4 * i), MAT_NAME_LEN).equals(name)) return i;
        return -1;
    }

    /** A material's bytes (from its offset to the next one's, or to the section's end); null: no such material */
    private byte[] materialEntry(int index) {
        int[] s = section(MAT1);
        if (s == null) return null;
        ByteBuffer x = le(file);
        int count = x.getShort(s[0] + 8) & 0xffff;
        if (index >= count) return null;
        int from = x.getInt(s[0] + 12 + 4 * index), to = index + 1 < count ? x.getInt(s[0] + 12 + 4 * (index + 1)) : s[2];
        return from < 12 + 4 * count || to <= from || to > s[2] ? null : Arrays.copyOfRange(file, s[0] + from, s[0] + to);
    }

    private List<String> fonts() {
        List<String> out = new ArrayList<>();
        int[] s = section(FNL1);
        if (s == null) return out;
        ByteBuffer x = le(file);
        int count = x.getShort(s[0] + 8) & 0xffff;
        for (int i = 0; i < count; i++) out.add(cstr(file, s[0] + 12 + x.getInt(s[0] + 12 + 4 * i), s[2]));
        return out;
    }

    /** The font list with one more font at its end (its offsets count from the offset table) */
    private byte[] withFont(int[] s, String font) {
        ByteBuffer x = le(file);
        int count = x.getShort(s[0] + 8) & 0xffff;
        ByteArrayOutputStream o = new ByteArrayOutputStream(), names = new ByteArrayOutputStream();
        o.write(file, s[0], 8);
        put16(o, count + 1); put16(o, x.getShort(s[0] + 10));
        List<String> all = fonts();
        all.add(font);
        for (String f : all) {
            put(o, 4 * (count + 1) + names.size());
            byte[] b = f.getBytes(StandardCharsets.UTF_8);
            names.write(b, 0, b.length);
            names.write(0);
        }
        o.write(names.toByteArray(), 0, names.size());
        while (o.size() % 4 != 0) o.write(0);
        byte[] out = o.toByteArray();
        le(out).putInt(4, out.length);
        return out;
    }

    private String fontName(int index) {
        List<String> f = fonts();
        return index < f.size() ? f.get(index) : null;
    }

    private static String cstr(byte[] b, int o, int max) {
        int e = o;
        while (e < b.length && e < o + max && b[e] != 0) e++;
        return new String(b, o, e - o, StandardCharsets.UTF_8);
    }

    private static void put(ByteArrayOutputStream o, int v) { o.write(v); o.write(v >>> 8); o.write(v >>> 16); o.write(v >>> 24); }
    private static void put16(ByteArrayOutputStream o, int v) { o.write(v); o.write(v >>> 8); }
    private static ByteBuffer le(byte[] b) { return ByteBuffer.wrap(b).order(ByteOrder.LITTLE_ENDIAN); }
    private static ByteBuffer le(int n) { return ByteBuffer.allocate(n).order(ByteOrder.LITTLE_ENDIAN); }
}
