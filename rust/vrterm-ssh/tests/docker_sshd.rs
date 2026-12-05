//! Integration tests against a real OpenSSH server in Docker.
//!
//! Ignored by default. Run with (docker must work without sudo):
//!
//! ```sh
//! cargo test --test docker_sshd -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Builds a tiny `alpine` + `openssh-server` + `tmux` image
//! (`vrterm-ssh-test-sshd:latest`), starts throwaway containers bound to
//! 127.0.0.1 and removes them afterwards (also on panic). Remove the image
//! with `docker rmi vrterm-ssh-test-sshd:latest` when no longer needed.

use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use vrterm_ssh::*;

const IMAGE: &str = "vrterm-ssh-test-sshd:latest";

const DOCKERFILE: &str = r#"
FROM alpine:latest
RUN apk add --no-cache openssh-server tmux \
 && adduser -D -s /bin/sh test \
 && sed -i -E 's/^test:!*:/test:*:/' /etc/shadow \
 && mkdir -p /home/test/.ssh && chown test:test /home/test/.ssh && chmod 700 /home/test/.ssh \
 && printf 'PasswordAuthentication no\nKbdInteractiveAuthentication no\nPermitRootLogin no\nAcceptEnv LANG LC_* COLORTERM\n' >> /etc/ssh/sshd_config
CMD ["/bin/sh", "-c", "ssh-keygen -A >/dev/null && printf '%s\\n' \"$AUTHORIZED_KEY\" > /home/test/.ssh/authorized_keys && chown test:test /home/test/.ssh/authorized_keys && chmod 600 /home/test/.ssh/authorized_keys && exec /usr/sbin/sshd -D -e"]
"#;

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker")
        .args(args)
        .output()
        .expect("failed to run docker");
    assert!(
        out.status.success(),
        "docker {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn build_image() {
    static BUILT: OnceLock<()> = OnceLock::new();
    BUILT.get_or_init(|| {
        let mut child = Command::new("docker")
            .args(["build", "-q", "-t", IMAGE, "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .expect("docker build");
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(DOCKERFILE.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success(), "docker build failed");
    });
}

/// A running sshd container; removed on drop.
struct Container {
    name: String,
    port: u16,
}

impl Container {
    fn start(key: &ClientKey, port: u16) -> Container {
        build_image();
        static N: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "vrterm-ssh-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        );
        let c = Container { name, port };
        docker(&[
            "run",
            "-d",
            "--name",
            &c.name,
            "-p",
            &format!("127.0.0.1:{port}:22"),
            "-e",
            &format!("AUTHORIZED_KEY={}", key.authorized_keys_line()),
            IMAGE,
        ]);
        wait_sshd(port);
        c
    }

    fn pause(&self, paused: bool) {
        docker(&[if paused { "pause" } else { "unpause" }, &self.name]);
    }

    fn restart(&self) {
        docker(&["restart", "-t", "1", &self.name]);
        wait_sshd(self.port);
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.name])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Wait until sshd answers with its banner.
fn wait_sshd(port: u16) {
    use std::io::Read;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) {
            s.set_read_timeout(Some(Duration::from_secs(2))).ok();
            let mut buf = [0u8; 7];
            if s.read_exact(&mut buf).is_ok() && &buf == b"SSH-2.0" {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("sshd on port {port} did not come up");
}

/// Collects session events delivered by the callback.
struct Events {
    rx: Receiver<SessionEvent>,
    out: Vec<u8>,
    cursor: usize,
    statuses: Vec<Status>,
    all_statuses: Vec<Status>,
    known_hosts_changed: usize,
}

impl Events {
    fn pump(&mut self, timeout: Duration) -> bool {
        match self.rx.recv_timeout(timeout) {
            Ok(ev) => {
                match ev {
                    SessionEvent::Data(d) => self.out.extend_from_slice(&d),
                    SessionEvent::Status(s) => {
                        eprintln!("  status: {s:?}");
                        self.all_statuses.push(s.clone());
                        self.statuses.push(s)
                    }
                    SessionEvent::KnownHostsChanged => self.known_hosts_changed += 1,
                    SessionEvent::Banner(_) => {}
                }
                true
            }
            Err(RecvTimeoutError::Timeout) => true,
            Err(RecvTimeoutError::Disconnected) => false,
        }
    }

    /// Wait for `needle` in output after the cursor; advance the cursor past it.
    fn expect_output(&mut self, needle: &str, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(pos) = find(&self.out[self.cursor..], needle.as_bytes()) {
                self.cursor += pos + needle.len();
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || !self.pump(left.min(Duration::from_millis(50))) {
                panic!(
                    "timed out waiting for {needle:?}; output so far: {:?}",
                    String::from_utf8_lossy(&self.out[self.cursor..])
                );
            }
        }
    }

    /// Wait for a status matching `pred` (looking at statuses not yet seen).
    fn expect_status(
        &mut self,
        what: &str,
        pred: impl Fn(&Status) -> bool,
        timeout: Duration,
    ) -> Status {
        let deadline = Instant::now() + timeout;
        let mut seen = 0;
        loop {
            while seen < self.statuses.len() {
                let s = self.statuses[seen].clone();
                seen += 1;
                if pred(&s) {
                    self.statuses.drain(..seen);
                    return s;
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || !self.pump(left.min(Duration::from_millis(50))) {
                panic!(
                    "timed out waiting for status {what}; seen {:?}",
                    self.statuses
                );
            }
        }
    }

    fn expect_disconnected(&mut self, timeout: Duration) -> DisconnectReason {
        match self.expect_status(
            "Disconnected",
            |s| matches!(s, Status::Disconnected(_)),
            timeout,
        ) {
            Status::Disconnected(r) => r,
            _ => unreachable!(),
        }
    }

    fn expect_connected(&mut self, timeout: Duration) {
        self.expect_status(
            "Connected",
            |s| {
                assert!(!matches!(s, Status::Disconnected(_)), "unexpected {s:?}");
                matches!(s, Status::Connected { .. })
            },
            timeout,
        );
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

const T: Duration = Duration::from_secs(10);

fn profile(port: u16, startup: Option<&str>) -> Profile {
    let mut p = Profile::new("test", "127.0.0.1", port, "test").with_startup_command(startup);
    p.reconnect.initial_delay = Duration::from_millis(200);
    p.reconnect.max_delay = Duration::from_secs(1);
    p
}

fn start(
    rt: &tokio::runtime::Runtime,
    profile: Profile,
    key: &ClientKey,
    known_hosts: &SharedKnownHosts,
    prompt: HostKeyPrompt,
) -> (Session, Events) {
    let (tx, rx) = channel();
    let tx = std::sync::Mutex::new(tx);
    let session = Session::connect(
        rt.handle(),
        profile,
        key.clone(),
        known_hosts.clone(),
        prompt,
        TermSize::new(80, 24),
        move |ev| {
            let _ = tx.lock().unwrap().send(ev);
        },
    );
    let events = Events {
        rx,
        out: Vec::new(),
        cursor: 0,
        statuses: Vec::new(),
        all_statuses: Vec::new(),
        known_hosts_changed: 0,
    };
    (session, events)
}

fn counting_prompt(accept: bool) -> (HostKeyPrompt, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let prompt: HostKeyPrompt = Arc::new(move |info: &HostKeyInfo| {
        eprintln!("  host key prompt: {info:?}");
        assert!(info.fingerprint.starts_with("SHA256:"));
        assert_eq!(info.algorithm, "ssh-ed25519");
        c.fetch_add(1, Ordering::SeqCst);
        accept
    });
    (prompt, calls)
}

fn never_prompt() -> HostKeyPrompt {
    Arc::new(|info: &HostKeyInfo| panic!("unexpected host key prompt: {info:?}"))
}

#[test]
#[ignore = "needs docker; run with --ignored"]
fn pty_echo_resize_tofu_and_latency() {
    let rt = new_runtime().unwrap();
    let key = ClientKey::generate_ed25519("vrterm@test").unwrap();
    let c = Container::start(&key, free_port());
    let known_hosts = KnownHosts::new().shared();

    // 1. Unknown host, user rejects -> fatal HostKeyRejected, nothing stored.
    let (prompt, calls) = counting_prompt(false);
    let (_s, mut ev) = start(&rt, profile(c.port, None), &key, &known_hosts, prompt);
    let r = ev.expect_disconnected(T);
    assert!(
        matches!(r, DisconnectReason::Error(Error::HostKeyRejected { .. })),
        "{r:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(known_hosts.lock().unwrap().is_empty());

    // 2. Trust on first use.
    let (prompt, calls) = counting_prompt(true);
    let (s, mut ev) = start(&rt, profile(c.port, None), &key, &known_hosts, prompt);
    ev.expect_connected(T);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(ev.known_hosts_changed, 1);
    let stored = known_hosts.lock().unwrap().serialize();
    assert!(
        stored.contains(&format!("127.0.0.1:{} SHA256:", c.port)),
        "{stored}"
    );

    // PTY + environment.
    s.send(b"echo \"T=$TERM C=$COLORTERM\"\r".to_vec());
    ev.expect_output("T=xterm-256color C=truecolor", T);
    s.send(b"stty size\r".to_vec());
    ev.expect_output("24 80", T);
    s.send(b"echo hello-$((40+2))\r".to_vec());
    ev.expect_output("hello-42", T);

    // Resize -> window-change.
    s.resize(TermSize::new(132, 43));
    s.send(b"stty size\r".to_vec());
    ev.expect_output("43 132", T);

    // Single-byte echo latency through a raw-mode `cat` (what an editor sees).
    s.send(b"stty raw -echo; echo RE\"\"ADY; exec cat\r".to_vec());
    ev.expect_output("READY", T);
    // Let anything trailing (prompt redraws) arrive.
    std::thread::sleep(Duration::from_millis(200));
    while ev.rx.try_recv().is_ok() {}
    let mut samples = Vec::new();
    for i in 0..500u32 {
        let b = b'a' + (i % 26) as u8;
        let t0 = Instant::now();
        s.send(vec![b]);
        loop {
            match ev.rx.recv_timeout(T).expect("echo timed out") {
                SessionEvent::Data(d) if d.contains(&b) => break,
                _ => {}
            }
        }
        samples.push(t0.elapsed());
    }
    samples.sort();
    let pct = |p: f64| samples[((samples.len() - 1) as f64 * p) as usize];
    eprintln!(
        "LATENCY single-byte echo over localhost (n={}): min {:?} median {:?} p90 {:?} p99 {:?} max {:?}",
        samples.len(),
        samples[0],
        pct(0.5),
        pct(0.9),
        pct(0.99),
        samples[samples.len() - 1]
    );
    assert!(pct(0.5) < Duration::from_millis(20));

    s.disconnect();
    assert_eq!(ev.expect_disconnected(T), DisconnectReason::UserRequested);
    assert!(wait_until(|| s.is_closed()));

    // 3. Known host now: connects without prompting.
    let (s2, mut ev2) = start(
        &rt,
        profile(c.port, None),
        &key,
        &known_hosts,
        never_prompt(),
    );
    ev2.expect_connected(T);
    assert_eq!(ev2.known_hosts_changed, 0);
    // Remote exit ends the session (no reconnect).
    s2.send(b"exit 3\r".to_vec());
    assert_eq!(
        ev2.expect_disconnected(T),
        DisconnectReason::RemoteExited { exit_status: 3 }
    );

    // 4. Wrong key -> fatal auth failure, no retries.
    let other = ClientKey::generate_ed25519("other").unwrap();
    let (_s3, mut ev3) = start(
        &rt,
        profile(c.port, None),
        &other,
        &known_hosts,
        never_prompt(),
    );
    let r = ev3.expect_disconnected(T);
    assert!(
        matches!(r, DisconnectReason::Error(Error::AuthFailed { .. })),
        "{r:?}"
    );
}

fn wait_until(f: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + T;
    while Instant::now() < deadline {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
#[ignore = "needs docker; run with --ignored"]
fn changed_host_key_is_a_hard_failure() {
    let rt = new_runtime().unwrap();
    let key = ClientKey::generate_ed25519("vrterm@test").unwrap();
    let port = free_port();
    let known_hosts = KnownHosts::new().shared();

    let a = Container::start(&key, port);
    let (prompt, _) = counting_prompt(true);
    let (s, mut ev) = start(&rt, profile(port, None), &key, &known_hosts, prompt);
    ev.expect_connected(T);
    s.disconnect();
    ev.expect_disconnected(T);
    let before = known_hosts
        .lock()
        .unwrap()
        .get("127.0.0.1", port)
        .unwrap()
        .to_string();
    drop(a);

    // A new container on the same port has freshly generated host keys.
    let _b = Container::start(&key, port);
    let (_s, mut ev) = start(&rt, profile(port, None), &key, &known_hosts, never_prompt());
    let r = ev.expect_disconnected(T);
    match &r {
        DisconnectReason::Error(Error::HostKeyMismatch {
            host_port,
            expected,
            actual,
        }) => {
            assert_eq!(host_port, &format!("127.0.0.1:{port}"));
            assert_eq!(expected, &before);
            assert_ne!(actual, &before);
            eprintln!(
                "  error message: {}",
                Error::HostKeyMismatch {
                    host_port: host_port.clone(),
                    expected: expected.clone(),
                    actual: actual.clone()
                }
            );
        }
        other => panic!("expected HostKeyMismatch, got {other:?}"),
    }
    // No reconnect attempts after a host key change; store unchanged.
    assert!(
        !ev.all_statuses
            .iter()
            .any(|s| matches!(s, Status::Reconnecting { .. }))
    );
    assert_eq!(
        known_hosts.lock().unwrap().get("127.0.0.1", port),
        Some(before.as_str())
    );
}

#[test]
#[ignore = "needs docker; run with --ignored"]
fn reconnects_after_server_restart_and_reruns_startup_command() {
    let rt = new_runtime().unwrap();
    let key = ClientKey::generate_ed25519("vrterm@test").unwrap();
    let c = Container::start(&key, free_port());
    let known_hosts = KnownHosts::new().shared();
    let (prompt, calls) = counting_prompt(true);

    let mut p = profile(c.port, Some("echo START-$((1+1)); exec /bin/sh"));
    p.keepalive_interval = Duration::from_secs(1);
    p.keepalive_max = 2;
    p.handshake_timeout = Duration::from_secs(3);
    let (s, mut ev) = start(&rt, p, &key, &known_hosts, prompt);
    ev.expect_connected(T);
    ev.expect_output("START-2", T);
    s.send(b"echo one-$((0+1))\r".to_vec());
    ev.expect_output("one-1", T);

    // Resize while connected; must survive the reconnect.
    s.resize(TermSize::new(100, 30));

    let t0 = Instant::now();
    c.restart();
    ev.expect_status(
        "Reconnecting",
        |s| matches!(s, Status::Reconnecting { .. }),
        Duration::from_secs(30),
    );
    ev.expect_connected(Duration::from_secs(30));
    eprintln!("  reconnected {:?} after restart was issued", t0.elapsed());
    ev.expect_output("START-2", T); // startup command ran again
    s.send(b"stty size; echo two-$((1+1))\r".to_vec());
    ev.expect_output("30 100", T);
    ev.expect_output("two-2", T);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "host key must not be re-prompted"
    );

    // Half-open connection (server frozen, TCP stays up): keepalives must
    // detect it and the session must come back once the server responds.
    let t0 = Instant::now();
    c.pause(true);
    ev.expect_status(
        "Reconnecting",
        |s| matches!(s, Status::Reconnecting { .. }),
        Duration::from_secs(30),
    );
    eprintln!("  dead connection detected after {:?}", t0.elapsed());
    c.pause(false);
    ev.expect_connected(Duration::from_secs(30));
    ev.expect_output("START-2", T);
    s.send(b"echo three-$((1+2))\r".to_vec());
    ev.expect_output("three-3", T);

    s.disconnect();
    assert_eq!(ev.expect_disconnected(T), DisconnectReason::UserRequested);
}

#[test]
#[ignore = "needs docker; run with --ignored"]
fn endpoint_fallback_and_default_tmux_startup() {
    let rt = new_runtime().unwrap();
    let key = ClientKey::generate_ed25519("vrterm@test").unwrap();
    let c = Container::start(&key, free_port());
    let known_hosts = KnownHosts::new().shared();
    let (prompt, _) = counting_prompt(true);

    // Default profile => startup command is `tmux new -A -s main`.
    let mut p = Profile::new("test", "127.0.0.1", c.port, "test");
    assert_eq!(p.startup_command.as_deref(), Some(DEFAULT_STARTUP_COMMAND));
    // Like "USB first": a refused port, then an unroutable address that times out.
    p = p.with_usb_reverse(free_port());
    p.preferred_endpoints.push(Endpoint::new(
        "10.255.255.1",
        22,
        Duration::from_millis(300),
    ));

    let t0 = Instant::now();
    let (s, mut ev) = start(&rt, p, &key, &known_hosts, prompt);
    ev.expect_connected(T);
    eprintln!("  connected via fallback after {:?}", t0.elapsed());
    let tried: Vec<String> = ev
        .all_statuses
        .iter()
        .filter_map(|s| match s {
            Status::Connecting { endpoint, .. } => Some(endpoint.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(tried.len(), 3, "{tried:?}");
    assert!(tried[0].starts_with("127.0.0.1:"));
    assert_eq!(tried[1], "10.255.255.1:22");
    assert_eq!(tried[2], format!("127.0.0.1:{}", c.port));
    assert!(t0.elapsed() < Duration::from_secs(5));
    ev.expect_output("[main]", T); // tmux status line
    s.send(b"tmux display -p \"S=#{session_name}\"\r".to_vec());
    ev.expect_output("S=main", T);

    s.send(b"exit\r".to_vec()); // shell exits -> tmux exits -> session ends
    assert_eq!(
        ev.expect_disconnected(T),
        DisconnectReason::RemoteExited { exit_status: 0 }
    );
}
