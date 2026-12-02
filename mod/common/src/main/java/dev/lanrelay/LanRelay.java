package dev.lanrelay;

import dev.lanrelay.tunnel.TunnelClient;
import dev.lanrelay.tunnel.TunnelListener;
import net.minecraft.ChatFormatting;
import net.minecraft.SharedConstants;
import net.minecraft.client.Minecraft;
import net.minecraft.client.server.IntegratedServer;
import net.minecraft.network.chat.ClickEvent;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.HoverEvent;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.server.MinecraftServer;

import java.nio.file.Path;

/**
 * Client-side glue between Minecraft and {@link TunnelClient}. Only loaded on the physical client.
 * Tunnel callbacks arrive on background threads and are re-dispatched to the client thread.
 */
public final class LanRelay {
    private static volatile Path configDir;

    /** The active session, or null. Guarded by {@code LanRelay.class}. */
    private static Session session;

    private LanRelay() {
    }

    private static final class Session {
        final TunnelClient client;
        final String relay;
        volatile String domain;
        /** Set when we stopped it ourselves (command / world close): suppress the "closed" chat line. */
        volatile boolean quiet;
        /** Set after an error frame was shown, so the follow-up closure is not reported twice. */
        volatile boolean errorShown;

        Session(TunnelClient client, String relay) {
            this.client = client;
            this.relay = relay;
        }
    }

    /** Called once from the loader's client entrypoint. Creates the default config if missing. */
    public static void initClient(Path configDirectory) {
        configDir = configDirectory;
        LanRelayConfig.load(configDirectory);
    }

    /** Called from the IntegratedServer#publishServer mixin after it returned true. */
    public static void onLanPublished(IntegratedServer server, int lanPort) {
        Path dir = configDir;
        if (dir == null) {
            LanRelayCommon.LOGGER.warn("lanrelay was not initialized; not starting tunnel");
            return;
        }
        LanRelayConfig config = LanRelayConfig.load(dir); // re-read so edits apply without restart
        if (!config.enabled()) {
            LanRelayCommon.LOGGER.info("lanrelay is disabled in config; not starting tunnel");
            return;
        }

        String relay = config.relayHost() + ":" + config.controlPort();
        synchronized (LanRelay.class) {
            if (session != null) {
                session.quiet = true;
                session.client.stop();
                session = null;
            }
            Session[] holder = new Session[1];
            TunnelClient client = new TunnelClient(config.relayHost(), config.controlPort(), config.token(), lanPort,
                    listenerFor(holder))
                    .versions(LanRelayCommon.MOD_VERSION, SharedConstants.getCurrentVersion().name())
                    .log(new TunnelClient.Log() {
                        @Override
                        public void info(String message) {
                            LanRelayCommon.LOGGER.info(message);
                        }

                        @Override
                        public void warn(String message, Throwable error) {
                            LanRelayCommon.LOGGER.warn(message, error);
                        }
                    });
            Session s = new Session(client, relay);
            holder[0] = s;
            session = s;
            LanRelayCommon.LOGGER.info("Starting tunnel to {} for LAN port {}", relay, lanPort);
            client.start();
        }
        chat(prefix().append(Component.literal("Connecting to relay " + relay + "...").withStyle(ChatFormatting.GRAY)));
    }

    /** Called from the loader's server-stopping event. Stops the tunnel for the integrated server. */
    public static void onServerStopping(MinecraftServer server) {
        if (server.isDedicatedServer()) {
            return;
        }
        stopTunnel();
    }

    /** Stops the tunnel without a chat notification. Returns false if none was running. */
    public static boolean stopTunnel() {
        synchronized (LanRelay.class) {
            if (session == null) {
                return false;
            }
            session.quiet = true;
            session.client.stop();
            session = null;
            return true;
        }
    }

    /** Human-readable status for {@code /lanrelay status}. */
    public static Component status() {
        Session s;
        synchronized (LanRelay.class) {
            s = session;
        }
        if (s == null) {
            return prefix().append(Component.literal("No tunnel is running.").withStyle(ChatFormatting.GRAY));
        }
        String domain = s.domain;
        if (domain == null) {
            return prefix().append(Component.literal("Connecting to relay " + s.relay + "...").withStyle(ChatFormatting.GRAY));
        }
        return prefix()
                .append(Component.literal("Public at "))
                .append(domainComponent(domain))
                .append(Component.literal(" (relay " + s.relay + ", LAN port " + s.client.lanPort() + ") "))
                .append(stopButton());
    }

    // ------------------------------------------------------------------------------------------------

    private static TunnelListener listenerFor(Session[] holder) {
        return new TunnelListener() {
            @Override
            public void onDomainAssigned(String domain) {
                Session s = holder[0];
                s.domain = domain;
                onClientThread(() -> {
                    if (isCurrent(s)) {
                        chat(prefix()
                                .append(Component.literal("Your world is public at "))
                                .append(domainComponent(domain))
                                .append(Component.literal(" "))
                                .append(stopButton()));
                    }
                });
            }

            @Override
            public void onError(String code, String message) {
                Session s = holder[0];
                LanRelayCommon.LOGGER.warn("Relay error {}: {}", code, message);
                if (s.quiet) {
                    return;
                }
                s.errorShown = true;
                String text = "Relay error (" + code + ")" + (message.isEmpty() ? "" : ": " + message);
                onClientThread(() -> chat(prefix().append(Component.literal(text).withStyle(ChatFormatting.RED))));
            }

            @Override
            public void onClosed(String reason) {
                Session s = holder[0];
                synchronized (LanRelay.class) {
                    if (session == s) {
                        session = null;
                    }
                }
                if (s.quiet || s.errorShown) {
                    return;
                }
                onClientThread(() -> chat(prefix().append(
                        Component.literal("Tunnel closed: " + reason).withStyle(ChatFormatting.RED))));
            }

            @Override
            public void onPlayerConnected(String remoteAddr) {
                LanRelayCommon.LOGGER.info("Incoming player connection from {}", remoteAddr);
            }
        };
    }

    private static boolean isCurrent(Session s) {
        synchronized (LanRelay.class) {
            return session == s;
        }
    }

    private static MutableComponent prefix() {
        // Unstyled root so that appended siblings do not inherit the prefix color.
        return Component.empty().append(Component.literal("[lanrelay] ").withStyle(ChatFormatting.GOLD));
    }

    private static MutableComponent domainComponent(String domain) {
        return Component.literal(domain).withStyle(style -> style
                .withColor(ChatFormatting.GREEN)
                .withClickEvent(new ClickEvent.CopyToClipboard(domain))
                .withHoverEvent(new HoverEvent.ShowText(Component.literal("Click to copy"))));
    }

    private static MutableComponent stopButton() {
        return Component.literal("[stop]").withStyle(style -> style
                .withColor(ChatFormatting.GRAY)
                .withClickEvent(new ClickEvent.RunCommand("/lanrelay stop"))
                .withHoverEvent(new HoverEvent.ShowText(Component.literal("Stop the public tunnel"))));
    }

    private static void onClientThread(Runnable r) {
        Minecraft.getInstance().execute(r);
    }

    /** Shows a client-side chat line. Must run on the client thread. */
    private static void chat(Component message) {
        Minecraft mc = Minecraft.getInstance();
        if (!mc.isSameThread()) {
            mc.execute(() -> chat(message));
            return;
        }
        mc.gui.getChat().addMessage(message);
    }
}
