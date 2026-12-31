package dev.peanuts.app;

import dev.peanuts.controllers.JoyCon;

import java.util.HashMap;
import java.util.Map;
import java.util.TreeMap;

/**
 * Which Joy-Cons are one player's pair (GameActivity's input devices; plain Java, so JoyConPairsJvmTest checks it). Android reports each half as a controller of
 * its own. Together, a left and a right one make a pair in the order they connect, and the pair plays as its left half's device; a half without its other one, and
 * each one when they are played one each, is a player's own, held sideways. Main thread only.
 */
final class JoyConPairs {
    private final Map<Integer, JoyCon> known = new TreeMap<>();
    private final Map<Integer, Integer> halves = new HashMap<>();   // each half of a pair to the other
    private final boolean together;

    JoyConPairs(boolean together) { this.together = together; }

    /** A Joy-Con connected; the one it makes a pair with, -1 for none */
    int connected(int id, JoyCon side) {
        if (known.put(id, side) != null || !together) return -1;
        for (Map.Entry<Integer, JoyCon> k : known.entrySet())
            if (k.getValue() != side && !halves.containsKey(k.getKey())) { halves.put(id, k.getKey()); halves.put(k.getKey(), id); return k.getKey(); }
        return -1;
    }

    /** A device is gone; the half it leaves alone, -1 for none: connected() then finds it another */
    int removed(int id) {
        known.remove(id);
        Integer half = halves.remove(id);
        if (half == null) return -1;
        halves.remove(half);
        known.remove(half);
        return half;
    }

    /** The other half of its pair, -1 for none */
    int half(int id) { return halves.getOrDefault(id, -1); }

    /** The device it plays as: its pair's left half, else itself */
    int plays(int id) { return known.get(id) == JoyCon.RIGHT ? halves.getOrDefault(id, id) : id; }
}
