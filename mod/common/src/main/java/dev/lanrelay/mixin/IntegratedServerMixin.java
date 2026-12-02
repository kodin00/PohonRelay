package dev.lanrelay.mixin;

import dev.lanrelay.LanRelay;
import net.minecraft.client.server.IntegratedServer;
import net.minecraft.world.level.GameType;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/** Starts the tunnel after "Open to LAN" succeeded. Target: {@code boolean publishServer(GameType, boolean, int)}. */
@Mixin(IntegratedServer.class)
public abstract class IntegratedServerMixin {
    @Inject(method = "publishServer(Lnet/minecraft/world/level/GameType;ZI)Z", at = @At("RETURN"))
    private void lanrelay$afterPublish(GameType gameMode, boolean allowCommands, int port,
                                       CallbackInfoReturnable<Boolean> cir) {
        if (cir.getReturnValueZ()) {
            LanRelay.onLanPublished((IntegratedServer) (Object) this, port);
        }
    }
}
