//! Minimal Minecraft protocol pieces: VarInt, Handshake parsing, hostname matching and the
//! responses sent for unknown hosts.

use std::fmt;
use std::io;

use tokio::io::{AsyncRead, AsyncReadExt};

/// Maximum Handshake `packet_length` accepted (spec: 2048).
pub const MAX_HANDSHAKE_LEN: usize = 2048;
/// A VarInt is at most 5 bytes.
pub const MAX_VARINT_BYTES: usize = 5;
/// Vanilla reads `server_address` as String(255): at most 255 UTF-16 units and 255*3 bytes.
pub const MAX_ADDRESS_CHARS: usize = 255;
pub const MAX_ADDRESS_BYTES: usize = MAX_ADDRESS_CHARS * 3;

#[derive(Debug)]
pub enum McError {
    /// First byte 0xFE: legacy (pre-1.7) server list ping.
    Legacy,
    VarIntTooLong,
    BadLength(i32),
    BadPacketId(i32),
    BadString(&'static str),
    BadNextState(i32),
    /// Packet contained bytes after the last field.
    TrailingData,
    /// Packet ended in the middle of a field.
    Truncated,
    Eof,
    Io(io::Error),
}

impl fmt::Display for McError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            McError::Legacy => write!(f, "legacy server list ping"),
            McError::VarIntTooLong => write!(f, "VarInt longer than 5 bytes"),
            McError::BadLength(n) => write!(f, "invalid packet length {n}"),
            McError::BadPacketId(id) => write!(f, "unexpected packet id {id:#x}"),
            McError::BadString(why) => write!(f, "invalid string: {why}"),
            McError::BadNextState(s) => write!(f, "invalid next_state {s}"),
            McError::TrailingData => write!(f, "trailing data in packet"),
            McError::Truncated => write!(f, "truncated packet"),
            McError::Eof => write!(f, "unexpected end of stream"),
            McError::Io(e) => write!(f, "io error: {e}"),
        }
    }
}

impl std::error::Error for McError {}

impl From<io::Error> for McError {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            McError::Eof
        } else {
            McError::Io(e)
        }
    }
}

/// Result of decoding a VarInt from a buffer that may be incomplete.
#[derive(Debug, PartialEq, Eq)]
pub enum VarInt {
    /// (value, bytes consumed)
    Value(i32, usize),
    Incomplete,
}

/// Decodes a VarInt from the start of `buf`.
pub fn decode_varint(buf: &[u8]) -> Result<VarInt, McError> {
    let mut value: u32 = 0;
    for i in 0..MAX_VARINT_BYTES {
        let Some(&b) = buf.get(i) else {
            return Ok(VarInt::Incomplete);
        };
        value |= u32::from(b & 0x7F) << (7 * i);
        if b & 0x80 == 0 {
            return Ok(VarInt::Value(value as i32, i + 1));
        }
    }
    Err(McError::VarIntTooLong)
}

pub fn encode_varint(value: i32, out: &mut Vec<u8>) {
    let mut v = value as u32;
    loop {
        if v & !0x7F == 0 {
            out.push(v as u8);
            return;
        }
        out.push((v as u8 & 0x7F) | 0x80);
        v >>= 7;
    }
}

pub fn encode_string(s: &str, out: &mut Vec<u8>) {
    encode_varint(s.len() as i32, out);
    out.extend_from_slice(s.as_bytes());
}

/// Builds `VarInt length | VarInt id | body`.
pub fn encode_packet(id: i32, body: &[u8]) -> Vec<u8> {
    let mut inner = Vec::with_capacity(body.len() + 5);
    encode_varint(id, &mut inner);
    inner.extend_from_slice(body);
    let mut out = Vec::with_capacity(inner.len() + 5);
    encode_varint(inner.len() as i32, &mut out);
    out.extend_from_slice(&inner);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handshake {
    pub protocol_version: i32,
    pub server_address: String,
    pub port: u16,
    /// 1 = status, 2 = login, 3 = transfer.
    pub next_state: i32,
}

/// Cursor over a complete packet body; running out of bytes is `Truncated`.
struct Body<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Body<'a> {
    fn varint(&mut self) -> Result<i32, McError> {
        match decode_varint(&self.buf[self.pos..])? {
            VarInt::Value(v, n) => {
                self.pos += n;
                Ok(v)
            }
            VarInt::Incomplete => Err(McError::Truncated),
        }
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8], McError> {
        let end = self.pos.checked_add(n).ok_or(McError::Truncated)?;
        let s = self.buf.get(self.pos..end).ok_or(McError::Truncated)?;
        self.pos = end;
        Ok(s)
    }

    fn string(&mut self, max_bytes: usize, max_chars: usize) -> Result<String, McError> {
        let len = self.varint()?;
        if len < 0 {
            return Err(McError::BadString("negative length"));
        }
        let len = len as usize;
        if len > max_bytes {
            return Err(McError::BadString("too long"));
        }
        let s =
            std::str::from_utf8(self.bytes(len)?).map_err(|_| McError::BadString("not UTF-8"))?;
        if s.encode_utf16().count() > max_chars {
            return Err(McError::BadString("too many characters"));
        }
        Ok(s.to_owned())
    }

    fn u16(&mut self) -> Result<u16, McError> {
        let b = self.bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
}

/// Tries to parse a Handshake packet from the start of `buf`.
///
/// Returns `Ok(None)` if more bytes are needed, otherwise the handshake and the number of
/// bytes it occupies (length prefix included). Bytes after that belong to later packets.
pub fn parse_handshake(buf: &[u8]) -> Result<Option<(Handshake, usize)>, McError> {
    match buf.first() {
        None => return Ok(None),
        Some(0xFE) => return Err(McError::Legacy),
        Some(_) => {}
    }
    let (len, hdr) = match decode_varint(buf)? {
        VarInt::Value(v, n) => (v, n),
        VarInt::Incomplete => return Ok(None),
    };
    if len <= 0 || len as usize > MAX_HANDSHAKE_LEN {
        return Err(McError::BadLength(len));
    }
    let total = hdr + len as usize;
    if buf.len() < total {
        return Ok(None);
    }
    let mut body = Body {
        buf: &buf[hdr..total],
        pos: 0,
    };
    let id = body.varint()?;
    if id != 0x00 {
        return Err(McError::BadPacketId(id));
    }
    let protocol_version = body.varint()?;
    let server_address = body.string(MAX_ADDRESS_BYTES, MAX_ADDRESS_CHARS)?;
    let port = body.u16()?;
    let next_state = body.varint()?;
    if !(1..=3).contains(&next_state) {
        return Err(McError::BadNextState(next_state));
    }
    if body.pos != body.buf.len() {
        return Err(McError::TrailingData);
    }
    Ok(Some((
        Handshake {
            protocol_version,
            server_address,
            port,
            next_state,
        },
        total,
    )))
}

/// A handshake read from a socket together with every byte read so far.
#[derive(Debug)]
pub struct HandshakeRead {
    pub handshake: Handshake,
    /// All bytes read from the socket: the handshake packet followed by any extra bytes.
    pub raw: Vec<u8>,
    /// Length of the handshake packet at the start of `raw`.
    pub handshake_len: usize,
}

impl HandshakeRead {
    /// Bytes read after the handshake packet.
    pub fn leftover(&self) -> &[u8] {
        &self.raw[self.handshake_len..]
    }
}

/// Reads until a complete Handshake is buffered. The caller applies the timeout.
pub async fn read_handshake<R: AsyncRead + Unpin>(r: &mut R) -> Result<HandshakeRead, McError> {
    let mut raw = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    loop {
        if let Some((handshake, handshake_len)) = parse_handshake(&raw)? {
            return Ok(HandshakeRead {
                handshake,
                raw,
                handshake_len,
            });
        }
        // parse_handshake bounds the packet size once the length prefix is known, so this
        // only guards against pathological inputs.
        if raw.len() > MAX_HANDSHAKE_LEN + MAX_VARINT_BYTES {
            return Err(McError::BadLength(raw.len() as i32));
        }
        let n = r.read(&mut chunk).await?;
        if n == 0 {
            return Err(McError::Eof);
        }
        raw.extend_from_slice(&chunk[..n]);
    }
}

/// Reads one uncompressed packet with `packet_length <= max_len`. Returns (id, body).
pub async fn read_packet<R: AsyncRead + Unpin>(
    r: &mut R,
    max_len: usize,
) -> Result<(i32, Vec<u8>), McError> {
    let mut hdr = Vec::with_capacity(MAX_VARINT_BYTES);
    let len = loop {
        hdr.push(r.read_u8().await?);
        if let VarInt::Value(v, _) = decode_varint(&hdr)? {
            break v;
        }
    };
    if len <= 0 || len as usize > max_len {
        return Err(McError::BadLength(len));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf).await?;
    let (id, n) = match decode_varint(&buf)? {
        VarInt::Value(v, n) => (v, n),
        VarInt::Incomplete => return Err(McError::Truncated),
    };
    Ok((id, buf.split_off(n)))
}

/// Hostname normalization: cut at the first `\0`, strip one trailing `.`, ASCII-lowercase.
pub fn normalize_host(addr: &str) -> String {
    let host = addr.split('\0').next().unwrap_or("");
    let host = host.strip_suffix('.').unwrap_or(host);
    host.to_ascii_lowercase()
}

/// A single DNS label as generated by the relay: 1..=63 of `[a-z0-9-]`, no leading or
/// trailing hyphen. Input must already be lowercase.
pub fn is_valid_label(label: &str) -> bool {
    let b = label.as_bytes();
    !b.is_empty()
        && b.len() <= 63
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && b[0] != b'-'
        && b[b.len() - 1] != b'-'
}

/// Returns the label if `host` (normalized) is exactly `<label>.<base_domain>`.
pub fn match_label<'a>(host: &'a str, base_domain: &str) -> Option<&'a str> {
    let label = host.strip_suffix(base_domain)?.strip_suffix('.')?;
    is_valid_label(label).then_some(label)
}

/// Status Response packet (id 0x00) for a host with no session.
pub fn unknown_host_status_packet() -> Vec<u8> {
    let json = serde_json::json!({
        "version": { "name": "lanrelay", "protocol": -1 },
        "players": { "max": 0, "online": 0 },
        "description": { "text": "No server is hosted at this address." }
    })
    .to_string();
    let mut body = Vec::with_capacity(json.len() + 3);
    encode_string(&json, &mut body);
    encode_packet(0x00, &body)
}

/// Pong Response packet (id 0x01) echoing the 8 byte payload.
pub fn pong_packet(payload: &[u8; 8]) -> Vec<u8> {
    encode_packet(0x01, payload)
}

/// Login Disconnect packet (id 0x00) whose reason is a JSON text component string.
pub fn login_disconnect_packet(message: &str) -> Vec<u8> {
    let json = serde_json::json!({ "text": message }).to_string();
    let mut body = Vec::with_capacity(json.len() + 3);
    encode_string(&json, &mut body);
    encode_packet(0x00, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handshake_bytes(addr: &str, next_state: i32) -> Vec<u8> {
        let mut body = Vec::new();
        encode_varint(774, &mut body);
        encode_string(addr, &mut body);
        body.extend_from_slice(&25565u16.to_be_bytes());
        encode_varint(next_state, &mut body);
        encode_packet(0x00, &body)
    }

    #[test]
    fn varint_known_values() {
        let cases: &[(i32, &[u8])] = &[
            (0, &[0x00]),
            (1, &[0x01]),
            (127, &[0x7f]),
            (128, &[0x80, 0x01]),
            (255, &[0xff, 0x01]),
            (25565, &[0xdd, 0xc7, 0x01]),
            (2097151, &[0xff, 0xff, 0x7f]),
            (i32::MAX, &[0xff, 0xff, 0xff, 0xff, 0x07]),
            (-1, &[0xff, 0xff, 0xff, 0xff, 0x0f]),
            (i32::MIN, &[0x80, 0x80, 0x80, 0x80, 0x08]),
        ];
        for &(v, bytes) in cases {
            let mut out = Vec::new();
            encode_varint(v, &mut out);
            assert_eq!(out, bytes, "encode {v}");
            assert_eq!(
                decode_varint(bytes).unwrap(),
                VarInt::Value(v, bytes.len()),
                "decode {v}"
            );
        }
    }

    #[test]
    fn varint_incomplete_and_too_long() {
        assert_eq!(decode_varint(&[]).unwrap(), VarInt::Incomplete);
        assert_eq!(decode_varint(&[0x80, 0x80]).unwrap(), VarInt::Incomplete);
        assert!(matches!(
            decode_varint(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x01]),
            Err(McError::VarIntTooLong)
        ));
    }

    #[test]
    fn parses_basic_handshake_with_trailing_bytes() {
        let mut buf = handshake_bytes("brave-otter-4821.mc.example.com", 2);
        let hs_len = buf.len();
        buf.extend_from_slice(b"\x05\x00extra");
        let (hs, n) = parse_handshake(&buf).unwrap().unwrap();
        assert_eq!(n, hs_len);
        assert_eq!(hs.protocol_version, 774);
        assert_eq!(hs.server_address, "brave-otter-4821.mc.example.com");
        assert_eq!(hs.port, 25565);
        assert_eq!(hs.next_state, 2);
    }

    #[test]
    fn incomplete_handshake_needs_more() {
        let buf = handshake_bytes("a.mc.example.com", 1);
        for i in 0..buf.len() {
            assert!(parse_handshake(&buf[..i]).unwrap().is_none(), "prefix {i}");
        }
    }

    #[test]
    fn forge_suffix_trailing_dot_uppercase() {
        let buf = handshake_bytes("Brave-Otter-4821.MC.Example.com.\0FML3\0", 2);
        let (hs, _) = parse_handshake(&buf).unwrap().unwrap();
        let host = normalize_host(&hs.server_address);
        assert_eq!(host, "brave-otter-4821.mc.example.com");
        assert_eq!(
            match_label(&host, "mc.example.com"),
            Some("brave-otter-4821")
        );

        assert_eq!(normalize_host("X.example.com\0FML2\0"), "x.example.com");
        assert_eq!(normalize_host("x.example.com."), "x.example.com");
        // only one trailing dot is stripped
        assert_eq!(normalize_host("x.example.com.."), "x.example.com.");
        assert_eq!(normalize_host("\0FML3\0"), "");
    }

    #[test]
    fn rejects_legacy_ping() {
        assert!(matches!(
            parse_handshake(&[0xFE, 0x01, 0xFA]),
            Err(McError::Legacy)
        ));
        assert!(matches!(parse_handshake(&[0xFE]), Err(McError::Legacy)));
    }

    #[test]
    fn rejects_oversized_and_bad_lengths() {
        let mut big = Vec::new();
        encode_varint(MAX_HANDSHAKE_LEN as i32 + 1, &mut big);
        assert!(matches!(parse_handshake(&big), Err(McError::BadLength(_))));
        assert!(matches!(
            parse_handshake(&[0x00]),
            Err(McError::BadLength(0))
        ));
        assert!(matches!(
            parse_handshake(&[0xff, 0xff, 0xff, 0xff, 0x0f]),
            Err(McError::BadLength(-1))
        ));
        assert!(matches!(
            parse_handshake(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x00]),
            Err(McError::VarIntTooLong)
        ));
        // exactly at the limit is accepted as a length (then fails on content)
        let mut at = Vec::new();
        encode_varint(MAX_HANDSHAKE_LEN as i32, &mut at);
        assert!(parse_handshake(&at).unwrap().is_none());
    }

    #[test]
    fn rejects_bad_content() {
        // wrong packet id
        assert!(matches!(
            parse_handshake(&encode_packet(0x01, &[0, 0])),
            Err(McError::BadPacketId(1))
        ));
        // bad next_state
        assert!(matches!(
            parse_handshake(&handshake_bytes("a.b", 4)),
            Err(McError::BadNextState(4))
        ));
        assert!(matches!(
            parse_handshake(&handshake_bytes("a.b", 0)),
            Err(McError::BadNextState(0))
        ));
        // address too long
        let long = "a".repeat(MAX_ADDRESS_CHARS + 1);
        assert!(matches!(
            parse_handshake(&handshake_bytes(&long, 2)),
            Err(McError::BadString(_))
        ));
        // string length beyond packet
        let mut body = Vec::new();
        encode_varint(774, &mut body);
        encode_varint(100, &mut body);
        body.extend_from_slice(b"short");
        assert!(matches!(
            parse_handshake(&encode_packet(0, &body)),
            Err(McError::Truncated)
        ));
        // invalid UTF-8
        let mut body = Vec::new();
        encode_varint(774, &mut body);
        encode_varint(2, &mut body);
        body.extend_from_slice(&[0xff, 0xfe, 0x63, 0xdd, 0x02]);
        assert!(matches!(
            parse_handshake(&encode_packet(0, &body)),
            Err(McError::BadString(_))
        ));
        // trailing data inside the packet
        let mut body = Vec::new();
        encode_varint(774, &mut body);
        encode_string("a.b", &mut body);
        body.extend_from_slice(&[0x63, 0xdd, 0x02, 0x00]);
        assert!(matches!(
            parse_handshake(&encode_packet(0, &body)),
            Err(McError::TrailingData)
        ));
    }

    #[test]
    fn hostname_matching() {
        let base = "mc.example.com";
        assert_eq!(
            match_label("brave-otter-4821.mc.example.com", base),
            Some("brave-otter-4821")
        );
        assert_eq!(match_label("mc.example.com", base), None);
        assert_eq!(match_label(".mc.example.com", base), None);
        assert_eq!(match_label("a.b.mc.example.com", base), None);
        assert_eq!(match_label("xmc.example.com", base), None);
        assert_eq!(match_label("x.mc.example.com.evil.com", base), None);
        assert_eq!(match_label("x.other.com", base), None);
        assert_eq!(match_label("-x.mc.example.com", base), None);
        assert_eq!(match_label("x-.mc.example.com", base), None);
        assert_eq!(match_label("x_y.mc.example.com", base), None);
        assert_eq!(
            match_label("X.mc.example.com", base),
            None,
            "must be normalized first"
        );
        let long = format!("{}.mc.example.com", "a".repeat(64));
        assert_eq!(match_label(&long, base), None);
        let ok = format!("{}.mc.example.com", "a".repeat(63));
        assert!(match_label(&ok, base).is_some());
    }

    #[tokio::test]
    async fn read_handshake_keeps_extra_bytes() {
        let mut data = handshake_bytes("a.mc.example.com", 2);
        let hs_len = data.len();
        data.extend_from_slice(b"EXTRA");
        let mut r = &data[..];
        let hr = read_handshake(&mut r).await.unwrap();
        assert_eq!(hr.handshake_len, hs_len);
        assert_eq!(hr.raw, data);
        assert_eq!(hr.leftover(), b"EXTRA");
    }

    #[tokio::test]
    async fn read_handshake_eof() {
        let data = handshake_bytes("a.mc.example.com", 2);
        let mut r = &data[..data.len() - 1];
        assert!(matches!(read_handshake(&mut r).await, Err(McError::Eof)));
    }

    #[tokio::test]
    async fn read_packet_works() {
        let pkt = pong_packet(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let mut r = &pkt[..];
        let (id, body) = read_packet(&mut r, 16).await.unwrap();
        assert_eq!(id, 1);
        assert_eq!(body, [1, 2, 3, 4, 5, 6, 7, 8]);
        let mut r = &pkt[..];
        assert!(matches!(
            read_packet(&mut r, 4).await,
            Err(McError::BadLength(9))
        ));
    }

    #[test]
    fn response_packets_are_well_formed() {
        let pkt = unknown_host_status_packet();
        let VarInt::Value(len, n) = decode_varint(&pkt).unwrap() else {
            panic!()
        };
        assert_eq!(len as usize, pkt.len() - n);
        assert_eq!(pkt[n], 0x00);
        let VarInt::Value(slen, m) = decode_varint(&pkt[n + 1..]).unwrap() else {
            panic!()
        };
        let json: serde_json::Value = serde_json::from_slice(&pkt[n + 1 + m..]).unwrap();
        assert_eq!(slen as usize, pkt.len() - n - 1 - m);
        assert_eq!(json["players"]["max"], 0);
        assert_eq!(json["version"]["protocol"], -1);

        let pkt = login_disconnect_packet("bye \"x\"");
        let json: serde_json::Value = serde_json::from_slice(&pkt[3..]).unwrap();
        assert_eq!(json["text"], "bye \"x\"");
    }
}
