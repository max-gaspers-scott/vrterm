//! `--headless`: render offscreen and write a PNG.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use vrterm_core::Terminal;
use vrterm_render::{CompositeSettings, Renderer, RendererConfig, RgbaImage};
use vrterm_ssh::{SessionEvent, Status, TermSize};
use vrterm_text::{FontSet, GlyphCache, GlyphCacheConfig};

use crate::{Options, Source, demo, ssh};

pub fn run(o: &Options) -> Result<(), String> {
    if o.vr {
        return run_vr(o);
    }
    let out = o.out.clone().ok_or("--headless needs --out FILE.png")?;
    let mut term = Terminal::new(o.cols, o.rows);
    let mut cache = GlyphCache::new(
        FontSet::jetbrains_mono(),
        GlyphCacheConfig::new(o.cell_height),
    );
    let m = *cache.metrics();
    term.set_cell_pixel_size(m.cell_width as u16, m.cell_height as u16);
    match &o.source {
        Source::Demo(name) => {
            let bytes = demo::screen(name, o.cols, o.rows).ok_or_else(|| {
                format!("unknown demo screen {name:?}; one of {:?}", demo::SCREENS)
            })?;
            term.advance(&bytes);
        }
        Source::Replay(p) => {
            let bytes = std::fs::read(p).map_err(|e| format!("reading {}: {e}", p.display()))?;
            term.advance(&bytes);
        }
        Source::Ssh { .. } => run_ssh(o, &mut term)?,
    }
    if term.sync_deadline().is_some() {
        term.flush_sync();
    }

    let mut r = Renderer::new(RendererConfig::default()).map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    let stats = r
        .update_terminal(term.frame(), &mut cache)
        .map_err(|e| e.to_string())?;
    let (tw, th) = r.terminal_size_px();
    let w = o.width.unwrap_or((tw as f32 * o.scale).ceil() as u32);
    let h = o.height.unwrap_or((th as f32 * o.scale).ceil() as u32);
    let offset = o.offset.unwrap_or([
        ((w as f32 - tw as f32 * o.scale) / 2.0).round(),
        ((h as f32 - th as f32 * o.scale) / 2.0).round(),
    ]);
    r.set_composite_settings(CompositeSettings {
        mode: o.mode,
        filter: o.filter,
        scale: o.scale,
        offset,
        ..Default::default()
    });
    let (img, fstats) = r
        .render_offscreen((w, h), o.rotation)
        .map_err(|e| e.to_string())?;
    let cpu = t0.elapsed();
    write_png(&out, &img)?;
    println!(
        "{}: {}x{} cells, cell {}x{}, texture {tw}x{th}, output {}x{} ({:?}); {} rows, {} quads, atlas {} B; device {}; wall {:.1} ms{}",
        out.display(),
        term.cols(),
        term.rows(),
        m.cell_width,
        m.cell_height,
        img.width,
        img.height,
        o.rotation,
        stats.rows,
        fstats.terminal_quads,
        stats.atlas_upload_bytes,
        r.device_name(),
        cpu.as_secs_f64() * 1e3,
        r.gpu_timings()
            .map(|t| format!(
                "; GPU terminal {:.2} ms composite {:.2} ms",
                t.terminal_ms, t.composite_ms
            ))
            .unwrap_or_default()
    );
    Ok(())
}

/// `--headless --vr`: side-by-side lens composite of the demo / replay / ssh screen (or the
/// calibration screen with `--calib`) at the phone's resolution.
fn run_vr(o: &Options) -> Result<(), String> {
    use vrterm_lens::calib::Calibration;
    use vrterm_render::vr::{VrLayout, apply_vr};

    let out = o.out.clone().ok_or("--headless needs --out FILE.png")?;
    let cfg = crate::vr::lens_config(o)?;
    let logical = (o.width.unwrap_or(1612), o.height.unwrap_or(720));
    let mut cache = GlyphCache::new(
        FontSet::jetbrains_mono(),
        GlyphCacheConfig::new(o.cell_height),
    );
    let layout = VrLayout::compute(&cfg, logical, o.dpi, &cache);
    cache.reconfigure(GlyphCacheConfig {
        cell_height: layout.cell.1,
        ..*cache.config()
    });
    let m = *cache.metrics();
    assert_eq!((m.cell_width, m.cell_height), layout.cell);
    let mut term = Terminal::new(layout.cols, layout.rows);
    term.set_cell_pixel_size(m.cell_width as u16, m.cell_height as u16);
    if o.calib {
        let s = layout.screen;
        term.advance(&Calibration::new(cfg.clone(), (s.width_mm, s.height_mm)).legend(layout.cols, layout.rows));
    } else {
        match &o.source {
            Source::Demo(name) => {
                let bytes = demo::screen(name, layout.cols, layout.rows).ok_or_else(|| {
                    format!("unknown demo screen {name:?}; one of {:?}", demo::SCREENS)
                })?;
                term.advance(&bytes);
            }
            Source::Replay(p) => {
                let bytes =
                    std::fs::read(p).map_err(|e| format!("reading {}: {e}", p.display()))?;
                term.advance(&bytes);
            }
            Source::Ssh { .. } => {
                let mut o2 = o.clone();
                o2.cols = layout.cols;
                o2.rows = layout.rows;
                run_ssh(&o2, &mut term)?;
            }
        }
    }
    if term.sync_deadline().is_some() {
        term.flush_sync();
    }
    let mut r = Renderer::new(RendererConfig::default()).map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    r.update_terminal(term.frame(), &mut cache)
        .map_err(|e| e.to_string())?;
    assert_eq!(r.terminal_size_px(), layout.texture_size());
    let geometry = layout.geometry(&cfg);
    let dense = o.mode == vrterm_render::CompositeMode::UvMap;
    apply_vr(&mut r, &geometry, o.calib, dense);
    let (img, _) = r
        .render_offscreen(logical, o.rotation)
        .map_err(|e| e.to_string())?;
    // A second frame without changes: composite-only timing.
    let (_, _) = r
        .render_offscreen(logical, o.rotation)
        .map_err(|e| e.to_string())?;
    let wall = t0.elapsed();
    write_png(&out, &img)?;
    let s = layout.screen;
    println!(
        "{}: VR {} ({}), screen {}x{} px = {:.1}x{:.1} mm, monitor {:.0} deg at {:.1} m, grid {}x{}, cell {}x{}, texture {}x{}, texels/px at center {:.2}, filter {:?}{}; device {}; wall {:.1} ms{}",
        out.display(),
        cfg.preset,
        if dense { "dense UV map" } else { "mesh" },
        s.width_px,
        s.height_px,
        s.width_mm,
        s.height_mm,
        cfg.monitor.width_deg,
        cfg.monitor.distance_m,
        layout.cols,
        layout.rows,
        layout.cell.0,
        layout.cell.1,
        geometry.texture.0,
        geometry.texture.1,
        geometry.texels_per_pixel_at_center(vrterm_lens::Eye::Left),
        cfg.filter,
        if o.calib { ", calibration" } else { "" },
        r.device_name(),
        wall.as_secs_f64() * 1e3,
        r.gpu_timings()
            .map(|t| format!(
                "; GPU terminal {:.2} ms composite {:.2} ms",
                t.terminal_ms, t.composite_ms
            ))
            .unwrap_or_default()
    );
    Ok(())
}

fn run_ssh(o: &Options, term: &mut Terminal) -> Result<(), String> {
    let (tx, rx) = mpsc::channel::<SessionEvent>();
    let tx = std::sync::Mutex::new(tx);
    let s = ssh::connect(
        &o.source,
        TermSize::new(o.cols as u32, o.rows as u32),
        move |ev| {
            let _ = tx.lock().unwrap().send(ev);
        },
    )?;
    let mut connected = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    // Wait for the shell, then type and collect output for --wait seconds.
    let mut stop_at: Option<Instant> = None;
    loop {
        let now = Instant::now();
        let limit = stop_at.unwrap_or(deadline);
        if now >= limit {
            if !connected {
                return Err("timed out connecting".into());
            }
            break;
        }
        match rx.recv_timeout(limit - now) {
            Ok(SessionEvent::Data(d)) => {
                term.advance(&d);
                let reply = term.take_pty_writes();
                if !reply.is_empty() {
                    s.session.send(reply);
                }
            }
            Ok(SessionEvent::Status(st)) => {
                eprintln!("ssh: {st:?}");
                match st {
                    Status::Connected { .. } if !connected => {
                        connected = true;
                        // Give the shell a moment to print its prompt before typing.
                        std::thread::sleep(Duration::from_millis(300));
                        if let Some(t) = &o.type_text {
                            s.session.send(t.as_bytes().to_vec());
                        }
                        stop_at = Some(Instant::now() + Duration::from_secs_f32(o.wait_secs));
                    }
                    Status::Disconnected(r) => {
                        if !connected {
                            return Err(format!("disconnected: {r:?}"));
                        }
                        break;
                    }
                    _ => {}
                }
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    s.session.disconnect();
    Ok(())
}

pub fn write_png(path: &Path, img: &RgbaImage) -> Result<(), String> {
    let f = File::create(path).map_err(|e| format!("creating {}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(BufWriter::new(f), img.width, img.height);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let rgb: Vec<u8> = img
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    enc.write_header()
        .and_then(|mut w| w.write_image_data(&rgb))
        .map_err(|e| format!("writing {}: {e}", path.display()))
}
