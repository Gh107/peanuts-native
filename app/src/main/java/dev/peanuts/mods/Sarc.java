package dev.peanuts.mods;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

/**
 * A SARC archive (Nintendo's flat file archive, little endian as on the Switch), read whole and written back with its files in the same order, each at
 * an offset at least as aligned as it was. A file may be Yaz0-compressed ({@link #yaz0}); it is written uncompressed, which Yaz0 readers take as well
 * (a Yaz0 stream of literal bytes only). Plain Java, for {@link ModPort}.
 */
public final class Sarc {
    public static final class Entry {
        public final int hash;
        public final String name;   // null: a file the archive keeps by its hash only
        public byte[] data;
        final int align;
        Entry(int hash, String name, byte[] data, int align) { this.hash = hash; this.name = name; this.data = data; this.align = align; }
    }

    public final List<Entry> files = new ArrayList<>();
    private int hashKey, dataAlign;

    /** The archive in b (itself Yaz0-compressed or not) */
    public static Sarc read(byte[] b) throws IOException {
        b = yaz0(b);
        ByteBuffer x = ByteBuffer.wrap(b).order(ByteOrder.LITTLE_ENDIAN);
        if (b.length < 0x20 || x.getInt(0) != 0x43524153 || (x.getShort(6) & 0xffff) != 0xFEFF) throw new IOException("not a little-endian SARC archive");
        int hdr = x.getShort(4) & 0xffff, dataOff = x.getInt(0xC);
        if (x.getInt(hdr) != 0x54414653) throw new IOException("SARC: no SFAT");
        int n = x.getShort(hdr + 6) & 0xffff;
        Sarc s = new Sarc();
        s.hashKey = x.getInt(hdr + 8);
        s.dataAlign = lowBit(dataOff);
        int nodes = hdr + 12, names = nodes + n * 16;
        if (x.getInt(names) != 0x544E4653) throw new IOException("SARC: no SFNT");
        int nameBase = names + 8;
        for (int i = 0; i < n; i++) {
            int at = nodes + i * 16, attr = x.getInt(at + 4), start = x.getInt(at + 8), end = x.getInt(at + 12);
            String name = null;
            if ((attr & 0x01000000) != 0) {
                int o = nameBase + (attr & 0xffff) * 4, e = o;
                while (b[e] != 0) e++;
                name = new String(b, o, e - o, StandardCharsets.UTF_8);
            }
            if (start < 0 || end < start || dataOff + end > b.length) throw new IOException("SARC: a file outside the archive");
            byte[] d = new byte[end - start];
            System.arraycopy(b, dataOff + start, d, 0, d.length);
            s.files.add(new Entry(x.getInt(at), name, d, Math.min(lowBit(start), 0x1000)));
        }
        return s;
    }

    public Entry get(String name) {
        for (Entry e : files) if (name.equals(e.name)) return e;
        return null;
    }

    public byte[] write() {
        ByteArrayOutputStream names = new ByteArrayOutputStream();
        int[] nameOff = new int[files.size()];
        for (int i = 0; i < files.size(); i++) {
            Entry e = files.get(i);
            if (e.name == null) continue;
            nameOff[i] = names.size() / 4;
            byte[] nb = e.name.getBytes(StandardCharsets.UTF_8);
            names.write(nb, 0, nb.length);
            do names.write(0); while (names.size() % 4 != 0);
        }
        int hdr = 0x14, nodes = hdr + 12, sfnt = nodes + files.size() * 16;
        int dataOff = align(sfnt + 8 + names.size(), Math.max(dataAlign, 4));
        int[] start = new int[files.size()];
        int pos = 0;
        for (int i = 0; i < files.size(); i++) { pos = align(pos, Math.max(files.get(i).align, 1)); start[i] = pos; pos += files.get(i).data.length; }
        ByteBuffer o = ByteBuffer.allocate(dataOff + pos).order(ByteOrder.LITTLE_ENDIAN);
        o.putInt(0, 0x43524153).putShort(4, (short) hdr).putShort(6, (short) 0xFEFF).putInt(8, dataOff + pos).putInt(0xC, dataOff).putShort(0x10, (short) 0x100);
        o.putInt(hdr, 0x54414653).putShort(hdr + 4, (short) 0xC).putShort(hdr + 6, (short) files.size()).putInt(hdr + 8, hashKey);
        for (int i = 0; i < files.size(); i++) {
            Entry e = files.get(i);
            int at = nodes + i * 16;
            o.putInt(at, e.hash).putInt(at + 4, e.name == null ? 0 : 0x01000000 | nameOff[i]).putInt(at + 8, start[i]).putInt(at + 12, start[i] + e.data.length);
        }
        o.putInt(sfnt, 0x544E4653).putShort(sfnt + 4, (short) 8);
        o.position(sfnt + 8);
        o.put(names.toByteArray());
        for (int i = 0; i < files.size(); i++) { o.position(dataOff + start[i]); o.put(files.get(i).data); }
        return o.array();
    }

    /** b decompressed when it is a Yaz0 stream, else b itself */
    public static byte[] yaz0(byte[] b) throws IOException {
        if (b.length < 16 || b[0] != 'Y' || b[1] != 'a' || b[2] != 'z' || b[3] != '0') return b;
        int size = ((b[4] & 0xff) << 24) | ((b[5] & 0xff) << 16) | ((b[6] & 0xff) << 8) | (b[7] & 0xff);
        if (size < 0 || size > (256 << 20)) throw new IOException("Yaz0: a stream of " + size + " bytes");   // a damaged header must not size the buffer
        byte[] out = new byte[size];
        int s = 16, d = 0;
        try {
            while (d < size) {
                int code = b[s++] & 0xff;
                for (int i = 0; i < 8 && d < size; i++, code <<= 1) {
                    if ((code & 0x80) != 0) { out[d++] = b[s++]; continue; }
                    int b1 = b[s++] & 0xff, b2 = b[s++] & 0xff, dist = ((b1 & 0xf) << 8 | b2) + 1, n = b1 >> 4;
                    n = n == 0 ? (b[s++] & 0xff) + 0x12 : n + 2;
                    for (int k = 0; k < n; k++, d++) out[d] = out[d - dist];
                }
            }
        } catch (ArrayIndexOutOfBoundsException e) { throw new IOException("a damaged Yaz0 stream"); }
        return out;
    }

    /** b as a Yaz0 stream of literal bytes only: valid for every Yaz0 reader, not smaller */
    public static byte[] yaz0Stored(byte[] b) {
        ByteArrayOutputStream o = new ByteArrayOutputStream(b.length + b.length / 8 + 24);
        o.write('Y'); o.write('a'); o.write('z'); o.write('0');
        o.write(b.length >>> 24); o.write(b.length >>> 16); o.write(b.length >>> 8); o.write(b.length);
        for (int i = 0; i < 8; i++) o.write(0);
        for (int i = 0; i < b.length; i += 8) { o.write(0xff); o.write(b, i, Math.min(8, b.length - i)); }
        return o.toByteArray();
    }

    private static int lowBit(int v) { return v == 0 ? 0x1000 : Integer.lowestOneBit(v); }
    private static int align(int v, int a) { return (v + a - 1) / a * a; }
}
