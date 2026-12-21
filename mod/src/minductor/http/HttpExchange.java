package minductor.http;

import arc.util.serialization.Jval;

import java.io.IOException;
import java.io.OutputStream;
import java.net.Socket;
import java.nio.charset.StandardCharsets;

public final class HttpExchange {
    private static final byte[] CRLF = "\r\n".getBytes(StandardCharsets.UTF_8);

    public final HttpRequest request;
    private final Socket socket;
    private final OutputStream out;
    private boolean sent;

    HttpExchange(HttpRequest request, Socket socket, OutputStream out) {
        this.request = request;
        this.socket = socket;
        this.out = out;
    }

    public boolean isSent() {
        return sent;
    }

    public void sendJson(int status, Jval payload) throws IOException {
        sendBytes(status, "application/json; charset=utf-8",
                payload.toString(Jval.Jformat.plain).getBytes(StandardCharsets.UTF_8));
    }

    public void sendError(int status, String code, String message) throws IOException {
        sendJson(status, Jval.newObject()
                .put("error", Jval.newObject()
                        .put("code", code)
                        .put("message", message)));
    }

    public void sendBytes(int status, String contentType, byte[] body) throws IOException {
        if (sent) throw new IOException("response already sent");
        sent = true;
        StringBuilder head = new StringBuilder();
        head.append("HTTP/1.1 ").append(status).append(' ').append(reason(status)).append("\r\n");
        head.append("Content-Type: ").append(contentType).append("\r\n");
        head.append("Content-Length: ").append(body.length).append("\r\n");
        head.append("Cache-Control: no-store\r\n");
        head.append("Connection: close\r\n");
        head.append("\r\n");
        out.write(head.toString().getBytes(StandardCharsets.UTF_8));
        out.write(body);
        out.flush();
    }

    /**
     * Starts a close-delimited streaming response (no Content-Length).
     * The caller writes chunks and flushes; the connection ends when the socket is closed.
     */
    public OutputStream startStream(int status, String contentType) throws IOException {
        if (sent) throw new IOException("response already sent");
        sent = true;
        StringBuilder head = new StringBuilder();
        head.append("HTTP/1.1 ").append(status).append(' ').append(reason(status)).append("\r\n");
        head.append("Content-Type: ").append(contentType).append("\r\n");
        head.append("Cache-Control: no-cache\r\n");
        head.append("X-Accel-Buffering: no\r\n");
        head.append("Connection: close\r\n");
        head.append("\r\n");
        out.write(head.toString().getBytes(StandardCharsets.UTF_8));
        out.flush();
        return out;
    }

    public OutputStream rawOutput() {
        return out;
    }

    public void close() {
        try {
            out.flush();
        } catch (IOException ignored) {
        }
        try {
            socket.close();
        } catch (IOException ignored) {
        }
    }

    private static String reason(int status) {
        switch (status) {
            case 200: return "OK";
            case 201: return "Created";
            case 202: return "Accepted";
            case 204: return "No Content";
            case 400: return "Bad Request";
            case 401: return "Unauthorized";
            case 403: return "Forbidden";
            case 404: return "Not Found";
            case 405: return "Method Not Allowed";
            case 409: return "Conflict";
            case 413: return "Payload Too Large";
            case 422: return "Unprocessable Entity";
            case 429: return "Too Many Requests";
            case 500: return "Internal Server Error";
            case 503: return "Service Unavailable";
            default: return "Status";
        }
    }
}
