package dev.lanrelay.fabric;

import dev.lanrelay.LanRelayCommon;
import net.fabricmc.api.DedicatedServerModInitializer;

public final class LanRelayFabricServer implements DedicatedServerModInitializer {
    @Override
    public void onInitializeServer() {
        LanRelayCommon.logDedicatedServerSkip();
    }
}
