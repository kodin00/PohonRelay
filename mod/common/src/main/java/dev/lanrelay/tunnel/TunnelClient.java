package dev.lanrelay.tunnel;

import com.google.gson.JsonNull;
import com.google.gson.JsonObject;
import com.google.gson.JsonPrimitive;

import java.io.BufferedInputStream;
import java.io.DataInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.util.Objects;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Client side of lanrelay protocol v1 (see PROTOCOL.md). Minecraft-independent.
 * <p>
 * {@link #start()} returns immediately; connecting, the hello/welcome exchange, the reader loop, keepalive
 * and all per-player work connections run on virtual threads. {@link #stop()} closes everything.
 * A client instance can be started once.
 */
public final class TunnelClient {
    public static final int PROTOCOL_VERSION = 1;
    public static final int CONNECT_TIMEOUT_MS = 10_000;
    public static final long PING_INTERVAL_NANOS = TimeUnit.SECONDS.toNanos(10);
    public static final long DEAD_AFTER_NANOS = TimeUnit.SECONDS.toNanos(30);

    /** Minimal logging hook so this package stays free of logging-framework dependencies. */
    public interface Log {
        void info(String message);

        void warn(String message, Throwable error);
    }

    private static final Log STDERR_LOG = new Log() {
        @Override
        public void info(String message) {
            System.err.println("[lanrelay] " + message);
        }

        @Override
        public void warn(String message, Throwable error) {
            System.err.println("[lanrelay] WARN " + message + (error != null ? ": " + error : ""));
        }
    };

    private final String relayHost;
    private final int controlPort;
    private final String token;
    private final int lanPort;
    private final TunnelListener listener;

    private volatile String modVersion = "0.1.0";
    private volatile String mcVersion = "unknown";
    private volatile Log log = STDERR_LOG;

    private final AtomicBoolean started = new AtomicBoolean();
    private final AtomicBoolean closedNotified = new AtomicBoolean();
    private final AtomicReference<String> closeReason = new AtomicReference<>();
    private volatile boolean stopped;

    private volatile Socket controlSocket;
    private final Object writeLock = new Object();
    private OutputStream controlOut; // guarded by writeLock

    private volatile String sessionId;
    private volatile String domain;
    private volatile long lastReceivedNanos;
    private final Set<Socket> workSockets = ConcurrentHashMap.newKeySet();

    /**
     * @param relayHost   relay hostname or IP
     * @param controlPort relay control port (default 25575)
     * @param token       auth token, or {@code null} for none (sent as JSON null)
     * @param lanPort     local port the integrated server listens on
     * @param listener    callbacks, invoked from background threads
     */
    public TunnelClient(String relayHost, int controlPort, String token, int lanPort, TunnelListener listener) {
        this.relayHost = Objects.requireNonNull(relayHost, "relayHost");
        if (controlPort < 1 || controlPort > 65535) {
            throw new IllegalArgumentException("controlPort out of range: " + controlPort);
        }
        if (lanPort < 1 || lanPort > 65535) {
            throw new IllegalArgumentException("lanPort out of range: " + lanPort);
        }
        this.controlPort = controlPort;
        this.token = token;
        this.lanPort = lanPort;
        this.listener = Objects.requireNonNull(listener, "listener");
    }

    /** Sets the {@code mod_version} / {@code mc_version} sent in hello. Call before {@link #start()}. */
    public TunnelClient versions(String modVersion, String mcVersion) {
        this.modVersion = Objects.requireNonNull(modVersion);
        this.mcVersion = Objects.requireNonNull(mcVersion);
        return this;
    }

    public TunnelClient log(Log log) {
        this.log = Objects.requireNonNull(log);
        return this;
    }

    /** Domain assigned by the relay, or {@code null} before welcome. */
    public String domain() {
        return domain;
    }

    public int lanPort() {
        return lanPort;
    }

    public boolean isRunning() {
        return started.get() && !closedNotified.get();
    }

    /** Starts the tunnel in the background. Returns immediately. */
    public void start() {
        if (!started.compareAndSet(false, true)) {
            throw new IllegalStateException("TunnelClient already started");
        }
        Thread.ofVirtual().name("lanrelay-control").start(this::runControl);
    }

    /** Closes the control connection and all player connections. Idempotent; safe from any thread. */
    public void stop() {
        shutdown("Stopped");
    }

    // ------------------------------------------------------------------------------------------------
    // Control connection

    private void runControl() {
        String reason = null;
        try {
            Socket socket = newSocket();
            controlSocket = socket;
            if (stopped) {
                return; // stop() raced with start(); finally block reports closure
            }
            socket.connect(new InetSocketAddress(relayHost, controlPort), CONNECT_TIMEOUT_MS);
            log.info("Connected to relay " + relayHost + ":" + controlPort);

            DataInputStream in = new DataInputStream(new BufferedInputStream(socket.getInputStream()));
            synchronized (writeLock) {
                controlOut = socket.getOutputStream();
            }

            JsonObject hello = new JsonObject();
            hello.addProperty("type", "hello");
            hello.addProperty("protocol", PROTOCOL_VERSION);
            hello.add("token", token == null ? JsonNull.INSTANCE : new JsonPrimitive(token));
            hello.addProperty("mod_version", modVersion);
            hello.addProperty("mc_version", mcVersion);
            send(hello);

            lastReceivedNanos = System.nanoTime();
            Thread.ofVirtual().name("lanrelay-keepalive").start(this::runKeepalive);

            while (!stopped) {
                JsonObject msg = FrameCodec.read(in);
                lastReceivedNanos = System.nanoTime();
                handleControlFrame(msg);
            }
        } catch (EOFException e) {
            reason = "Relay closed the connection";
        } catch (FrameCodec.ProtocolException e) {
            reason = "Protocol error: " + e.getMessage();
        } catch (IOException e) {
            reason = "Connection failed: " + e.getMessage();
        } catch (RuntimeException e) {
            log.warn("Unexpected error in control loop", e);
            reason = "Internal error: " + e;
        } finally {
            shutdown(reason != null ? reason : "Stopped");
            if (closedNotified.compareAndSet(false, true)) {
                String finalReason = closeReason.get();
                log.info("Tunnel closed: " + finalReason);
                safeCallback(() -> listener.onClosed(finalReason));
            }
        }
    }

    private void handleControlFrame(JsonObject msg) throws IOException {
        String type = FrameCodec.type(msg);
        switch (type) {
            case "welcome" -> {
                if (sessionId != null) {
                    log.info("Ignoring duplicate welcome");
                    return;
                }
                String sid = FrameCodec.optString(msg, "session_id");
                String dom = FrameCodec.optString(msg, "domain");
                if (sid == null || sid.isEmpty() || dom == null || dom.isEmpty()) {
                    throw new FrameCodec.ProtocolException("welcome without session_id/domain");
                }
                sessionId = sid;
                domain = dom;
                log.info("Tunnel open at " + dom);
                safeCallback(() -> listener.onDomainAssigned(dom));
            }
            case "error" -> {
                String code = Objects.requireNonNullElse(FrameCodec.optString(msg, "code"), "unknown");
                String message = Objects.requireNonNullElse(FrameCodec.optString(msg, "message"), "");
                closeReason.compareAndSet(null, "Relay error " + code + (message.isEmpty() ? "" : ": " + message));
                safeCallback(() -> listener.onError(code, message));
                // The relay closes the connection after an error; close our side right away too.
                shutdown("Relay error " + code);
            }
            case "incoming" -> {
                String sid = sessionId;
                if (sid == null) {
                    log.info("Ignoring incoming before welcome");
                    return;
                }
                String connId = FrameCodec.optString(msg, "conn_id");
                if (connId == null || connId.isEmpty()) {
                    log.info("Ignoring incoming without conn_id");
                    return;
                }
                String remote = Objects.requireNonNullElse(FrameCodec.optString(msg, "remote_addr"), "unknown");
                safeCallback(() -> listener.onPlayerConnected(remote));
                Thread.ofVirtual().name("lanrelay-work-" + connId).start(() -> runWork(sid, connId, remote));
            }
            case "pong" -> {
                // liveness already recorded
            }
            default -> {
                // Unknown types MUST be ignored (forward compatibility).
            }
        }
    }

    private void runKeepalive() {
        long lastPing = System.nanoTime();
        try {
            while (!stopped) {
                Thread.sleep(1000);
                long now = System.nanoTime();
                if (now - lastReceivedNanos > DEAD_AFTER_NANOS) {
                    shutdown("No data from relay for 30 s");
                    return;
                }
                if (sessionId != null && now - lastPing >= PING_INTERVAL_NANOS) {
                    lastPing = now;
                    JsonObject ping = new JsonObject();
                    ping.addProperty("type", "ping");
                    try {
                        send(ping);
                    } catch (IOException e) {
                        shutdown("Connection failed: " + e.getMessage());
                        return;
                    }
                }
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    private void send(JsonObject msg) throws IOException {
        byte[] frame = FrameCodec.encode(msg);
        synchronized (writeLock) {
            if (controlOut == null) {
                throw new IOException("Control connection not open");
            }
            controlOut.write(frame);
            controlOut.flush();
        }
    }

    // ------------------------------------------------------------------------------------------------
    // Work connections (one per player)

    private void runWork(String sid, String connId, String remote) {
        Socket relay = null;
        Socket local = null;
        try {
            if (stopped) {
                return;
            }
            relay = track(newSocket());
            relay.connect(new InetSocketAddress(relayHost, controlPort), CONNECT_TIMEOUT_MS);
            JsonObject accept = new JsonObject();
            accept.addProperty("type", "accept");
            accept.addProperty("session_id", sid);
            accept.addProperty("conn_id", connId);
            // Write directly to the socket stream: after this frame the connection is raw bytes.
            OutputStream relayOut = relay.getOutputStream();
            relayOut.write(FrameCodec.encode(accept));
            relayOut.flush();

            local = track(newSocket());
            local.connect(new InetSocketAddress(InetAddress.getLoopbackAddress(), lanPort), CONNECT_TIMEOUT_MS);

            if (stopped) {
                closeQuietly(relay, local);
                return;
            }
            log.info("Player " + remote + " connected");
            Socket r = relay;
            Socket l = local;
            Thread.ofVirtual().name("lanrelay-pipe-up-" + connId).start(() -> pipe(r, l));
            Thread.ofVirtual().name("lanrelay-pipe-down-" + connId).start(() -> pipe(l, r));
        } catch (IOException e) {
            log.warn("Work connection for " + remote + " failed", e);
            closeQuietly(relay, local);
        }
    }

    /** Copies from.in to to.out until either side ends, then closes both sockets. */
    private void pipe(Socket from, Socket to) {
        try (InputStream in = from.getInputStream()) {
            OutputStream out = to.getOutputStream();
            in.transferTo(out);
        } catch (IOException ignored) {
            // socket closed by peer or by the other copy loop
        } finally {
            closeQuietly(from, to);
        }
    }

    // ------------------------------------------------------------------------------------------------

    private void shutdown(String reason) {
        closeReason.compareAndSet(null, reason);
        stopped = true;
        closeQuietly(controlSocket);
        for (Socket s : workSockets) {
            closeQuietly(s);
        }
    }

    private Socket track(Socket s) {
        workSockets.add(s);
        if (stopped) {
            closeQuietly(s);
        }
        return s;
    }

    private static Socket newSocket() throws IOException {
        Socket s = new Socket();
        s.setTcpNoDelay(true);
        return s;
    }

    private void closeQuietly(Socket... sockets) {
        for (Socket s : sockets) {
            if (s == null) {
                continue;
            }
            workSockets.remove(s);
            try {
                s.close();
            } catch (IOException ignored) {
                // nothing to do
            }
        }
    }

    private void safeCallback(Runnable r) {
        try {
            r.run();
        } catch (RuntimeException e) {
            log.warn("Listener threw", e);
        }
    }
}
