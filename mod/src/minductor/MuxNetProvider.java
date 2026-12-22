package minductor;

import arc.func.Cons;
import arc.net.Server;
import arc.util.Log;
import mindustry.net.Host;
import mindustry.net.Net;
import mindustry.net.NetConnection;

import java.io.IOException;
import java.util.function.IntConsumer;

/** Wraps ArcNetProvider to bind the game server internally and multiplex HTTP on the public port. */
final class MuxNetProvider implements Net.NetProvider {
    private final Net.NetProvider delegate;
    private final int httpPort;
    private final IntConsumer mounted;
    private GamePortMux mux;

    MuxNetProvider(Net.NetProvider delegate, int httpPort, IntConsumer mounted) {
        this.delegate = delegate;
        this.httpPort = httpPort;
        this.mounted = mounted;
    }

    @Override
    public void sendAllServer(Object packet, Iterable<NetConnection> connections, boolean reliable) {
        delegate.sendAllServer(packet, connections, reliable);
    }

    @Override
    public void sendAllServer(Object packet, boolean reliable) {
        delegate.sendAllServer(packet, reliable);
    }

    @Override
    public void sendExceptServer(NetConnection connection, Object packet, boolean reliable) {
        delegate.sendExceptServer(connection, packet, reliable);
    }

    @Override
    public void connectClient(String ip, int port, Runnable success) throws IOException {
        delegate.connectClient(ip, port, success);
    }

    @Override
    public void sendClient(Object packet, boolean reliable) {
        delegate.sendClient(packet, reliable);
    }

    @Override
    public void disconnectClient() {
        delegate.disconnectClient();
    }

    @Override
    public void discoverServers(Cons<Host> cons, Runnable done) {
        delegate.discoverServers(cons, done);
    }

    @Override
    public void pingHost(String ip, int port, Cons<Host> success, Cons<Exception> failure) {
        delegate.pingHost(ip, port, success, failure);
    }

    @Override
    public void hostServer(int externalPort) throws IOException {
        closeServer();
        int internalGamePort = GamePortMux.findFreeInternalPort();
        GamePortMux created = new GamePortMux(externalPort, internalGamePort, httpPort);
        created.start();
        try {
            delegate.hostServer(internalGamePort);
        } catch (IOException | RuntimeException error) {
            created.close();
            throw error;
        }
        mux = created;
        Log.info("[minductor] game port multiplexed: public=" + externalPort + " http->127.0.0.1:"
                + httpPort + " game->127.0.0.1:" + internalGamePort);
        if (mounted != null) mounted.accept(externalPort);
    }

    @Override
    public Iterable<? extends NetConnection> getConnections() {
        return delegate.getConnections();
    }

    @Override
    public void closeServer() {
        if (mux != null) {
            mux.close();
            mux = null;
        }
        delegate.closeServer();
    }

    @Override
    public void dispose() {
        if (mux != null) {
            mux.close();
            mux = null;
        }
        delegate.dispose();
    }

    @Override
    public void setConnectFilter(Server.ServerConnectFilter filter) {
        delegate.setConnectFilter(filter);
    }

    @Override
    public Server.ServerConnectFilter getConnectFilter() {
        return delegate.getConnectFilter();
    }
}
