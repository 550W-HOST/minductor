package minductor;

import arc.util.Log;
import mindustry.mod.Mod;

/** Mindustry mod entry point: installs the agent bridge. */
public class MinductorMod extends Mod {
    private GameBridge bridge;
    private BridgeServer server;

    @Override
    public void loadContent() {
        bridge = new GameBridge();
        bridge.loadContent();
    }

    @Override
    public void init() {
        if ("1".equals(System.getenv("MINDUCTOR_DISABLE"))) {
            Log.info("[minductor] bridge disabled via MINDUCTOR_DISABLE=1");
            return;
        }
        if (bridge == null) bridge = new GameBridge();
        bridge.init();

        String host = env("MINDUCTOR_BIND", "127.0.0.1");
        int port = parseInt(env("MINDUCTOR_PORT", "47600"), 47600);
        try {
            server = new BridgeServer(bridge, host, port);
            server.start();
            bridge.setHttpCall(server::stop);
            Runtime.getRuntime().addShutdownHook(new Thread(bridge::shutdown, "minductor-shutdown"));
            Log.info("[minductor] mod ready (v" + GameBridge.MOD_VERSION + "), session=" + bridge.sessionId());
        } catch (Throwable error) {
            Log.err("[minductor] failed to start HTTP bridge on " + host + ":" + port, error);
        }
    }

    private static String env(String name, String fallback) {
        String value = System.getenv(name);
        return value == null || value.isEmpty() ? fallback : value;
    }

    private static int parseInt(String raw, int fallback) {
        try {
            return Integer.parseInt(raw);
        } catch (NumberFormatException ignored) {
            return fallback;
        }
    }
}
