//! Starting an SSH session for the harness (in-memory TOFU known_hosts: the fingerprint
//! is printed and accepted).

use std::sync::Arc;

use vrterm_ssh::{ClientKey, HostKeyInfo, KnownHosts, Profile, Session, SessionEvent, TermSize};

use crate::Source;

pub struct Ssh {
    pub session: Session,
    // Keep the runtime alive as long as the session.
    _rt: tokio::runtime::Runtime,
}

pub fn connect(
    source: &Source,
    size: TermSize,
    on_event: impl Fn(SessionEvent) + Send + Sync + 'static,
) -> Result<Ssh, String> {
    let Source::Ssh {
        user,
        host,
        port,
        key,
        cmd,
    } = source
    else {
        return Err("not an ssh source".into());
    };
    let bytes = std::fs::read(key).map_err(|e| format!("reading {}: {e}", key.display()))?;
    let key = ClientKey::from_openssh_bytes(&bytes).map_err(|e| format!("loading key: {e}"))?;
    let rt = vrterm_ssh::new_runtime().map_err(|e| format!("tokio runtime: {e}"))?;
    let profile = Profile::new("desktop", host.clone(), *port, user.clone())
        .with_startup_command(cmd.clone());
    let known_hosts = KnownHosts::new().shared();
    let session = Session::connect(
        rt.handle(),
        profile,
        key,
        known_hosts,
        Arc::new(|info: &HostKeyInfo| {
            eprintln!(
                "host key for {}:{}: {} {} (accepted, not persisted)",
                info.host, info.port, info.algorithm, info.fingerprint
            );
            true
        }),
        size,
        on_event,
    );
    Ok(Ssh { session, _rt: rt })
}
