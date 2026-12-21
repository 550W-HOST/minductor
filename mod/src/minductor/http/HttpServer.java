package minductor.http;

import arc.util.Log;

import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.SocketException;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ThreadFactory;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Dependency-free HTTP/1.1 server backed by ServerSocket.
 * It avoids jdk.httpserver so the mod also works in stripped desktop JREs.
 */
public final class HttpServer {
    public interface Handler {
        void handle(HttpExchange exchange) throws Exception;
    }

    private static final int MAX_REQUEST_LINE = 16 * 1024;
    private static final int MAX_HEADERS = 128;
    private static final int MAX_BODY = 8 * 1024 * 1024;

    private final String host;
    private final int requestedPort;
    private final Handler handler;
    private ServerSocket server;
    private ExecutorService executor;
    private Thread acceptThread;
    private volatile boolean running;
    private int boundPort;

    public HttpServer(String host, int port, Handler handler) {
        this.host = host;
        this.requestedPort = port;
        this.handler = handler;
    }

    public void start() throws IOException {
        if (running) throw new IllegalStateException("server already running");
        server = new ServerSocket();
        server.setReuseAddress(true);
        server.bind(new InetSocketAddress(InetAddress.getByName(host), requestedPort), 64);
        boundPort = server.getLocalPort();
        AtomicInteger counter = new AtomicInteger();
        ThreadFactory factory = runnable -> {
            Thread thread = new Thread(runnable, "minductor-http-" + counter.incrementAndGet());
            thread.setDaemon(true);
            return thread;
        };
        executor = Executors.newCachedThreadPool(factory);
        running = true;
        acceptThread = new Thread(this::acceptLoop, "minductor-http-accept");
        acceptThread.setDaemon(true);
        acceptThread.start();
    }

    public int port() {
        return boundPort;
    }

    public void stop() {
        running = false;
        ServerSocket listener = server;
        server = null;
        if (listener != null) {
            try {
                listener.close();
            } catch (IOException ignored) {
            }
        }
        ExecutorService pool = executor;
        executor = null;
        if (pool != null) pool.shutdownNow();
    }

    private void acceptLoop() {
        while (running) {
            try {
                Socket socket = server.accept();
                socket.setTcpNoDelay(true);
                executor.execute(() -> serve(socket));
            } catch (SocketException stopped) {
                if (running) Log.err("[minductor] accept failed", stopped);
                return;
            } catch (IOException error) {
                if (running) Log.err("[minductor] accept failed", error);
            }
        }
    }

    private void serve(Socket socket) {
        try (Socket ignored = socket) {
            InputStream input = new BufferedInputStream(socket.getInputStream());
            HttpRequest request = parse(socket, input);
            if (request == null) return;
            HttpExchange exchange = new HttpExchange(request, socket, socket.getOutputStream());
            try {
                handler.handle(exchange);
            } catch (Throwable error) {
                if (!exchange.isSent()) {
                    try {
                        exchange.sendError(500, "internal_error",
                                error.getClass().getSimpleName() + ": " + String.valueOf(error.getMessage()));
                    } catch (IOException ignored2) {
                    }
                }
                Log.err("[minductor] request failed: " + request.method + " " + request.path, error);
            }
        } catch (IOException error) {
            // Client disconnected or malformed input; log only unexpected failures.
            if (!(error instanceof SocketException)) {
                Log.err("[minductor] connection error", error);
            }
        }
    }

    private HttpRequest parse(Socket socket, InputStream input) throws IOException {
        String requestLine = readLine(input, MAX_REQUEST_LINE);
        if (requestLine == null || requestLine.isEmpty()) return null;
        String[] parts = requestLine.split(" ");
        if (parts.length < 3) {
            writeBadRequest(socket, "malformed request line");
            return null;
        }
        String method = parts[0].toUpperCase(Locale.ROOT);
        String target = parts[1];
        String path = target;
        String rawQuery = "";
        int queryIndex = target.indexOf('?');
        if (queryIndex >= 0) {
            path = target.substring(0, queryIndex);
            rawQuery = target.substring(queryIndex + 1);
        }
        Map<String, String> headers = new HashMap<>();
        for (int i = 0; i < MAX_HEADERS; i++) {
            String line = readLine(input, 16 * 1024);
            if (line == null) return null;
            if (line.isEmpty()) break;
            int colon = line.indexOf(':');
            if (colon <= 0) continue;
            String name = line.substring(0, colon).trim().toLowerCase(Locale.ROOT);
            String value = line.substring(colon + 1).trim();
            headers.put(name, value);
            if (i == MAX_HEADERS - 1) {
                writeBadRequest(socket, "too many headers");
                return null;
            }
        }
        byte[] body = new byte[0];
        String lengthHeader = headers.get("content-length");
        if (lengthHeader != null) {
            long length;
            try {
                length = Long.parseLong(lengthHeader.trim());
            } catch (NumberFormatException invalid) {
                writeBadRequest(socket, "invalid Content-Length");
                return null;
            }
            if (length < 0 || length > MAX_BODY) {
                writeStatus(socket, 413, "Payload Too Large");
                return null;
            }
            body = readExactly(input, (int) length);
        }
        return new HttpRequest(method, path, rawQuery,
                HttpRequest.parseQuery(rawQuery), headers, body);
    }

    private static String readLine(InputStream input, int limit) throws IOException {
        ByteArrayOutputStream buffer = new ByteArrayOutputStream();
        int previous = -1;
        while (true) {
            int current = input.read();
            if (current == -1) {
                if (buffer.size() == 0) return null;
                break;
            }
            if (current == '\n') break;
            if (current == '\r') {
                previous = current;
                continue;
            }
            if (buffer.size() >= limit) throw new IOException("line exceeds limit");
            buffer.write(current);
            previous = current;
        }
        if (previous == '\r') {
            // Already stripped because \r is skipped; nothing to do.
        }
        return buffer.toString(StandardCharsets.UTF_8);
    }

    private static byte[] readExactly(InputStream input, int length) throws IOException {
        byte[] data = new byte[length];
        int offset = 0;
        while (offset < length) {
            int read = input.read(data, offset, length - offset);
            if (read < 0) throw new IOException("unexpected end of request body");
            offset += read;
        }
        return data;
    }

    private static void writeBadRequest(Socket socket, String message) {
        try {
            OutputStream out = socket.getOutputStream();
            byte[] body = message.getBytes(StandardCharsets.UTF_8);
            String head = "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain; charset=utf-8\r\n"
                    + "Content-Length: " + body.length + "\r\nConnection: close\r\n\r\n";
            out.write(head.getBytes(StandardCharsets.UTF_8));
            out.write(body);
            out.flush();
        } catch (IOException ignored) {
        }
    }

    private static void writeStatus(Socket socket, int status, String reason) {
        try {
            OutputStream out = socket.getOutputStream();
            String head = "HTTP/1.1 " + status + " " + reason + "\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            out.write(head.getBytes(StandardCharsets.UTF_8));
            out.flush();
        } catch (IOException ignored) {
        }
    }
}
