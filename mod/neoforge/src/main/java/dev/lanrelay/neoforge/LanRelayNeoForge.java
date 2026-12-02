package dev.lanrelay.neoforge;

import dev.lanrelay.LanRelayCommon;
import net.neoforged.api.distmarker.Dist;
import net.neoforged.bus.api.IEventBus;
import net.neoforged.fml.common.Mod;

@Mod(LanRelayCommon.MOD_ID)
public final class LanRelayNeoForge {
    public LanRelayNeoForge(IEventBus modBus, Dist dist) {
        if (dist.isDedicatedServer()) {
            LanRelayCommon.logDedicatedServerSkip();
            return;
        }
        // Separate class so client-only types are never touched on a dedicated server.
        LanRelayNeoForgeClient.init();
    }
}
