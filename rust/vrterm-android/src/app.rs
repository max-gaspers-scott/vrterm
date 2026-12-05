//! Process-wide terminal + SSH session state, shared (behind one mutex) by the JNI/UI
//! thread (input), the SSH runtime threads (remote output, status) and the render thread
//! (frames, layout).
//!
//! Lock discipline: hold the lock only for terminal/session bookkeeping; never call into
//! Kotlin (`jvm::*`) while holding it — collect [`Effect`]s and run them after unlocking.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use vrterm_core::{MouseButton, Terminal};
use vrterm_lens::LensConfig;
use vrterm_lens::calib::{CalibKey, CalibOutcome, Calibration};
use vrterm_ssh::{
    ClientKey, DisconnectReason, Error as SshError, KnownHosts, Profile, Session, SessionEvent,
    SharedKnownHosts, Status, TermSize,
};

use crate::keymap::Grid;
use crate::{jvm, render};

pub const BLINK: Duration = Duration::from_millis(530);

/// What `nativeConnect` was given; kept for reconnects.
pub struct ConnectParams {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub startup_command: Option<String>,
    pub key: ClientKey,
    pub known_hosts_path: PathBuf,
    /// Honor OSC 52 clipboard writes from the remote.
    pub osc52: bool,
}

/// Virtual mouse pointer (logical pixels).
pub struct Pointer {
    pub x: f32,
    pub y: f32,
    pub visible: bool,
    /// Last `MotionEvent.getButtonState()`.
    pub buttons: i32,
    /// First button still held (for drag reports).
    pub held: Option<MouseButton>,
    /// Cell the pointer was last reported in.
    pub cell: Option<(u16, u16)>,
    /// Fractional wheel notches not yet applied.
    pub wheel_acc: f32,
}

pub struct Blink {
    /// Cursor currently in its "on" phase.
    pub on: bool,
    /// Next phase flip (only while the cursor blinks).
    pub next: Option<Instant>,
    /// The application asked for a blinking cursor.
    pub active: bool,
}

/// VR mode state (shared: input edits it, the render thread lays out from it).
pub struct Vr {
    /// VR (lens composite) instead of flat. Forced on while calibrating.
    pub enabled: bool,
    pub lens: LensConfig,
    /// Display DPI (x, y) from Kotlin.
    pub dpi: (f32, f32),
    /// Logical output size (set by the render thread).
    pub surface: (u32, u32),
    /// Bumped on every change the render thread must lay out again for.
    pub generation: u64,
    pub calib: Option<CalibSession>,
}

pub struct CalibSession {
    pub cal: Calibration,
    /// Local terminal showing the legend.
    pub term: Terminal,
    /// Opened from the connection screen: leaving calibration closes the activity.
    pub standalone: bool,
    /// `enabled` before calibration started.
    was_vr: bool,
}

impl Vr {
    pub fn active(&self) -> bool {
        self.enabled || self.calib.is_some()
    }
}

pub struct App {
    pub term: Terminal,
    pub vr: Vr,
    session: Option<Session>,
    /// Incremented whenever a session is started or abandoned; events from older
    /// sessions are ignored.
    generation: u64,
    params: Option<ConnectParams>,
    known_hosts: Option<SharedKnownHosts>,
    /// `nativeConnect` was called but the grid size is not known yet.
    pending_start: bool,
    /// The session ended for good; Enter/R reconnects, Esc/Q returns.
    ended: bool,
    pub grid: Option<Grid>,
    pub pointer: Pointer,
    pub blink: Blink,
}

/// Side effects that must run without the lock held.
pub enum Effect {
    Clipboard(String),
    Ended(String),
    /// Persist the lens config (`key=value` text).
    SaveLens(String),
}

impl Effect {
    pub fn run(self) {
        match self {
            Effect::Clipboard(t) => jvm::set_clipboard(&t),
            Effect::Ended(m) => jvm::session_ended(&m),
            Effect::SaveLens(kv) => jvm::lens_config_changed(&kv),
        }
    }
}

static APP: LazyLock<Mutex<App>> = LazyLock::new(|| {
    Mutex::new(App {
        term: Terminal::new(80, 24),
        vr: Vr {
            enabled: false,
            lens: LensConfig::default(),
            dpi: (0.0, 0.0),
            surface: (0, 0),
            generation: 0,
            calib: None,
        },
        session: None,
        generation: 0,
        params: None,
        known_hosts: None,
        pending_start: false,
        ended: false,
        grid: None,
        pointer: Pointer {
            x: 0.0,
            y: 0.0,
            visible: false,
            buttons: 0,
            held: None,
            cell: None,
            wheel_acc: 0.0,
        },
        blink: Blink {
            on: true,
            next: None,
            active: false,
        },
    })
});

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

pub fn lock() -> MutexGuard<'static, App> {
    APP.lock().unwrap_or_else(|p| p.into_inner())
}

fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| vrterm_ssh::new_runtime().expect("tokio runtime"))
}

impl App {
    /// Starts a new connection (replacing any current one) with a fresh terminal.
    pub fn connect(&mut self, params: ConnectParams) {
        self.session = None;
        self.generation += 1;
        let (cols, rows) = self.grid.map_or((80, 24), |g| (g.cols, g.rows));
        self.term = Terminal::new(cols, rows);
        if let Some(g) = self.grid {
            self.term
                .set_cell_pixel_size(g.cell.0 as u16, g.cell.1 as u16);
        }
        self.params = Some(params);
        self.ended = false;
        self.pending_start = true;
        self.maybe_start();
    }

    /// Drops the session without telling Kotlin (activity is going away).
    pub fn disconnect(&mut self) {
        self.session = None;
        self.params = None;
        self.pending_start = false;
        self.generation += 1;
    }

    pub fn is_ended(&self) -> bool {
        self.ended
    }

    /// Reconnect now (hotkey R, or Enter after the session ended).
    pub fn reconnect(&mut self) {
        if self.params.is_none() {
            return;
        }
        self.session = None;
        self.generation += 1;
        self.reset_modes();
        self.pending_start = true;
        self.ended = false;
        self.maybe_start();
    }

    fn maybe_start(&mut self) {
        if !self.pending_start || self.grid.is_none() || self.params.is_none() {
            return;
        }
        self.pending_start = false;
        if let Err(e) = self.start_session() {
            self.notice(31, &e);
            self.ended_notice();
        }
    }

    fn term_size(&self) -> TermSize {
        let (cols, rows) = (self.term.cols() as u32, self.term.rows() as u32);
        let (cw, ch) = self.grid.map_or((0, 0), |g| g.cell);
        TermSize {
            cols,
            rows,
            pixel_width: cols * cw,
            pixel_height: rows * ch,
        }
    }

    fn start_session(&mut self) -> Result<(), String> {
        let p = self.params.as_ref().ok_or("no connection parameters")?;
        let known = match std::fs::read(&p.known_hosts_path) {
            Ok(bytes) => KnownHosts::from_bytes(&bytes).map_err(|e| {
                format!(
                    "{} is corrupt ({e}); clear known hosts on the connection screen",
                    p.known_hosts_path.display()
                )
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => KnownHosts::new(),
            Err(e) => return Err(format!("reading known hosts: {e}")),
        };
        let known = known.shared();
        self.known_hosts = Some(known.clone());
        let profile = Profile::new("phone", p.host.clone(), p.port, p.user.clone())
            .with_startup_command(p.startup_command.clone());
        self.generation += 1;
        let generation = self.generation;
        log::info!(
            "connecting to {}@{}:{} ({}x{})",
            p.user,
            p.host,
            p.port,
            self.term.cols(),
            self.term.rows()
        );
        let session = Session::connect(
            runtime().handle(),
            profile,
            p.key.clone(),
            known,
            Arc::new(jvm::host_key_prompt),
            self.term_size(),
            move |ev| on_session_event(generation, ev),
        );
        self.session = Some(session);
        Ok(())
    }

    /// Called by the render thread whenever the layout changes.
    pub fn set_grid(&mut self, grid: Grid) {
        let first = self.grid.is_none();
        self.grid = Some(grid);
        self.term
            .set_cell_pixel_size(grid.cell.0 as u16, grid.cell.1 as u16);
        if (grid.cols, grid.rows) != (self.term.cols(), self.term.rows()) {
            self.term.resize(grid.cols, grid.rows);
            let size = self.term_size();
            if let Some(s) = &self.session {
                s.resize(size);
            }
        }
        let (lw, lh) = (grid.logical.0 as f32, grid.logical.1 as f32);
        if first {
            self.pointer.x = lw / 2.0;
            self.pointer.y = lh / 2.0;
        }
        self.pointer.x = self.pointer.x.clamp(0.0, lw - 1.0);
        self.pointer.y = self.pointer.y.clamp(0.0, lh - 1.0);
        self.maybe_start();
    }

    /// Starts the calibration screen (VR forced on).
    pub fn start_calibration(&mut self, standalone: bool) {
        if self.vr.calib.is_some() {
            return;
        }
        let (w, h) = self.vr.surface;
        let mut auto = self.vr.lens.clone();
        auto.screen_width_mm = 0.0;
        auto.screen_height_mm = 0.0;
        let s = auto.screen(w.max(1), h.max(1), self.vr.dpi.0, self.vr.dpi.1);
        let (cols, rows) = (self.term.cols(), self.term.rows());
        self.vr.calib = Some(CalibSession {
            cal: Calibration::new(self.vr.lens.clone(), (s.width_mm, s.height_mm)),
            term: Terminal::new(cols, rows),
            standalone,
            was_vr: self.vr.enabled,
        });
        self.refresh_legend();
        self.vr.generation += 1;
        log::info!("calibration started (standalone {standalone})");
    }

    /// Redraws the legend at the current grid size.
    pub fn refresh_legend(&mut self) {
        let (cols, rows) = (self.term.cols(), self.term.rows());
        if let Some(c) = &mut self.vr.calib {
            if (c.term.cols(), c.term.rows()) != (cols, rows) {
                c.term.resize(cols, rows);
            }
            c.term.advance(&c.cal.legend(cols, rows));
        }
    }

    /// A calibration key. Returns effects to run after unlocking.
    pub fn calibration_key(&mut self, key: CalibKey, coarse: bool, effects: &mut Vec<Effect>) {
        let Some(c) = &mut self.vr.calib else { return };
        match c.cal.key(key, coarse) {
            CalibOutcome::Nothing => {}
            CalibOutcome::Redraw => self.refresh_legend(),
            CalibOutcome::Changed => {
                self.vr.lens = c.cal.config.clone();
                self.vr.generation += 1;
            }
            CalibOutcome::Save => {
                self.vr.lens = c.cal.config.clone();
                effects.push(Effect::SaveLens(self.vr.lens.to_kv()));
                log::info!("calibration saved:\n{}", self.vr.lens.to_kv());
                self.end_calibration(effects);
            }
            CalibOutcome::Cancel => {
                self.vr.lens = c.cal.original().clone();
                log::info!("calibration cancelled");
                self.end_calibration(effects);
            }
        }
    }

    /// Hotkey C while calibrating: same as Esc.
    pub fn cancel_calibration(&mut self, effects: &mut Vec<Effect>) {
        self.calibration_key(CalibKey::Cancel, false, effects);
    }

    fn end_calibration(&mut self, effects: &mut Vec<Effect>) {
        if let Some(c) = self.vr.calib.take() {
            self.vr.enabled = c.was_vr;
            self.vr.generation += 1;
            if c.standalone {
                effects.push(Effect::Ended(String::new()));
            }
        }
    }

    /// Bytes for the remote PTY (dropped while not connected).
    pub fn send(&self, bytes: Vec<u8>) {
        if let Some(s) = &self.session {
            s.send(bytes);
        }
    }

    /// Typing: cursor shown solid, blink restarts after a full period.
    pub fn reset_blink(&mut self) {
        self.blink.on = true;
        self.blink.next = self.blink.active.then(|| Instant::now() + BLINK);
    }

    /// Pointer cell `(row, col)` for the renderer, if shown.
    pub fn pointer_cell(&self) -> Option<(usize, usize)> {
        let g = self.grid?;
        if !self.pointer.visible {
            return None;
        }
        let (c, r) = g.cell_at(self.pointer.x, self.pointer.y);
        Some((r as usize, c as usize))
    }

    /// A local status line, written into the terminal like remote output.
    fn notice(&mut self, color: u8, text: &str) {
        if self.term.sync_deadline().is_some() {
            self.term.flush_sync();
        }
        let msg = format!("\x1b[0;1;{color}m[vrterm]\x1b[0;{color}m {text}\x1b[0m\r\n");
        self.term.advance(msg.as_bytes());
        // Never answer queries that our own notices could trigger.
        let _ = self.term.take_pty_writes();
    }

    fn ended_notice(&mut self) {
        self.ended = true;
        self.notice(
            33,
            "Press Enter (or Ctrl+Alt+Shift+R) to reconnect, Esc (or Ctrl+Alt+Shift+Q) to return.",
        );
    }

    /// Leave the alternate screen and turn off modes a dead remote application left on, so
    /// local notices are readable and the wheel/keys behave.
    fn reset_modes(&mut self) {
        if self.term.sync_deadline().is_some() {
            self.term.flush_sync();
        }
        self.term.advance(
            b"\x1b[?1049l\x1b[?1l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\
              \x1b[?25h\x1b[0m\x1b7\x1b[r\x1b8\r\n",
        );
        let _ = self.term.take_pty_writes();
    }

    fn save_known_hosts(&self) {
        let (Some(p), Some(kh)) = (&self.params, &self.known_hosts) else {
            return;
        };
        let bytes = kh.lock().unwrap_or_else(|e| e.into_inner()).to_bytes();
        let tmp = p.known_hosts_path.with_extension("tmp");
        let r = std::fs::write(&tmp, &bytes)
            .and_then(|()| std::fs::rename(&tmp, &p.known_hosts_path));
        match r {
            Ok(()) => log::info!("known hosts saved"),
            Err(e) => log::error!("saving known hosts: {e}"),
        }
    }

    fn handle_event(&mut self, ev: SessionEvent, effects: &mut Vec<Effect>) {
        match ev {
            SessionEvent::Data(d) => {
                self.term.advance(&d);
                let reply = self.term.take_pty_writes();
                if !reply.is_empty() {
                    self.send(reply);
                }
                let osc52 = self.params.as_ref().is_some_and(|p| p.osc52);
                for ev in self.term.take_events() {
                    if let vrterm_core::TermEvent::ClipboardSet { text, .. } = ev {
                        if osc52 {
                            effects.push(Effect::Clipboard(text));
                        } else {
                            log::info!("OSC 52 clipboard write ignored (disabled)");
                        }
                    }
                }
            }
            SessionEvent::Status(s) => self.handle_status(s, effects),
            SessionEvent::KnownHostsChanged => self.save_known_hosts(),
            SessionEvent::Banner(b) => {
                for line in b.lines() {
                    self.notice(36, line);
                }
            }
        }
    }

    fn handle_status(&mut self, s: Status, effects: &mut Vec<Effect>) {
        log::info!("ssh status: {s:?}");
        match s {
            Status::Connecting { endpoint, attempt } => {
                let p = self.params.as_ref();
                let user = p.map_or("", |p| p.user.as_str()).to_string();
                if attempt == 0 {
                    self.notice(36, &format!("Connecting to {user}@{endpoint} …"));
                } else {
                    self.notice(
                        33,
                        &format!("Reconnecting to {user}@{endpoint} (attempt {attempt}) …"),
                    );
                }
            }
            Status::Connected { endpoint } => {
                self.notice(32, &format!("Connected to {endpoint}."));
            }
            Status::Reconnecting {
                attempt,
                delay,
                reason,
            } => {
                self.reset_modes();
                self.notice(
                    33,
                    &format!(
                        "{reason}. Reconnecting in {:.1} s (attempt {attempt}) …",
                        delay.as_secs_f32()
                    ),
                );
            }
            Status::Disconnected(reason) => {
                self.session = None;
                match reason {
                    DisconnectReason::UserRequested => {}
                    DisconnectReason::RemoteExited { exit_status } => {
                        self.reset_modes();
                        self.notice(
                            36,
                            &format!("Remote session ended (exit status {exit_status})."),
                        );
                        self.ended_notice();
                    }
                    DisconnectReason::Error(e @ SshError::HostKeyMismatch { .. }) => {
                        self.params = None;
                        effects.push(Effect::Ended(e.to_string()));
                    }
                    DisconnectReason::Error(e) => {
                        self.reset_modes();
                        self.notice(31, &e.to_string());
                        if let SshError::AuthFailed { .. } = e {
                            self.notice(
                                33,
                                "Add this phone's public key (connection screen) to ~/.ssh/authorized_keys on the host.",
                            );
                        }
                        self.ended_notice();
                    }
                    DisconnectReason::GaveUp { last_error } => {
                        self.reset_modes();
                        self.notice(31, &format!("Gave up reconnecting: {last_error}"));
                        self.ended_notice();
                    }
                }
            }
        }
    }
}

/// SSH runtime thread: an event from session number `generation`.
fn on_session_event(generation: u64, ev: SessionEvent) {
    let mut effects = Vec::new();
    {
        let mut app = lock();
        if app.generation != generation {
            return;
        }
        app.handle_event(ev, &mut effects);
    }
    render::wake();
    for e in effects {
        e.run();
    }
}

/// Hotkey Q / Esc after the session ended: drop the session and leave `VrActivity`.
pub fn quit() {
    lock().disconnect();
    jvm::session_ended("");
}
