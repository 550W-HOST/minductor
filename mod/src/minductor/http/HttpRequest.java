package minductor.http;

import java.net.URLDecoder;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Map;

public final class HttpRequest {
    public final String method;
    public final String path;
    public final String rawQuery;
    public final Map<String, String> query;
    public final Map<String, String> headers;
    public final byte[] body;

    public HttpRequest(String method, String path, String rawQuery, Map<String, String> query,
                       Map<String, String> headers, byte[] body) {
        this.method = method;
        this.path = path;
        this.rawQuery = rawQuery == null ? "" : rawQuery;
        this.query = query;
        this.headers = headers;
        this.body = body;
    }

    public String header(String name) {
        return headers.get(name.toLowerCase());
    }

    public String param(String name, String fallback) {
        String value = query.get(name);
        return value == null ? fallback : value;
    }

    public int paramInt(String name, int fallback) {
        String value = query.get(name);
        if (value == null || value.isEmpty()) return fallback;
        try {
            return Integer.parseInt(value);
        } catch (NumberFormatException ignored) {
            return fallback;
        }
    }

    public long paramLong(String name, long fallback) {
        String value = query.get(name);
        if (value == null || value.isEmpty()) return fallback;
        try {
            return Long.parseLong(value);
        } catch (NumberFormatException ignored) {
            return fallback;
        }
    }

    public boolean paramBool(String name, boolean fallback) {
        String value = query.get(name);
        if (value == null) return fallback;
        return value.equals("1") || value.equalsIgnoreCase("true") || value.equalsIgnoreCase("yes");
    }

    public String bodyString() {
        return new String(body, StandardCharsets.UTF_8);
    }

    static Map<String, String> parseQuery(String raw) {
        Map<String, String> result = new HashMap<>();
        if (raw == null || raw.isEmpty()) return result;
        for (String part : raw.split("&")) {
            if (part.isEmpty()) continue;
            int idx = part.indexOf('=');
            String key;
            String value;
            if (idx >= 0) {
                key = part.substring(0, idx);
                value = part.substring(idx + 1);
            } else {
                key = part;
                value = "";
            }
            try {
                key = URLDecoder.decode(key, StandardCharsets.UTF_8);
                value = URLDecoder.decode(value, StandardCharsets.UTF_8);
            } catch (IllegalArgumentException ignored) {
                // Keep raw strings on malformed escapes.
            }
            result.put(key, value);
        }
        return result;
    }
}
