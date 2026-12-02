package dev.lanrelay;

import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/** Side-independent constants. Safe to load on a dedicated server (no client class references). */
public final class LanRelayCommon {
    public static final String MOD_ID = "lanrelay";
    public static final String MOD_VERSION = "0.1.0";
    public static final Logger LOGGER = LoggerFactory.getLogger(MOD_ID);

    private LanRelayCommon() {
    }

    /** Called by loader entrypoints on a dedicated server: the tunnel only makes sense for Open to LAN. */
    public static void logDedicatedServerSkip() {
        LOGGER.info("lanrelay is a client-side mod for Open to LAN worlds; not running on a dedicated server.");
    }
}
