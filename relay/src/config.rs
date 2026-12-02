//! Command line / environment configuration.

use std::net::SocketAddr;

use clap::Parser;

use crate::mc::is_valid_label;

/// lanrelay relay server: exposes Minecraft "Open to LAN" worlds through a public relay.
#[derive(Parser, Debug, Clone)]
#[command(name = "lanrelay-relay", version, about)]
pub struct Config {
    /// Base domain; sessions get `<label>.<base-domain>` (needs a wildcard DNS record).
    #[arg(long, env = "LANRELAY_BASE_DOMAIN")]
    pub base_domain: String,

    /// Address for Minecraft players.
    #[arg(long, env = "LANRELAY_PUBLIC_BIND", default_value = "0.0.0.0:25565")]
    pub public_bind: SocketAddr,

    /// Address for host mod control and work connections.
    #[arg(long, env = "LANRELAY_CONTROL_BIND", default_value = "0.0.0.0:25575")]
    pub control_bind: SocketAddr,

    /// Comma separated list of accepted tokens. Empty = open relay (any token accepted).
    #[arg(
        long,
        env = "LANRELAY_TOKENS",
        value_delimiter = ',',
        hide_env_values = true
    )]
    pub tokens: Vec<String>,

    /// Maximum concurrent sessions per source IP.
    #[arg(long, env = "LANRELAY_MAX_SESSIONS_PER_IP", default_value_t = 3)]
    pub max_sessions_per_ip: usize,

    /// Maximum concurrent sessions in total.
    #[arg(long, env = "LANRELAY_MAX_SESSIONS", default_value_t = 1000)]
    pub max_sessions: usize,

    /// Maximum pending (not yet accepted) player connections per session.
    #[arg(long, env = "LANRELAY_MAX_PENDING_PER_SESSION", default_value_t = 32)]
    pub max_pending_per_session: usize,
}

impl Config {
    /// Base domain normalized the same way as player hostnames
    /// (one trailing '.' stripped, ASCII lowercase) and validated.
    pub fn normalized_base_domain(&self) -> Result<String, String> {
        let mut d = self.base_domain.trim();
        if let Some(s) = d.strip_suffix('.') {
            d = s;
        }
        let d = d.to_ascii_lowercase();
        if d.is_empty() || d.len() > 253 - 64 {
            return Err(format!(
                "invalid base domain length: {:?}",
                self.base_domain
            ));
        }
        if !d.split('.').all(is_valid_label) {
            return Err(format!("invalid base domain: {:?}", self.base_domain));
        }
        Ok(d)
    }

    /// Configured tokens with surrounding whitespace removed and empty entries dropped.
    pub fn normalized_tokens(&self) -> Vec<String> {
        self.tokens
            .iter()
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(base: &str, tokens: &[&str]) -> Config {
        Config {
            base_domain: base.into(),
            public_bind: "127.0.0.1:0".parse().unwrap(),
            control_bind: "127.0.0.1:0".parse().unwrap(),
            tokens: tokens.iter().map(|s| s.to_string()).collect(),
            max_sessions_per_ip: 3,
            max_sessions: 1000,
            max_pending_per_session: 32,
        }
    }

    #[test]
    fn base_domain_normalization() {
        assert_eq!(
            cfg("MC.Example.com.", &[])
                .normalized_base_domain()
                .unwrap(),
            "mc.example.com"
        );
        assert!(cfg("", &[]).normalized_base_domain().is_err());
        assert!(cfg("bad..domain", &[]).normalized_base_domain().is_err());
        assert!(cfg("-bad.com", &[]).normalized_base_domain().is_err());
        assert!(cfg("sp ace.com", &[]).normalized_base_domain().is_err());
    }

    #[test]
    fn tokens_drop_empty() {
        assert!(cfg("a.b", &[""]).normalized_tokens().is_empty());
        assert_eq!(
            cfg("a.b", &[" x ", "", "y"]).normalized_tokens(),
            ["x", "y"]
        );
    }

    #[test]
    fn clap_parses_defaults() {
        let c =
            Config::try_parse_from(["lanrelay-relay", "--base-domain", "mc.example.com"]).unwrap();
        assert_eq!(c.public_bind, "0.0.0.0:25565".parse().unwrap());
        assert_eq!(c.control_bind, "0.0.0.0:25575".parse().unwrap());
        assert_eq!(c.max_sessions_per_ip, 3);
        assert_eq!(c.max_sessions, 1000);
        assert_eq!(c.max_pending_per_session, 32);
        let c =
            Config::try_parse_from(["lanrelay-relay", "--base-domain", "x.y", "--tokens", "a,b"])
                .unwrap();
        assert_eq!(c.normalized_tokens(), ["a", "b"]);
    }
}
