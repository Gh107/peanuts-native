package dev.peanuts.app;

import static dev.peanuts.controllers.JoyCon.LEFT;
import static dev.peanuts.controllers.JoyCon.RIGHT;

/** Which Joy-Cons make a pair as they come and go */
public final class JoyConPairsJvmTest {
    public static void main(String[] args) {
        JoyConPairs p = new JoyConPairs(true);
        assert p.connected(5, RIGHT) == -1 && p.plays(5) == 5 : "alone, a player's own";
        assert p.connected(6, RIGHT) == -1 : "two of one side are no pair";
        assert p.connected(9, LEFT) == 5 && p.plays(5) == 9 && p.plays(9) == 9 && p.half(9) == 5 : "the pair plays as its left half";
        assert p.connected(5, RIGHT) == -1 && p.plays(5) == 9 : "told twice, it stays";
        assert p.connected(10, LEFT) == 6 && p.plays(6) == 10 : "a second pair";
        assert p.removed(9) == 5 && p.plays(5) == 5 && p.half(5) == -1 : "the half that stays plays alone";
        assert p.connected(5, RIGHT) == -1 && p.connected(11, LEFT) == 5 : "and takes the next one";
        assert p.connected(12, LEFT) == -1 && p.removed(11) == 5 && p.connected(5, RIGHT) == 12 : "or one that waited";
        assert p.removed(12) == 5 && p.connected(5, RIGHT) == -1 && p.connected(11, LEFT) == 5;
        assert p.removed(3) == -1 && p.plays(3) == 3 : "any other controller";
        p = new JoyConPairs(false);
        assert p.connected(5, RIGHT) == -1 && p.connected(11, LEFT) == -1 && p.plays(5) == 5 : "one each";
        System.out.println("ok");
    }
}
