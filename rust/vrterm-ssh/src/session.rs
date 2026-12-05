//! The interactive terminal session: connect, PTY, I/O, resize, keepalive
//! and automatic reconnect.
//!
//! A [`Session`] is a cheap handle; all work happens in a task on a tokio
//! runtime. Everything coming from the session (output bytes, status
//! changes) is delivered through a single event callback, invoked on a
//! runtime thread. Keep the callback fast (e.g. push into the terminal
//! parser's queue and wake the render thread).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, DisconnectReason as RusshDisconnect};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use crate::error::{Error, Result};
use crate::keys::{ClientKey, fingerprint_of};
use crate::known_hosts::{HostKeyStatus, SharedKnownHosts};
use crate::profile::{Endpoint, Profile};

/// Terminal type requested for the PTY.
pub const TERM: &str = "xterm-256color";

/// Terminal size in cells (and optionally pixels; 0 = unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermSize {
    pub cols: u32,
    pub rows: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
}

impl TermSize {
    pub fn new(cols: u32, rows: u32) -> Self {
        Self {
            cols,
            rows,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}

/// Information shown to the user when a host key is seen for the first time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyInfo {
    pub host: String,
    pub port: u16,
    /// e.g. `ssh-ed25519`
    pub algorithm: String,
    /// `SHA256:...`, same format as `ssh-keygen -l`.
    pub fingerprint: String,
}

/// Trust-on-first-use callback: return `true` to trust and store the key.
///
/// It is called from a blocking-capable thread (`spawn_blocking`), so it may
/// block while a dialog is shown to the user. It is only called for
/// *unknown* hosts; a changed key never reaches it (hard failure).
pub type HostKeyPrompt = Arc<dyn Fn(&HostKeyInfo) -> bool + Send + Sync>;

/// Callback receiving all session events.
pub type EventCallback = Arc<dyn Fn(SessionEvent) + Send + Sync>;

/// Why a session ended for good.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisconnectReason {
    /// [`Session::disconnect`] was called or the `Session` was dropped.
    UserRequested,
    /// The remote shell / startup command exited normally (e.g. `exit`, or
    /// tmux detached).
    RemoteExited { exit_status: u32 },
    /// A fatal error (host key changed/rejected, auth failed, ...), or the
    /// first connection failed and `retry_initial_connect` is off.
    Error(Error),
    /// Reconnecting was disabled, or `max_attempts` was exhausted.
    GaveUp { last_error: Error },
}

/// Connection status, for the "reconnecting..." banner etc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Trying an endpoint (`host:port`). `attempt` is 0 for the first
    /// connection, then the reconnect attempt number.
    Connecting { endpoint: String, attempt: u32 },
    /// Shell / startup command is running on `endpoint`.
    Connected { endpoint: String },
    /// Connection lost (or attempt failed); retrying after `delay`.
    Reconnecting {
        attempt: u32,
        delay: Duration,
        reason: Error,
    },
    /// Terminal state; no further events follow.
    Disconnected(DisconnectReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    Status(Status),
    /// Bytes from the remote PTY (stdout and stderr), in order.
    Data(Vec<u8>),
    /// A host key was trusted on first use; persist
    /// `known_hosts.lock().serialize()`.
    KnownHostsChanged,
    /// Pre-auth banner sent by the server.
    Banner(String),
}

enum Command {
    Data(Vec<u8>),
    Resize(TermSize),
    Disconnect,
}

/// Handle to a running session. Dropping it disconnects.
///
/// All methods are non-blocking and may be called from any thread.
#[derive(Debug)]
pub struct Session {
    tx: mpsc::UnboundedSender<Command>,
}

impl Session {
    /// Start connecting in the background on `runtime` and return
    /// immediately. Progress, output and errors arrive through `on_event`.
    ///
    /// `known_hosts` is consulted for every connection attempt; first-use
    /// acceptances are inserted into it (followed by
    /// [`SessionEvent::KnownHostsChanged`]).
    pub fn connect(
        runtime: &tokio::runtime::Handle,
        profile: Profile,
        key: ClientKey,
        known_hosts: SharedKnownHosts,
        host_key_prompt: HostKeyPrompt,
        size: TermSize,
        on_event: impl Fn(SessionEvent) + Send + Sync + 'static,
    ) -> Session {
        let (tx, rx) = mpsc::unbounded_channel();
        let ctx = Ctx {
            profile,
            key,
            known_hosts,
            prompt: host_key_prompt,
            events: Arc::new(on_event),
        };
        runtime.spawn(run(ctx, rx, size));
        Session { tx }
    }

    /// Queue bytes (encoded keystrokes, paste, mouse reports) for the remote
    /// PTY. Sent immediately, never batched. Input typed while the session is
    /// (re)connecting is dropped. Returns `false` once the session ended.
    pub fn send(&self, bytes: impl Into<Vec<u8>>) -> bool {
        self.tx.send(Command::Data(bytes.into())).is_ok()
    }

    /// Change the PTY size (`window-change`). Also remembered for reconnects.
    pub fn resize(&self, size: TermSize) -> bool {
        self.tx.send(Command::Resize(size)).is_ok()
    }

    /// Close the connection. A final
    /// `Status(Disconnected(UserRequested))` event follows.
    pub fn disconnect(&self) {
        let _ = self.tx.send(Command::Disconnect);
    }

    /// Whether the background task has ended.
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

/// Build a small multi-threaded tokio runtime suitable for running sessions
/// (2 worker threads named `vrterm-ssh`). The caller owns it and must keep
/// it alive as long as sessions are used.
pub fn new_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("vrterm-ssh")
        .enable_all()
        .build()
}

struct Ctx {
    profile: Profile,
    key: ClientKey,
    known_hosts: SharedKnownHosts,
    prompt: HostKeyPrompt,
    events: EventCallback,
}

impl Ctx {
    fn emit(&self, ev: SessionEvent) {
        (self.events)(ev)
    }
    fn status(&self, s: Status) {
        self.emit(SessionEvent::Status(s))
    }
}

/// How an established connection ended.
enum End {
    User,
    Exited(u32),
    Lost(Error),
}

async fn run(ctx: Ctx, mut cmd_rx: mpsc::UnboundedReceiver<Command>, mut size: TermSize) {
    let policy = ctx.profile.reconnect.clone();
    let mut attempt: u32 = 0;
    let mut ever_connected = false;

    loop {
        // --- connect, while still honoring disconnect/resize commands ---
        let used_size = size;
        let result = {
            let fut = connect_once(&ctx, used_size, attempt);
            tokio::pin!(fut);
            loop {
                tokio::select! {
                    r = &mut fut => break Some(r),
                    cmd = cmd_rx.recv() => match cmd {
                        None | Some(Command::Disconnect) => break None,
                        Some(Command::Resize(s)) => size = s,
                        Some(Command::Data(_)) => {} // not connected: drop input
                    },
                }
            }
        };
        let Some(result) = result else {
            ctx.status(Status::Disconnected(DisconnectReason::UserRequested));
            return;
        };

        let error = match result {
            Ok(conn) => {
                ever_connected = true;
                attempt = 0;
                ctx.status(Status::Connected {
                    endpoint: conn.endpoint.clone(),
                });
                match drive(&ctx, conn, &mut cmd_rx, &mut size, used_size).await {
                    End::User => {
                        ctx.status(Status::Disconnected(DisconnectReason::UserRequested));
                        return;
                    }
                    End::Exited(code) => {
                        ctx.status(Status::Disconnected(DisconnectReason::RemoteExited {
                            exit_status: code,
                        }));
                        return;
                    }
                    End::Lost(e) => e,
                }
            }
            Err(e) => e,
        };

        if error.is_fatal() {
            ctx.status(Status::Disconnected(DisconnectReason::Error(error)));
            return;
        }
        let may_retry = if ever_connected {
            policy.enabled
        } else {
            policy.enabled && policy.retry_initial_connect
        };
        if !may_retry {
            let reason = if ever_connected {
                DisconnectReason::GaveUp { last_error: error }
            } else {
                DisconnectReason::Error(error)
            };
            ctx.status(Status::Disconnected(reason));
            return;
        }
        attempt += 1;
        if policy.max_attempts.is_some_and(|max| attempt > max) {
            ctx.status(Status::Disconnected(DisconnectReason::GaveUp {
                last_error: error,
            }));
            return;
        }
        let delay = policy.delay_for(attempt);
        log::info!("ssh: reconnect attempt {attempt} in {delay:?}: {error}");
        ctx.status(Status::Reconnecting {
            attempt,
            delay,
            reason: error,
        });

        // --- backoff, interruptible by disconnect ---
        let sleep = tokio::time::sleep(delay);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => break,
                cmd = cmd_rx.recv() => match cmd {
                    None | Some(Command::Disconnect) => {
                        ctx.status(Status::Disconnected(DisconnectReason::UserRequested));
                        return;
                    }
                    Some(Command::Resize(s)) => size = s,
                    Some(Command::Data(_)) => {}
                },
            }
        }
    }
}

struct Connected {
    handle: client::Handle<ClientHandler>,
    read: ChannelReadHalf,
    write: ChannelWriteHalf<client::Msg>,
    endpoint: String,
    early_data: Vec<Vec<u8>>,
    disconnect_info: Arc<Mutex<Option<String>>>,
}

enum WriterCmd {
    Data(Vec<u8>),
    Resize(TermSize),
}

async fn drive(
    ctx: &Ctx,
    conn: Connected,
    cmd_rx: &mut mpsc::UnboundedReceiver<Command>,
    size: &mut TermSize,
    used_size: TermSize,
) -> End {
    let Connected {
        handle,
        mut read,
        write,
        early_data,
        disconnect_info,
        ..
    } = conn;

    for d in early_data {
        ctx.emit(SessionEvent::Data(d));
    }

    // The writer runs in its own task so that waiting for the remote window
    // (flow control) can never stall reading.
    let (wtx, mut wrx) = mpsc::unbounded_channel::<WriterCmd>();
    let mut writer = tokio::spawn(async move {
        while let Some(cmd) = wrx.recv().await {
            let r = match cmd {
                WriterCmd::Data(b) => write.data_bytes(b).await,
                WriterCmd::Resize(s) => {
                    write
                        .window_change(s.cols, s.rows, s.pixel_width, s.pixel_height)
                        .await
                }
            };
            if let Err(e) = r {
                return Err(Error::ConnectionLost(format!("write failed: {e}")));
            }
        }
        Ok(())
    });

    if *size != used_size {
        let _ = wtx.send(WriterCmd::Resize(*size));
    }

    let mut exit_status: Option<u32> = None;
    let lost_reason = loop {
        tokio::select! {
            cmd = cmd_rx.recv() => match cmd {
                None | Some(Command::Disconnect) => {
                    writer.abort();
                    let _ = handle
                        .disconnect(Disconnect::ByApplication, "user disconnected", "en")
                        .await;
                    return End::User;
                }
                Some(Command::Data(b)) => {
                    let _ = wtx.send(WriterCmd::Data(b));
                }
                Some(Command::Resize(s)) => {
                    *size = s;
                    let _ = wtx.send(WriterCmd::Resize(s));
                }
            },
            res = &mut writer => {
                break match res {
                    Ok(Err(e)) => e.to_string(),
                    _ => "writer stopped".to_string(),
                };
            }
            msg = read.wait() => match msg {
                Some(ChannelMsg::Data { data }) => ctx.emit(SessionEvent::Data(data.to_vec())),
                Some(ChannelMsg::ExtendedData { data, .. }) => {
                    ctx.emit(SessionEvent::Data(data.to_vec()))
                }
                Some(ChannelMsg::ExitStatus { exit_status: s }) => exit_status = Some(s),
                Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                    log::info!("ssh: remote process killed by signal {signal_name:?}");
                }
                Some(ChannelMsg::Close) => break "channel closed by server".to_string(),
                Some(_) => {}
                None => break "connection closed".to_string(),
            },
        }
    };
    writer.abort();

    if let Some(code) = exit_status {
        let _ = handle
            .disconnect(Disconnect::ByApplication, "session ended", "en")
            .await;
        return End::Exited(code);
    }
    // Detail recorded by the handler (server DISCONNECT message or transport error), if any.
    let detail = disconnect_info.lock().unwrap().clone();
    let reason = match detail {
        Some(d) => format!("{lost_reason}: {d}"),
        None => lost_reason,
    };
    End::Lost(Error::ConnectionLost(reason))
}

/// Try all endpoints once, in order.
async fn connect_once(ctx: &Ctx, size: TermSize, attempt: u32) -> Result<Connected> {
    let candidates = ctx.profile.candidates();
    let mut errors = Vec::new();
    for ep in &candidates {
        ctx.status(Status::Connecting {
            endpoint: ep.label(),
            attempt,
        });
        match connect_endpoint(ctx, ep, size).await {
            Ok(c) => return Ok(c),
            Err(e) if e.is_fatal() => return Err(e),
            Err(e) => {
                log::info!("ssh: {} failed: {e}", ep.label());
                let msg = match e {
                    Error::Unreachable(m) => m,
                    other => other.to_string(),
                };
                errors.push(format!("{}: {msg}", ep.label()));
            }
        }
    }
    Err(Error::Unreachable(errors.join("; ")))
}

async fn connect_endpoint(ctx: &Ctx, ep: &Endpoint, size: TermSize) -> Result<Connected> {
    let stream = tokio::time::timeout(
        ep.connect_timeout,
        TcpStream::connect((ep.host.as_str(), ep.port)),
    )
    .await
    .map_err(|_| {
        Error::Unreachable(format!(
            "TCP connect timed out after {:?}",
            ep.connect_timeout
        ))
    })?
    .map_err(|e| Error::Unreachable(format!("TCP connect: {e}")))?;
    // Keystrokes must go out immediately.
    stream
        .set_nodelay(true)
        .map_err(|e| Error::Unreachable(format!("set_nodelay: {e}")))?;

    let config = Arc::new(client::Config {
        keepalive_interval: Some(ctx.profile.keepalive_interval),
        keepalive_max: ctx.profile.keepalive_max,
        inactivity_timeout: None,
        nodelay: true,
        ..Default::default()
    });

    let host_key_error = Arc::new(Mutex::new(None));
    let disconnect_info = Arc::new(Mutex::new(None));
    let prompt_state = Arc::new(Mutex::new(PromptState::default()));
    let handler = ClientHandler {
        prompt_state: prompt_state.clone(),
        host: ep.host.clone(),
        port: ep.port,
        known_hosts: ctx.known_hosts.clone(),
        prompt: ctx.prompt.clone(),
        events: ctx.events.clone(),
        host_key_error: host_key_error.clone(),
        disconnect_info: disconnect_info.clone(),
    };

    let setup = async {
        let mut handle = match client::connect_stream(config, stream, handler).await {
            Ok(h) => h,
            Err(e) => {
                if let Some(hk) = host_key_error.lock().unwrap().take() {
                    return Err(hk);
                }
                return Err(Error::Unreachable(format!("SSH handshake: {e}")));
            }
        };

        let auth = handle
            .authenticate_publickey(
                ctx.profile.user.clone(),
                PrivateKeyWithHashAlg::new(ctx.key.inner(), None),
            )
            .await
            .map_err(|e| Error::Unreachable(format!("authentication: {e}")))?;
        if !auth.success() {
            return Err(Error::AuthFailed {
                user: ctx.profile.user.clone(),
                host_port: ep.label(),
            });
        }

        let channel = handle.channel_open_session().await?;
        let (mut read, write) = channel.split();
        let mut early_data = Vec::new();

        write
            .request_pty(
                true,
                TERM,
                size.cols,
                size.rows,
                size.pixel_width,
                size.pixel_height,
                &[],
            )
            .await?;
        wait_reply(&mut read, &mut early_data, "PTY request").await?;

        // Most sshd configs only accept LANG/LC_*; harmless if refused.
        write.set_env(false, "COLORTERM", "truecolor").await?;

        match ctx.profile.startup_command.as_deref() {
            Some(cmd) if !cmd.trim().is_empty() => write.exec(true, cmd).await?,
            _ => write.request_shell(true).await?,
        }
        wait_reply(&mut read, &mut early_data, "shell/exec request").await?;

        Ok(Connected {
            handle,
            read,
            write,
            endpoint: ep.label(),
            early_data,
            disconnect_info: disconnect_info.clone(),
        })
    };

    // The handshake timeout does not run while the user looks at the host-key prompt; it
    // restarts once they answered.
    let timeout = ctx.profile.handshake_timeout;
    tokio::pin!(setup);
    let mut deadline = tokio::time::Instant::now() + timeout;
    loop {
        tokio::select! {
            r = &mut setup => return r,
            _ = tokio::time::sleep_until(deadline) => {
                let now = tokio::time::Instant::now();
                let st = *prompt_state.lock().unwrap();
                if st.open {
                    deadline = now + Duration::from_millis(250);
                    continue;
                }
                if let Some(done) = st.answered_at {
                    let d = tokio::time::Instant::from_std(done) + timeout;
                    if d > now {
                        deadline = d;
                        continue;
                    }
                }
                return Err(Error::Unreachable(format!(
                    "SSH handshake timed out after {timeout:?}"
                )));
            }
        }
    }
}

/// Host-key prompt progress, so the handshake timeout can exclude user think time.
#[derive(Clone, Copy, Default)]
struct PromptState {
    open: bool,
    answered_at: Option<std::time::Instant>,
}

async fn wait_reply(
    read: &mut ChannelReadHalf,
    early: &mut Vec<Vec<u8>>,
    what: &str,
) -> Result<()> {
    loop {
        match read.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Failure) => {
                return Err(Error::Channel(format!("server refused {what}")));
            }
            Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                early.push(data.to_vec())
            }
            Some(ChannelMsg::Close) | None => {
                return Err(Error::Unreachable(format!("channel closed during {what}")));
            }
            Some(_) => {}
        }
    }
}

struct ClientHandler {
    prompt_state: Arc<Mutex<PromptState>>,
    host: String,
    port: u16,
    known_hosts: SharedKnownHosts,
    prompt: HostKeyPrompt,
    events: EventCallback,
    host_key_error: Arc<Mutex<Option<Error>>>,
    disconnect_info: Arc<Mutex<Option<String>>>,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        (self.events)(SessionEvent::Banner(banner.to_string()));
        Ok(())
    }

    async fn check_server_key(
        &mut self,
        server_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let (fingerprint, algorithm) = match server_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                (fingerprint_of(key), key.algorithm().as_str().to_string())
            }
            PublicKeyOrCertificate::Certificate(cert) => (
                cert.public_key()
                    .fingerprint(russh::keys::HashAlg::Sha256)
                    .to_string(),
                cert.algorithm().as_str().to_string(),
            ),
        };
        let host_port = crate::known_hosts::host_port_key(&self.host, self.port);
        let status = self
            .known_hosts
            .lock()
            .unwrap()
            .check(&self.host, self.port, &fingerprint);
        match status {
            HostKeyStatus::Trusted => Ok(true),
            HostKeyStatus::Changed { expected } => {
                log::error!("ssh: host key for {host_port} changed: {expected} -> {fingerprint}");
                *self.host_key_error.lock().unwrap() = Some(Error::HostKeyMismatch {
                    host_port,
                    expected,
                    actual: fingerprint,
                });
                Ok(false)
            }
            HostKeyStatus::Unknown => {
                let info = HostKeyInfo {
                    host: self.host.clone(),
                    port: self.port,
                    algorithm,
                    fingerprint: fingerprint.clone(),
                };
                let prompt = self.prompt.clone();
                self.prompt_state.lock().unwrap().open = true;
                let accepted = tokio::task::spawn_blocking(move || prompt(&info))
                    .await
                    .unwrap_or(false);
                *self.prompt_state.lock().unwrap() = PromptState {
                    open: false,
                    answered_at: Some(std::time::Instant::now()),
                };
                if accepted {
                    // The insert cannot fail: the fingerprint comes from ssh-key.
                    let _ = self.known_hosts.lock().unwrap().insert(
                        &self.host,
                        self.port,
                        &fingerprint,
                    );
                    (self.events)(SessionEvent::KnownHostsChanged);
                    Ok(true)
                } else {
                    *self.host_key_error.lock().unwrap() = Some(Error::HostKeyRejected {
                        host_port,
                        fingerprint,
                    });
                    Ok(false)
                }
            }
        }
    }

    async fn disconnected(
        &mut self,
        reason: RusshDisconnect<Self::Error>,
    ) -> Result<(), Self::Error> {
        let text = match &reason {
            RusshDisconnect::ReceivedDisconnect(info) => {
                format!(
                    "server disconnected ({:?}): {}",
                    info.reason_code, info.message
                )
            }
            RusshDisconnect::Error(e) => e.to_string(),
        };
        *self.disconnect_info.lock().unwrap() = Some(text);
        match reason {
            RusshDisconnect::ReceivedDisconnect(_) => Ok(()),
            RusshDisconnect::Error(e) => Err(e),
        }
    }
}
