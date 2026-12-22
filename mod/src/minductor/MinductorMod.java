package minductor;

import arc.util.Log;
import mindustry.Vars;
import mindustry.mod.Mod;
import mindustry.net.Net;

import java.lang.reflect.Field;
import java.util.function.IntConsumer;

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

        boolean mountGamePort = "1".equals(env("MINDUCTOR_MOUNT_GAME_PORT", "0"));
        String host = env("MINDUCTOR_BIND", "127.0.0.1");
        int port = parseInt(env("MINDUCTOR_PORT", "47600"), 47600);
        if (mountGamePort) {
            try {
                startMounted();
                Runtime.getRuntime().addShutdownHook(new Thread(bridge::shutdown, "minductor-shutdown"));
                Log.info("[minductor] mod ready (v" + GameBridge.MOD_VERSION + "), session="
                        + bridge.sessionId() + " (HTTP mounted on game port)");
                return;
            } catch (Throwable error) {
                Log.err("[minductor] failed to mount HTTP bridge on game port; falling back to dedicated port", error);
            }
        }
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

    private void startMounted() throws Exception {
        String advertiseHost = env("MINDUCTOR_BIND", "127.0.0.1");
        BridgeServer mounted = new BridgeServer(bridge, "127.0.0.1", 0);
        mounted.start(false);
        int httpPort = mounted.port();
        IntConsumer onMounted = externalPort -> {
            try {
                bridge.writeDiscovery(externalPort, advertiseHost);
            } catch (Throwable error) {
                Log.err("[minductor] failed to write discovery for mounted port " + externalPort, error);
            }
            Log.info("[minductor] HTTP bridge mounted on game port " + externalPort
                    + " (internal http=127.0.0.1:" + httpPort + ")");
        };
        MuxNetProvider wrapper;
        try {
            wrapper = installMuxProvider(httpPort, onMounted);
        } catch (Throwable error) {
            mounted.stop();
            throw error;
        }
        server = mounted;
        // Best-effort cleanup when bridge.shutdown() runs from the JVM shutdown hook.
        bridge.setHttpCall(() -> {
            mounted.stop();
        });
    }

    private MuxNetProvider installMuxProvider(int httpPort, IntConsumer onMounted) throws Exception {
        Net net = Vars.net;
        if (net == null) throw new IllegalStateException("Vars.net is not initialized");
        Field field = Net.class.getDeclaredField("provider");
        field.setAccessible(true);
        Object original = field.get(net);
        if (!(original instanceof Net.NetProvider)) {
            throw new IllegalStateException("unexpected Net provider: " + original);
        }
        MuxNetProvider wrapper = new MuxNetProvider((Net.NetProvider) original, httpPort, onMounted);
        field.set(net, wrapper);
        Log.info("[minductor] installed game-port mux NetProvider (mounting HTTP on first server host)");
        return wrapper;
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
