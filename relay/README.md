# lanrelay-relay

The relay server for **lanrelay**, a self-hosted tunnel (similar to e4mc) that makes a
Minecraft "Open to LAN" world reachable from the internet.

The host runs the lanrelay mod. The mod opens an outbound TCP connection to this relay and
gets a random domain such as `brave-otter-4821.mc.example.com`. Players add that domain as a
normal server in vanilla Minecraft. The relay reads the hostname from the player's Handshake
packet and forwards the connection through the host's mod to the integrated server.

```
player (vanilla MC) --TCP 25565--> relay (VPS) <==TCP 25575== host mod (outbound only)
                                                             --> 127.0.0.1:<lan port>
```

The wire protocol is specified in [`../PROTOCOL.md`](../PROTOCOL.md).

## DNS setup

Create one wildcard record pointing at the VPS:

```
*.mc.example.com.   A   203.0.113.10
```

Then start the relay with `--base-domain mc.example.com`. Every session gets
`<label>.mc.example.com`, and the wildcard resolves all of them to the relay.

**Cloudflare:** set the record to **DNS only (grey cloud)**. The orange cloud (proxied) mode
only forwards HTTP/HTTPS on specific ports to Cloudflare's edge. Minecraft is a raw TCP
protocol on port 25565, so proxied records do not reach your server. Proxied records also
resolve to Cloudflare IPs, not the VPS. (Cloudflare Spectrum can proxy raw TCP, but it is a
separate paid product and is not needed here.)

## Build

Requires Rust 1.85+ (edition 2024).

```sh
cargo build --release
# binary: target/release/lanrelay-relay
```

## Run

```sh
./target/release/lanrelay-relay --base-domain mc.example.com
# with tokens (closed relay):
LANRELAY_TOKENS=token-for-alice,token-for-bob ./target/release/lanrelay-relay --base-domain mc.example.com
```

Logging uses `RUST_LOG` (default `info`), for example `RUST_LOG=lanrelay_relay=debug`.
Tokens and session ids are never logged.

## Flags

Every flag can also be set through the listed environment variable.

| Flag | Env | Default | Meaning |
|---|---|---|---|
| `--base-domain` | `LANRELAY_BASE_DOMAIN` | required | Domain under which session labels are created (needs the wildcard record) |
| `--public-bind` | `LANRELAY_PUBLIC_BIND` | `0.0.0.0:25565` | Listener for Minecraft players |
| `--control-bind` | `LANRELAY_CONTROL_BIND` | `0.0.0.0:25575` | Listener for host mod control and work connections |
| `--tokens` | `LANRELAY_TOKENS` | empty | Comma separated accepted tokens. Empty = open relay, any token (or none) accepted |
| `--max-sessions-per-ip` | `LANRELAY_MAX_SESSIONS_PER_IP` | `3` | Concurrent sessions per host source IP |
| `--max-sessions` | `LANRELAY_MAX_SESSIONS` | `1000` | Concurrent sessions in total |
| `--max-pending-per-session` | `LANRELAY_MAX_PENDING_PER_SESSION` | `32` | Player connections waiting for the host's work connection, per session |

Prefer `LANRELAY_TOKENS` (for example via a systemd `EnvironmentFile`) over `--tokens`,
because command line arguments are visible to other users in `ps`.

## systemd

`/etc/systemd/system/lanrelay-relay.service`:

```ini
[Unit]
Description=lanrelay relay server
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/lanrelay-relay
Environment=LANRELAY_BASE_DOMAIN=mc.example.com
# Optional: file containing LANRELAY_TOKENS=tok1,tok2 (chmod 600)
EnvironmentFile=-/etc/lanrelay/relay.env
Restart=on-failure
RestartSec=2
DynamicUser=yes
# Needed to bind ports below 1024; 25565/25575 do not need it.
# AmbientCapabilities=CAP_NET_BIND_SERVICE
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
```

```sh
sudo install -m 755 target/release/lanrelay-relay /usr/local/bin/
sudo systemctl daemon-reload
sudo systemctl enable --now lanrelay-relay
journalctl -u lanrelay-relay -f
```

## Firewall

Open both ports for inbound TCP:

- `25565/tcp`: players
- `25575/tcp`: host mods

```sh
# ufw
sudo ufw allow 25565/tcp
sudo ufw allow 25575/tcp
# firewalld
sudo firewall-cmd --permanent --add-port=25565/tcp --add-port=25575/tcp && sudo firewall-cmd --reload
```

Also open them in your cloud provider's security group if it has one.

## Behaviour summary

- Players whose hostname is not `<live label>.<base-domain>` get a "No server is hosted at
  this address" server-list entry (status) or a disconnect message (login/transfer).
- Legacy (pre-1.7) server list pings (`0xFE`) are closed.
- When the host's control connection closes or misses keepalives for 30 s, the relay frees
  the domain and closes every player connection of that session.

## Development

```sh
cargo test                     # unit + integration tests (tests/relay.rs)
cargo clippy -- -D warnings
cargo fmt --check
```

## Known v1 limitations

- Control traffic is plain TCP, so the token travels unencrypted. Minecraft's own encryption
  still protects online-mode game traffic.
- The integrated server sees all players as `127.0.0.1`. `remote_addr` in `incoming` is only
  for logging.
