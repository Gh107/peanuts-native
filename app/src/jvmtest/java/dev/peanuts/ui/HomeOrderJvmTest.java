// PEANUTS: HomeOrder on the JVM (tests/test_home_more.py); prints "ok <n>" or exits 1 naming the first case that differs
package dev.peanuts.ui;

import java.util.Arrays;
import java.util.List;

/** New and the jump by letter */
public final class HomeOrderJvmTest {
    static int n;

    static void check(String what, Object got, Object want) {
        n++;
        if (!String.valueOf(got).equals(String.valueOf(want))) { System.out.println(what + ": got " + got + ", want " + want); System.exit(1); }
    }

    public static void main(String[] args) {
        // New: seen less than two weeks ago and never started
        long now = 100 * HomeOrder.DAY;
        check("new: added yesterday, never played", HomeOrder.isNew(now - HomeOrder.DAY, 0, now), true);
        check("not new once started", HomeOrder.isNew(now - HomeOrder.DAY, now - 1000, now), false);
        check("not new after two weeks", HomeOrder.isNew(now - 15 * HomeOrder.DAY, 0, now), false);
        check("not new when not known", HomeOrder.isNew(0, 0, now), false);
        check("not new from the future", HomeOrder.isNew(now + 1000, 0, now), false);

        // letters
        check("letter", HomeOrder.letter("Zelda"), "Z");
        check("lower case", HomeOrder.letter("animal crossing"), "A");
        check("an accent files under its letter", HomeOrder.letter("Élan"), "E");
        check("a digit: #", HomeOrder.letter("1-2-Switch"), "#");
        check("leading quote skipped", HomeOrder.letter("\"Ace\""), "A");
        check("no letter: #", HomeOrder.letter("???"), "#");
        check("null: #", HomeOrder.letter(null), "#");
        check("Pokémon under P", HomeOrder.letter("Pokémon Legends: Z-A"), "P");
        List<String> names = Arrays.asList("1-2-Switch", "Animal", "Astral", "Bayonetta", "Donkey", "Dave", "Zelda");
        check("R2 from # to A", HomeOrder.jump(names, 0, 1), 1);
        check("R2 from the second A to B", HomeOrder.jump(names, 2, 1), 3);
        check("R2 from D to Z", HomeOrder.jump(names, 4, 1), 6);
        check("R2 at the last letter: none", HomeOrder.jump(names, 6, 1), -1);
        check("L2 inside a group: its start", HomeOrder.jump(names, 5, -1), 4);
        check("L2 at a group's start: the group before's start", HomeOrder.jump(names, 4, -1), 3);
        check("L2 from B to the first A", HomeOrder.jump(names, 3, -1), 1);
        check("L2 at the first game: none", HomeOrder.jump(names, 0, -1), -1);
        check("out of range", HomeOrder.jump(names, 9, 1), -1);
        check("empty", HomeOrder.jump(Arrays.asList(), 0, 1), -1);
        check("the rail's letters", HomeOrder.letters(names), "{#=0, A=1, B=3, D=4, Z=6}");

        System.out.println("ok " + n);
    }
}
