//! End-to-end tests: real relay on ephemeral ports, fake host mod, fake LAN server and fake
//! Minecraft client. Protocol bytes are built by hand here (independent of the crate's encoder).

use std::net::SocketAddr;
use std::time::Duration;

use lanrelay_relay::{Config, RelayHandle, run};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

const BASE: &str = "mc.test";
const T: Duration = Duration::from_secs(5);

fn config(tokens: &[&str]) -> Config {
    Config {
        base_domain: BASE.into(),
        public_bind: "127.0.0.1:0".parse().unwrap(),
        control_bind: "127.0.0.1:0".parse().unwrap(),
        tokens: tokens.iter().map(|s| s.to_string()).collect(),
        max_sessions_per_ip: 3,
        max_sessions: 1000,
        max_pending_per_session: 32,
    }
}

async fn start(tokens: &[&str]) -> RelayHandle {
    run(config(tokens)).await.expect("relay starts")
}

// ---- control framing helpers -------------------------------------------------------------

async fn send_frame(s: &mut TcpStream, v: &Value) {
    let json = serde_json::to_vec(v).unwrap();
    let mut buf = (json.len() as u32).to_be_bytes().to_vec();
    buf.extend_from_slice(&json);
    s.write_all(&buf).await.unwrap();
}

async fn recv_frame(s: &mut TcpStream) -> Option<Value> {
    let mut len = [0u8; 4];
    timeout(T, s.read_exact(&mut len)).await.unwrap().ok()?;
    let mut buf = vec![0u8; u32::from_be_bytes(len) as usize];
    timeout(T, s.read_exact(&mut buf)).await.unwrap().unwrap();
    Some(serde_json::from_slice(&buf).unwrap())
}

async fn expect_eof(s: &mut TcpStream) {
    let mut b = [0u8; 64];
    let n = timeout(T, s.read(&mut b)).await.unwrap().unwrap_or(0);
    assert_eq!(n, 0, "expected the relay to close the connection");
}

fn hello(token: Option<&str>) -> Value {
    json!({"type":"hello","protocol":1,"token":token,"mod_version":"0.1.0","mc_version":"1.21.11"})
}

/// Connects a control connection and returns (stream, session_id, domain).
async fn connect_host(relay: &RelayHandle, token: Option<&str>) -> (TcpStream, String, String) {
    let mut c = TcpStream::connect(relay.control_addr()).await.unwrap();
    send_frame(&mut c, &hello(token)).await;
    let w = recv_frame(&mut c).await.expect("welcome");
    assert_eq!(w["type"], "welcome", "{w}");
    let sid = w["session_id"].as_str().unwrap().to_string();
    let domain = w["domain"].as_str().unwrap().to_string();
    (c, sid, domain)
}

fn is_hex32(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

// ---- Minecraft helpers -------------------------------------------------------------------

fn varint(mut v: u32, out: &mut Vec<u8>) {
    loop {
        if v < 0x80 {
            out.push(v as u8);
            return;
        }
        out.push((v as u8 & 0x7f) | 0x80);
        v >>= 7;
    }
}

fn packet(id: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    varint(body.len() as u32 + 1, &mut out);
    out.push(id);
    out.extend_from_slice(body);
    out
}

fn handshake(host: &str, next_state: u8) -> Vec<u8> {
    let mut body = Vec::new();
    varint(774, &mut body);
    varint(host.len() as u32, &mut body);
    body.extend_from_slice(host.as_bytes());
    body.extend_from_slice(&25565u16.to_be_bytes());
    body.push(next_state);
    packet(0x00, &body)
}

async fn read_varint(s: &mut TcpStream) -> u32 {
    let mut v = 0u32;
    for i in 0..5 {
        let b = timeout(T, s.read_u8()).await.unwrap().unwrap();
        v |= u32::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            return v;
        }
    }
    panic!("varint too long");
}

/// Reads a packet and returns (id, body).
async fn read_mc_packet(s: &mut TcpStream) -> (u8, Vec<u8>) {
    let len = read_varint(s).await as usize;
    let mut buf = vec![0u8; len];
    timeout(T, s.read_exact(&mut buf)).await.unwrap().unwrap();
    (buf[0], buf[1..].to_vec())
}

/// Splits a String field from the start of `body`.
fn mc_string(body: &[u8]) -> String {
    let mut v = 0u32;
    let mut i = 0;
    loop {
        let b = body[i];
        v |= u32::from(b & 0x7f) << (7 * i);
        i += 1;
        if b & 0x80 == 0 {
            break;
        }
    }
    assert_eq!(body.len() - i, v as usize, "string length matches packet");
    String::from_utf8(body[i..].to_vec()).unwrap()
}

/// Full status exchange; returns the parsed status JSON.
async fn status_ping(public: SocketAddr, host: &str) -> Value {
    let mut c = TcpStream::connect(public).await.unwrap();
    // handshake + status request in one write (exercises bytes read past the handshake)
    let mut first = handshake(host, 1);
    first.extend_from_slice(&packet(0x00, &[]));
    c.write_all(&first).await.unwrap();
    let (id, body) = read_mc_packet(&mut c).await;
    assert_eq!(id, 0x00);
    let status: Value = serde_json::from_str(&mc_string(&body)).unwrap();

    let payload = 0x0123_4567_89ab_cdefi64.to_be_bytes();
    c.write_all(&packet(0x01, &payload)).await.unwrap();
    let (id, body) = read_mc_packet(&mut c).await;
    assert_eq!(id, 0x01);
    assert_eq!(body, payload);
    expect_eof(&mut c).await;
    status
}

// ---- tests -------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn end_to_end_tunnel() {
    let relay = start(&[]).await;

    // Fake LAN server: records what it receives, then answers.
    let lan = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let lan_addr = lan.local_addr().unwrap();

    let (mut control, session_id, domain) = connect_host(&relay, None).await;
    assert!(is_hex32(&session_id));
    let label = domain.strip_suffix(".mc.test").expect("domain under base");
    let parts: Vec<_> = label.split('-').collect();
    assert_eq!(parts.len(), 3, "adjective-noun-NNNN: {label}");
    assert!(parts[2].len() == 4 && parts[2].bytes().all(|b| b.is_ascii_digit()));

    // keepalive
    send_frame(&mut control, &json!({"type":"ping"})).await;
    assert_eq!(
        recv_frame(&mut control).await.unwrap(),
        json!({"type":"pong"})
    );
    // unknown frame types are ignored
    send_frame(&mut control, &json!({"type":"something_new","x":1})).await;

    // Fake host mod: waits for `incoming`, opens a work connection, bridges to the LAN server.
    let control_addr = relay.control_addr();
    let sid = session_id.clone();
    let host_task = tokio::spawn(async move {
        let inc = recv_frame(&mut control).await.expect("incoming");
        assert_eq!(inc["type"], "incoming", "{inc}");
        let conn_id = inc["conn_id"].as_str().unwrap().to_string();
        assert!(is_hex32(&conn_id));
        let remote: SocketAddr = inc["remote_addr"].as_str().unwrap().parse().unwrap();
        assert!(remote.ip().is_loopback());

        let mut work = TcpStream::connect(control_addr).await.unwrap();
        send_frame(
            &mut work,
            &json!({"type":"accept","session_id":sid,"conn_id":conn_id}),
        )
        .await;
        let mut lan_conn = TcpStream::connect(lan_addr).await.unwrap();
        let _ = tokio::io::copy_bidirectional(&mut work, &mut lan_conn).await;
        control
    });

    // Fake player: Forge marker, uppercase and trailing dot must still route.
    let client_host = format!("{}.\0FML3\0", domain.to_uppercase());
    let hs = handshake(&client_host, 2);
    let extra = b"\x07\x00login-start-bytes".to_vec();
    let mut expected = hs.clone();
    expected.extend_from_slice(&extra);

    let mut player = TcpStream::connect(relay.public_addr()).await.unwrap();
    player.write_all(&hs).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    player.write_all(&extra).await.unwrap();

    let (mut lan_side, _) = timeout(T, lan.accept()).await.unwrap().unwrap();
    let mut got = vec![0u8; expected.len()];
    timeout(T, lan_side.read_exact(&mut got))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        got, expected,
        "LAN server must receive the exact handshake + extra bytes"
    );

    // LAN -> player
    lan_side.write_all(b"hello from lan").await.unwrap();
    let mut back = [0u8; 14];
    timeout(T, player.read_exact(&mut back))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&back, b"hello from lan");

    // player -> LAN after the initial bytes
    player.write_all(b"more").await.unwrap();
    let mut more = [0u8; 4];
    timeout(T, lan_side.read_exact(&mut more))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&more, b"more");

    // LAN server closing closes the player connection.
    drop(lan_side);
    expect_eof(&mut player).await;
    drop(player);
    let control = timeout(T, host_task).await.unwrap().unwrap();

    // Closing the control connection ends the session.
    drop(control);
    wait_for_sessions(&relay, 0).await;
    relay.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn session_end_closes_player_connections() {
    let relay = start(&[]).await;
    let lan = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let lan_addr = lan.local_addr().unwrap();
    let (mut control, sid, domain) = connect_host(&relay, None).await;

    let mut player = TcpStream::connect(relay.public_addr()).await.unwrap();
    player.write_all(&handshake(&domain, 2)).await.unwrap();
    let inc = recv_frame(&mut control).await.unwrap();
    let mut work = TcpStream::connect(relay.control_addr()).await.unwrap();
    send_frame(
        &mut work,
        &json!({"type":"accept","session_id":sid,"conn_id":inc["conn_id"]}),
    )
    .await;
    let mut lan_conn = TcpStream::connect(lan_addr).await.unwrap();
    let (_lan_side, _) = lan.accept().await.unwrap();
    let bridge = tokio::spawn(async move {
        let _ = tokio::io::copy_bidirectional(&mut work, &mut lan_conn).await;
    });

    // Player is connected and idle. Dropping the control connection must close it.
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(control);
    expect_eof(&mut player).await;
    wait_for_sessions(&relay, 0).await;
    bridge.abort();
    relay.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_domain_status_ping() {
    let relay = start(&[]).await;
    for host in ["nobody-here-1234.mc.test", "a.b.mc.test", "example.org", ""] {
        let status = status_ping(relay.public_addr(), host).await;
        assert_eq!(status["players"]["max"], 0, "{status}");
        assert_eq!(status["version"]["protocol"], -1, "{status}");
        assert!(
            status["description"]["text"]
                .as_str()
                .unwrap()
                .contains("No server")
        );
    }
    relay.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_domain_login_gets_disconnect() {
    let relay = start(&[]).await;
    for next_state in [2u8, 3] {
        let mut c = TcpStream::connect(relay.public_addr()).await.unwrap();
        c.write_all(&handshake("nobody.mc.test", next_state))
            .await
            .unwrap();
        let (id, body) = read_mc_packet(&mut c).await;
        assert_eq!(id, 0x00);
        let reason: Value = serde_json::from_str(&mc_string(&body)).unwrap();
        assert!(reason["text"].is_string(), "{reason}");
        expect_eof(&mut c).await;
    }
    relay.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn legacy_ping_and_garbage_closed() {
    let relay = start(&[]).await;
    for bytes in [&[0xFE, 0x01, 0xFA][..], &[0xFF, 0xFF, 0xFF, 0xFF, 0x07][..]] {
        let mut c = TcpStream::connect(relay.public_addr()).await.unwrap();
        c.write_all(bytes).await.unwrap();
        expect_eof(&mut c).await;
    }
    relay.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_token_rejected() {
    let relay = start(&["secret1", "secret2"]).await;
    for token in [Some("wrong"), None, Some("")] {
        let mut c = TcpStream::connect(relay.control_addr()).await.unwrap();
        send_frame(&mut c, &hello(token)).await;
        let e = recv_frame(&mut c).await.expect("error frame");
        assert_eq!(e["type"], "error");
        assert_eq!(e["code"], "bad_token");
        assert!(e["message"].is_string());
        expect_eof(&mut c).await;
    }
    assert_eq!(relay.session_count(), 0);
    let (_c, _, _) = connect_host(&relay, Some("secret2")).await;
    assert_eq!(relay.session_count(), 1);
    relay.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_protocol_rejected() {
    let relay = start(&[]).await;
    let mut c = TcpStream::connect(relay.control_addr()).await.unwrap();
    send_frame(&mut c, &json!({"type":"hello","protocol":2,"token":null})).await;
    let e = recv_frame(&mut c).await.unwrap();
    assert_eq!(e["code"], "bad_protocol");
    expect_eof(&mut c).await;
    relay.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn too_many_sessions_per_ip() {
    let relay = start(&[]).await;
    let mut keep = Vec::new();
    for _ in 0..3 {
        keep.push(connect_host(&relay, None).await);
    }
    let mut c = TcpStream::connect(relay.control_addr()).await.unwrap();
    send_frame(&mut c, &hello(None)).await;
    assert_eq!(
        recv_frame(&mut c).await.unwrap()["code"],
        "too_many_sessions"
    );
    let domains: std::collections::HashSet<_> = keep.iter().map(|k| k.2.clone()).collect();
    assert_eq!(domains.len(), 3, "labels are unique");
    relay.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_control_input_closes() {
    let relay = start(&[]).await;
    // zero length frame
    let mut c = TcpStream::connect(relay.control_addr()).await.unwrap();
    c.write_all(&[0, 0, 0, 0]).await.unwrap();
    expect_eof(&mut c).await;
    // oversized frame
    let mut c = TcpStream::connect(relay.control_addr()).await.unwrap();
    c.write_all(&(65537u32).to_be_bytes()).await.unwrap();
    expect_eof(&mut c).await;
    // invalid JSON
    let mut c = TcpStream::connect(relay.control_addr()).await.unwrap();
    c.write_all(&[0, 0, 0, 3, b'{', b'x', b'}']).await.unwrap();
    expect_eof(&mut c).await;
    // accept for unknown session/conn
    let mut c = TcpStream::connect(relay.control_addr()).await.unwrap();
    send_frame(
        &mut c,
        &json!({"type":"accept","session_id":"0".repeat(32),"conn_id":"1".repeat(32)}),
    )
    .await;
    expect_eof(&mut c).await;
    // unknown first frame is ignored, then hello works
    let mut c = TcpStream::connect(relay.control_addr()).await.unwrap();
    send_frame(&mut c, &json!({"type":"future_hint"})).await;
    send_frame(&mut c, &hello(None)).await;
    assert_eq!(recv_frame(&mut c).await.unwrap()["type"], "welcome");
    relay.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_session_id_does_not_claim_player() {
    let relay = start(&[]).await;
    let (mut control, sid, domain) = connect_host(&relay, None).await;
    let mut player = TcpStream::connect(relay.public_addr()).await.unwrap();
    player.write_all(&handshake(&domain, 2)).await.unwrap();
    let inc = recv_frame(&mut control).await.unwrap();

    let mut bad = TcpStream::connect(relay.control_addr()).await.unwrap();
    send_frame(
        &mut bad,
        &json!({"type":"accept","session_id":"f".repeat(32),"conn_id":inc["conn_id"]}),
    )
    .await;
    expect_eof(&mut bad).await;

    // The real host can still accept it.
    let mut work = TcpStream::connect(relay.control_addr()).await.unwrap();
    send_frame(
        &mut work,
        &json!({"type":"accept","session_id":sid,"conn_id":inc["conn_id"]}),
    )
    .await;
    let expected = handshake(&domain, 2);
    let mut got = vec![0u8; expected.len()];
    timeout(T, work.read_exact(&mut got))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got, expected);
    relay.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_control_frees_label() {
    let relay = start(&[]).await;
    let (control, _sid, domain) = connect_host(&relay, None).await;
    assert_eq!(relay.session_count(), 1);
    drop(control);
    wait_for_sessions(&relay, 0).await;

    // Old domain now takes the unknown-host path, for login...
    let mut c = TcpStream::connect(relay.public_addr()).await.unwrap();
    c.write_all(&handshake(&domain, 2)).await.unwrap();
    let (id, body) = read_mc_packet(&mut c).await;
    assert_eq!(id, 0x00);
    let reason: Value = serde_json::from_str(&mc_string(&body)).unwrap();
    assert!(
        reason["text"]
            .as_str()
            .unwrap()
            .contains("No Minecraft server")
    );
    expect_eof(&mut c).await;
    // ...and for status.
    let status = status_ping(relay.public_addr(), &domain).await;
    assert_eq!(status["players"]["max"], 0);
    relay.shutdown();
}

async fn wait_for_sessions(relay: &RelayHandle, n: usize) {
    timeout(T, async {
        while relay.session_count() != n {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("session count reached");
}
