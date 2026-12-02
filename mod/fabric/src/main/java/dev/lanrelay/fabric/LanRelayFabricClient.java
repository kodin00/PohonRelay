package dev.lanrelay.fabric;

import dev.lanrelay.LanRelay;
import dev.lanrelay.LanRelayCommands;
import net.fabricmc.api.ClientModInitializer;
import net.fabricmc.fabric.api.command.v2.CommandRegistrationCallback;
import net.fabricmc.fabric.api.event.lifecycle.v1.ServerLifecycleEvents;
import net.fabricmc.loader.api.FabricLoader;

public final class LanRelayFabricClient implements ClientModInitializer {
    @Override
    public void onInitializeClient() {
        LanRelay.initClient(FabricLoader.getInstance().getConfigDir());
        // On the physical client these fire for the integrated server.
        CommandRegistrationCallback.EVENT.register((dispatcher, buildContext, selection) ->
                LanRelayCommands.register(dispatcher));
        ServerLifecycleEvents.SERVER_STOPPING.register(LanRelay::onServerStopping);
    }
}
