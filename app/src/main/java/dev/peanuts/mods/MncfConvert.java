package dev.peanuts.mods;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

import io.github.davdxpx.mistel.mncf.CodeModule;
import io.github.davdxpx.mistel.mncf.ConvertException;
import io.github.davdxpx.mistel.mncf.Converter;
import io.github.davdxpx.mistel.mncf.Source;

/**
 * The check data of one cheat file (CheatSources: &lt;source&gt;/check/&lt;BID&gt;.mncf): the player's Atmosphère file of one build, as Mistel's converter
 * writes it with the game's own main of that build (Mistel's spec, section 15). Each patch then names the code the cheat was made for (expect) and finds its
 * place by the code around it (a pattern), so after a game update the place is found again and checked before the cheat writes (MncfBuild). The player's
 * file itself is never changed: the check data is Peanuts' own working data, never shown, exported or asked for. No Android classes: CheatLoaderJvmTest runs it.
 */
public final class MncfConvert {
    private MncfConvert() {}

    /**
     * The check data of an Atmosphère file of build bid (16 hex digits) with main, the game's own main of that build. ConvertException when the converter
     * cannot read the file (its code() "atmosphere" or "source"), IllegalArgumentException when main is of another build
     */
    public static String check(String titleId, String bid, String text, CodeModule main) throws ConvertException {
        String b = bid.toUpperCase(Locale.ROOT);
        if (main == null || !sameBuild(main, b)) throw new IllegalArgumentException("the main is not of build " + b);
        List<Source> sources = new ArrayList<>();
        sources.add(Source.builder(b, CheatSources.body(text)).module(main).build());   // lines that are not code, EdiZon's sections: Mistel's converter reads them
        return Converter.fromAtmosphere(sources, Converter.Options.forGame(titleId)).text();
    }

    /** Whether the main read from the pack is of this build (the pack names its build ID; a pack of another version has another main) */
    static boolean sameBuild(CodeModule main, String bid16) {
        String id = main.buildId();
        return id != null && id.toUpperCase(Locale.ROOT).startsWith(bid16.toUpperCase(Locale.ROOT));
    }
}
