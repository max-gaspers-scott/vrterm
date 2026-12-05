//! Connection profiles.

use std::time::Duration;

/// One `host:port` to try, with its own TCP connect timeout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    /// Timeout for the TCP connect only (the SSH handshake has its own
    /// [`Profile::handshake_timeout`]).
    pub connect_timeout: Duration,
}

impl Endpoint {
    pub fn new(host: impl Into<String>, port: u16, connect_timeout: Duration) -> Self {
        Self {
            host: host.into(),
            port,
            connect_timeout,
        }
    }

    /// `host:port` label (also the known_hosts key).
    pub fn label(&self) -> String {
        crate::known_hosts::host_port_key(&self.host, self.port)
    }
}

/// Automatic reconnect with exponential backoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectPolicy {
    /// Reconnect after an established connection drops.
    pub enabled: bool,
    /// Also keep retrying when the very first connection attempt fails
    /// (otherwise the session ends with `Disconnected(Error)`).
    pub retry_initial_connect: bool,
    /// Delay before the first retry; doubled each attempt up to `max_delay`.
    pub initial_delay: Duration,
    pub max_delay: Duration,
    /// Give up after this many consecutive failed attempts (`None` = never).
    pub max_attempts: Option<u32>,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            retry_initial_connect: false,
            initial_delay: Duration::from_millis(250),
            max_delay: Duration::from_secs(5),
            max_attempts: None,
        }
    }
}

impl ReconnectPolicy {
    /// Backoff delay before attempt number `attempt` (1-based).
    pub fn delay_for(&self, attempt: u32) -> Duration {
        let shift = attempt.saturating_sub(1).min(16);
        self.initial_delay
            .saturating_mul(1u32 << shift)
            .min(self.max_delay)
    }
}

/// Default startup command: attach to (or create) a tmux session `main`.
pub const DEFAULT_STARTUP_COMMAND: &str = "tmux new -A -s main";

/// Default port used for the USB `adb reverse tcp:2222 tcp:22` endpoint.
pub const USB_REVERSE_PORT: u16 = 2222;

/// A saved connection.
///
/// Endpoints are tried in order: first [`Profile::preferred_endpoints`]
/// (e.g. `127.0.0.1:2222` via `adb reverse`, short timeout), then the main
/// `host:port`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    /// Main (Wi-Fi) host, tried last.
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Command executed instead of a plain login shell; re-run on every
    /// reconnect. `None` requests the user's login shell.
    pub startup_command: Option<String>,
    /// Endpoints tried before `host:port`, in order.
    pub preferred_endpoints: Vec<Endpoint>,
    /// TCP connect timeout for the main `host:port`.
    pub connect_timeout: Duration,
    /// Timeout for SSH handshake + authentication + opening the PTY channel,
    /// per endpoint.
    pub handshake_timeout: Duration,
    /// Interval of `keepalive@openssh.com` requests.
    pub keepalive_interval: Duration,
    /// Unanswered keepalives before the connection is considered dead.
    pub keepalive_max: usize,
    pub reconnect: ReconnectPolicy,
}

impl Profile {
    /// A profile with defaults: startup command `tmux new -A -s main`,
    /// keepalive every 3 s (dead after 3 missed), reconnect enabled.
    pub fn new(
        name: impl Into<String>,
        host: impl Into<String>,
        port: u16,
        user: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            host: host.into(),
            port,
            user: user.into(),
            startup_command: Some(DEFAULT_STARTUP_COMMAND.to_string()),
            preferred_endpoints: Vec::new(),
            connect_timeout: Duration::from_secs(5),
            handshake_timeout: Duration::from_secs(10),
            keepalive_interval: Duration::from_secs(3),
            keepalive_max: 3,
            reconnect: ReconnectPolicy::default(),
        }
    }

    /// Try `127.0.0.1:<port>` first (USB cable via `adb reverse tcp:<port> tcp:22`)
    /// with a short connect timeout, before falling back to `host:port`.
    pub fn with_usb_reverse(mut self, port: u16) -> Self {
        self.preferred_endpoints.insert(
            0,
            Endpoint::new("127.0.0.1", port, Duration::from_millis(300)),
        );
        self
    }

    pub fn with_startup_command(mut self, cmd: Option<impl Into<String>>) -> Self {
        self.startup_command = cmd.map(Into::into);
        self
    }

    /// All endpoints in the order they are tried.
    pub fn candidates(&self) -> Vec<Endpoint> {
        let mut v = self.preferred_endpoints.clone();
        v.push(Endpoint::new(
            self.host.clone(),
            self.port,
            self.connect_timeout,
        ));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_order() {
        let p = Profile::new("laptop", "laptop.local", 22, "me").with_usb_reverse(USB_REVERSE_PORT);
        let c = p.candidates();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].label(), "127.0.0.1:2222");
        assert!(c[0].connect_timeout < Duration::from_secs(1));
        assert_eq!(c[1].label(), "laptop.local:22");
        assert_eq!(p.startup_command.as_deref(), Some(DEFAULT_STARTUP_COMMAND));
    }

    #[test]
    fn backoff() {
        let r = ReconnectPolicy::default();
        assert_eq!(r.delay_for(1), Duration::from_millis(250));
        assert_eq!(r.delay_for(2), Duration::from_millis(500));
        assert_eq!(r.delay_for(3), Duration::from_secs(1));
        assert_eq!(r.delay_for(10), Duration::from_secs(5));
        assert_eq!(r.delay_for(u32::MAX), Duration::from_secs(5));
    }
}
