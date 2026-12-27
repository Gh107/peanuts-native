package dev.peanuts.cloud;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** Minimal pure-Java JSON parser and serializer for cloud save metadata and ledgers. Zero Android dependencies. */
public final class CloudJson {
    private CloudJson() {}

    public static Map<String, Object> object(String text) {
        if (text == null || text.isEmpty()) return null;
        try {
            Parser p = new Parser(text);
            Object v = p.value();
            p.ws();
            if (p.i != p.n || !(v instanceof Map<?, ?>)) return null;
            @SuppressWarnings("unchecked")
            Map<String, Object> m = (Map<String, Object>) v;
            return m;
        } catch (RuntimeException e) {
            return null;
        }
    }

    public static String str(Map<String, Object> m, String key, int maxLen) {
        if (m == null) return null;
        Object v = m.get(key);
        if (!(v instanceof String)) return null;
        String s = (String) v;
        return s.length() > maxLen ? s.substring(0, maxLen) : s;
    }

    public static long num(Map<String, Object> m, String key, long def) {
        if (m == null) return def;
        Object v = m.get(key);
        if (v instanceof Number) return ((Number) v).longValue();
        return def;
    }

    public static int numInt(Map<String, Object> m, String key, int def) {
        long v = num(m, key, def);
        return v > Integer.MAX_VALUE ? Integer.MAX_VALUE : v < Integer.MIN_VALUE ? Integer.MIN_VALUE : (int) v;
    }

    public static String write(Object value) {
        StringBuilder sb = new StringBuilder();
        emit(sb, value);
        return sb.toString();
    }

    private static void emit(StringBuilder sb, Object v) {
        if (v == null) {
            sb.append("null");
        } else if (v instanceof String) {
            sb.append('"');
            String s = (String) v;
            for (int i = 0; i < s.length(); i++) {
                char c = s.charAt(i);
                switch (c) {
                    case '"': sb.append("\\\""); break;
                    case '\\': sb.append("\\\\"); break;
                    case '\b': sb.append("\\b"); break;
                    case '\f': sb.append("\\f"); break;
                    case '\n': sb.append("\\n"); break;
                    case '\r': sb.append("\\r"); break;
                    case '\t': sb.append("\\t"); break;
                    default:
                        if (c < 0x20) sb.append(String.format("\\u%04x", (int) c));
                        else sb.append(c);
                }
            }
            sb.append('"');
        } else if (v instanceof Number || v instanceof Boolean) {
            sb.append(v);
        } else if (v instanceof Map<?, ?>) {
            sb.append('{');
            boolean first = true;
            for (Map.Entry<?, ?> e : ((Map<?, ?>) v).entrySet()) {
                if (!first) sb.append(',');
                first = false;
                emit(sb, String.valueOf(e.getKey()));
                sb.append(':');
                emit(sb, e.getValue());
            }
            sb.append('}');
        } else if (v instanceof List<?>) {
            sb.append('[');
            boolean first = true;
            for (Object item : (List<?>) v) {
                if (!first) sb.append(',');
                first = false;
                emit(sb, item);
            }
            sb.append(']');
        } else {
            emit(sb, String.valueOf(v));
        }
    }

    private static final class Parser {
        final String s;
        final int n;
        int i;

        Parser(String s) { this.s = s; this.n = s.length(); }

        void ws() {
            while (i < n) {
                char c = s.charAt(i);
                if (c == ' ' || c == '\t' || c == '\r' || c == '\n') i++;
                else break;
            }
        }

        Object value() {
            ws();
            if (i >= n) throw new IllegalArgumentException("eof");
            char c = s.charAt(i);
            if (c == '{') return obj();
            if (c == '[') return arr();
            if (c == '"') return string();
            if (c == 't' && s.startsWith("true", i)) { i += 4; return Boolean.TRUE; }
            if (c == 'f' && s.startsWith("false", i)) { i += 5; return Boolean.FALSE; }
            if (c == 'n' && s.startsWith("null", i)) { i += 4; return null; }
            return number();
        }

        Map<String, Object> obj() {
            Map<String, Object> m = new LinkedHashMap<>();
            i++; // '{'
            ws();
            if (i < n && s.charAt(i) == '}') { i++; return m; }
            while (true) {
                ws();
                String k = string();
                ws();
                if (i >= n || s.charAt(i++) != ':') throw new IllegalArgumentException("colon");
                Object v = value();
                m.put(k, v);
                ws();
                if (i >= n) throw new IllegalArgumentException("unclosed object");
                char sep = s.charAt(i++);
                if (sep == '}') return m;
                if (sep != ',') throw new IllegalArgumentException("comma");
            }
        }

        List<Object> arr() {
            List<Object> list = new ArrayList<>();
            i++; // '['
            ws();
            if (i < n && s.charAt(i) == ']') { i++; return list; }
            while (true) {
                list.add(value());
                ws();
                if (i >= n) throw new IllegalArgumentException("unclosed array");
                char sep = s.charAt(i++);
                if (sep == ']') return list;
                if (sep != ',') throw new IllegalArgumentException("comma");
            }
        }

        String string() {
            if (i >= n || s.charAt(i++) != '"') throw new IllegalArgumentException("quote");
            StringBuilder sb = new StringBuilder();
            while (i < n) {
                char c = s.charAt(i++);
                if (c == '"') return sb.toString();
                if (c == '\\') {
                    if (i >= n) throw new IllegalArgumentException("escape");
                    char e = s.charAt(i++);
                    switch (e) {
                        case '"': sb.append('"'); break;
                        case '\\': sb.append('\\'); break;
                        case '/': sb.append('/'); break;
                        case 'b': sb.append('\b'); break;
                        case 'f': sb.append('\f'); break;
                        case 'n': sb.append('\n'); break;
                        case 'r': sb.append('\r'); break;
                        case 't': sb.append('\t'); break;
                        case 'u':
                            if (i + 4 > n) throw new IllegalArgumentException("unicode");
                            sb.append((char) Integer.parseInt(s.substring(i, i + 4), 16));
                            i += 4;
                            break;
                        default: throw new IllegalArgumentException("bad escape");
                    }
                } else {
                    sb.append(c);
                }
            }
            throw new IllegalArgumentException("unclosed string");
        }

        Number number() {
            int start = i;
            if (i < n && s.charAt(i) == '-') i++;
            while (i < n && Character.isDigit(s.charAt(i))) i++;
            boolean isFloat = false;
            if (i < n && s.charAt(i) == '.') { isFloat = true; i++; while (i < n && Character.isDigit(s.charAt(i))) i++; }
            if (i < n && (s.charAt(i) == 'e' || s.charAt(i) == 'E')) {
                isFloat = true; i++;
                if (i < n && (s.charAt(i) == '+' || s.charAt(i) == '-')) i++;
                while (i < n && Character.isDigit(s.charAt(i))) i++;
            }
            String tok = s.substring(start, i);
            return isFloat ? Double.valueOf(tok) : Long.valueOf(tok);
        }
    }
}
