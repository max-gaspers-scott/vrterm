//! Unit tests that need crate internals: the GPU terminal pass must match a CPU
//! rasterization of the very same quads (exact coverage lookup, row clipping, linear-light
//! blending).

use vrterm_core::Terminal;
use vrterm_text::{FontSet, GlyphCache, GlyphCacheConfig};

use crate::layout::Instance;
use crate::{Renderer, RendererConfig};

fn renderer() -> Option<Renderer> {
    match Renderer::new(RendererConfig::default()) {
        Ok(r) => Some(r),
        Err(e) => {
            eprintln!("SKIPPED: no usable Vulkan device ({e})");
            None
        }
    }
}

fn to_linear(c: u8) -> f64 {
    let c = c as f64 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn to_srgb(l: f64) -> u8 {
    let c = if l <= 0.0031308 {
        l * 12.92
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    };
    (c.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// CPU reference of `terminal.vert/frag` + sRGB blending. Keeps a linear float buffer so
/// rounding happens the way an sRGB attachment does it (encode on every write).
fn rasterize(w: u32, h: u32, instances: &[Instance], atlas: &[u8], atlas_w: u32) -> Vec<u8> {
    let mut img = vec![[0u8; 3]; (w * h) as usize];
    for inst in instances {
        let [x0, y0, x1, y1] = inst.rect;
        let [ax, ay, cy0, cy1] = inst.uv_clip;
        let ys = y0.max(cy0).max(0.0) as i32;
        let ye = y1.min(cy1).min(h as f32) as i32;
        let xs = x0.max(0.0) as i32;
        let xe = x1.min(w as f32) as i32;
        let solid = inst.color[3] == 255;
        for y in ys..ye {
            for x in xs..xe {
                let a = if solid {
                    1.0
                } else {
                    let u = (ax + (x as f32 - x0)) as u32;
                    let v = (ay + (y as f32 - y0)) as u32;
                    atlas[(v * atlas_w + u) as usize] as f64 / 255.0
                };
                let px = &mut img[(y as u32 * w + x as u32) as usize];
                for (c, v) in px.iter_mut().enumerate() {
                    let dst = to_linear(*v);
                    let src = to_linear(inst.color[c]);
                    *v = to_srgb(src * a + dst * (1.0 - a));
                }
            }
        }
    }
    img.into_iter()
        .flat_map(|p| [p[0], p[1], p[2], 255])
        .collect()
}

const PAGE: &str = "\x1b[H\x1b[2JHello, world! gjpqy |_ {}[] 0O1lI\r\n\
\x1b[31mred \x1b[32mgreen \x1b[1;34mbold blue\x1b[0m \x1b[38;2;255;128;0mtruecolor\x1b[0m\r\n\
\x1b[44;97m white on blue \x1b[0m \x1b[7m inverse \x1b[0m \x1b[48;5;236;38;5;250m 256 \x1b[0m\r\n\
\u{250c}\u{2500}\u{2500}\u{252c}\u{2500}\u{2500}\u{2510} \u{256d}\u{2500}\u{256e} \u{2580}\u{2584}\u{2588}\u{2591}\u{2592}\u{2593} \u{28ff}\u{2847}\u{28c0}\r\n\
\x1b[4munder\x1b[0m \x1b[9mstrike\x1b[0m \x1b[4:3mcurl\x1b[0m \x1b[4:2mdouble\x1b[0m \x1b[4:4mdot\x1b[0m \x1b[4:5mdash\x1b[0m\r\n\
\x1b[33;41m gj \x1b[0m\x1b[42;30m Ag \x1b[0m caf\u{e9} \u{2192} \u{2502}\u{2502}\u{2502}\r\n\
$ ";

#[test]
fn gpu_terminal_pass_matches_cpu_reference() {
    let Some(mut r) = renderer() else { return };
    for (cell_h, cursor) in [(14, "\x1b[2 q"), (11, "\x1b[6 q"), (20, "\x1b[4 q")] {
        let mut term = Terminal::new(44, 8);
        term.advance(PAGE.as_bytes());
        term.advance(cursor.as_bytes());
        let mut cache = GlyphCache::new(FontSet::jetbrains_mono(), GlyphCacheConfig::new(cell_h));
        let stats = r.update_terminal(term.frame(), &mut cache).unwrap();
        assert!(stats.full_redraw && stats.rows == 8);
        let instances = r.layout.instances.clone();
        let (w, h) = r.terminal_size_px();
        let expected = rasterize(
            w,
            h,
            &instances,
            cache.atlas().pixels(),
            cache.atlas().width(),
        );
        let got = r.read_terminal_texture().unwrap().unwrap();
        assert_eq!((got.width, got.height), (w, h));
        let mut worst = 0;
        let mut bad = 0;
        for (a, b) in got.pixels.iter().zip(&expected) {
            let d = (*a as i32 - *b as i32).abs();
            worst = worst.max(d);
            if d > 1 {
                bad += 1;
            }
        }
        assert!(
            bad == 0,
            "cell height {cell_h}: {bad} channel values differ by more than 1 (worst {worst})"
        );
    }
    assert_eq!(crate::validation_error_count(), 0);
}

#[test]
fn renderer_is_send() {
    // Android creates it on one thread and may hand it to the render thread.
    fn assert_send<T: Send>() {}
    assert_send::<Renderer>();
}

#[test]
fn pointer_outline_redraws_only_affected_rows() {
    let Some(mut r) = renderer() else { return };
    let mut term = Terminal::new(20, 6);
    term.advance(b"hello");
    let mut cache = GlyphCache::new(FontSet::jetbrains_mono(), GlyphCacheConfig::new(14));
    r.update_terminal(term.frame(), &mut cache).unwrap();
    r.read_terminal_texture().unwrap();
    // Show the pointer on row 3: exactly that row is rebuilt, with 4 outline quads in the
    // pointer color.
    r.set_pointer_cell(Some((3, 5)));
    let s = r.update_terminal(term.frame(), &mut cache).unwrap();
    assert_eq!(s.rows, 1);
    let outline = |r: &Renderer| {
        r.layout
            .instances
            .iter()
            .filter(|i| i.color == [255, 196, 0, 255])
            .count()
    };
    assert_eq!(outline(&r), 4);
    r.read_terminal_texture().unwrap();
    // Move to row 1: old row 3 (cleared) + new row 1.
    r.set_pointer_cell(Some((1, 0)));
    let s = r.update_terminal(term.frame(), &mut cache).unwrap();
    assert_eq!(s.rows, 2);
    assert_eq!(outline(&r), 4);
    r.read_terminal_texture().unwrap();
    // Unchanged: no-op. Out of range: hidden.
    assert!(r.update_terminal(term.frame(), &mut cache).unwrap().is_noop());
    r.set_pointer_cell(Some((99, 99)));
    let s = r.update_terminal(term.frame(), &mut cache).unwrap();
    assert_eq!(s.rows, 1);
    assert_eq!(outline(&r), 0);
}
