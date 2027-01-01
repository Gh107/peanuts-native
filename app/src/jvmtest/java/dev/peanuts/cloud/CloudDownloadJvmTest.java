package dev.peanuts.cloud;

import com.sun.net.httpserver.HttpServer;
import dev.peanuts.online.SaveDownloadHttp;
import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.IOException;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.concurrent.atomic.AtomicInteger;

/** Run with a heap smaller than the archive. No fixture or server holds a whole response. */
public final class CloudDownloadJvmTest {
    private static final int CAP = 24 << 20;
    private static final String TID = "0000000000000001";
    private static final String UID = "player";

    private static void write(OutputStream out, int length) throws IOException {
        byte[] block = new byte[16384];
        while (length > 0) {
            int n = Math.min(length, block.length);
            out.write(block, 0, n);
            length -= n;
        }
    }

    interface Receive {
        void run(File target) throws IOException;
    }

    private static void check(Path root, boolean accept, Receive receive) throws IOException {
        File staged;
        try (CloudDownload download = new CloudDownload(root.toFile())) {
            staged = download.file;
            try {
                receive.run(staged);
                if (!accept || staged.length() != CAP) throw new AssertionError("bad archive accepted");
            } catch (IOException e) {
                if (accept || staged.length() > CAP) throw e;
            }
        }
        if (staged.exists()) throw new AssertionError("leaked download");
    }

    public static void main(String[] args) throws Exception {
        Path root = Path.of(args[0]);
        Path save = Files.createDirectories(root.resolve(UID)).resolve(TID + ".zip");
        FolderCloudClient folder = new FolderCloudClient(root.toFile());
        try (OutputStream out = Files.newOutputStream(save)) {
            write(out, CAP);
        }
        check(root, true, file -> folder.download(UID, TID, CAP, file));
        check(root, false, file -> folder.download(UID, TID, CAP - 1, file));
        check(root, false, file -> CloudDownload.copy(new ByteArrayInputStream(new byte[2]), file, 4, CAP));
        Thread.currentThread().interrupt();
        try {
            check(root, false, file -> CloudDownload.copy(new ByteArrayInputStream(new byte[1]), file, 1, CAP));
        } finally {
            Thread.interrupted();
        }

        AtomicInteger length = new AtomicInteger(CAP);
        HttpServer server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.createContext("/", exchange -> {
            exchange.sendResponseHeaders(200, 0); // chunked, no Content-Length
            try (OutputStream out = exchange.getResponseBody()) {
                write(out, length.get());
            }
        });
        server.start();
        try {
            String base = "http://127.0.0.1:" + server.getAddress().getPort();
            WebDavCloudClient web = new WebDavCloudClient(base, "cloud", "", null);
            for (boolean accept : new boolean[]{true, false}) {
                length.set(accept ? CAP : CAP + 1);
                check(root, accept, file -> web.download(UID, TID, CAP, file));
                check(root, accept, file -> SaveDownloadHttp.get(base, CAP, file));
            }
        } finally {
            server.stop(0);
        }
        if (Files.size(save) != CAP) throw new AssertionError("source archive changed");
    }
}
