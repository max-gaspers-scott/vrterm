//! Error type shared by the whole crate.

/// Errors produced by `vrterm-ssh`.
///
/// The type is `Clone` and carries only strings so it can be put into
/// [`crate::SessionEvent`]s and sent across threads / JNI easily.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The server presented a different host key than the one stored in
    /// known_hosts. This is a hard failure: we never reconnect or prompt.
    #[error(
        "HOST KEY CHANGED for {host_port}: expected {expected}, server presented {actual}. \
         This may be a man-in-the-middle attack. Refusing to connect; remove the old \
         known_hosts entry only if you know the server key was legitimately changed"
    )]
    HostKeyMismatch {
        host_port: String,
        expected: String,
        actual: String,
    },

    /// The host key was unknown and the user (prompt callback) rejected it.
    #[error("host key {fingerprint} for {host_port} was not accepted")]
    HostKeyRejected {
        host_port: String,
        fingerprint: String,
    },

    /// The server did not accept our public key.
    #[error("public key authentication failed for {user}@{host_port}")]
    AuthFailed { user: String, host_port: String },

    /// No endpoint of the profile could be reached (TCP connect or SSH
    /// handshake failed / timed out on all of them).
    #[error("could not connect: {0}")]
    Unreachable(String),

    /// The server refused a channel request (PTY, shell or exec).
    #[error("channel request failed: {0}")]
    Channel(String),

    /// The connection was lost after it had been established.
    #[error("connection lost: {0}")]
    ConnectionLost(String),

    /// SSH protocol level error reported by russh.
    #[error("ssh error: {0}")]
    Ssh(String),

    /// The private key could not be parsed/serialized/generated.
    #[error("key error: {0}")]
    Key(String),

    /// A known_hosts document could not be parsed.
    #[error("known_hosts line {line}: {message}")]
    KnownHostsParse { line: usize, message: String },

    /// The profile has no endpoints or is otherwise unusable.
    #[error("invalid profile: {0}")]
    InvalidProfile(String),
}

impl Error {
    /// Whether retrying (reconnecting) can possibly help. Host-key problems,
    /// authentication failures and configuration errors are fatal.
    pub fn is_fatal(&self) -> bool {
        matches!(
            self,
            Error::HostKeyMismatch { .. }
                | Error::HostKeyRejected { .. }
                | Error::AuthFailed { .. }
                | Error::Key(_)
                | Error::KnownHostsParse { .. }
                | Error::InvalidProfile(_)
        )
    }
}

impl From<russh::Error> for Error {
    fn from(e: russh::Error) -> Self {
        Error::Ssh(e.to_string())
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
