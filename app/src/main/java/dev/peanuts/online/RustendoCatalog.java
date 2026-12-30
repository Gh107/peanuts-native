package dev.peanuts.online;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.math.BigInteger;
import java.nio.charset.StandardCharsets;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.security.GeneralSecurityException;
import java.security.KeyFactory;
import java.security.Signature;
import java.security.interfaces.RSAPublicKey;
import java.security.spec.RSAPublicKeySpec;
import java.util.ArrayList;
import java.util.Base64;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;

/**
 * Clean-room RS256 JWS verifier and disk cache for Rustendo's signed game catalog ({@code GET /api/catalog/games})
 * using public keys from {@code GET /.well-known/jwks.json}.
 *
 * <p>Always verifies the compact JWS header ({@code alg == "RS256"}) and signature before parsing the payload, and
 * reads games strictly from the verified JWS payload (never from the unsigned outer JSON envelope). Plain Java so JVM
 * tests verify signature checking, tampering, wrong {@code typ}, expiry, and anti-rollback with real 2048-bit RSA keys.
 */
final class RustendoCatalog {
    private RustendoCatalog() {}

    static final String CATALOG_PATH = "/api/catalog/games";
    static final String JWKS_PATH = "/.well-known/jwks.json";
    static final String CATALOG_FILE = "catalog.json";
    static final String JWKS_FILE = "jwks.json";
    static final long REFRESH_MS = 6 * 3600_000L;
    private static final int MAX_GAMES = 2000;
    private static final int MAX_VERSIONS = 32;
    private static final int MIN_RSA_BITS = 2048;

    /** One game entry from the verified catalog payload. */
    static final class Entry {
        final String titleId;
        final String name;
        final String status;
        final OnlineStatus.Game game;

        Entry(String titleId, String name, String status, OnlineStatus.Game game) {
            this.titleId = titleId;
            this.name = name;
            this.status = status;
            this.game = game;
        }
    }

    /** Verified catalog snapshot with timestamps in epoch milliseconds. */
    static final class Catalog {
        final Map<String, Entry> entries;
        final long generatedAt;
        final long expires;
        final long fetched;

        Catalog(Map<String, Entry> entries, long generatedAt, long expires, long fetched) {
            this.entries = Collections.unmodifiableMap(new LinkedHashMap<>(entries));
            this.generatedAt = generatedAt;
            this.expires = expires;
            this.fetched = fetched;
        }

        boolean fresh(long now) { return expires > now; }
        boolean due(long now) { return expires - now < 3600_000L || now - fetched > REFRESH_MS; }

        OnlineStatus.Game game(String titleId) {
            if (titleId == null) return null;
            Entry e = entries.get(titleId.toUpperCase(Locale.ROOT));
            return e == null ? null : e.game;
        }

        int supportedCount() {
            int count = 0;
            for (Entry e : entries.values()) if (e.game.enabled) count++;
            return count;
        }

        Set<String> supportedTitleIds() {
            Set<String> out = new LinkedHashSet<>();
            for (Entry e : entries.values()) if (e.game.enabled) out.add(e.titleId);
            return out;
        }
    }

    /** Parses an RFC 7517 JWKS object into RSA public keys (minimum 2048-bit modulus). */
    static Map<String, RSAPublicKey> parseJwks(Map<String, Object> json) {
        Map<String, RSAPublicKey> out = new LinkedHashMap<>();
        if (json == null) return out;
        for (Object item : NextendoJson.list(json, "keys")) {
            Map<String, Object> k = NextendoJson.asObj(item);
            if (k == null || !"RSA".equals(NextendoJson.str(k, "kty", 16))) continue;
            String use = NextendoJson.str(k, "use", 16);
            if (use != null && !use.isEmpty() && !"sig".equals(use)) continue;
            String kid = NextendoJson.str(k, "kid", 128);
            byte[] nBytes = b64Url(NextendoJson.str(k, "n", 4096));
            byte[] eBytes = b64Url(NextendoJson.str(k, "e", 64));
            if (nBytes == null || eBytes == null) continue;
            BigInteger n = new BigInteger(1, nBytes);
            BigInteger e = new BigInteger(1, eBytes);
            if (n.bitLength() < MIN_RSA_BITS || e.compareTo(BigInteger.valueOf(3)) < 0 || !e.testBit(0)) continue;
            try {
                RSAPublicKey pub = (RSAPublicKey) KeyFactory.getInstance("RSA").generatePublic(new RSAPublicKeySpec(n, e));
                out.put(kid == null ? "" : kid, pub);
            } catch (GeneralSecurityException ignored) {
                // skip malformed JWK entry
            }
        }
        return out;
    }

    /** Returns the JWS header {@code kid} without trusting the payload, or null when missing/malformed. */
    static String peekKid(Map<String, Object> responseJson) {
        String jws = NextendoJson.str(responseJson, "signature", NextendoJson.MAX_CHARS);
        if (jws == null) return null;
        String[] parts = jws.split("\\.", -1);
        if (parts.length != 3) return null;
        byte[] headBytes = b64Url(parts[0]);
        if (headBytes == null) return null;
        Map<String, Object> head = NextendoJson.object(new String(headBytes, StandardCharsets.UTF_8));
        if (head == null || !"RS256".equals(NextendoJson.str(head, "alg", 16))) return null;
        return NextendoJson.str(head, "kid", 128);
    }

    /**
     * Verifies the RS256 JWS in {@code responseJson.signature} against {@code jwks} and parses games strictly from
     * the signed payload. Returns null on any verification, type, expiry, or rollback failure.
     */
    static Catalog verify(Map<String, Object> responseJson, Map<String, RSAPublicKey> jwks, long now,
                          long keptGeneratedAt, NextendoApi.Log log) {
        if (responseJson == null || jwks == null || jwks.isEmpty()) return null;
        String jws = NextendoJson.str(responseJson, "signature", NextendoJson.MAX_CHARS);
        if (jws == null || jws.isEmpty()) {
            log.line(true, "rustendo catalog: missing signature");
            return null;
        }
        String[] parts = jws.split("\\.", -1);
        if (parts.length != 3 || !b64Segment(parts[0]) || !b64Segment(parts[1]) || !b64Segment(parts[2])) {
            log.line(true, "rustendo catalog: malformed JWS");
            return null;
        }
        byte[] headBytes = b64Url(parts[0]);
        byte[] payloadBytes = b64Url(parts[1]);
        byte[] sigBytes = b64Url(parts[2]);
        if (headBytes == null || payloadBytes == null || sigBytes == null) {
            log.line(true, "rustendo catalog: invalid base64url JWS");
            return null;
        }
        Map<String, Object> head = NextendoJson.object(new String(headBytes, StandardCharsets.UTF_8));
        if (head == null || !"RS256".equals(NextendoJson.str(head, "alg", 16))) {
            log.line(true, "rustendo catalog: unsupported JWS alg");
            return null;
        }
        String kid = NextendoJson.str(head, "kid", 128);
        RSAPublicKey key = null;
        if (kid != null && !kid.isEmpty()) {
            key = jwks.get(kid);
        } else if (jwks.size() == 1) {
            key = jwks.values().iterator().next();
        }
        if (key == null) {
            log.line(true, "rustendo catalog: unknown signing key");
            return null;
        }
        try {
            Signature sig = Signature.getInstance("SHA256withRSA");
            sig.initVerify(key);
            sig.update((parts[0] + "." + parts[1]).getBytes(StandardCharsets.US_ASCII));
            if (!sig.verify(sigBytes)) {
                log.line(true, "[RED] rustendo catalog: RS256 signature verification failed");
                return null;
            }
        } catch (GeneralSecurityException e) {
            log.line(true, "rustendo catalog: signature check error");
            return null;
        }

        // Parse exclusively from the verified JWS payload, never the outer unsigned response.
        Map<String, Object> payload = NextendoJson.object(new String(payloadBytes, StandardCharsets.UTF_8));
        if (payload == null) {
            log.line(true, "rustendo catalog: invalid payload JSON");
            return null;
        }
        if (!"game_catalog".equals(NextendoJson.str(payload, "typ", 32))
                || !"rustendo".equals(NextendoJson.str(payload, "iss", 32))
                || NextendoJson.num(payload, "version", 0) < 1) {
            log.line(true, "rustendo catalog: unexpected payload claims");
            return null;
        }
        long iatSec = NextendoJson.num(payload, "iat", 0);
        long expSec = NextendoJson.num(payload, "exp", 0);
        if (iatSec <= 0 || expSec <= 0 || iatSec >= Long.MAX_VALUE / 1000L || expSec >= Long.MAX_VALUE / 1000L) {
            log.line(true, "rustendo catalog: invalid timestamps");
            return null;
        }
        long generatedAt = iatSec * 1000L;
        long expires = expSec * 1000L;
        if (expires <= now) {
            log.line(true, "rustendo catalog: expired");
            return null;
        }
        if (generatedAt < keptGeneratedAt) {
            log.line(true, "rustendo catalog: older than cached catalog");
            return null;
        }
        Map<String, Entry> entries = new LinkedHashMap<>();
        for (Object item : NextendoJson.list(payload, "games")) {
            if (entries.size() >= MAX_GAMES) break;
            Map<String, Object> g = NextendoJson.asObj(item);
            if (g == null) continue;
            String rawId = NextendoJson.str(g, "title_id", 16);
            if (rawId == null || !rawId.matches("[0-9A-Fa-f]{16}")) continue;
            String tid = rawId.toUpperCase(Locale.ROOT);
            String name = NextendoJson.text(g, "name", 80);
            String status = NextendoJson.str(g, "status", 32);
            if (status == null) status = "";
            boolean enabled = "supported".equals(status);
            String reqVer = NextendoJson.str(g, "required_version", 32);
            if (reqVer != null && !validVersion(reqVer)) reqVer = null;
            List<String> accepted = new ArrayList<>();
            for (Object v : NextendoJson.list(g, "accepted_versions")) {
                if (v instanceof String && validVersion((String) v) && accepted.size() < MAX_VERSIONS) {
                    accepted.add((String) v);
                }
            }
            if (accepted.isEmpty() && reqVer != null) accepted.add(reqVer);
            String rec = reqVer != null ? reqVer : accepted.isEmpty() ? null : accepted.get(0);
            entries.put(tid, new Entry(tid, name, status, new OnlineStatus.Game(enabled, accepted, rec)));
        }
        log.line(false, "rustendo catalog verified: " + entries.size() + " titles");
        return new Catalog(entries, generatedAt, expires, now);
    }

    private static boolean validVersion(String v) {
        return v != null && v.length() <= 32 && v.matches("[0-9]+(\\.[0-9]+){0,5}");
    }

    private static boolean b64Segment(String s) {
        return s != null && !s.isEmpty() && s.matches("[A-Za-z0-9_-]+");
    }

    private static byte[] b64Url(String s) {
        if (!b64Segment(s)) return null;
        try { return Base64.getUrlDecoder().decode(s); }
        catch (IllegalArgumentException e) { return null; }
    }

    // ---- Disk cache ----

    static Catalog read(File f, long now) {
        if (f == null || !f.isFile() || f.length() <= 0 || f.length() > NextendoJson.MAX_CHARS) return null;
        try {
            Map<String, Object> j = NextendoJson.object(new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8));
            Map<String, Object> gMap = NextendoJson.obj(j, "games");
            if (gMap == null) return null;
            Map<String, Entry> entries = new LinkedHashMap<>();
            for (Map.Entry<String, Object> e : gMap.entrySet()) {
                if (entries.size() >= MAX_GAMES) break;
                String tid = e.getKey();
                if (tid == null || !tid.matches("[0-9A-F]{16}")) continue;
                Map<String, Object> m = NextendoJson.asObj(e.getValue());
                if (m == null) continue;
                List<String> acc = new ArrayList<>();
                for (Object a : NextendoJson.list(m, "accepted")) {
                    if (a instanceof String && validVersion((String) a) && acc.size() < MAX_VERSIONS) acc.add((String) a);
                }
                String status = NextendoJson.str(m, "status", 32);
                if (status == null) status = "";
                boolean enabled = NextendoJson.bool(m, "enabled", "supported".equals(status));
                String rec = NextendoJson.str(m, "recommended", 32);
                if (rec != null && !validVersion(rec)) rec = null;
                entries.put(tid, new Entry(tid, NextendoJson.text(m, "name", 80), status, new OnlineStatus.Game(enabled, acc, rec)));
            }
            Catalog cat = new Catalog(entries, NextendoJson.num(j, "generated_at", 0),
                    NextendoJson.num(j, "expires", 0), NextendoJson.num(j, "fetched", 0));
            return cat.fresh(now) ? cat : null;
        } catch (IOException e) {
            return null;
        }
    }

    static void write(File f, Catalog cat) throws IOException {
        if (f == null || cat == null) return;
        Map<String, Object> games = new LinkedHashMap<>();
        for (Map.Entry<String, Entry> e : cat.entries.entrySet()) {
            Entry ent = e.getValue();
            Map<String, Object> g = new LinkedHashMap<>();
            if (ent.name != null) g.put("name", ent.name);
            g.put("status", ent.status);
            g.put("enabled", ent.game.enabled);
            g.put("accepted", new ArrayList<>(ent.game.accepted));
            if (ent.game.recommended != null) g.put("recommended", ent.game.recommended);
            games.put(e.getKey(), g);
        }
        Map<String, Object> kept = new LinkedHashMap<>();
        kept.put("generated_at", cat.generatedAt);
        kept.put("expires", cat.expires);
        kept.put("fetched", cat.fetched);
        kept.put("games", games);
        writeAtomic(f, NextendoJson.write(kept));
    }

    static String readJwks(File f) {
        if (f == null || !f.isFile() || f.length() <= 0 || f.length() > 131_072) return null;
        try { return new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8); }
        catch (IOException e) { return null; }
    }

    static void writeJwks(File f, String rawJson) throws IOException {
        if (f == null || rawJson == null || rawJson.isEmpty()) return;
        writeAtomic(f, rawJson);
    }

    private static void writeAtomic(File f, String text) throws IOException {
        File parent = f.getParentFile();
        if (parent != null && !parent.isDirectory() && !parent.mkdirs()) {
            throw new IOException("cannot create catalog cache folder");
        }
        File tmp = new File(f.getPath() + ".tmp");
        try (FileOutputStream o = new FileOutputStream(tmp)) {
            o.write(text.getBytes(StandardCharsets.UTF_8));
            o.getFD().sync();
        }
        try {
            Files.move(tmp.toPath(), f.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
        } catch (AtomicMoveNotSupportedException e) {
            Files.move(tmp.toPath(), f.toPath(), StandardCopyOption.REPLACE_EXISTING);
        }
    }
}
