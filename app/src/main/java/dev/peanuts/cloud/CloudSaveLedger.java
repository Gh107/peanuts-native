package dev.peanuts.cloud;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.Map;

/** Atomic JSON sync ledger tracking last-synced baseline per {@code titleId} for one {@code (backendId, uid)} pair. */
public final class CloudSaveLedger {
    private CloudSaveLedger() {}

    public static Map<String, CloudSaveState.LedgerEntry> load(File file) {
        Map<String, CloudSaveState.LedgerEntry> out = new LinkedHashMap<>();
        if (file == null || !file.isFile() || file.length() > (2 << 20)) return out;
        try {
            String raw = new String(Files.readAllBytes(file.toPath()), StandardCharsets.UTF_8);
            Map<String, Object> root = CloudJson.object(raw);
            if (root == null) return out;
            Object entriesObj = root.get("entries");
            if (!(entriesObj instanceof Map<?, ?>)) return out;
            for (Map.Entry<?, ?> e : ((Map<?, ?>) entriesObj).entrySet()) {
                String k = String.valueOf(e.getKey()).toUpperCase(Locale.ROOT);
                if (!CloudSaveEntry.validTitleId(k) || !(e.getValue() instanceof Map<?, ?>)) continue;
                @SuppressWarnings("unchecked")
                CloudSaveState.LedgerEntry entry = CloudSaveState.LedgerEntry.fromJson((Map<String, Object>) e.getValue());
                if (entry != null) out.put(k, entry);
            }
        } catch (IOException | RuntimeException e) {
            // Corrupt or unreadable ledger degrades safely to empty (forces conflict prompt rather than silent overwrite).
        }
        return out;
    }

    public static void save(File file, Map<String, CloudSaveState.LedgerEntry> entries) throws IOException {
        if (file == null) throw new IOException("invalid ledger path");
        File dir = file.getParentFile();
        if (dir != null && !dir.isDirectory() && !dir.mkdirs()) {
            throw new IOException("cannot create ledger directory");
        }
        Map<String, Object> jsonEntries = new LinkedHashMap<>();
        if (entries != null) {
            for (Map.Entry<String, CloudSaveState.LedgerEntry> e : entries.entrySet()) {
                String k = e.getKey().toUpperCase(Locale.ROOT);
                if (CloudSaveEntry.validTitleId(k) && e.getValue() != null) {
                    jsonEntries.put(k, e.getValue().toJson());
                }
            }
        }
        Map<String, Object> root = new LinkedHashMap<>();
        root.put("version", 1);
        root.put("entries", jsonEntries);
        byte[] bytes = CloudJson.write(root).getBytes(StandardCharsets.UTF_8);

        File tmp = new File(file.getPath() + ".tmp");
        try (FileOutputStream out = new FileOutputStream(tmp)) {
            out.write(bytes);
            out.getFD().sync();
        }
        try {
            Files.move(tmp.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
        } catch (AtomicMoveNotSupportedException e) {
            Files.move(tmp.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING);
        } catch (IOException e) {
            if (!tmp.delete()) { /* ignore */ }
            throw e;
        }
    }

    public static void recordSync(File file, String titleId, CloudSaveState.LedgerEntry entry) throws IOException {
        String id = titleId.toUpperCase(Locale.ROOT);
        if (!CloudSaveEntry.validTitleId(id) || entry == null) return;
        Map<String, CloudSaveState.LedgerEntry> map = load(file);
        map.put(id, entry);
        save(file, map);
    }

    public static void removeEntry(File file, String titleId) throws IOException {
        String id = titleId.toUpperCase(Locale.ROOT);
        if (!CloudSaveEntry.validTitleId(id) || file == null || !file.isFile()) return;
        Map<String, CloudSaveState.LedgerEntry> map = load(file);
        if (map.remove(id) != null) save(file, map);
    }
}
