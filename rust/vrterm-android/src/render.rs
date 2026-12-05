//! Render thread: owns the `vrterm-render` [`Renderer`], the glyph cache and the current
//! window. Renders on demand: it sleeps until woken by a command (terminal data, input,
//! surface/lifecycle change, settings) or until the next cursor-blink / sync-update
//! deadline, and presents only when something visible changed. Hotkey G switches to
//! continuous rendering with per-second fps + GPU time logging (frame pacing check).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use ash::vk;
use vrterm_render::vr::{VrLayout, apply_vr};
use vrterm_render::{
    CompositeMode, CompositeSettings, CursorDisplay, Filter, Renderer, RendererConfig,
};
use vrterm_text::{FontSet, GlyphCache, GlyphCacheConfig};

use crate::app::{self, BLINK};
use crate::keymap::Grid;
use crate::native_window::NativeWindow;

/// Default cell height in physical pixels for the flat phone view.
pub const DEFAULT_CELL_HEIGHT: u32 = 16;
const MIN_CELL_HEIGHT: u32 = 6;
const MAX_CELL_HEIGHT: u32 = 64;

pub enum Cmd {
    /// New (or same) window, possibly resized: (re)create the swapchain.
    SurfaceChanged(NativeWindow),
    /// Drop swapchain + window, then ack.
    SurfaceDestroyed(SyncSender<()>),
    Resume,
    Pause,
    RefreshRate {
        requested_hz: f32,
        current_hz: f32,
    },
    /// Terminal content, cursor or pointer may have changed.
    Wake,
    SetCellHeight(u32),
    /// Hotkey: change the cell height by this many pixels (persisted via Kotlin).
    AdjustCellHeight(i32),
    /// Hotkey G: continuous rendering + stats log on/off.
    ToggleStats,
    /// Debug intent extra: stats mode on/off.
    SetStats(bool),
}

static TX: OnceLock<Sender<Cmd>> = OnceLock::new();
/// A `Wake` is queued and not yet processed (coalesces wakes from busy SSH output).
static WAKE_PENDING: AtomicBool = AtomicBool::new(false);

pub fn start() {
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("vrterm-render".into())
            .spawn(move || RenderThread::new().run(rx))
            .expect("spawn render thread");
        tx
    });
}

pub fn send(cmd: Cmd) {
    match TX.get() {
        Some(tx) => {
            if tx.send(cmd).is_err() {
                log::error!("render thread is gone");
            }
        }
        None => log::error!("nativeInit was not called"),
    }
}

/// Ask the render thread to look at the terminal again (cheap, coalesced).
pub fn wake() {
    if !WAKE_PENDING.swap(true, Ordering::AcqRel) {
        send(Cmd::Wake);
    }
}

pub fn surface_destroyed_blocking() {
    let (ack_tx, ack_rx) = mpsc::sync_channel(1);
    send(Cmd::SurfaceDestroyed(ack_tx));
    if ack_rx.recv_timeout(Duration::from_secs(3)).is_err() {
        log::error!("render thread did not release the surface within 3 s");
    }
}

struct RenderThread {
    renderer: Option<Renderer>,
    cache: GlyphCache,
    window: Option<NativeWindow>,
    /// A surface/swapchain for `window` is attached to the renderer.
    attached: bool,
    resumed: bool,
    /// Terminal may have changed: rebuild dirty rows, present if anything changed.
    check: bool,
    /// Present even if the terminal did not change (surface/composite change).
    force: bool,
    /// Continuous rendering + stats (hotkey G).
    stats_mode: bool,
    requested_hz: f32,
    current_hz: f32,
    frames: u64,
    stats: Stats,
    /// Cell height for flat mode (VR uses the lens config's).
    flat_cell_height: u32,
    /// `app.vr.generation` of the current layout.
    vr_generation: u64,
    /// The current layout is VR / the calibration screen.
    vr_on: bool,
    calibrating: bool,
}

impl RenderThread {
    fn new() -> Self {
        Self {
            renderer: None,
            cache: GlyphCache::new(
                FontSet::jetbrains_mono(),
                GlyphCacheConfig::new(DEFAULT_CELL_HEIGHT),
            ),
            window: None,
            attached: false,
            resumed: false,
            check: true,
            force: true,
            stats_mode: false,
            requested_hz: 0.0,
            current_hz: 0.0,
            frames: 0,
            stats: Stats::new(),
            flat_cell_height: DEFAULT_CELL_HEIGHT,
            vr_generation: u64::MAX,
            vr_on: false,
            calibrating: false,
        }
    }

    fn active(&self) -> bool {
        self.resumed && self.attached
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        log::info!("render thread started");
        loop {
            let busy = self.active() && (self.check || self.force || self.stats_mode);
            let cmd = if busy {
                match rx.try_recv() {
                    Ok(c) => Some(c),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => break,
                }
            } else if let Some(deadline) = self.active().then(next_deadline).flatten() {
                let timeout = deadline.saturating_duration_since(Instant::now());
                match rx.recv_timeout(timeout) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => break,
                }
            };
            if let Some(c) = cmd {
                self.handle(c);
                while let Ok(c) = rx.try_recv() {
                    self.handle(c);
                }
            }
            if self.resumed && self.window.is_some() && !self.attached {
                self.attach();
            }
            if self.active() {
                let generation = app::lock().vr.generation;
                if generation != self.vr_generation {
                    self.relayout();
                }
                self.tick();
                if self.check || self.force || self.stats_mode {
                    self.draw();
                }
            }
        }
        self.detach();
        log::info!("render thread exiting");
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::SurfaceChanged(w) => {
                let same = self.window.as_ref().is_some_and(|cur| cur.ptr() == w.ptr());
                if same && self.attached {
                    // `w` is an extra reference, released when dropped here.
                    let size = w.size();
                    if let Some(r) = &mut self.renderer {
                        match r.resize_surface(size) {
                            Ok(_) => self.relayout(),
                            Err(e) => {
                                log::error!("resize_surface: {e}");
                                self.detach();
                            }
                        }
                    }
                } else if !same {
                    self.detach();
                    self.window = Some(w);
                }
                self.force = true;
                self.stats.reset_pacing();
            }
            Cmd::SurfaceDestroyed(ack) => {
                self.detach();
                self.window = None;
                let _ = ack.send(());
            }
            Cmd::Resume => {
                log::info!("resume");
                self.resumed = true;
                self.force = true;
                self.check = true;
                self.stats.reset_pacing();
            }
            Cmd::Pause => {
                log::info!("pause (frames presented so far: {})", self.frames);
                self.resumed = false;
            }
            Cmd::RefreshRate {
                requested_hz,
                current_hz,
            } => {
                self.requested_hz = requested_hz;
                self.current_hz = current_hz;
                let hz = if current_hz > 0.0 {
                    current_hz
                } else {
                    requested_hz
                };
                if hz > 0.0 {
                    self.stats.late_threshold_ms = 1500.0 / hz as f64;
                }
            }
            Cmd::Wake => {
                WAKE_PENDING.store(false, Ordering::Release);
                self.check = true;
            }
            Cmd::SetCellHeight(h) => self.set_cell_height(h, false),
            Cmd::AdjustCellHeight(d) if self.vr_on => {
                // VR: character size on the fixed-size monitor (= columns/rows).
                let h = (self.cache.config().cell_height as i32 + d).clamp(6, 64) as u32;
                let kv = {
                    let mut app = app::lock();
                    app.vr.lens.cell_height = h;
                    app.vr.generation += 1;
                    if let Some(c) = &mut app.vr.calib {
                        c.cal.config.cell_height = h;
                    }
                    app.vr.lens.to_kv()
                };
                log::info!("VR cell height {h}");
                crate::jvm::lens_config_changed(&kv);
            }
            Cmd::AdjustCellHeight(d) => {
                let h = self.flat_cell_height as i32 + d;
                self.set_cell_height(h.max(0) as u32, true);
            }
            Cmd::SetStats(on) => {
                self.stats_mode = on;
                self.stats.reset_pacing();
                log::info!("stats mode {}", if on { "on" } else { "off" });
            }
            Cmd::ToggleStats => {
                self.stats_mode = !self.stats_mode;
                self.stats.reset_pacing();
                log::info!(
                    "stats mode {} (continuous rendering {})",
                    if self.stats_mode { "on" } else { "off" },
                    if self.stats_mode { "on" } else { "off" }
                );
            }
        }
    }

    fn set_cell_height(&mut self, h: u32, persist: bool) {
        let h = h.clamp(MIN_CELL_HEIGHT, MAX_CELL_HEIGHT);
        self.flat_cell_height = h;
        if !self.vr_on && h != self.cache.config().cell_height {
            let cfg = GlyphCacheConfig {
                cell_height: h,
                ..*self.cache.config()
            };
            self.cache.reconfigure(cfg);
            let m = self.cache.metrics();
            log::info!("cell size {}x{}", m.cell_width, m.cell_height);
            self.relayout();
        }
        if persist {
            crate::jvm::cell_height_changed(h);
        }
    }

    fn attach(&mut self) {
        let Some(w) = self.window.as_ref() else {
            return;
        };
        if self.renderer.is_none() {
            let config = RendererConfig {
                instance_extensions: vec![
                    ash::khr::surface::NAME.to_owned(),
                    ash::khr::android_surface::NAME.to_owned(),
                ],
                ..Default::default()
            };
            match Renderer::new(config) {
                Ok(r) => {
                    log::info!("renderer: {}", r.device_name());
                    self.renderer = Some(r);
                }
                Err(e) => {
                    log::error!("renderer init failed: {e}; retrying in 1 s");
                    std::thread::sleep(Duration::from_secs(1));
                    return;
                }
            }
        }
        let r = self.renderer.as_mut().unwrap();
        let ptr = w.ptr();
        let size = w.size();
        let result = r.attach_surface(
            move |entry, instance| {
                let f = ash::khr::android_surface::Instance::new(entry, instance);
                let info = vk::AndroidSurfaceCreateInfoKHR::default().window(ptr.cast());
                // SAFETY: `ptr` is a live ANativeWindow (we hold a reference in `window`).
                unsafe { f.create_android_surface(&info, None) }
            },
            size,
        );
        match result {
            Ok(logical) => {
                log::info!(
                    "surface attached: window {}x{}, logical {}x{}, prerotation {:?}",
                    size.0,
                    size.1,
                    logical.0,
                    logical.1,
                    r.rotation()
                );
                self.attached = true;
                self.relayout();
            }
            Err(e) => {
                log::error!("attach_surface: {e}; retrying in 250 ms");
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }

    fn detach(&mut self) {
        if let Some(r) = &mut self.renderer {
            r.detach_surface();
        }
        self.attached = false;
    }

    fn set_cache_height(&mut self, h: u32) {
        if self.cache.config().cell_height != h {
            let cfg = GlyphCacheConfig {
                cell_height: h,
                ..*self.cache.config()
            };
            self.cache.reconfigure(cfg);
        }
    }

    /// Flat: fits the grid to the logical extent at the flat cell size, centered. VR: sizes
    /// the grid from the lens model and installs the distortion mesh. Then tells the
    /// terminal / session (resize).
    fn relayout(&mut self) {
        let Some(logical) = self.renderer.as_ref().and_then(|r| r.logical_extent()) else {
            return;
        };
        let (vr, lens, dpi, calibrating, generation) = {
            let mut app = app::lock();
            app.vr.surface = logical;
            (
                app.vr.active(),
                app.vr.lens.clone(),
                app.vr.dpi,
                app.vr.calib.is_some(),
                app.vr.generation,
            )
        };
        self.vr_generation = generation;
        let grid = if vr {
            let layout = VrLayout::compute(&lens, logical, dpi, &self.cache);
            self.set_cache_height(layout.cell.1);
            let geometry = layout.geometry(&lens);
            let r = self.renderer.as_mut().unwrap();
            apply_vr(r, &geometry, calibrating, false);
            let s = layout.screen;
            log::info!(
                "VR layout: {} (filter {:?}, lod bias {:+.2}), screen {}x{} px = {:.1}x{:.1} mm (dpi {:.1}x{:.1}), monitor {:.0} deg / {:.2} m / curvature {:.2}, grid {}x{}, cell {}x{}, texture {}x{}, {:.2} texels/px at center{}",
                lens.preset,
                lens.filter,
                lens.lod_bias,
                s.width_px,
                s.height_px,
                s.width_mm,
                s.height_mm,
                dpi.0,
                dpi.1,
                lens.monitor.width_deg,
                lens.monitor.distance_m,
                lens.monitor.curvature,
                layout.cols,
                layout.rows,
                layout.cell.0,
                layout.cell.1,
                geometry.texture.0,
                geometry.texture.1,
                geometry.texels_per_pixel_at_center(vrterm_lens::Eye::Left),
                if calibrating { " [calibration]" } else { "" }
            );
            Grid::vr(layout.cols, layout.rows, layout.cell)
        } else {
            self.set_cache_height(self.flat_cell_height);
            let m = *self.cache.metrics();
            let grid = Grid::fit(logical, (m.cell_width, m.cell_height));
            let r = self.renderer.as_mut().unwrap();
            r.set_distortion_mesh(None);
            r.set_composite_settings(CompositeSettings {
                mode: CompositeMode::Direct,
                filter: Filter::Nearest,
                scale: 1.0,
                offset: [grid.offset.0 as f32, grid.offset.1 as f32],
                ..Default::default()
            });
            log::info!(
                "flat layout: {}x{} px, cell {}x{}, grid {}x{}, offset {:?}",
                logical.0,
                logical.1,
                m.cell_width,
                m.cell_height,
                grid.cols,
                grid.rows,
                grid.offset
            );
            grid
        };
        if vr != self.vr_on || calibrating != self.calibrating {
            // Different terminal source or texture use: redraw everything.
            self.renderer.as_mut().unwrap().invalidate_terminal();
        }
        self.vr_on = vr;
        self.calibrating = calibrating;
        {
            let mut app = app::lock();
            app.set_grid(grid);
            if calibrating {
                app.refresh_legend();
            }
        }
        self.check = true;
        self.force = true;
        self.stats.reset_pacing();
    }

    /// Fires due timers: sync-update deadline and cursor blink.
    fn tick(&mut self) {
        let now = Instant::now();
        let mut app = app::lock();
        if app.term.sync_deadline().is_some_and(|d| d <= now) {
            app.term.flush_sync();
            self.check = true;
        }
        if let Some(t) = app.blink.next
            && t <= now
        {
            app.blink.on = !app.blink.on;
            app.blink.next = Some(now + BLINK);
            self.check = true;
        }
    }

    fn draw(&mut self) {
        let check = std::mem::take(&mut self.check);
        let force = std::mem::take(&mut self.force);
        let Some(r) = self.renderer.as_mut() else {
            return;
        };
        let t0 = Instant::now();
        let updated = if check || force {
            let mut guard = app::lock();
            let app = &mut *guard;
            r.set_cursor_display(CursorDisplay {
                blink_on: app.blink.on,
                focused: true,
            });
            let calibrating = app.vr.calib.is_some();
            if calibrating != self.calibrating {
                // Terminal source switched before the relayout ran: redraw everything.
                r.invalidate_terminal();
                self.calibrating = calibrating;
            }
            r.set_pointer_cell(if calibrating {
                None
            } else {
                app.pointer_cell()
            });
            let frame = match &mut app.vr.calib {
                Some(c) => c.term.frame(),
                None => app.term.frame(),
            };
            let blinking = frame.cursor.blinking && frame.cursor.visible;
            let result = r.update_terminal(frame, &mut self.cache);
            app.blink.active = blinking;
            if !blinking {
                app.blink.on = true;
                app.blink.next = None;
            } else if app.blink.next.is_none() {
                app.blink.next = Some(Instant::now() + BLINK);
            }
            match result {
                Ok(s) => !s.is_noop(),
                Err(e) => {
                    drop(guard);
                    log::error!("update_terminal: {e}");
                    self.recover();
                    return;
                }
            }
        } else {
            false
        };
        if !(updated || force || self.stats_mode) {
            return;
        }
        let cpu_ms = t0.elapsed().as_secs_f64() * 1e3;
        match r.present() {
            Ok(fs) => {
                if fs.skipped {
                    if fs.swapchain_recreated {
                        self.relayout();
                    }
                    // Out of date: recreated on the next present.
                    self.force = true;
                    return;
                }
                let gpu = r.gpu_timings();
                let describe = format!(
                    "{:?} {}",
                    r.rotation(),
                    match r.composite_settings().mode {
                        CompositeMode::Mesh => "vr-mesh",
                        CompositeMode::UvMap => "uvmap",
                        CompositeMode::Direct => "flat",
                    }
                );
                self.frames += 1;
                if fs.swapchain_recreated {
                    self.relayout();
                }
                let stats_mode = self.stats_mode;
                let (keys, mice) = crate::input::counts();
                let (req, cur) = (self.requested_hz, self.current_hz);
                let frames = self.frames;
                self.stats.presented(Instant::now(), |s| {
                    let gpu = gpu.map_or("n/a".to_string(), |g| {
                        format!(
                            "{:.3} ms (term {:.3} + wait {:.3} + comp {:.3})",
                            g.total_ms, g.terminal_ms, g.gap_ms, g.composite_ms
                        )
                    });
                    log::info!(
                        "{} fps {:.1} | interval ms min {:.2} avg {:.2} max {:.2} | late {} | \
                         display req {:.1} Hz cur {:.1} Hz | prerotation {} | gpu {} | \
                         last cpu {:.2} ms | frames {} | input keys {} mouse {}",
                        if stats_mode { "[continuous]" } else { "[on-demand]" },
                        s.fps,
                        s.min_ms,
                        s.avg_ms,
                        s.max_ms,
                        s.late,
                        req,
                        cur,
                        describe,
                        gpu,
                        cpu_ms,
                        frames,
                        keys,
                        mice
                    )
                });
            }
            Err(e) => {
                log::error!("present: {e}");
                self.recover();
            }
        }
    }

    /// After a Vulkan error: drop the swapchain/surface; the loop re-attaches.
    fn recover(&mut self) {
        self.detach();
        self.force = true;
        self.check = true;
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Earliest of the cursor-blink and sync-update deadlines.
fn next_deadline() -> Option<Instant> {
    let app = app::lock();
    [app.term.sync_deadline(), app.blink.next]
        .into_iter()
        .flatten()
        .min()
}

pub struct StatsReport {
    pub fps: f64,
    pub min_ms: f64,
    pub avg_ms: f64,
    pub max_ms: f64,
    pub late: u32,
}

/// Present-to-present interval statistics, reported once per second (only while frames
/// are being presented; with on-demand rendering the intervals are idle gaps).
struct Stats {
    window_start: Instant,
    last: Option<Instant>,
    frames: u32,
    min_ms: f64,
    max_ms: f64,
    sum_ms: f64,
    intervals: u32,
    late: u32,
    late_threshold_ms: f64,
}

impl Stats {
    fn new() -> Self {
        Self {
            window_start: Instant::now(),
            last: None,
            frames: 0,
            min_ms: f64::MAX,
            max_ms: 0.0,
            sum_ms: 0.0,
            intervals: 0,
            late: 0,
            late_threshold_ms: f64::MAX,
        }
    }

    /// Forget the previous present time (after pause / swapchain recreation / mode
    /// switch) so the gap does not count as a stutter, and start a new window.
    fn reset_pacing(&mut self) {
        let thr = self.late_threshold_ms;
        *self = Self::new();
        self.late_threshold_ms = thr;
    }

    fn presented(&mut self, now: Instant, report: impl FnOnce(&StatsReport)) {
        if let Some(last) = self.last {
            let ms = (now - last).as_secs_f64() * 1000.0;
            self.min_ms = self.min_ms.min(ms);
            self.max_ms = self.max_ms.max(ms);
            self.sum_ms += ms;
            self.intervals += 1;
            if ms > self.late_threshold_ms {
                self.late += 1;
            }
        }
        self.last = Some(now);
        self.frames += 1;
        let elapsed = now - self.window_start;
        if elapsed >= Duration::from_secs(1) && self.intervals > 0 {
            report(&StatsReport {
                fps: self.frames as f64 / elapsed.as_secs_f64(),
                min_ms: self.min_ms,
                avg_ms: self.sum_ms / self.intervals as f64,
                max_ms: self.max_ms,
                late: self.late,
            });
            self.reset_pacing();
            self.window_start = now;
            self.last = Some(now);
        }
    }
}
