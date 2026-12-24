package minductor;

import arc.util.serialization.Jval;
import minductor.http.HttpExchange;
import minductor.http.HttpRequest;
import minductor.http.HttpServer;

import java.io.IOException;
import java.io.OutputStream;
import java.net.URLDecoder;
import java.nio.charset.StandardCharsets;

/** Routes the loopback HTTP API to {@link GameBridge}. */
public final class BridgeServer {
    private final GameBridge bridge;
    private final String host;
    private final int port;
    private HttpServer server;

    public BridgeServer(GameBridge bridge, String host, int port) {
        this.bridge = bridge;
        this.host = host;
        this.port = port;
    }

    public void start() throws IOException {
        start(true, host);
    }

    public void start(boolean publishDiscovery) throws IOException {
        start(publishDiscovery, host);
    }

    public void start(boolean publishDiscovery, String advertiseHost) throws IOException {
        server = new HttpServer(host, port, this::handle);
        server.start();
        bridge.setHttpRunning(true);
        if (publishDiscovery) bridge.writeDiscovery(server.port(), advertiseHost);
    }

    public int port() {
        return server == null ? -1 : server.port();
    }

    public void stop() {
        if (server != null) server.stop();
        bridge.setHttpRunning(false);
    }

    private void handle(HttpExchange exchange) throws Exception {
        try {
            HttpRequest request = exchange.request;
            if (!bridge.authorize(request.header("authorization"))) {
                exchange.sendError(401, "unauthorized", "Missing or invalid bearer token");
                return;
            }
            route(exchange, request);
        } catch (ApiException error) {
            if (!exchange.isSent()) exchange.sendError(error.status, error.code, error.getMessage());
        }
    }

    private void route(HttpExchange exchange, HttpRequest request) throws Exception {
        String path = request.path;
        String method = request.method;

        if (path.equals("/v1/health")) {
            requireMethod(method, "GET");
            exchange.sendJson(200, bridge.healthJson());
            return;
        }
        if (path.equals("/v1/capabilities")) {
            requireMethod(method, "GET");
            exchange.sendJson(200, bridge.capabilitiesJson());
            return;
        }
        if (path.equals("/v1/state")) {
            requireMethod(method, "GET");
            exchange.sendJson(200, bridge.stateJson());
            return;
        }
        if (path.equals("/v1/tile")) {
            requireMethod(method, "GET");
            int x = requiredInt(request, "x");
            int y = requiredInt(request, "y");
            exchange.sendJson(200, bridge.tileJson(x, y));
            return;
        }
        if (path.equals("/v1/area")) {
            requireMethod(method, "GET");
            int x = requiredInt(request, "x");
            int y = requiredInt(request, "y");
            int w = requiredInt(request, "w");
            int h = requiredInt(request, "h");
            boolean tiles = request.paramBool("tiles", true);
            boolean buildings = request.paramBool("buildings", true);
            boolean units = request.paramBool("units", true);
            exchange.sendJson(200, bridge.areaJson(x, y, w, h, tiles, buildings, units));
            return;
        }
        if (path.equals("/v1/content")) {
            requireMethod(method, "GET");
            String type = request.param("type", "blocks");
            String query = request.param("query", "");
            int limit = request.paramInt("limit", 100);
            int offset = request.paramInt("offset", 0);
            exchange.sendJson(200, bridge.contentList(type, query, limit, offset));
            return;
        }
        if (path.startsWith("/v1/content/")) {
            requireMethod(method, "GET");
            String rest = path.substring("/v1/content/".length());
            int slash = rest.indexOf('/');
            if (slash <= 0 || slash == rest.length() - 1) {
                throw new ApiException(400, "bad_request", "Expected /v1/content/{type}/{name}");
            }
            String type = decode(rest.substring(0, slash));
            String name = decode(rest.substring(slash + 1));
            exchange.sendJson(200, bridge.contentGet(type, name));
            return;
        }
        if (path.equals("/v1/units")) {
            requireMethod(method, "GET");
            String team = request.param("team", "");
            int limit = request.paramInt("limit", 100);
            int offset = request.paramInt("offset", 0);
            exchange.sendJson(200, bridge.unitsJson(team, limit, offset));
            return;
        }
        if (path.startsWith("/v1/units/")) {
            requireMethod(method, "GET");
            int id = parseId(path.substring("/v1/units/".length()), "unit");
            exchange.sendJson(200, bridge.unitJsonById(id));
            return;
        }
        if (path.equals("/v1/buildings")) {
            requireMethod(method, "GET");
            String team = request.param("team", "");
            int limit = request.paramInt("limit", 100);
            int offset = request.paramInt("offset", 0);
            exchange.sendJson(200, bridge.buildingsJson(team, limit, offset));
            return;
        }
        if (path.startsWith("/v1/buildings/")) {
            requireMethod(method, "GET");
            int id = parseId(path.substring("/v1/buildings/".length()), "building");
            exchange.sendJson(200, bridge.buildingJsonById(id));
            return;
        }
        if (path.equals("/v1/schematics/info")) {
            requireMethod(method, "POST");
            Jval body = parseBody(request);
            String base64 = requiredBodyString(body, "base64");
            boolean includeTiles = body.has("includeTiles") && body.get("includeTiles") != null
                    && !body.get("includeTiles").isNull() && body.get("includeTiles").asBool();
            exchange.sendJson(200, bridge.schematicInfo(base64, includeTiles));
            return;
        }
        if (path.equals("/v1/schematics/export")) {
            requireMethod(method, "POST");
            Jval body = parseBody(request);
            int x = requiredBodyInt(body, "x");
            int y = requiredBodyInt(body, "y");
            int w = requiredBodyInt(body, "w");
            int h = requiredBodyInt(body, "h");
            String name = body.has("name") && body.get("name") != null && !body.get("name").isNull()
                    ? body.getString("name", "") : "";
            String description = body.has("description") && body.get("description") != null
                    && !body.get("description").isNull() ? body.getString("description", "") : "";
            exchange.sendJson(200, bridge.schematicExport(x, y, w, h, name, description));
            return;
        }
        if (path.equals("/v1/tech")) {
            requireMethod(method, "GET");
            String query = request.param("query", "");
            int limit = request.paramInt("limit", 100);
            int offset = request.paramInt("offset", 0);
            exchange.sendJson(200, bridge.techTreeJson(query, limit, offset));
            return;
        }
        if (path.equals("/v1/waves")) {
            requireMethod(method, "GET");
            exchange.sendJson(200, bridge.wavesJson());
            return;
        }
        if (path.equals("/v1/rules")) {
            requireMethod(method, "GET");
            exchange.sendJson(200, bridge.rulesJson());
            return;
        }
        if (path.equals("/v1/logic/memories")) {
            requireMethod(method, "GET");
            exchange.sendJson(200, bridge.logicMemoriesJson());
            return;
        }
        if (path.startsWith("/v1/logic/memories/")) {
            String rest = path.substring("/v1/logic/memories/".length());
            if (rest.endsWith("/write")) {
                requireMethod(method, "POST");
                int id = parseId(rest.substring(0, rest.length() - "/write".length()), "memory");
                Jval body = parseBody(request);
                int index = requiredBodyInt(body, "index");
                Jval value = body.get("value");
                if (value == null || !value.isNumber()) {
                    throw new ApiException(400, "bad_request", "Missing numeric field: value");
                }
                exchange.sendJson(200, bridge.logicWriteMemory(id, index, value.asDouble()));
                return;
            }
            requireMethod(method, "GET");
            exchange.sendJson(200, bridge.logicMemoryJson(parseId(rest, "memory")));
            return;
        }
        if (path.equals("/v1/logic/processors")) {
            requireMethod(method, "GET");
            exchange.sendJson(200, bridge.logicProcessorsJson());
            return;
        }
        if (path.equals("/v1/logic/validate")) {
            requireMethod(method, "POST");
            Jval body = parseBody(request);
            Jval codeValue = body.get("code");
            if (codeValue == null || codeValue.isNull()) {
                throw new ApiException(400, "bad_request", "Missing field: code");
            }
            boolean privileged = body.has("privileged") && body.get("privileged") != null
                    && !body.get("privileged").isNull() && body.get("privileged").asBool();
            exchange.sendJson(200, bridge.logicValidateJson(codeValue.asString(), privileged));
            return;
        }
        if (path.startsWith("/v1/logic/processors/")) {
            String rest = path.substring("/v1/logic/processors/".length());
            if (rest.endsWith("/code")) {
                requireMethod(method, "POST");
                int id = parseId(rest.substring(0, rest.length() - "/code".length()), "processor");
                Jval body = parseBody(request);
                Jval codeValue = body.get("code");
                if (codeValue == null || codeValue.isNull()) {
                    throw new ApiException(400, "bad_request", "Missing field: code");
                }
                exchange.sendJson(200, bridge.logicSetCode(id, codeValue.asString()));
                return;
            }
            if (rest.endsWith("/links")) {
                int id = parseId(rest.substring(0, rest.length() - "/links".length()), "processor");
                if ("GET".equals(method)) {
                    exchange.sendJson(200, bridge.logicLinksJson(id));
                    return;
                }
                if ("POST".equals(method)) {
                    Jval body = parseBody(request);
                    exchange.sendJson(200, bridge.logicSetLinks(id, body.get("links")));
                    return;
                }
                throw methodNotAllowed("GET, POST");
            }
            requireMethod(method, "GET");
            exchange.sendJson(200, bridge.logicProcessorJson(parseId(rest, "processor")));
            return;
        }
        if (path.equals("/v1/schematics/create")) {
            requireMethod(method, "POST");
            exchange.sendJson(200, bridge.schematicCreate(parseBody(request)));
            return;
        }
        if (path.equals("/v1/schematics/rotate")) {
            requireMethod(method, "POST");
            Jval body = parseBody(request);
            Jval base64Value = body.get("base64");
            if (base64Value == null || base64Value.isNull()) {
                throw new ApiException(400, "bad_request", "Missing field: base64");
            }
            Jval rotationValue = body.get("rotation");
            if (rotationValue == null || rotationValue.isNull() || !rotationValue.isNumber()) {
                throw new ApiException(400, "bad_request", "Missing numeric field: rotation");
            }
            exchange.sendJson(200, bridge.schematicRotate(base64Value.asString(), rotationValue.asInt()));
            return;
        }
        if (path.equals("/v1/config/schema")) {
            requireMethod(method, "GET");
            int buildingId = request.paramInt("buildingId", -1);
            int x = request.paramInt("x", -1);
            int y = request.paramInt("y", -1);
            String block = request.param("block", "");
            exchange.sendJson(200, bridge.configSchemaJson(buildingId, x, y, block));
            return;
        }
        if (path.equals("/v1/frame")) {
            requireMethod(method, "GET");
            String format = request.param("format", "png");
            int width = request.paramInt("width", 0);
            int height = request.paramInt("height", 0);
            exchange.sendJson(200, bridge.frameJson(format, width, height));
            return;
        }
        if (path.equals("/v1/actions")) {
            if ("GET".equals(method)) {
                exchange.sendJson(200, bridge.actionsList());
                return;
            }
            if ("POST".equals(method)) {
                Jval body = parseBody(request);
                exchange.sendJson(200, bridge.actionCreate(body));
                return;
            }
            throw methodNotAllowed("GET, POST");
        }
        if (path.startsWith("/v1/actions/")) {
            String rest = path.substring("/v1/actions/".length());
            if (rest.endsWith("/cancel")) {
                requireMethod(method, "POST");
                String id = rest.substring(0, rest.length() - "/cancel".length());
                exchange.sendJson(200, bridge.actionCancel(id));
                return;
            }
            requireMethod(method, "GET");
            exchange.sendJson(200, bridge.actionGet(rest));
            return;
        }
        if (path.equals("/v1/events")) {
            requireMethod(method, "GET");
            long since = request.paramLong("since", -1);
            String types = request.param("types", "");
            long timeoutMs = request.paramLong("timeoutMs", 0);
            int max = request.paramInt("max", 100);
            exchange.sendJson(200, bridge.eventsBatch(since, types, timeoutMs, max));
            return;
        }
        if (path.equals("/v1/stream")) {
            requireMethod(method, "GET");
            long since = request.paramLong("since", -1);
            String types = request.param("types", "");
            long heartbeatMs = request.paramLong("heartbeatMs", 10000);
            long maxSeconds = request.paramLong("maxSeconds", 0);
            OutputStream stream = exchange.startStream(200, "application/x-ndjson; charset=utf-8");
            try {
                bridge.streamEvents(stream, since, types, heartbeatMs, maxSeconds > 0 ? maxSeconds * 1000L : 0);
            } catch (IOException ignored) {
                // Client closed the stream.
            }
            return;
        }
        throw new ApiException(404, "not_found", "No such endpoint: " + path);
    }

    private static void requireMethod(String actual, String expected) throws ApiException {
        if (!expected.equals(actual)) throw methodNotAllowed(expected);
    }

    private static ApiException methodNotAllowed(String allowed) {
        return new ApiException(405, "method_not_allowed", "Allowed methods: " + allowed);
    }

    private static int requiredInt(HttpRequest request, String name) throws ApiException {
        String raw = request.query.get(name);
        if (raw == null || raw.isEmpty()) throw new ApiException(400, "bad_request", "Missing query parameter: " + name);
        try {
            return Integer.parseInt(raw);
        } catch (NumberFormatException error) {
            throw new ApiException(400, "bad_request", "Invalid integer parameter: " + name);
        }
    }

    private static int parseId(String raw, String label) throws ApiException {
        try {
            return Integer.parseInt(raw);
        } catch (NumberFormatException error) {
            throw new ApiException(400, "bad_request", "Invalid " + label + " id: " + raw);
        }
    }

    private static String decode(String raw) {
        try {
            return URLDecoder.decode(raw, StandardCharsets.UTF_8);
        } catch (IllegalArgumentException ignored) {
            return raw;
        }
    }

    private static String requiredBodyString(Jval body, String field) throws ApiException {
        Jval value = body.get(field);
        if (value == null || value.isNull()) {
            throw new ApiException(400, "bad_request", "Missing field: " + field);
        }
        return value.asString();
    }

    private static int requiredBodyInt(Jval body, String field) throws ApiException {
        Jval value = body.get(field);
        if (value == null || !value.isNumber()) {
            throw new ApiException(400, "bad_request", "Missing numeric field: " + field);
        }
        return value.asInt();
    }

    private static Jval parseBody(HttpRequest request) throws ApiException {
        String text = request.bodyString();
        if (text == null || text.trim().isEmpty()) return Jval.newObject();
        try {
            Jval value = Jval.read(text);
            if (value == null || !value.isObject()) {
                throw new ApiException(400, "bad_json", "JSON body must be an object");
            }
            return value;
        } catch (ApiException error) {
            throw error;
        } catch (Throwable error) {
            throw new ApiException(400, "bad_json", "Invalid JSON: " + error.getMessage());
        }
    }
}
