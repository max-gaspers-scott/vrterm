//! Minimal app-level known-hosts store: `host:port` -> SHA256 fingerprint.
//!
//! Serialized format (one entry per line, `#` comments and blank lines are
//! ignored):
//!
//! ```text
//! # vrterm known hosts
//! laptop.local:22 SHA256:r4I3OGCrn4+D+phkgYxuGukre4M3PcKAWe8yEJPOrYk
//! [fe80::1]:22 SHA256:...
//! ```
//!
//! Host names are compared case-insensitively. IPv6 literals are bracketed.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::error::{Error, Result};

/// A known-hosts store shared between the app and running sessions.
/// Sessions insert into it on trust-on-first-use and then emit
/// [`crate::SessionEvent::KnownHostsChanged`] so the app can persist it.
pub type SharedKnownHosts = Arc<Mutex<KnownHosts>>;

/// Result of looking up a host key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyStatus {
    /// The stored fingerprint matches.
    Trusted,
    /// No entry for this host:port.
    Unknown,
    /// An entry exists but with a different fingerprint.
    Changed { expected: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownHosts {
    entries: BTreeMap<String, String>,
}

/// Canonical store key for a host and port: `host:port`, or `[v6]:port`.
pub fn host_port_key(host: &str, port: u16) -> String {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    let host = host.to_ascii_lowercase();
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn valid_fingerprint(fp: &str) -> bool {
    fp.strip_prefix("SHA256:")
        .is_some_and(|b64| !b64.is_empty() && !b64.contains(char::is_whitespace))
}

impl KnownHosts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn shared(self) -> SharedKnownHosts {
        Arc::new(Mutex::new(self))
    }

    /// Parse the text format produced by [`Self::serialize`].
    pub fn parse(text: &str) -> Result<Self> {
        let mut entries = BTreeMap::new();
        for (idx, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let err = |message: &str| Error::KnownHostsParse {
                line: idx + 1,
                message: message.to_string(),
            };
            let mut parts = line.split_whitespace();
            let (Some(hp), Some(fp), None) = (parts.next(), parts.next(), parts.next()) else {
                return Err(err("expected `host:port SHA256:fingerprint`"));
            };
            let (host, port) = hp.rsplit_once(':').ok_or_else(|| err("missing :port"))?;
            let port: u16 = port.parse().map_err(|_| err("invalid port"))?;
            if host.is_empty() {
                return Err(err("empty host"));
            }
            if !valid_fingerprint(fp) {
                return Err(err("fingerprint must look like SHA256:<base64>"));
            }
            entries.insert(host_port_key(host, port), fp.to_string());
        }
        Ok(Self { entries })
    }

    /// Parse from raw bytes (must be UTF-8).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|_| Error::KnownHostsParse {
            line: 0,
            message: "not valid UTF-8".into(),
        })?;
        Self::parse(text)
    }

    /// Serialize to the line format (sorted, deterministic, trailing newline).
    pub fn serialize(&self) -> String {
        let mut out = String::from("# vrterm known hosts: host:port SHA256-fingerprint\n");
        for (hp, fp) in &self.entries {
            out.push_str(hp);
            out.push(' ');
            out.push_str(fp);
            out.push('\n');
        }
        out
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.serialize().into_bytes()
    }

    pub fn check(&self, host: &str, port: u16, fingerprint: &str) -> HostKeyStatus {
        match self.entries.get(&host_port_key(host, port)) {
            None => HostKeyStatus::Unknown,
            Some(fp) if fp == fingerprint => HostKeyStatus::Trusted,
            Some(fp) => HostKeyStatus::Changed {
                expected: fp.clone(),
            },
        }
    }

    /// Insert or replace an entry. Returns an error for a malformed fingerprint.
    pub fn insert(&mut self, host: &str, port: u16, fingerprint: &str) -> Result<()> {
        if !valid_fingerprint(fingerprint) {
            return Err(Error::KnownHostsParse {
                line: 0,
                message: format!("invalid fingerprint {fingerprint:?}"),
            });
        }
        self.entries
            .insert(host_port_key(host, port), fingerprint.to_string());
        Ok(())
    }

    /// Remove the entry for host:port (e.g. after the user confirmed a
    /// legitimate host key change). Returns whether an entry existed.
    pub fn remove(&mut self, host: &str, port: u16) -> bool {
        self.entries.remove(&host_port_key(host, port)).is_some()
    }

    pub fn get(&self, host: &str, port: u16) -> Option<&str> {
        self.entries
            .get(&host_port_key(host, port))
            .map(String::as_str)
    }

    /// Iterate `(host:port, fingerprint)` pairs in sorted order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP1: &str = "SHA256:r4I3OGCrn4+D+phkgYxuGukre4M3PcKAWe8yEJPOrYk";
    const FP2: &str = "SHA256:AAAAOGCrn4+D+phkgYxuGukre4M3PcKAWe8yEJPOrYk";

    #[test]
    fn insert_check_roundtrip() {
        let mut kh = KnownHosts::new();
        assert!(kh.is_empty());
        assert_eq!(kh.check("laptop.local", 22, FP1), HostKeyStatus::Unknown);
        kh.insert("Laptop.Local", 22, FP1).unwrap();
        kh.insert("127.0.0.1", 2222, FP2).unwrap();
        kh.insert("fe80::1", 22, FP1).unwrap();

        assert_eq!(kh.check("laptop.local", 22, FP1), HostKeyStatus::Trusted);
        assert_eq!(
            kh.check("laptop.local", 22, FP2),
            HostKeyStatus::Changed {
                expected: FP1.into()
            }
        );
        // Port is part of the identity.
        assert_eq!(kh.check("laptop.local", 2222, FP1), HostKeyStatus::Unknown);
        assert_eq!(kh.check("[fe80::1]", 22, FP1), HostKeyStatus::Trusted);

        let text = kh.serialize();
        assert!(text.contains("laptop.local:22 SHA256:"));
        assert!(text.contains("[fe80::1]:22 SHA256:"));
        let back = KnownHosts::parse(&text).unwrap();
        assert_eq!(back, kh);
        assert_eq!(KnownHosts::from_bytes(&kh.to_bytes()).unwrap(), kh);
        assert_eq!(back.len(), 3);
    }

    #[test]
    fn replace_and_remove() {
        let mut kh = KnownHosts::new();
        kh.insert("h", 22, FP1).unwrap();
        kh.insert("h", 22, FP2).unwrap();
        assert_eq!(kh.get("h", 22), Some(FP2));
        assert!(kh.remove("h", 22));
        assert!(!kh.remove("h", 22));
        assert_eq!(kh.check("h", 22, FP2), HostKeyStatus::Unknown);
    }

    #[test]
    fn parse_tolerates_comments_and_blanks() {
        let kh =
            KnownHosts::parse(&format!("# comment\n\n  host:22   {FP1}  \r\n#x y z\n")).unwrap();
        assert_eq!(kh.len(), 1);
        assert_eq!(kh.get("host", 22), Some(FP1));
        assert_eq!(KnownHosts::parse("").unwrap().len(), 0);
    }

    #[test]
    fn parse_errors() {
        for (bad, line) in [
            ("host22 SHA256:abc", 1),
            ("\nhost:99999 SHA256:abc", 2),
            ("host:22 MD5:abc", 1),
            ("host:22", 1),
            ("host:22 SHA256:abc extra", 1),
            (":22 SHA256:abc", 1),
        ] {
            match KnownHosts::parse(bad) {
                Err(Error::KnownHostsParse { line: l, .. }) => assert_eq!(l, line, "{bad}"),
                other => panic!("{bad:?} -> {other:?}"),
            }
        }
        assert!(KnownHosts::new().insert("h", 22, "nope").is_err());
        assert!(KnownHosts::from_bytes(&[0xff, 0xfe]).is_err());
    }
}
