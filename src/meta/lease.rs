//! Advisory compaction lease names (SPEC §2.8.A.4).

use super::layout::LEASES;
use crate::digest::hex;
use crate::env::ClientId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lease {
    pub started: u64,
    pub expires: u64,
    pub client: ClientId,
    /// Sixteen hex digits distinguishing leases of one client.
    pub nonce: String,
}

impl Lease {
    pub fn new(client: ClientId, now: u64, ttl: u64, nonce: [u8; 8]) -> Self {
        Lease {
            started: now,
            expires: now.saturating_add(ttl),
            client,
            nonce: hex(&nonce),
        }
    }

    pub fn path(&self) -> String {
        format!(
            "{LEASES}/compact_{:012}_{:012}_{}_{}.json",
            self.started,
            self.expires,
            hex(self.client.as_str().as_bytes()),
            self.nonce
        )
    }

    pub fn parse(path: &str) -> Option<Lease> {
        let name = path
            .strip_prefix(LEASES)?
            .strip_prefix("/compact_")?
            .strip_suffix(".json")?;
        let mut parts = name.split('_');
        let started = parts.next()?.parse().ok()?;
        let expires = parts.next()?.parse().ok()?;
        let client = unhex(parts.next()?)?.parse().ok()?;
        let nonce = parts.next()?.to_string();
        let lease = Lease {
            started,
            expires,
            client,
            nonce,
        };
        (parts.next().is_none() && lease.path() == path).then_some(lease)
    }

    pub fn is_live(&self, now: u64) -> bool {
        self.expires > now
    }

    pub fn body(&self) -> Vec<u8> {
        format!(
            "{{\"client_id\":\"{}\",\"started\":{},\"expires\":{},\"nonce\":\"{}\"}}",
            self.client, self.started, self.expires, self.nonce
        )
        .into_bytes()
    }
}

fn unhex(text: &str) -> Option<String> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    let bytes = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_names_round_trip() {
        let lease = Lease::new(ClientId::generate("laptop"), 100, 900, [7; 8]);
        assert_eq!(Lease::parse(&lease.path()), Some(lease.clone()));
        assert!(lease.is_live(999));
        assert!(!lease.is_live(1_000));
    }

    /// `rclone crypt` pads a name to whole 16-byte blocks and base32-encodes it.
    fn encrypted_length(name: &str) -> usize {
        ((name.len() / 16 + 1) * 16 * 8).div_ceil(5)
    }

    #[test]
    fn a_long_hostname_still_gives_a_lease_name_that_can_be_encrypted() {
        let client = ClientId::generate(&"build-runner-".repeat(8));
        let longest = Lease::new(client, 999_999_998_000, 900, [0xff; 8]).path();
        let name = longest.strip_prefix("leases/").expect("in leases");
        assert!(encrypted_length(name) <= 255, "{name}");
    }

    #[test]
    fn other_files_are_not_leases() {
        assert_eq!(Lease::parse("leases/.DS_Store"), None);
        assert_eq!(Lease::parse("leases/compact_1_2_zz_x.json"), None);
    }
}
