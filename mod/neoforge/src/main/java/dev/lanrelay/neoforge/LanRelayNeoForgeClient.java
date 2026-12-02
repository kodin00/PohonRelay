package dev.lanrelay.neoforge;

import dev.lanrelay.LanRelay;
import dev.lanrelay.LanRelayCommands;
import net.neoforged.fml.loading.FMLPaths;
import net.neoforged.neoforge.common.NeoForge;
import net.neoforged.neoforge.event.RegisterCommandsEvent;
import net.neoforged.neoforge.event.server.ServerStoppingEvent;

final class LanRelayNeoForgeClient {
    private LanRelayNeoForgeClient() {
    }

    static void init() {
        LanRelay.initClient(FMLPaths.CONFIGDIR.get());
        // On the physical client these fire for the integrated server.
        NeoForge.EVENT_BUS.addListener(RegisterCommandsEvent.class,
                event -> LanRelayCommands.register(event.getDispatcher()));
        NeoForge.EVENT_BUS.addListener(ServerStoppingEvent.class,
                event -> LanRelay.onServerStopping(event.getServer()));
    }
}
