package minductor;

import arc.net.NetListener;
import arc.net.NetSerializer;
import arc.net.Server;
import arc.net.ServerDiscoveryHandler;
import arc.util.Log;
import mindustry.net.ArcNetProvider;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.net.StandardSocketOptions;
import java.nio.ByteBuffer;
import java.nio.channels.ClosedChannelException;
import java.nio.channels.SelectionKey;
import java.nio.channels.Selector;
import java.nio.channels.ServerSocketChannel;
import java.nio.channels.SocketChannel;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.ConcurrentLinkedQueue;
import java.util.concurrent.TimeUnit;
import java.util.function.IntConsumer;

/**
 * Opt-in single-port mode: the Mindustry game server binds the public TCP+UDP port
 * directly (so game connections keep their real source IP and UDP endpoints), while
 * accepted TCP connections are classified here before being handed to ArcNet:
 * plain HTTP requests are proxied to the mod's loopback HTTP bridge, everything else
 * is passed untouched to ArcNet's private acceptOperation on the server update thread.
 */
final class MuxServer extends Server {
    private static final long HTTP_SNIFF_TIMEOUT_NANOS = TimeUnit.MILLISECONDS.toNanos(200);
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

    private static final Field SERVER_CHANNEL_FIELD;
    private static final Field SELECTOR_FIELD;
    private static final Method ACCEPT_OPERATION;

    static {
        try {
            SERVER_CHANNEL_FIELD = Server.class.getDeclaredField("serverChannel");
            SERVER_CHANNEL_FIELD.setAccessible(true);
            SELECTOR_FIELD = Server.class.getDeclaredField("selector");
            SELECTOR_FIELD.setAccessible(true);
            ACCEPT_OPERATION = Server.class.getDeclaredMethod("acceptOperation", SocketChannel.class);
            ACCEPT_OPERATION.setAccessible(true);
        } catch (Throwable error) {
            throw new ExceptionInInitializerError(error);
        }
    }

    private final int internalHttpPort;
    private final IntConsumer onBound;
    private final ConcurrentLinkedQueue<SocketChannel> gameQueue = new ConcurrentLinkedQueue<>();
    private volatile boolean running;
    private volatile ServerSocketChannel acceptChannel;
    private volatile Selector selector;
    private volatile Thread acceptThread;

    private MuxServer(int writeBufferSize, int objectBufferSize, NetSerializer serializer,
                      int internalHttpPort, IntConsumer onBound) {
        super(writeBufferSize, objectBufferSize, serializer);
        this.internalHttpPort = internalHttpPort;
        this.onBound = onBound;
    }

    static MuxServer install(ArcNetProvider provider, int httpPort, IntConsumer onBound) throws Exception {
        Field serverField = ArcNetProvider.class.getDeclaredField("server");
        serverField.setAccessible(true);
        Object originalObj = serverField.get(provider);
        if (!(originalObj instanceof Server)) {
            throw new IllegalStateException("unexpected ArcNetProvider.server: " + originalObj);
        }
        Server original = (Server) originalObj;
        int writeBufferSize = (int) getField(original, "writeBufferSize");
        int objectBufferSize = (int) getField(original, "objectBufferSize");
        NetSerializer serializer = (NetSerializer) getField(original, "serializer");
        MuxServer mux = new MuxServer(writeBufferSize, objectBufferSize, serializer, httpPort, onBound);
        Object multicastGroup = getField(original, "multicastGroup");
        int multicastPort = (int) getField(original, "multicastPort");
        if (multicastGroup instanceof InetAddress) {
            mux.setMulticast(((InetAddress) multicastGroup).getHostAddress(), multicastPort);
        }
        Object discoveryHandler = getField(original, "discoveryHandler");
        if (discoveryHandler instanceof ServerDiscoveryHandler) {
            mux.setDiscoveryHandler((ServerDiscoveryHandler) discoveryHandler);
        }
        Object listenersObj = getField(original, "listeners");
        if (listenersObj instanceof NetListener[]) {
            NetListener[] listeners = (NetListener[]) listenersObj;
            // addListener inserts at index 0, so add in reverse to preserve dispatch order.
            for (int i = listeners.length - 1; i >= 0; i--) {
                if (listeners[i] != null) mux.addListener(listeners[i]);
            }
        }
        mux.setConnectFilter(original.getConnectFilter());
        serverField.set(provider, mux);
        return mux;
    }

    private static Object getField(Object target, String name) throws Exception {
        Field field = Server.class.getDeclaredField(name);
        field.setAccessible(true);
        return field.get(target);
    }

    @Override
    public void bind(int tcpPort, int udpPort) throws IOException {
        super.bind(tcpPort, udpPort);
        Selector sel = (Selector) readOwn(SELECTOR_FIELD);
        ServerSocketChannel channel = (ServerSocketChannel) readOwn(SERVER_CHANNEL_FIELD);
        if (sel == null || channel == null) throw new IOException("ArcNet server did not expose selector/channel");
        SelectionKey acceptKey = channel.keyFor(sel);
        if (acceptKey != null) acceptKey.cancel();
        // Flush key cancellation so the channel can switch from non-blocking to blocking accept.
        sel.selectNow();
        channel.configureBlocking(true);
        selector = sel;
        acceptChannel = channel;
        running = true;
        Thread thread = new Thread(this::acceptLoop, "minductor-mux-accept");
        thread.setDaemon(true);
        acceptThread = thread;
        thread.start();
        if (onBound != null) onBound.accept(tcpPort);
    }

    private Object readOwn(Field field) throws IOException {
        try {
            return field.get(this);
        } catch (IllegalAccessException error) {
            throw new IOException("cannot read ArcNet server field " + field.getName(), error);
        }
    }

    @Override
    public void update(int timeoutMillis) throws IOException {
        int handed = drainGameQueue();
        Selector sel = selector;
        if (handed > 0 && sel != null) sel.wakeup();
        super.update(timeoutMillis);
    }

    private int drainGameQueue() {
        int count = 0;
        SocketChannel channel;
        while ((channel = gameQueue.poll()) != null) {
            try {
                ACCEPT_OPERATION.invoke(this, channel);
                count++;
            } catch (Throwable error) {
                Throwable cause = error.getCause() != null ? error.getCause() : error;
                Log.err("[minductor] failed to hand game connection to ArcNet: " + cause);
                closeQuietly(channel);
            }
        }
        return count;
    }

    private void acceptLoop() {
        while (running) {
            SocketChannel channel;
            try {
                channel = acceptChannel.accept();
            } catch (ClosedChannelException closed) {
                return;
            } catch (IOException error) {
                if (!running) return;
                Log.debug("[minductor] mux accept error: " + error);
                continue;
            }
            if (channel == null) continue;
            Thread classifier = new Thread(() -> classify(channel), "minductor-mux-classify");
            classifier.setDaemon(true);
            classifier.start();
        }
    }

    private void classify(SocketChannel channel) {
        try {
            channel.configureBlocking(false);
            ByteBuffer buffer = ByteBuffer.allocate(16);
            byte[] prefix = new byte[16];
            int length = 0;
            boolean decided = false;
            boolean http = false;
            long deadline = System.nanoTime() + HTTP_SNIFF_TIMEOUT_NANOS;
            while (!decided && System.nanoTime() < deadline) {
                buffer.clear();
                int read = channel.read(buffer);
                if (read > 0) {
                    buffer.flip();
                    while (buffer.hasRemaining() && length < prefix.length) {
                        prefix[length++] = buffer.get();
                    }
                    boolean possible = false;
                    boolean exact = false;
                    outer:
                    for (byte[] method : HTTP_PREFIXES) {
                        int compare = Math.min(length, method.length);
                        for (int i = 0; i < compare; i++) {
                            if (prefix[i] != method[i]) continue outer;
                        }
                        possible = true;
                        if (length >= method.length) exact = true;
                    }
                    if (exact) {
                        http = true;
                        decided = true;
                    } else if (!possible || length >= prefix.length) {
                        http = false;
                        decided = true;
                    }
                } else if (read < 0) {
                    closeQuietly(channel);
                    return;
                } else {
                    Thread.sleep(2);
                }
            }
            if (!decided) {
                // No bytes means a game client waiting for ArcNet's RegisterTCP handshake.
                // A partial HTTP method prefix at timeout is treated as HTTP so slow links work.
                http = length > 0;
            }
            if (http) {
                handleHttp(channel, prefix, length);
            } else if (length == 0) {
                channel.configureBlocking(false);
                Log.debug("[minductor] mux game TCP from " + channel.getRemoteAddress());
                gameQueue.add(channel);
                Selector sel = selector;
                if (sel != null) sel.wakeup();
            } else {
                // Non-HTTP bytes arrived before the game handshake; this mod's mux protocol cannot
                // replay consumed bytes into ArcNet, so close instead of corrupting the stream.
                Log.debug("[minductor] closing client that sent non-HTTP bytes before game handshake");
                closeQuietly(channel);
            }
        } catch (Throwable error) {
            Log.debug("[minductor] mux classify error: " + error);
            closeQuietly(channel);
        }
    }

    private void handleHttp(SocketChannel channel, byte[] prefix, int length) {
        Socket upstream = null;
        try {
            channel.configureBlocking(true);
            channel.setOption(StandardSocketOptions.TCP_NODELAY, true);
            upstream = new Socket();
            upstream.connect(new InetSocketAddress("127.0.0.1", internalHttpPort), 3000);
            upstream.setTcpNoDelay(true);
            OutputStream upOut = upstream.getOutputStream();
            if (length > 0) upOut.write(prefix, 0, length);
            upOut.flush();
            InputStream upIn = upstream.getInputStream();
            final Socket up = upstream;
            final SocketChannel clientChannel = channel;
            Thread back = new Thread(() -> copyStreamToChannel(upIn, clientChannel), "minductor-mux-http-down");
            back.setDaemon(true);
            back.start();
            copyChannelToStream(clientChannel, upOut);
            try {
                up.shutdownOutput();
            } catch (IOException ignored) {
            }
            back.join(10_000);
            closeQuietly(clientChannel);
            closeQuietly(up);
        } catch (Throwable error) {
            Log.err("[minductor] mux HTTP proxy error: " + error);
            closeQuietly(channel);
            if (upstream != null) closeQuietly(upstream);
        }
    }

    private static void copyChannelToStream(SocketChannel channel, OutputStream out) {
        try {
            ByteBuffer buffer = ByteBuffer.allocate(8192);
            while (true) {
                buffer.clear();
                int read = channel.read(buffer);
                if (read < 0) return;
                if (read == 0) {
                    Thread.sleep(1);
                    continue;
                }
                out.write(buffer.array(), 0, read);
                out.flush();
            }
        } catch (Throwable ignored) {
        }
    }

    private static void copyStreamToChannel(InputStream in, SocketChannel channel) {
        try {
            byte[] buffer = new byte[8192];
            int read;
            while ((read = in.read(buffer)) >= 0) {
                if (read == 0) continue;
                ByteBuffer out = ByteBuffer.wrap(buffer, 0, read);
                while (out.hasRemaining()) channel.write(out);
            }
        } catch (Throwable ignored) {
        }
    }

    private static void closeQuietly(SocketChannel channel) {
        if (channel == null) return;
        try {
            channel.close();
        } catch (IOException ignored) {
        }
    }

    private static void closeQuietly(Socket socket) {
        if (socket == null) return;
        try {
            socket.close();
        } catch (IOException ignored) {
        }
    }

    @Override
    public void close() {
        running = false;
        Thread thread = acceptThread;
        acceptThread = null;
        if (thread != null) thread.interrupt();
        ServerSocketChannel channel = acceptChannel;
        acceptChannel = null;
        if (channel != null) {
            try {
                channel.close();
            } catch (IOException ignored) {
            }
        }
        SocketChannel queued;
        while ((queued = gameQueue.poll()) != null) {
            closeQuietly(queued);
        }
        super.close();
    }
}
