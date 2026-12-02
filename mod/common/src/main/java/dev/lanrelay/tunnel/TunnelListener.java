package dev.lanrelay.tunnel;

/**
 * Callbacks from {@link TunnelClient}. All methods are invoked from background (virtual) threads;
 * implementations must hop to the appropriate game thread before touching game state.
 */
public interface TunnelListener {
    /** The relay sent {@code welcome}; the world is reachable at {@code domain}. */
    void onDomainAssigned(String domain);

    /** The relay sent an {@code error} frame (it closes the connection afterwards). */
    void onError(String code, String message);

    /** The tunnel has shut down. Called exactly once per {@link TunnelClient#start()}. */
    void onClosed(String reason);

    /** The relay announced a player via {@code incoming}. {@code remoteAddr} is only for logging. */
    void onPlayerConnected(String remoteAddr);
}
