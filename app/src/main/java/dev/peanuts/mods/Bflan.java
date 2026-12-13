package dev.peanuts.mods;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/**
 * A layout animation (BFLAN, little endian as on the Switch), for {@link ModPort}: a texture pattern curve (FLTP) of a pane gets a key that shows a
 * texture at a frame, the way a layout picks a picture by frame (a cup's icon is the frame of its cup). The texture joins the animation's list when it
 * is not there yet, the curve keeps its keys in frame order, and the animation is made long enough for the frame. Or a pane moves as it does in another
 * layout's animation ({@link #movePane}). Every other part of the file is written back as it was. Plain Java.
 */
final class Bflan {
    private static final int STEP_KEY = 8;   // a stepped key: f32 frame, u16 value, u16 padding

    private final byte[] file;
    private final int pai;                   // the pai1 section's offset
    private int frames, flags;
    private final List<String> textures = new ArrayList<>();
    private final List<Entry> entries = new ArrayList<>();

    private static final class Entry { byte[] head; final List<Tag> tags = new ArrayList<>(); }       // head: name[28], tag count, type, padding
    private static final class Tag { byte[] head; final List<byte[][]> targets = new ArrayList<>(); }  // head: magic, count, padding; target: {head, keys}

    private Bflan(byte[] file, int pai) { this.file = file; this.pai = pai; }

    static Bflan read(byte[] b) throws IOException {
        ByteBuffer x = le(b);
        if (b.length < 0x14 || x.getInt(0) != 0x4E414C46 || (x.getShort(4) & 0xffff) != 0xFEFF) throw new IOException("not a little-endian BFLAN file");
        int n = x.getShort(0x10) & 0xffff, p = x.getShort(6) & 0xffff;
        for (int s = 0; s < n; s++, p += x.getInt(p + 4)) {
            if (p + 8 > b.length || x.getInt(p + 4) < 8) throw new IOException("BFLAN: a section outside the file");
            if (x.getInt(p) != 0x31696170) continue;   // pai1
            Bflan f = new Bflan(b, p);
            f.frames = x.getShort(p + 8) & 0xffff;
            f.flags = x.getShort(p + 10) & 0xffff;
            int tex = x.getShort(p + 12) & 0xffff, ent = x.getShort(p + 14) & 0xffff, entOff = x.getInt(p + 16);
            for (int i = 0; i < tex; i++) f.textures.add(cstr(b, p + 0x14 + x.getInt(p + 0x14 + 4 * i)));
            for (int i = 0; i < ent; i++) {
                int e = p + x.getInt(p + entOff + 4 * i);
                Entry en = new Entry();
                en.head = Arrays.copyOfRange(b, e, e + 32);
                for (int t = 0; t < (b[e + 28] & 0xff); t++) {
                    int g = e + x.getInt(e + 32 + 4 * t);
                    Tag tag = new Tag();
                    tag.head = Arrays.copyOfRange(b, g, g + 8);
                    for (int k = 0; k < (b[g + 4] & 0xff); k++) {
                        int c = g + x.getInt(g + 8 + 4 * k), keys = x.getShort(c + 4) & 0xffff, size = keys * (b[c + 2] == 1 ? STEP_KEY : 12);
                        tag.targets.add(new byte[][] {Arrays.copyOfRange(b, c, c + 12), Arrays.copyOfRange(b, c + x.getInt(c + 8), c + x.getInt(c + 8) + size)});
                    }
                    en.tags.add(tag);
                }
                f.entries.add(en);
            }
            return f;
        }
        throw new IOException("BFLAN: no pai1 section");
    }

    /** The pane's stepped texture pattern curves show texture at frame (a key added, or the key at that frame changed); false when it has none */
    boolean patternKey(String pane, int frame, String texture) {
        boolean any = false;
        for (Entry en : entries) {
            if (!cstr(Arrays.copyOf(en.head, 28), 0).equals(pane)) continue;   // the name field is 28 bytes, not always 0-terminated
            for (Tag tag : en.tags) {
                if (!new String(tag.head, 0, 4, StandardCharsets.US_ASCII).equals("FLTP")) continue;
                for (byte[][] t : tag.targets) {
                    if (t[0][2] != 1) continue;   // only stepped curves pick a texture by frame
                    int index = textures.indexOf(texture);
                    if (index < 0) { index = textures.size(); textures.add(texture); }
                    ByteBuffer k = le(t[1]);
                    int n = t[1].length / STEP_KEY, at = 0;
                    while (at < n && k.getFloat(at * STEP_KEY) < frame) at++;
                    byte[] key = ByteBuffer.allocate(STEP_KEY).order(ByteOrder.LITTLE_ENDIAN).putFloat(frame).putShort((short) index).array();
                    boolean same = at < n && k.getFloat(at * STEP_KEY) == frame;
                    byte[] keys = new byte[(same ? n : n + 1) * STEP_KEY];
                    System.arraycopy(t[1], 0, keys, 0, at * STEP_KEY);
                    System.arraycopy(key, 0, keys, at * STEP_KEY, STEP_KEY);
                    int rest = (same ? at + 1 : at) * STEP_KEY;
                    System.arraycopy(t[1], rest, keys, (at + 1) * STEP_KEY, t[1].length - rest);
                    t[1] = keys;
                    le(t[0]).putShort(4, (short) (keys.length / STEP_KEY));
                    frames = Math.max(frames, frame);
                    any = true;
                }
            }
        }
        return any;
    }

    /** The pane's own curves (place, size, visibility, colour; none that picks a texture) are source's of that pane; false when either animation has none */
    boolean movePane(Bflan source, String pane) {
        boolean any = false;
        for (Entry from : source.entries)
            for (Entry to : entries) {
                if (from.head[29] != 0 || to.head[29] != 0 || !cstr(Arrays.copyOf(from.head, 28), 0).equals(pane) || !cstr(Arrays.copyOf(to.head, 28), 0).equals(pane)) continue;   // 0: a pane's
                boolean texture = false;
                for (Tag t : from.tags) texture |= new String(t.head, 0, 4, StandardCharsets.US_ASCII).equals("FLTP");
                if (texture) continue;
                to.head = from.head.clone();
                to.tags.clear();
                to.tags.addAll(from.tags);
                any = true;
            }
        return any;
    }

    byte[] write() {
        ByteArrayOutputStream s = new ByteArrayOutputStream();
        int namesAt = 0x14 + 4 * textures.size();
        ByteArrayOutputStream names = new ByteArrayOutputStream();
        int[] nameOff = new int[textures.size()];
        for (int i = 0; i < textures.size(); i++) {
            nameOff[i] = namesAt - 0x14 + names.size();
            byte[] nb = textures.get(i).getBytes(StandardCharsets.UTF_8);
            names.write(nb, 0, nb.length);
            names.write(0);
        }
        while ((namesAt + names.size()) % 4 != 0) names.write(0);
        int entOff = namesAt + names.size();
        ByteArrayOutputStream body = new ByteArrayOutputStream();
        int[] at = new int[entries.size()];
        for (int i = 0; i < entries.size(); i++) {
            Entry en = entries.get(i);
            at[i] = entOff + 4 * entries.size() + body.size();
            ByteArrayOutputStream e = new ByteArrayOutputStream();
            int tagsAt = 32 + 4 * en.tags.size();
            ByteArrayOutputStream tags = new ByteArrayOutputStream();
            int[] tagOff = new int[en.tags.size()];
            for (int t = 0; t < en.tags.size(); t++) {
                Tag tag = en.tags.get(t);
                tagOff[t] = tagsAt + tags.size();
                ByteArrayOutputStream g = new ByteArrayOutputStream();
                int targetsAt = 8 + 4 * tag.targets.size();
                ByteArrayOutputStream targets = new ByteArrayOutputStream();
                for (byte[][] c : tag.targets) { put(g, targetsAt + targets.size()); targets.write(c[0], 0, 12); targets.write(c[1], 0, c[1].length); }
                tags.write(tag.head, 0, 8);
                tags.write(g.toByteArray(), 0, g.size());
                tags.write(targets.toByteArray(), 0, targets.size());
            }
            e.write(en.head, 0, 32);
            for (int o : tagOff) put(e, o);
            e.write(tags.toByteArray(), 0, tags.size());
            body.write(e.toByteArray(), 0, e.size());
        }
        ByteBuffer h = ByteBuffer.allocate(0x14).order(ByteOrder.LITTLE_ENDIAN);
        h.putInt(0x31696170).putInt(entOff + 4 * entries.size() + body.size()).putShort((short) frames).putShort((short) flags)
                .putShort((short) textures.size()).putShort((short) entries.size()).putInt(entOff);
        s.write(h.array(), 0, 0x14);
        for (int o : nameOff) put(s, o);
        s.write(names.toByteArray(), 0, names.size());
        for (int a : at) put(s, a);
        s.write(body.toByteArray(), 0, body.size());
        byte[] section = s.toByteArray();
        int old = le(file).getInt(pai + 4);
        byte[] out = new byte[file.length - old + section.length];
        System.arraycopy(file, 0, out, 0, pai);
        System.arraycopy(section, 0, out, pai, section.length);
        System.arraycopy(file, pai + old, out, pai + section.length, file.length - pai - old);
        le(out).putInt(0xC, out.length);
        return out;
    }

    private static void put(ByteArrayOutputStream o, int v) { o.write(v); o.write(v >>> 8); o.write(v >>> 16); o.write(v >>> 24); }

    private static String cstr(byte[] b, int o) {
        int e = o;
        while (e < b.length && b[e] != 0) e++;
        return new String(b, o, e - o, StandardCharsets.UTF_8);
    }

    private static ByteBuffer le(byte[] b) { return ByteBuffer.wrap(b).order(ByteOrder.LITTLE_ENDIAN); }
}
