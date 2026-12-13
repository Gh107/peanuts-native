package dev.peanuts.mods;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

/**
 * A BNTX texture file (the Switch's texture container), for {@link ModPort}: one of its textures takes another file's texture of the same width,
 * height and layout, format and all, in its own place (nothing moves in the file: the new image must fit in the space the old one had), or the file gets
 * another file's texture as a new one ({@link #addTexture}: the file is laid out anew, the way the game's own files are). Plain Java.
 */
public final class Bntx {
    private Bntx() {}

    // BRTI fields (the texture's description): dim, tile mode, mip count, format, width, height, depth, array length, block height, image size, alignment, channels
    // after the description: the texture and view objects' space (0xA0, 0x1A0), then the mip pointers
    private static final int USER_DATA = 0x78, TEXTURE = 0x80, VIEW = 0x88, USER_DIC = 0x98, MIP_ARRAY = 0x2A0;
    private static final int DIM = 0x11, TILE = 0x12, MIPS = 0x16, FORMAT = 0x1C, WIDTH = 0x24, HEIGHT = 0x28, DEPTH = 0x2C, ARRAY = 0x30, BLOCK_HEIGHT = 0x34,
            SIZE = 0x50, ALIGN = 0x54, CHANNELS = 0x58, NAME = 0x60, MIP_OFFSETS = 0x70;

    /**
     * target's texture name takes source's texture sourceName: its format, block height, size, alignment, channels and image, in target's own image space.
     * false, and target unchanged, when either has no such texture or they differ in width, height, depth, layers, mips or tile mode, or the image does
     * not fit
     */
    public static boolean copyTexture(byte[] target, String name, byte[] source, String sourceName) {
        int t = find(target, name), s = find(source, sourceName);
        if (t < 0 || s < 0) return false;
        ByteBuffer tb = le(target), sb = le(source);
        if (target[t + DIM] != source[s + DIM] || tb.getShort(t + TILE) != sb.getShort(s + TILE) || tb.getShort(t + MIPS) != 1 || sb.getShort(s + MIPS) != 1) return false;
        for (int f : new int[] {WIDTH, HEIGHT, DEPTH, ARRAY}) if (tb.getInt(t + f) != sb.getInt(s + f)) return false;
        long tData = tb.getLong((int) tb.getLong(t + MIP_OFFSETS)), sData = sb.getLong((int) sb.getLong(s + MIP_OFFSETS));
        int size = sb.getInt(s + SIZE), align = sb.getInt(s + ALIGN);
        if (size <= 0 || size > tb.getInt(t + SIZE) || sData + size > source.length || align <= 0 || tData % align != 0) return false;
        System.arraycopy(source, (int) sData, target, (int) tData, size);
        for (int f : new int[] {FORMAT, BLOCK_HEIGHT, SIZE, ALIGN, CHANNELS}) tb.putInt(t + f, sb.getInt(s + f));
        return true;
    }

    /**
     * target with a new texture called name: a copy of source's texture sourceName (its description and image). The file is laid out anew in the order
     * the game's own files have (string table with the new name last, name dictionary, one BRTI block per texture, image data, relocation table), so a
     * file written without a new texture ({@link #write} with name null) comes out byte for byte. null when target already has name, source has no
     * texture sourceName, or target is not laid out that way (user data, another block order).
     */
    public static byte[] addTexture(byte[] target, String name, byte[] source, String sourceName) {
        int s = find(source, sourceName);
        if (s < 0 || find(target, name) >= 0) return null;
        ByteBuffer sb = le(source);
        long from = sb.getLong((int) sb.getLong(s + MIP_OFFSETS)), size = sb.getInt(s + SIZE);
        if (from < 0 || size <= 0 || from + size > source.length) return null;
        return write(target, name, source, s, java.util.Arrays.copyOfRange(source, (int) from, (int) (from + size)));
    }

    /**
     * target with source's texture sourceName, of any size, in the place of its texture name; null when either has no such texture or target is not laid out
     * as {@link #addTexture} expects. The old texture stays in the file under a name nothing asks for
     */
    public static byte[] replaceTexture(byte[] target, String name, byte[] source, String sourceName) {
        int t = find(target, name);
        if (t < 0 || name.isEmpty()) return null;
        byte[] renamed = target.clone();
        renamed[(int) le(target).getLong(t + NAME) + 2] = '-';
        return addTexture(renamed, name, source, sourceName);
    }

    /** target laid out anew, with source's BRTI at s (image img) added as name when name is not null; null when target is not laid out as expected */
    static byte[] write(byte[] target, String name, byte[] source, int s, byte[] img) {
        if (target.length < 0x198 || target[0] != 'B' || target[1] != 'N' || target[2] != 'T' || target[3] != 'X') return null;
        ByteBuffer t = le(target);
        int n = t.getInt(0x24), infos = (int) t.getLong(0x28), brtd = (int) t.getLong(0x30), str = t.getShort(0x16) & 0xffff, rlt = t.getInt(0x18);
        int fileAlign = 1 << target[0xE];
        if (infos != 0x198 || n < 0 || str + 0x18 > target.length || t.getInt(str) != 0x5254535F || brtd < 0 || brtd + 0x10 > rlt || rlt > target.length
                || t.getInt(brtd) != 0x44545242) return null;
        // the strings in the file's order, each texture's name and the file name as an index into them
        List<Integer> at = new ArrayList<>();
        List<byte[]> strings = new ArrayList<>();
        int p = str + 0x18;
        for (int i = 0, count = t.getInt(str + 0x10); i < count; i++) {
            if (p + 2 > brtd) return null;
            int len = t.getShort(p) & 0xffff;
            at.add(p);
            strings.add(java.util.Arrays.copyOfRange(target, p + 2, p + 2 + len));
            p = (p + 3 + len + 1) & ~1;
        }
        int total = name == null ? n : n + 1;
        int[] nameOf = new int[total], brti = new int[n];
        long dataStart = brtd + 0x10, dataEnd = dataStart;
        for (int i = 0; i < n; i++) {
            int b = brti[i] = (int) t.getLong(infos + 8 * i);
            if (b < 0 || b + MIP_ARRAY + 8 > brtd || t.getInt(b) != 0x49545242) return null;
            int mips = t.getShort(b + MIPS) & 0xffff;
            nameOf[i] = at.indexOf((int) t.getLong(b + NAME));
            if (nameOf[i] < 0 || t.getLong(b + USER_DATA) != 0 || t.getLong(b + USER_DIC) != 0 || t.getLong(b + TEXTURE) != b + 0xA0 || t.getLong(b + VIEW) != b + 0x1A0
                    || t.getLong(b + MIP_OFFSETS) != b + MIP_ARRAY || t.getInt(b + 8) != (i + 1 < n ? MIP_ARRAY + 8 * mips : brtd - b)) return null;
            dataEnd = Math.max(dataEnd, t.getLong(b + MIP_ARRAY) + t.getInt(b + SIZE));
        }
        int fileName = at.indexOf(t.getInt(0x10) - 2);
        if (fileName < 0 || dataEnd > rlt) return null;
        if (name != null) { nameOf[n] = strings.size(); strings.add(name.getBytes(StandardCharsets.UTF_8)); }
        int sourceMips = name == null ? 0 : le(source).getShort(s + MIPS) & 0xffff, sourceAlign = name == null ? 1 : le(source).getInt(s + ALIGN);
        if (sourceAlign <= 0 || sourceAlign > 0x10000) return null;

        ByteBuffer o = ByteBuffer.allocate(target.length + (name == null ? 0 : img.length + sourceAlign + 2 * fileAlign + 8 * sourceMips + 0x400 + 2 * name.length()))
                .order(ByteOrder.LITTLE_ENDIAN);
        o.put(target, 0, infos);
        List<Integer> main = new ArrayList<>(), data = new ArrayList<>();   // the pointers to relocate: into the descriptions, into the image data
        // string table, then the name dictionary, in one block
        int newStr = align(infos + 8 * total, 8);
        o.position(newStr + 0x10);
        o.putInt(strings.size()).putInt(0);
        int[] strAt = new int[strings.size()];
        for (int i = 0; i < strings.size(); i++) {
            strAt[i] = o.position();
            o.putShort((short) strings.get(i).length).put(strings.get(i)).put((byte) 0);
            if ((o.position() & 1) != 0) o.put((byte) 0);
        }
        int dic = align(o.position(), 8);
        o.position(dic);
        o.putInt(0x4349445F).putInt(total);
        int[][] nodes = dictionary(strings, nameOf);
        for (int i = 0; i <= total; i++) {
            o.putInt(nodes[i][0]).putShort((short) nodes[i][1]).putShort((short) nodes[i][2]).putLong(i == 0 ? newStr + 0x14 : strAt[nameOf[i - 1]]);
            main.add(dic + 16 + 16 * i);
        }
        int blocks = o.position();
        o.putInt(newStr, 0x5254535F).putInt(newStr + 4, blocks - newStr).putInt(newStr + 8, blocks - newStr).putInt(newStr + 12, 0);
        // one BRTI block per texture, the new one last
        int[] block = new int[total];
        int q = blocks;
        for (int i = 0; i < total; i++) {
            byte[] from = i < n ? target : source;
            int b = i < n ? brti[i] : s, mips = le(from).getShort(b + MIPS) & 0xffff;
            block[i] = q;
            o.position(q);
            o.put(from, b, MIP_ARRAY);
            o.putInt(q + 4, MIP_ARRAY + 8 * mips).putInt(q + 8, MIP_ARRAY + 8 * mips);
            o.putLong(q + NAME, strAt[nameOf[i]]).putLong(q + NAME + 8, 0x20).putLong(q + MIP_OFFSETS, q + MIP_ARRAY).putLong(q + USER_DATA, 0)
                    .putLong(q + TEXTURE, q + 0xA0).putLong(q + VIEW, q + 0x1A0).putLong(q + USER_DIC, 0);
            for (int f : new int[] {NAME, NAME + 8, MIP_OFFSETS, TEXTURE, VIEW}) main.add(q + f);
            for (int m = 0; m < mips; m++) data.add(q + MIP_ARRAY + 8 * m);
            q += MIP_ARRAY + 8 * mips;
        }
        int mainEnd = q, newBrtd = align(mainEnd + 0x10, fileAlign) - 0x10;
        o.putInt(block[total - 1] + 4, newBrtd - block[total - 1]).putInt(block[total - 1] + 8, newBrtd - block[total - 1]);   // the last block reaches the data
        // image data: the file's own, moved as a whole, then the new image
        long shift = newBrtd - brtd;
        o.position(newBrtd + 0x10);
        o.put(target, (int) dataStart, (int) (dataEnd - dataStart));
        for (int i = 0; i < n; i++)
            for (int m = 0, mips = t.getShort(brti[i] + MIPS) & 0xffff; m < mips; m++) o.putLong(block[i] + MIP_ARRAY + 8 * m, t.getLong(brti[i] + MIP_ARRAY + 8 * m) + shift);
        if (name != null) {
            ByteBuffer sb = le(source);
            int first = align(o.position(), sourceAlign);
            for (int m = 0; m < sourceMips; m++) o.putLong(block[n] + MIP_ARRAY + 8 * m, first + sb.getLong(s + MIP_ARRAY + 8 * m) - sb.getLong(s + MIP_ARRAY));
            o.position(first);
            o.put(img);
        }
        int newRlt = align(o.position(), fileAlign);
        o.putInt(newBrtd, 0x44545242).putInt(newBrtd + 4, 0).putInt(newBrtd + 8, newRlt - newBrtd).putInt(newBrtd + 12, 0);
        // the header: counts, pointers, file name, texture list
        o.putInt(0x10, strAt[fileName] + 2).putShort(0x16, (short) newStr).putInt(0x24, total).putLong(0x30, newBrtd).putLong(0x38, dic);
        for (int i = 0; i < total; i++) { o.putLong(infos + 8 * i, block[i]); main.add(infos + 8 * i); }
        main.add(0x28); main.add(0x38); main.add(0x40);
        data.add(0x30);
        // relocation table: a section for the pointers into the descriptions, one for those into the image data
        List<int[]> entries = new ArrayList<>();
        relocations(main, entries);
        int mainEntries = entries.size();
        relocations(data, entries);
        o.position(newRlt);
        o.putInt(0x544C525F).putInt(newRlt).putInt(2).putInt(0);
        o.putLong(0).putInt(0).putInt(mainEnd).putInt(0).putInt(mainEntries);
        o.putLong(0).putInt(newBrtd).putInt(newRlt - newBrtd).putInt(mainEntries).putInt(entries.size() - mainEntries);
        for (int[] e : entries) o.putInt(e[0]).putShort((short) e[1]).put((byte) e[2]).put((byte) e[3]);
        int end = o.position();
        o.putInt(0x18, newRlt).putInt(0x1C, end);
        return java.util.Arrays.copyOf(o.array(), end);
    }

    /** The name dictionary, a Patricia tree on the names' bits counted from their last byte: {bit, left, right} per node, the root first */
    private static int[][] dictionary(List<byte[]> strings, int[] nameOf) {
        int n = nameOf.length;
        int[][] node = new int[n + 1][];
        byte[][] key = new byte[n + 1][];
        node[0] = new int[] {-1, 0, 0};
        key[0] = new byte[0];
        for (int i = 1; i <= n; i++) {
            byte[] k = key[i] = strings.get(nameOf[i - 1]);
            int parent = 0, child = node[0][1];
            while (node[parent][0] < node[child][0]) { parent = child; child = bit(k, node[child][0]) ? node[child][2] : node[child][1]; }
            int b = 0;
            while (b < 8 * Math.max(k.length, key[child].length) && bit(k, b) == bit(key[child], b)) b++;
            parent = 0;
            child = node[0][1];
            while (node[parent][0] < node[child][0] && node[child][0] < b) { parent = child; child = bit(k, node[child][0]) ? node[child][2] : node[child][1]; }
            node[i] = bit(k, b) ? new int[] {b, child, i} : new int[] {b, i, child};
            if (parent == 0 || !bit(k, node[parent][0])) node[parent][1] = i; else node[parent][2] = i;
        }
        return node;
    }

    private static boolean bit(byte[] k, int b) { return b >> 3 < k.length && ((k[k.length - 1 - (b >> 3)] >> (b & 7)) & 1) != 0; }

    /** Relocation entries {position, structures, pointers each, words between} for these pointer positions: a run of adjacent pointers, joined by the
     *  next runs of its length at one distance */
    private static void relocations(List<Integer> pointers, List<int[]> out) {
        java.util.Collections.sort(pointers);
        List<int[]> runs = new ArrayList<>();
        for (int v : pointers) {
            int[] last = runs.isEmpty() ? null : runs.get(runs.size() - 1);
            if (last != null && last[0] + 8 * last[1] == v && last[1] < 255) last[1]++; else runs.add(new int[] {v, 1});
        }
        boolean[] done = new boolean[runs.size()];
        for (int i = 0; i < runs.size(); i++) {
            if (done[i]) continue;
            int[] r = runs.get(i);
            int count = 1, pad = 0, j = i + 1;
            while (j < runs.size() && (done[j] || runs.get(j)[1] != r[1])) j++;
            if (j < runs.size() && (runs.get(j)[0] - r[0]) / 8 - r[1] <= 255) {
                int stride = runs.get(j)[0] - r[0];
                pad = stride / 8 - r[1];
                for (int k = j; k < runs.size() && count < 0xffff; k++)
                    if (!done[k] && runs.get(k)[0] == r[0] + count * stride && runs.get(k)[1] == r[1]) { done[k] = true; count++; }
            }
            out.add(new int[] {r[0], count, r[1], pad});
        }
    }

    private static int align(int v, int a) { return (v + a - 1) / a * a; }

    /** The offset of the BRTI of the texture called name, -1 when the file has none (or is not a BNTX file) */
    static int find(byte[] b, String name) {
        if (b.length < 0x40 || b[0] != 'B' || b[1] != 'N' || b[2] != 'T' || b[3] != 'X') return -1;
        ByteBuffer x = le(b);
        int count = x.getInt(0x24);
        long infos = x.getLong(0x28);
        for (int i = 0; i < count; i++) {
            int p = (int) x.getLong((int) infos + i * 8);
            if (p < 0 || p + 0x80 > b.length || b[p] != 'B' || b[p + 1] != 'R' || b[p + 2] != 'T' || b[p + 3] != 'I') return -1;
            int at = (int) x.getLong(p + NAME), n = x.getShort(at) & 0xffff;
            if (new String(b, at + 2, n, StandardCharsets.UTF_8).equals(name)) return p;
        }
        return -1;
    }

    private static ByteBuffer le(byte[] b) { return ByteBuffer.wrap(b).order(ByteOrder.LITTLE_ENDIAN); }
}
