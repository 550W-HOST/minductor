package minductor;

import arc.util.Log;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.SocketException;
import java.net.SocketTimeoutException;
import java.nio.charset.StandardCharsets;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ThreadFactory;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Opt-in single-port multiplexer: exposes Mindustry's game port (TCP+UDP) while also
 * routing plain HTTP requests on the same TCP port to the mod's loopback HTTP bridge.
 *
 * TCP classification is best-effort: HTTP requests start with an uppercase ASCII method
 * (e.g. "GET ", "POST ") while Mindustry clients send ArcNet frames (binary length prefix).
 * Game UDP traffic is forwarded through per-client sockets so the real server still sees
 * distinct UDP endpoints.
 */
final class GamePortMux {
    private static final byte[][] HTTP_PREFIXES = {
            "GET ".getBytes(StandardCharsets.US_ASCII),
            "POST ".getBytes(StandardCharsets.US_ASCII),
            "HEAD ".getBytes(StandardCharsets.US_ASCII),
            "PUT ".getBytes(StandardCharsets.US_ASCII),
            "DELETE ".getBytes(StandardCharsets.US_ASCII),
            "OPTIONS ".getBytes(StandardCharsets.US_ASCII),
            "PATCH ".getBytes(StandardCharsets.US_ASCII),
            "CONNECT ".getBytes(StandardCharsets.US_ASCII),
            "TRACE ".getBytes(StandardCharsets.US_ASCII),
            "PRI ".getBytes(StandardCharsets.US_ASCII)
    };
    private static final int HTTP_SNIFF_TIMEOUT_MS = 200;
    private static final int UDP_CLIENT_IDLE_MS = 120_000;

    private final int externalPort;
    private final int internalGamePort;
    private final int internalHttpPort;
    private volatile boolean running;
    private ServerSocket tcpServer;
    private DatagramSocket udpExternal;
    private Thread acceptThread;
    private Thread udpThread;
    private ExecutorService pool;
    private final Map<String, UdpForwarder> udpForwards = new ConcurrentHashMap<>();

    GamePortMux(int externalPort, int internalGamePort, int internalHttpPort) {
        this.externalPort = externalPort;
        this.internalGamePort = internalGamePort;
        this.internalHttpPort = internalHttpPort;
    }

    void start() throws IOException {
        tcpServer = new ServerSocket();
        tcpServer.setReuseAddress(true);
        tcpServer.bind(new InetSocketAddress(externalPort), 128);
        try {
            udpExternal = new DatagramSocket(new InetSocketAddress(externalPort));
        } catch (IOException error) {
            try {
                tcpServer.close();
            } catch (IOException ignored) {
            }
            throw error;
        }
        running = true;
        AtomicInteger counter = new AtomicInteger();
        ThreadFactory factory = runnable -> {
            Thread thread = new Thread(runnable, "minductor-mux-" + counter.incrementAndGet());
            thread.setDaemon(true);
            return thread;
        };
        pool = Executors.newCachedThreadPool(factory);

        acceptThread = new Thread(this::acceptLoop, "minductor-mux-tcp");
        acceptThread.setDaemon(true);
        acceptThread.start();

        udpThread = new Thread(this::udpLoop, "minductor-mux-udp");
        udpThread.setDaemon(true);
        udpThread.start();
    }

    void close() {
        running = false;
        if (tcpServer != null) {
            try {
                tcpServer.close();
            } catch (IOException ignored) {
            }
        }
        if (udpExternal != null) udpExternal.close();
        if (pool != null) pool.shutdownNow();
        for (UdpForwarder forwarder : udpForwards.values()) {
            forwarder.close();
        }
        udpForwards.clear();
    }

    private void acceptLoop() {
        while (running) {
            try {
                Socket client = tcpServer.accept();
                if (client == null) continue;
                try {
                    pool.execute(() -> handleTcp(client));
                } catch (RuntimeException rejected) {
                    try {
                        client.close();
                    } catch (IOException ignored) {
                    }
                }
            } catch (SocketException closed) {
                if (running) {
                    // Listener closed unexpectedly; stop loop to avoid busy spinning.
                    Log.err("[minductor] game-port mux TCP closed: " + closed.getMessage());
                }
                return;
            } catch (IOException error) {
                if (running) Log.err("[minductor] game-port mux accept error: " + error);
            }
        }
    }

    private void handleTcp(Socket client) {
        Socket upstream = null;
        try {
            client.setTcpNoDelay(true);
            client.setSoTimeout(HTTP_SNIFF_TIMEOUT_MS);
            InputStream in = client.getInputStream();
            byte[] prefix = new byte[16];
            int length = 0;
            boolean decided = false;
            boolean http = false;
            while (!decided && length < prefix.length) {
                int value;
                try {
                    value = in.read();
                } catch (SocketTimeoutException timeout) {
                    decided = true;
                    break;
                }
                if (value < 0) {
                    client.close();
                    return;
                }
                prefix[length++] = (byte) value;
                boolean possible = false;
                boolean exact = false;
                for (byte[] method : HTTP_PREFIXES) {
                    if (length <= method.length) {
                        boolean matches = true;
                        for (int i = 0; i < length; i++) {
                            if (prefix[i] != method[i]) {
                                matches = false;
                                break;
                            }
                        }
                        if (matches) {
                            possible = true;
                            if (length == method.length) exact = true;
                        }
                    }
                }
                if (exact) {
                    http = true;
                    decided = true;
                } else if (!possible) {
                    decided = true;
                }
            }
            client.setSoTimeout(0);
            int targetPort = http ? internalHttpPort : internalGamePort;
            upstream = new Socket();
            upstream.connect(new InetSocketAddress("127.0.0.1", targetPort), 3000);
            upstream.setTcpNoDelay(true);
            OutputStream out = upstream.getOutputStream();
            if (length > 0) out.write(prefix, 0, length);
            out.flush();
            final Socket up = upstream;
            Thread back = new Thread(() -> copy(up, client), "minductor-mux-down");
            back.setDaemon(true);
            back.start();
            copy(client, up);
            try {
                up.shutdownOutput();
            } catch (IOException ignored) {
            }
            back.join(30_000);
        } catch (Throwable error) {
            // Client disconnects/classification edge cases are normal; only log at debug-ish level.
            if (running) Log.debug("[minductor] game-port mux TCP error: " + error);
        } finally {
            try {
                client.close();
            } catch (IOException ignored) {
            }
            if (upstream != null) {
                try {
                    upstream.close();
                } catch (IOException ignored) {
                }
            }
        }
    }

    private static void copy(Socket source, Socket destination) {
        try {
            InputStream in = source.getInputStream();
            OutputStream out = destination.getOutputStream();
            byte[] buffer = new byte[8192];
            int read;
            while ((read = in.read(buffer)) >= 0) {
                if (read == 0) continue;
                out.write(buffer, 0, read);
                out.flush();
            }
        } catch (IOException ignored) {
        }
    }

    private void udpLoop() {
        byte[] buffer = new byte[65535];
        while (running) {
            try {
                udpExternal.setSoTimeout(1000);
                DatagramPacket packet = new DatagramPacket(buffer, buffer.length);
                udpExternal.receive(packet);
                InetSocketAddress client = new InetSocketAddress(packet.getAddress(), packet.getPort());
                String key = packet.getAddress().getHostAddress() + ":" + packet.getPort();
                UdpForwarder forwarder = udpForwards.get(key);
                if (forwarder == null) {
                    UdpForwarder created = new UdpForwarder(client);
                    UdpForwarder previous = udpForwards.putIfAbsent(key, created);
                    if (previous != null) {
                        created.close();
                        forwarder = previous;
                    } else {
                        forwarder = created;
                    }
                }
                forwarder.send(packet.getData(), packet.getLength());
            } catch (SocketTimeoutException ignored) {
                long now = System.currentTimeMillis();
                for (Map.Entry<String, UdpForwarder> entry : udpForwards.entrySet()) {
                    if (now - entry.getValue().lastActivity > UDP_CLIENT_IDLE_MS) {
                        UdpForwarder removed = udpForwards.remove(entry.getKey());
                        if (removed != null) removed.close();
                    }
                }
            } catch (SocketException closed) {
                return;
            } catch (IOException error) {
                if (running) Log.err("[minductor] game-port mux UDP error: " + error);
            }
        }
    }

    private final class UdpForwarder {
        private final InetSocketAddress client;
        private final DatagramSocket upstream;
        private final Thread thread;
        private volatile long lastActivity = System.currentTimeMillis();

        UdpForwarder(InetSocketAddress client) throws IOException {
            this.client = client;
            this.upstream = new DatagramSocket();
            this.upstream.connect(new InetSocketAddress("127.0.0.1", internalGamePort));
            this.thread = new Thread(this::receiveLoop, "minductor-mux-udp-fwd");
            this.thread.setDaemon(true);
            this.thread.start();
        }

        void send(byte[] data, int length) {
            lastActivity = System.currentTimeMillis();
            try {
                upstream.send(new DatagramPacket(data, length));
            } catch (IOException ignored) {
            }
        }

        private void receiveLoop() {
            byte[] buffer = new byte[65535];
            while (running && !upstream.isClosed()) {
                try {
                    DatagramPacket packet = new DatagramPacket(buffer, buffer.length);
                    upstream.receive(packet);
                    lastActivity = System.currentTimeMillis();
                    udpExternal.send(new DatagramPacket(packet.getData(), packet.getLength(), client));
                } catch (IOException closed) {
                    if (upstream.isClosed()) return;
                }
            }
        }

        void close() {
            upstream.close();
        }
    }

    static int findFreeInternalPort() throws IOException {
        for (int attempt = 0; attempt < 100; attempt++) {
            int port = 40000 + (int) (Math.random() * 20000);
            ServerSocket tcp = null;
            DatagramSocket udp = null;
            try {
                tcp = new ServerSocket();
                tcp.setReuseAddress(false);
                tcp.bind(new InetSocketAddress(port));
                udp = new DatagramSocket(new InetSocketAddress(port));
                return port;
            } catch (IOException busy) {
                // try another port
            } finally {
                try {
                    if (tcp != null) tcp.close();
                } catch (IOException ignored) {
                }
                if (udp != null) udp.close();
            }
        }
        throw new IOException("unable to find a free internal game port");
    }
}
