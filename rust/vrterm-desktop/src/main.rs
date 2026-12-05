//! vrterm desktop harness.
//!
//! ```text
//! vrterm-desktop --demo [colors|btop|nvim]            window, built-in demo screens (1/2/3 or space to switch)
//! vrterm-desktop --replay FILE [--replay-rate N]       window, play back a recorded byte stream
//! vrterm-desktop --ssh user@host[:port] --key FILE     window, real terminal over SSH
//!                [--cmd 'tmux new -A -s main'] [--record FILE]
//! vrterm-desktop --headless --demo NAME --out F.png    offscreen render to PNG (golden testing)
//!                [--cols 100 --rows 32]                (also works with --replay / --ssh;
//!                                                        --ssh takes --type TEXT and --wait SECS)
//! common: --cell-height N (16)  --scale S (1)  --linear  --uvmap  --rotate 0|90|180|270 (headless)
//!
//! VR (side-by-side lens composite, default 1612x720 like the phone):
//!   --vr [--calib] [--preset NAME | --lens FILE] [--dpi X,Y] [--filter F]
//!   F = nearest|linear|trilinear|catmullrom; --uvmap = dense per-pixel reference map
//!   instead of the distortion mesh; --cell-height overrides the automatic VR cell size.
//! ```
//!
//! Window hotkeys (Ctrl+Alt+Shift+…): U = toggle UV-map/direct composite, L = toggle
//! linear/nearest, +/- = cell height, T = print GPU timings, F = flat/VR, C = calibration
//! (VR; arrows/P/Backspace/Enter/Esc as on the phone).

mod demo;
mod headless;
mod keys;
mod ssh;
mod vr;
mod window;

use std::path::PathBuf;
use std::process::ExitCode;

use vrterm_render::{CompositeMode, Filter, Rotation};

#[derive(Clone, Debug)]
pub enum Source {
    Demo(String),
    Replay(PathBuf),
    Ssh {
        user: String,
        host: String,
        port: u16,
        key: PathBuf,
        cmd: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub struct Options {
    pub source: Source,
    pub headless: bool,
    pub out: Option<PathBuf>,
    pub cols: usize,
    pub rows: usize,
    pub cell_height: u32,
    pub scale: f32,
    pub filter: Filter,
    pub mode: CompositeMode,
    pub rotation: Rotation,
    pub replay_rate: usize,
    pub record: Option<PathBuf>,
    pub type_text: Option<String>,
    pub wait_secs: f32,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub offset: Option<[f32; 2]>,
    pub vr: bool,
    pub calib: bool,
    pub lens: Option<PathBuf>,
    pub preset: Option<String>,
    pub dpi: (f32, f32),
    /// `--filter` given (VR: overrides the lens config's filter).
    pub filter_set: bool,
    /// `--cell-height` given (VR: overrides the automatic cell height).
    pub cell_height_set: bool,
}

fn usage() -> ! {
    eprintln!("{}", USAGE);
    std::process::exit(2)
}

const USAGE: &str = "usage:
  vrterm-desktop --demo [colors|btop|nvim]
  vrterm-desktop --replay FILE [--replay-rate BYTES_PER_FRAME]
  vrterm-desktop --ssh user@host[:port] --key KEYFILE [--cmd CMD] [--record FILE]
  vrterm-desktop --headless (--demo NAME | --replay FILE | --ssh ... [--type TEXT] [--wait SECS]) --out FILE.png
                 [--cols N] [--rows N] [--width PX --height PX]
options: --cell-height N  --scale S  --offset X,Y (headless)  --linear  --uvmap  --rotate 0|90|180|270
VR:      --vr [--calib] [--preset 'Cardboard v2'|'Cardboard v1'|'Generic headset'] [--lens FILE]
         [--dpi 268.9,269.4] [--filter nearest|linear|trilinear|catmullrom]";

fn parse_args() -> Options {
    let mut args = std::env::args().skip(1).peekable();
    let mut source = None;
    let mut key = None;
    let mut cmd = None;
    let mut o = Options {
        source: Source::Demo("colors".into()),
        headless: false,
        out: None,
        cols: 100,
        rows: 32,
        cell_height: 16,
        scale: 1.0,
        filter: Filter::Nearest,
        mode: CompositeMode::Direct,
        rotation: Rotation::Identity,
        replay_rate: 0,
        record: None,
        type_text: None,
        wait_secs: 2.0,
        width: None,
        height: None,
        offset: None,
        vr: false,
        calib: false,
        lens: None,
        preset: None,
        dpi: (268.9, 269.4),
        filter_set: false,
        cell_height_set: false,
    };
    let mut ssh_target: Option<String> = None;
    while let Some(a) = args.next() {
        let mut val = |name: &str| {
            args.next().unwrap_or_else(|| {
                eprintln!("{name} needs a value");
                usage()
            })
        };
        match a.as_str() {
            "--demo" => {
                source = Some(Source::Demo("colors".into()));
                if let Some(n) = args.peek()
                    && !n.starts_with("--")
                {
                    source = Some(Source::Demo(args.next().unwrap()));
                }
            }
            "--replay" => source = Some(Source::Replay(val("--replay").into())),
            "--ssh" => ssh_target = Some(val("--ssh")),
            "--key" => key = Some(PathBuf::from(val("--key"))),
            "--cmd" => cmd = Some(val("--cmd")),
            "--record" => o.record = Some(val("--record").into()),
            "--headless" => o.headless = true,
            "--out" => o.out = Some(val("--out").into()),
            "--cols" => o.cols = val("--cols").parse().unwrap_or_else(|_| usage()),
            "--rows" => o.rows = val("--rows").parse().unwrap_or_else(|_| usage()),
            "--width" => o.width = Some(val("--width").parse().unwrap_or_else(|_| usage())),
            "--height" => o.height = Some(val("--height").parse().unwrap_or_else(|_| usage())),
            "--cell-height" => {
                o.cell_height = val("--cell-height").parse().unwrap_or_else(|_| usage());
                o.cell_height_set = true;
            }
            "--vr" => o.vr = true,
            "--calib" => {
                o.vr = true;
                o.calib = true;
            }
            "--lens" => o.lens = Some(val("--lens").into()),
            "--preset" => o.preset = Some(val("--preset")),
            "--dpi" => {
                let v = val("--dpi");
                let (x, y) = v.split_once(',').unwrap_or((&v, &v));
                o.dpi = (
                    x.parse().unwrap_or_else(|_| usage()),
                    y.parse().unwrap_or_else(|_| usage()),
                );
            }
            "--filter" => {
                o.filter = match val("--filter").as_str() {
                    "nearest" => Filter::Nearest,
                    "linear" | "bilinear" => Filter::Linear,
                    "trilinear" => Filter::Trilinear,
                    "catmullrom" | "bicubic" => Filter::CatmullRom,
                    _ => usage(),
                };
                o.filter_set = true;
            }
            "--scale" => o.scale = val("--scale").parse().unwrap_or_else(|_| usage()),
            "--offset" => {
                let v = val("--offset");
                let (x, y) = v.split_once(',').unwrap_or_else(|| usage());
                o.offset = Some([
                    x.parse().unwrap_or_else(|_| usage()),
                    y.parse().unwrap_or_else(|_| usage()),
                ]);
            }
            "--linear" => {
                o.filter = Filter::Linear;
                o.filter_set = true;
            }
            "--uvmap" => o.mode = CompositeMode::UvMap,
            "--rotate" => {
                o.rotation = match val("--rotate").as_str() {
                    "0" => Rotation::Identity,
                    "90" => Rotation::Rotate90,
                    "180" => Rotation::Rotate180,
                    "270" => Rotation::Rotate270,
                    _ => usage(),
                }
            }
            "--replay-rate" => {
                o.replay_rate = val("--replay-rate").parse().unwrap_or_else(|_| usage())
            }
            "--type" => o.type_text = Some(unescape(&val("--type"))),
            "--wait" => o.wait_secs = val("--wait").parse().unwrap_or_else(|_| usage()),
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0)
            }
            _ => {
                eprintln!("unknown argument {a}");
                usage()
            }
        }
    }
    if let Some(t) = ssh_target {
        let Some(key) = key else {
            eprintln!("--ssh needs --key KEYFILE (OpenSSH private key)");
            usage()
        };
        let (user, hostport) = t.split_once('@').unwrap_or_else(|| usage());
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') || h.starts_with('[') => (
                h.trim_matches(['[', ']']).to_string(),
                p.parse().unwrap_or_else(|_| usage()),
            ),
            _ => (hostport.to_string(), 22),
        };
        source = Some(Source::Ssh {
            user: user.to_string(),
            host,
            port,
            key,
            cmd,
        });
    }
    o.source = source.unwrap_or(Source::Demo("colors".into()));
    if o.cell_height < 4 || o.cell_height > 200 || o.scale <= 0.0 {
        usage();
    }
    o
}

/// `\r`, `\n`, `\t`, `\e`, `\\` escapes for `--type`.
fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('r') => out.push('\r'),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('e') => out.push('\x1b'),
            Some(c) => out.push(c),
            None => out.push('\\'),
        }
    }
    out
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let opts = parse_args();
    let r = if opts.headless {
        headless::run(&opts)
    } else {
        window::run(opts)
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
