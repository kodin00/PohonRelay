//! Random session labels of the form `adjective-noun-NNNN`, plus random hex ids.

use rand::RngExt;

const ADJECTIVES: &[&str] = &[
    "brave", "calm", "clever", "cosy", "crisp", "daring", "eager", "fancy", "gentle", "happy",
    "jolly", "keen", "lively", "lucky", "mellow", "mighty", "nimble", "proud", "quick", "quiet",
    "rapid", "shiny", "silent", "sleepy", "snowy", "sunny", "swift", "tidy", "tiny", "witty",
    "wild", "zesty",
];

const NOUNS: &[&str] = &[
    "axolotl", "badger", "beacon", "bee", "cactus", "creeper", "dolphin", "fox", "frog", "golem",
    "lantern", "llama", "otter", "panda", "parrot", "pickaxe", "piglin", "rabbit", "salmon",
    "sniffer", "spruce", "squid", "torch", "turtle", "villager", "wolf", "anvil", "birch", "camel",
    "chest", "ocelot", "minecart",
];

/// A random `adjective-noun-NNNN` label (NNNN in 1000..=9999). Not checked for uniqueness.
pub fn random_label() -> String {
    let mut rng = rand::rng();
    let adj = ADJECTIVES[rng.random_range(0..ADJECTIVES.len())];
    let noun = NOUNS[rng.random_range(0..NOUNS.len())];
    let n: u16 = rng.random_range(1000..=9999);
    format!("{adj}-{noun}-{n}")
}

/// 128 random bits from the thread-local CSPRNG, lowercase hex (32 chars).
pub fn random_id() -> String {
    let bytes: [u8; 16] = rand::rng().random();
    let mut s = String::with_capacity(32);
    for b in bytes {
        s.push(char::from_digit(u32::from(b >> 4), 16).unwrap());
        s.push(char::from_digit(u32::from(b & 0x0f), 16).unwrap());
    }
    s
}

/// Constant-time (for equal lengths) byte comparison.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mc::is_valid_label;

    #[test]
    fn labels_are_valid_dns_labels() {
        for _ in 0..1000 {
            let l = random_label();
            assert!(is_valid_label(&l), "{l}");
            let parts: Vec<_> = l.split('-').collect();
            assert_eq!(parts.len(), 3, "{l}");
            assert_eq!(parts[2].len(), 4);
        }
        for w in ADJECTIVES.iter().chain(NOUNS) {
            assert!(is_valid_label(w) && !w.contains('-'), "{w}");
        }
    }

    #[test]
    fn ids_are_32_lower_hex() {
        let a = random_id();
        assert_eq!(a.len(), 32);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        );
        assert_ne!(a, random_id());
    }

    #[test]
    fn ct_eq_works() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
        assert!(ct_eq(b"", b""));
    }
}
