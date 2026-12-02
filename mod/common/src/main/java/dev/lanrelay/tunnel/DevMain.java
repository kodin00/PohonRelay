package dev.lanrelay.tunnel;

import java.util.concurrent.CountDownLatch;

/**
 * Standalone tunnel runner for testing without Minecraft.
 * <pre>
 * java -cp &lt;common classes&gt;:&lt;gson.jar&gt; dev.lanrelay.tunnel.DevMain relayHost controlPort lanPort [token]
 * </pre>
 * Runs until the tunnel closes or the process is interrupted (Ctrl-C).
 */
public final class DevMain {
    private DevMain() {
    }

    public static void main(String[] args) throws InterruptedException {
        if (args.length < 3 || args.length > 4) {
            System.err.println("usage: DevMain <relayHost> <controlPort> <lanPort> [token]");
            System.exit(2);
        }
        String host = args[0];
        int controlPort = Integer.parseInt(args[1]);
        int lanPort = Integer.parseInt(args[2]);
        String token = args.length == 4 ? args[3] : null;

        CountDownLatch closed = new CountDownLatch(1);
        int[] exitCode = {0};
        TunnelClient client = new TunnelClient(host, controlPort, token, lanPort, new TunnelListener() {
            @Override
            public void onDomainAssigned(String domain) {
                System.out.println("DOMAIN " + domain);
            }

            @Override
            public void onError(String code, String message) {
                System.out.println("ERROR " + code + " " + message);
                exitCode[0] = 1;
            }

            @Override
            public void onClosed(String reason) {
                System.out.println("CLOSED " + reason);
                if (!"Stopped".equals(reason)) {
                    exitCode[0] = 1;
                }
                closed.countDown();
            }

            @Override
            public void onPlayerConnected(String remoteAddr) {
                System.out.println("PLAYER " + remoteAddr);
            }
        }).versions("0.1.0", "1.21.11");

        Runtime.getRuntime().addShutdownHook(new Thread(client::stop, "lanrelay-shutdown"));
        client.start();
        closed.await();
        System.exit(exitCode[0]);
    }
}
