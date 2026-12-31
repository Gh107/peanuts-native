package dev.peanuts.cloud;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.channels.FileLock;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.Map;

/** Atomic JSON sync ledger tracking last-synced baseline per {@code titleId} for one {@code (backendId, uid)} pair. */
public final class CloudSaveLedger {
    private CloudSaveLedger() {}

    public static Map<String, CloudSaveState.LedgerEntry> load(File file) {
        try {
            return read(file);
        } catch (IOException | RuntimeException e) {
            // A comparison without a baseline must ask about conflicting saves.
            return new LinkedHashMap<>();
        }
    }

    private static Map<String, CloudSaveState.LedgerEntry> read(File file) throws IOException {
        Map<String, CloudSaveState.LedgerEntry> out = new LinkedHashMap<>();
        if (file == null || Files.notExists(file.toPath())) return out;
        if (file.length() > (2 << 20)) throw new IOException("Ledger too large");
        String raw = new String(Files.readAllBytes(file.toPath()), StandardCharsets.UTF_8);
        Map<String, Object> root = CloudJson.object(raw);
        if (root == null || !(root.get("entries") instanceof Map<?, ?>)) throw new IOException("Invalid ledger");
        for (Map.Entry<?, ?> e : ((Map<?, ?>) root.get("entries")).entrySet()) {
            String k = String.valueOf(e.getKey()).toUpperCase(Locale.ROOT);
            if (!CloudSaveEntry.validTitleId(k) || !(e.getValue() instanceof Map<?, ?>)) continue;
            @SuppressWarnings("unchecked")
            CloudSaveState.LedgerEntry entry = CloudSaveState.LedgerEntry.fromJson((Map<String, Object>) e.getValue());
            if (entry != null) out.put(k, entry);
        }
        return out;
    }

    private static void save(File file, Map<String, CloudSaveState.LedgerEntry> entries) throws IOException {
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

        if (bytes.length > (2 << 20)) throw new IOException("Ledger too large");
        File tmp = File.createTempFile("ledger-", ".tmp", file.getParentFile());
        try {
            try (FileOutputStream out = new FileOutputStream(tmp)) {
                out.write(bytes);
                out.getFD().sync();
            }
            Files.move(tmp.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
        } finally {
            Files.deleteIfExists(tmp.toPath());
        }
    }

    // Only a writer holding the ledger lock may set aside an unreadable baseline.
    private static Map<String, CloudSaveState.LedgerEntry> readForChange(File file) throws IOException {
        try {
            return read(file);
        } catch (IOException e) {
            if (!file.isFile()) throw e;
            String path = file.getPath() + ".bad";
            File backup = new File(path);
            for (int i = 1; backup.exists(); i++) backup = new File(path + "." + i);
            // If the move fails, leave the original alone and abort the update.
            Files.move(file.toPath(), backup.toPath());
            return new LinkedHashMap<>();
        }
    }

    // The monitor serializes threads in this VM. A separate lock file remains
    // stable across atomic replacements of the ledger by another process.
    private static synchronized void change(File file, String id, CloudSaveState.LedgerEntry entry) throws IOException {
        if (file == null) throw new IOException("Invalid ledger path");
        file = file.getCanonicalFile();
        Files.createDirectories(file.getParentFile().toPath());
        try (FileOutputStream out = new FileOutputStream(file.getPath() + ".lock", true);
             FileLock lock = out.getChannel().lock()) {
            if (!lock.isValid()) throw new IOException("Ledger lock unavailable");
            Map<String, CloudSaveState.LedgerEntry> map = readForChange(file);
            if (entry != null) map.put(id, entry);
            else if (map.remove(id) == null) return;
            save(file, map);
        }
    }

    public static void recordSync(File file, String titleId, CloudSaveState.LedgerEntry entry) throws IOException {
        if (CloudSaveEntry.validTitleId(titleId) && entry != null) change(file, titleId.toUpperCase(Locale.ROOT), entry);
    }

    public static void removeEntry(File file, String titleId) throws IOException {
        if (CloudSaveEntry.validTitleId(titleId) && file != null) change(file, titleId.toUpperCase(Locale.ROOT), null);
    }
}
