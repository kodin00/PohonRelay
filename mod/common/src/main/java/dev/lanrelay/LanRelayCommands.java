package dev.lanrelay;

import com.mojang.brigadier.CommandDispatcher;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.Commands;
import net.minecraft.network.chat.Component;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.server.permissions.Permissions;

/** {@code /lanrelay stop} and {@code /lanrelay status}, registered on the integrated server only. */
public final class LanRelayCommands {
    private LanRelayCommands() {
    }

    public static void register(CommandDispatcher<CommandSourceStack> dispatcher) {
        dispatcher.register(Commands.literal("lanrelay")
                .requires(LanRelayCommands::isHost)
                .then(Commands.literal("stop").executes(ctx -> {
                    if (LanRelay.stopTunnel()) {
                        ctx.getSource().sendSuccess(() -> Component.literal("[lanrelay] Tunnel stopped. "
                                + "The world is still open to LAN locally."), false);
                        return 1;
                    }
                    ctx.getSource().sendFailure(Component.literal("[lanrelay] No tunnel is running."));
                    return 0;
                }))
                .then(Commands.literal("status").executes(ctx -> {
                    ctx.getSource().sendSuccess(LanRelay::status, false);
                    return 1;
                })));
    }

    /** Only the singleplayer owner (the host) or a level-4 (owner) source may control the tunnel. */
    static boolean isHost(CommandSourceStack source) {
        MinecraftServer server = source.getServer();
        if (server == null || server.isDedicatedServer()) {
            return false;
        }
        ServerPlayer player = source.getPlayer();
        if (player != null && server.isSingleplayerOwner(player.nameAndId())) {
            return true;
        }
        return source.permissions().hasPermission(Permissions.COMMANDS_OWNER);
    }
}
