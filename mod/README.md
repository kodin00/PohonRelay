# lanrelay (client mod)

Makes a Minecraft 1.21.11 "Open to LAN" world reachable from the internet through your own
lanrelay relay server. When you open your world to LAN, the mod connects out to the relay
(no port forwarding needed) and shows the public address in chat, for example
`brave-otter-4821.mc.example.com`. Friends join that address with a vanilla client.

Protocol: see [`../PROTOCOL.md`](../PROTOCOL.md) (lanrelay protocol v1).

## Install

Requires Java 21 and Minecraft 1.21.11.

- **Fabric:** Fabric Loader 0.17.3 or newer and Fabric API for 1.21.11. Put
  `lanrelay-fabric-0.1.0.jar` in `.minecraft/mods/`.
- **NeoForge:** NeoForge 21.11.x. Put `lanrelay-neoforge-0.1.0.jar` in `.minecraft/mods/`.

Only the host needs the mod. It does nothing on a dedicated server (it logs a message and skips).

## Configuration

`config/lanrelay.json` is created with these defaults on first launch:

```json
{
  "enabled": true,
  "relayHost": "relay.example.com",
  "controlPort": 25575,
  "token": null
}
```

| Field | Type | Meaning |
|---|---|---|
| `enabled` | boolean | Start the tunnel automatically when the world is opened to LAN. |
| `relayHost` | string | Hostname or IP of your relay (the VPS). |
| `controlPort` | integer 1-65535 | Relay control port (relay default 25575). |
| `token` | string or `null` | Token if the relay requires one; `null` (or `""`) sends no token. |

The file is re-read every time you open a world to LAN, so edits apply without restarting.
If the file is malformed (invalid JSON or a field with the wrong type/range), the mod logs a
warning, uses the defaults, and leaves the file untouched.

Note: in protocol v1 the token travels unencrypted over the control connection.

## Usage

1. Open a singleplayer world, then *Game Menu > Open to LAN > Start LAN World*.
2. Chat shows `[lanrelay] Your world is public at <domain>`. Click the green domain to copy it.
   Click the gray `[stop]` to close the tunnel.
3. The tunnel stops automatically when you leave the world.

Errors (bad token, relay full, connection lost, ...) are shown in chat in red.

## Commands

Available to the world host only (singleplayer owner, or a permission level 4 source):

| Command | Effect |
|---|---|
| `/lanrelay status` | Shows the public domain, relay, and LAN port, or that no tunnel is running. |
| `/lanrelay stop` | Closes the tunnel. The world stays open to LAN locally. |

## Building

```sh
export JAVA_HOME=/path/to/jdk-21
./gradlew build
```

Outputs:

- `fabric/build/libs/lanrelay-fabric-0.1.0.jar`
- `neoforge/build/libs/lanrelay-neoforge-0.1.0.jar`

(`*-dev-shadow.jar` and `*-sources.jar` next to them are intermediate/source jars.)

Tooling: Gradle 9.6.1 (wrapper), Architectury Loom 1.13 with Mojang mappings, Architectury
Plugin 3.4, Shadow 9.6.1. Projects: `common` (shared code + mixin), `fabric`, `neoforge`.
The mod has no runtime dependency on Architectury API.

## Testing the tunnel without Minecraft

`dev.lanrelay.tunnel` has no Minecraft dependencies. `DevMain` runs the tunnel against a relay
and any local TCP server (for example a vanilla server on port 25565):

```sh
./gradlew :common:compileJava
java -cp common/build/classes/java/main:/path/to/gson-2.13.2.jar \
  dev.lanrelay.tunnel.DevMain <relayHost> <controlPort> <lanPort> [token]
```

It prints `DOMAIN <domain>`, `PLAYER <addr>`, `ERROR <code> <message>` and `CLOSED <reason>`.

## License

MIT
