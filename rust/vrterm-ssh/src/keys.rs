//! Client key management: ed25519 generation, OpenSSH (de)serialization and
//! `authorized_keys` export.

use std::sync::Arc;

use russh::keys::ssh_key::{self, LineEnding, private::Ed25519Keypair};
use russh::keys::{HashAlg, PrivateKey};
use zeroize::Zeroizing;

use crate::error::{Error, Result};

/// The user's SSH identity (private key).
///
/// Cheap to clone (the key material is behind an `Arc`).
#[derive(Clone)]
pub struct ClientKey {
    key: Arc<PrivateKey>,
}

impl std::fmt::Debug for ClientKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientKey")
            .field("algorithm", &self.key.algorithm().as_str())
            .field("fingerprint", &self.fingerprint())
            .field("comment", &self.comment())
            .finish()
    }
}

impl ClientKey {
    /// Generate a fresh ed25519 keypair using the OS CSPRNG.
    /// `comment` ends up at the end of the `authorized_keys` line
    /// (e.g. `"vrterm@moto-g"`).
    pub fn generate_ed25519(comment: &str) -> Result<Self> {
        let mut seed = Zeroizing::new([0u8; 32]);
        getrandom::fill(seed.as_mut()).map_err(|e| Error::Key(format!("getrandom: {e}")))?;
        let keypair = Ed25519Keypair::from_seed(&seed);
        let mut key = PrivateKey::from(keypair);
        key.set_comment(comment);
        Ok(Self { key: Arc::new(key) })
    }

    /// Parse an unencrypted OpenSSH private key
    /// (`-----BEGIN OPENSSH PRIVATE KEY-----`), as produced by
    /// [`ClientKey::to_openssh_bytes`] or `ssh-keygen -N ''`.
    pub fn from_openssh_bytes(bytes: &[u8]) -> Result<Self> {
        let key = PrivateKey::from_openssh(bytes).map_err(|e| Error::Key(e.to_string()))?;
        if key.is_encrypted() {
            return Err(Error::Key(
                "passphrase-protected keys are not supported; encrypt the bytes at rest instead"
                    .into(),
            ));
        }
        Ok(Self { key: Arc::new(key) })
    }

    /// Serialize the private key in unencrypted OpenSSH PEM format (LF line
    /// endings). The buffer is zeroed on drop; callers are expected to
    /// encrypt it (Android Keystore) before persisting.
    pub fn to_openssh_bytes(&self) -> Result<Zeroizing<Vec<u8>>> {
        let pem = self
            .key
            .to_openssh(LineEnding::LF)
            .map_err(|e| Error::Key(e.to_string()))?;
        Ok(Zeroizing::new(pem.as_bytes().to_vec()))
    }

    /// The public key as a single `authorized_keys` line, e.g.
    /// `ssh-ed25519 AAAAC3Nza... vrterm@phone` (no trailing newline).
    pub fn authorized_keys_line(&self) -> String {
        self.key
            .public_key()
            .to_openssh()
            .expect("encoding a valid public key cannot fail")
    }

    /// Same as [`Self::authorized_keys_line`] but with a different comment.
    pub fn authorized_keys_line_with_comment(&self, comment: &str) -> String {
        let mut public = self.key.public_key().clone();
        public.set_comment(comment);
        public
            .to_openssh()
            .expect("encoding a valid public key cannot fail")
    }

    /// `SHA256:...` fingerprint of the public key (same format as `ssh-keygen -l`).
    pub fn fingerprint(&self) -> String {
        self.key.fingerprint(HashAlg::Sha256).to_string()
    }

    /// The key comment.
    pub fn comment(&self) -> String {
        self.key.comment().to_string()
    }

    /// Key algorithm name, e.g. `ssh-ed25519`.
    pub fn algorithm(&self) -> String {
        self.key.algorithm().as_str().to_string()
    }

    pub(crate) fn inner(&self) -> Arc<PrivateKey> {
        self.key.clone()
    }
}

/// SHA256 fingerprint (`SHA256:base64`) of a server public key.
pub(crate) fn fingerprint_of(key: &ssh_key::PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_and_roundtrip() {
        let key = ClientKey::generate_ed25519("vrterm@test").unwrap();
        assert_eq!(key.algorithm(), "ssh-ed25519");
        assert_eq!(key.comment(), "vrterm@test");
        assert!(key.fingerprint().starts_with("SHA256:"));

        let bytes = key.to_openssh_bytes().unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----\n"));
        assert!(
            text.trim_end()
                .ends_with("-----END OPENSSH PRIVATE KEY-----")
        );

        let back = ClientKey::from_openssh_bytes(&bytes).unwrap();
        assert_eq!(back.fingerprint(), key.fingerprint());
        assert_eq!(back.comment(), "vrterm@test");
        assert_eq!(back.authorized_keys_line(), key.authorized_keys_line());
    }

    #[test]
    fn keys_are_random() {
        let a = ClientKey::generate_ed25519("a").unwrap();
        let b = ClientKey::generate_ed25519("a").unwrap();
        assert_ne!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn authorized_keys_line_format() {
        let key = ClientKey::generate_ed25519("me@phone").unwrap();
        let line = key.authorized_keys_line();
        let parts: Vec<&str> = line.split(' ').collect();
        assert_eq!(parts.len(), 3, "{line}");
        assert_eq!(parts[0], "ssh-ed25519");
        assert!(parts[1].starts_with("AAAAC3NzaC1lZDI1NTE5"), "{line}");
        assert_eq!(parts[2], "me@phone");
        assert!(!line.contains('\n'));

        // Parses back as a public key with the same fingerprint.
        let public = ssh_key::PublicKey::from_openssh(&line).unwrap();
        assert_eq!(fingerprint_of(&public), key.fingerprint());

        let other = key.authorized_keys_line_with_comment("other");
        assert!(other.ends_with(" other"));
        assert_eq!(other.split(' ').nth(1), Some(parts[1]));
    }

    #[test]
    fn parses_ssh_keygen_key() {
        // Generated with: ssh-keygen -t ed25519 -N '' -C keygen@test
        let pem = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
QyNTUxOQAAACB0OLZhzpYivsBa05IYkpHa/UbT1PLv17srN64e2k33IwAAAJC3y4rnt8uK
5wAAAAtzc2gtZWQyNTUxOQAAACB0OLZhzpYivsBa05IYkpHa/UbT1PLv17srN64e2k33Iw
AAAEBUV+4kLuVpyNRC7WSGjsEm0xdEbCN37IkHHdyxA1dffHQ4tmHOliK+wFrTkhiSkdr9
RtPU8u/Xuys3rh7aTfcjAAAAC2tleWdlbkB0ZXN0AQI=
-----END OPENSSH PRIVATE KEY-----
";
        let key = ClientKey::from_openssh_bytes(pem.as_bytes()).unwrap();
        assert_eq!(key.comment(), "keygen@test");
        assert_eq!(key.algorithm(), "ssh-ed25519");
        // `ssh-keygen -lf` output for the same key:
        assert_eq!(
            key.fingerprint(),
            "SHA256:r4I3OGCrn4+D+phkgYxuGukre4M3PcKAWe8yEJPOrYk"
        );
    }

    #[test]
    fn rejects_garbage() {
        assert!(matches!(
            ClientKey::from_openssh_bytes(b"not a key"),
            Err(Error::Key(_))
        ));
    }
}
