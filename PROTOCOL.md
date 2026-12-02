# lanrelay protocol v1

lanrelay exposes a Minecraft "Open to LAN" world through a public relay.

```
player (vanilla MC) --TCP 25565--> relay (VPS) <==TCP 25575== host mod (outbound only)
                                                             --> 127.0.0.1:<lan port>
```

DNS: one wildcard record `*.<base_domain>  A  <VPS IP>` (DNS only, not proxied).
Each host session gets one random label, e.g. `brave-otter-4821.<base_domain>`.

## Ports

| Port (default) | Who connects | Purpose |
|---|---|---|
| 25565 "public" | Minecraft players | Normal Minecraft protocol |
| 25575 "control" | Host mod | Control connection + per-player work connections |

## Framing (control port only)

Every message on the control port is a frame:

```
u32 big-endian length N (1..=65536)  |  N bytes UTF-8 JSON object
```

Every JSON object has a string field `"type"`. Unknown fields MUST be ignored.
A frame with an unknown `type` MUST be ignored (forward compatibility).
Invalid framing (N = 0, N > 65536, invalid JSON) closes the connection.

## Control connection

The host mod opens a TCP connection to the control port. The first frame it sends decides
the connection kind: `hello` = control connection, `accept` = work connection.
The relay closes the socket if no first frame arrives within 10 s.

### hello (mod -> relay)
```json
{"type":"hello","protocol":1,"token":"secret-or-null","mod_version":"0.1.0","mc_version":"1.21.11"}
```
`token` is `null` when the user configured none.

### welcome (relay -> mod)
```json
{"type":"welcome","session_id":"<32 hex chars>","domain":"brave-otter-4821.mc.example.com"}
```
`session_id` is 128 random bits, hex encoded. It is a secret: it authorizes work connections.

### error (relay -> mod), then the relay closes the connection
```json
{"type":"error","code":"bad_token","message":"Invalid token"}
```
Codes: `bad_protocol`, `bad_token`, `too_many_sessions`, `server_full`, `internal`.

### incoming (relay -> mod)
Sent when a player connected to the public port with this session's domain.
```json
{"type":"incoming","conn_id":"<32 hex chars>","remote_addr":"203.0.113.7:51234"}
```

### ping / pong (keepalive)
The mod sends `{"type":"ping"}` every 10 s. The relay answers `{"type":"pong"}`.
- Relay: closes the control connection after 30 s without receiving any frame.
- Mod: treats the tunnel as dead after 30 s without receiving any frame.

When the control connection closes, the relay frees the domain and closes all player
connections belonging to that session.

## Work connection (one per player)

On `incoming`, the mod opens a NEW TCP connection to the control port and sends one frame:
```json
{"type":"accept","session_id":"<from welcome>","conn_id":"<from incoming>"}
```
After this frame, the connection carries raw bytes in both directions (no more framing).
The relay first writes the player's already-read bytes (the handshake packet and anything
read after it), then pipes both directions. The mod connects to `127.0.0.1:<lan port>` and
pipes both directions. Either side closing closes the other.

If `session_id`/`conn_id` do not match a pending connection, the relay closes the socket.
If no `accept` arrives within 10 s of `incoming`, the relay drops the player connection.

## Public port: routing by handshake

The relay reads the first Minecraft packet (Handshake, packet id `0x00`):
```
VarInt packet_length | VarInt 0x00 | VarInt protocol_version | String server_address | u16 port | VarInt next_state
```
- Timeout 5 s; packet_length limit 2048 bytes; first byte `0xFE` (legacy ping) -> close.
- Hostname normalization: cut at first `\0` (Forge/FML markers), strip one trailing `.`,
  ASCII-lowercase.
- The host must equal `<label>.<base_domain>` where `<label>` is a single DNS label.
- Unknown label:
  - `next_state == 1` (status): reply with a status JSON whose description says
    no server is hosted there, `players.max = 0`, `version.protocol = -1`; answer the ping.
  - `next_state == 2` or `3` (login/transfer): send a Login Disconnect packet (id `0x00`)
    with a JSON text component reason, then close.
- Known label: send `incoming` to the session and wait for the matching work connection.

## Relay limits (configurable)
- Max sessions per source IP (default 3), max total sessions (default 1000).
- Max pending (un-accepted) player connections per session (default 32).
- Optional token list. Empty list = open relay (any token accepted).

## Known v1 limitations
- Control traffic is plain TCP; the token travels unencrypted. Minecraft's own encryption
  still protects online-mode game traffic.
- The integrated server sees all players as `127.0.0.1`. `remote_addr` is only for logging.
