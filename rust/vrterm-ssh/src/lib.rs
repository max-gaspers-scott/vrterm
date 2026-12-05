//! `vrterm-ssh`: the SSH side of the VR terminal.
//!
//! * [`Session`]: async russh client with PTY (`xterm-256color`,
//!   `COLORTERM=truecolor`), non-blocking input, output/status callback,
//!   resize, keepalives and automatic reconnect that re-runs the startup
//!   command.
//! * [`ClientKey`]: ed25519 key generation, OpenSSH private-key bytes in/out,
//!   `authorized_keys` export.
//! * [`KnownHosts`]: app-level trust-on-first-use store.
//! * [`Profile`]: connection profile with ordered candidate endpoints
//!   (USB `adb reverse` first, then Wi-Fi).
//!
//! ```no_run
//! use vrterm_ssh::*;
//! use std::sync::Arc;
//!
//! let rt = new_runtime().unwrap();
//! let key = ClientKey::generate_ed25519("vrterm@phone").unwrap();
//! println!("add to authorized_keys: {}", key.authorized_keys_line());
//! let known_hosts = KnownHosts::new().shared();
//! let profile = Profile::new("laptop", "laptop.local", 22, "me").with_usb_reverse(USB_REVERSE_PORT);
//! let session = Session::connect(
//!     rt.handle(),
//!     profile,
//!     key,
//!     known_hosts,
//!     Arc::new(|info: &HostKeyInfo| { println!("trust {}?", info.fingerprint); true }),
//!     TermSize::new(100, 32),
//!     |ev| match ev {
//!         SessionEvent::Data(bytes) => { /* feed the terminal */ let _ = bytes; }
//!         SessionEvent::Status(s) => println!("{s:?}"),
//!         _ => {}
//!     },
//! );
//! session.send(b"ls\r".to_vec());
//! session.resize(TermSize::new(120, 40));
//! session.disconnect();
//! ```

mod error;
pub mod keys;
pub mod known_hosts;
pub mod profile;
pub mod session;

pub use error::{Error, Result};
pub use keys::ClientKey;
pub use known_hosts::{HostKeyStatus, KnownHosts, SharedKnownHosts, host_port_key};
pub use profile::{DEFAULT_STARTUP_COMMAND, Endpoint, Profile, ReconnectPolicy, USB_REVERSE_PORT};
pub use session::{
    DisconnectReason, EventCallback, HostKeyInfo, HostKeyPrompt, Session, SessionEvent, Status,
    TERM, TermSize, new_runtime,
};

/// Re-export so integrators can name russh types if needed.
pub use russh;
