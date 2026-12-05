//! Built-in demo byte streams (what a remote would send): a color/attribute test page, a
//! btop-like dashboard and an nvim-like editor screen. All are generated for an arbitrary
//! terminal size.

use std::fmt::Write;

pub const SCREENS: &[&str] = &["colors", "btop", "nvim"];

struct S {
    out: String,
    cols: usize,
}

impl S {
    fn new(cols: usize) -> S {
        // Reset, clear, home, block cursor.
        S {
            out: "\x1b[0m\x1b[2J\x1b[H\x1b[2 q".into(),
            cols,
        }
    }
    fn at(&mut self, row: usize, col: usize) -> &mut Self {
        let _ = write!(self.out, "\x1b[{};{}H", row + 1, col + 1);
        self
    }
    fn fg(&mut self, c: u32) -> &mut Self {
        let _ = write!(
            self.out,
            "\x1b[38;2;{};{};{}m",
            c >> 16,
            (c >> 8) & 255,
            c & 255
        );
        self
    }
    fn bg(&mut self, c: u32) -> &mut Self {
        let _ = write!(
            self.out,
            "\x1b[48;2;{};{};{}m",
            c >> 16,
            (c >> 8) & 255,
            c & 255
        );
        self
    }
    fn sgr(&mut self, s: &str) -> &mut Self {
        let _ = write!(self.out, "\x1b[{s}m");
        self
    }
    fn reset(&mut self) -> &mut Self {
        self.out.push_str("\x1b[0m");
        self
    }
    /// Writes text, truncated at the right edge.
    fn t(&mut self, s: &str) -> &mut Self {
        self.out.push_str(s);
        self
    }
    fn fill_row(&mut self, row: usize, bg: u32) -> &mut Self {
        self.at(row, 0).bg(bg);
        let _ = write!(self.out, "\x1b[2K");
        self
    }
    /// Box with an optional title, using the given corner/edge chars.
    #[allow(clippy::too_many_arguments)]
    fn frame(
        &mut self,
        r0: usize,
        c0: usize,
        h: usize,
        w: usize,
        color: u32,
        title: &str,
        chars: [char; 6],
    ) {
        let [tl, tr, bl, br, hz, vt] = chars;
        if h < 2 || w < 2 {
            return;
        }
        self.fg(color);
        self.at(r0, c0);
        let mut top = String::new();
        top.push(tl);
        let title_len = title.chars().count();
        for i in 0..w - 2 {
            if !title.is_empty() && i == 1 {
                top.push_str(&format!("\x1b[1m{title}\x1b[22m"));
            }
            if title.is_empty() || i < 1 || i > title_len {
                top.push(hz);
            }
        }
        top.push(tr);
        self.t(&top);
        for r in 1..h - 1 {
            self.at(r0 + r, c0).t(&vt.to_string());
            self.at(r0 + r, c0 + w - 1).t(&vt.to_string());
        }
        self.at(r0 + h - 1, c0);
        let bottom: String = std::iter::once(bl)
            .chain(std::iter::repeat_n(hz, w - 2))
            .chain(std::iter::once(br))
            .collect();
        self.t(&bottom);
    }
}

const ROUND: [char; 6] = ['╭', '╮', '╰', '╯', '─', '│'];
const LIGHT: [char; 6] = ['┌', '┐', '└', '┘', '─', '│'];
const HEAVY: [char; 6] = ['┏', '┓', '┗', '┛', '━', '┃'];
const DOUBLE: [char; 6] = ['╔', '╗', '╚', '╝', '═', '║'];

/// Returns the byte stream for demo screen `name` (see [`SCREENS`]).
pub fn screen(name: &str, cols: usize, rows: usize) -> Option<Vec<u8>> {
    let s = match name {
        "colors" => colors(cols, rows),
        "btop" => btop(cols, rows),
        "nvim" => nvim(cols, rows),
        _ => return None,
    };
    Some(s.into_bytes())
}

fn colors(cols: usize, rows: usize) -> String {
    let mut s = S::new(cols);
    s.at(0, 0)
        .sgr("1")
        .t("vrterm test page")
        .reset()
        .sgr("2")
        .t(&format!(
            "  {cols}x{rows}  ASCII: The quick brown fox jumps over the lazy dog 0O 1lI| {{}}[]()"
        ))
        .reset();
    // 16 ANSI colors as backgrounds with labels, then as foregrounds.
    s.at(2, 0);
    for i in 0..16 {
        let fg = if i == 0 || i == 8 || i == 4 { 97 } else { 30 };
        let bg = if i < 8 { 40 + i } else { 100 + i - 8 };
        s.sgr(&format!("{fg};{bg}")).t(&format!(" {i:>2} ")).reset();
    }
    s.at(3, 0);
    for i in 0..16 {
        let fg = if i < 8 { 30 + i } else { 90 + i - 8 };
        s.sgr(&format!("{fg}")).t(&format!(" c{i:<2}")).reset();
    }
    // 256-color cube (6 rows of 36) and grayscale.
    for r in 0..6 {
        s.at(5 + r, 0);
        for g in 0..6 {
            for b in 0..6 {
                let idx = 16 + r * 36 + g * 6 + b;
                if s.cols >= 72 {
                    s.sgr(&format!("48;5;{idx}")).t("  ");
                } else {
                    s.sgr(&format!("48;5;{idx}")).t(" ");
                }
            }
        }
        s.reset();
    }
    s.at(11, 0);
    for i in 232..256 {
        s.sgr(&format!("48;5;{i}")).t("  ");
    }
    s.reset();
    // Truecolor gradients with upper half blocks: 2 color rows per text row.
    let w = cols.min(96);
    for row in 0..2 {
        s.at(12 + row, 0);
        for x in 0..w {
            let t = x as f32 / (w - 1).max(1) as f32;
            let hue = |t: f32, k: f32| {
                let v = ((t * 6.0 + k) % 6.0 - 3.0).abs() - 1.0;
                (v.clamp(0.0, 1.0) * 255.0) as u32
            };
            let top = if row == 0 {
                (hue(t, 0.0) << 16) | (hue(t, 4.0) << 8) | hue(t, 2.0)
            } else {
                let v = (t * 255.0) as u32;
                (v << 16) | (v << 8) | v
            };
            let bot = if row == 0 {
                let v = (t * 255.0) as u32;
                (v << 16) | ((255 - v) << 8) | 128
            } else {
                let v = ((1.0 - t) * 255.0) as u32;
                (v << 16) | (v << 8) | v
            };
            s.fg(top).bg(bot).t("▀");
        }
        s.reset();
    }
    // Attributes.
    s.at(15, 0)
        .sgr("1")
        .t("bold")
        .reset()
        .t(" ")
        .sgr("2")
        .t("dim")
        .reset()
        .t(" ")
        .sgr("3")
        .t("italic")
        .reset()
        .t(" ")
        .sgr("4")
        .t("underline")
        .reset()
        .t(" ")
        .sgr("4:2")
        .t("double")
        .reset()
        .t(" ")
        .t("\x1b[4:3m\x1b[58;2;255;80;80mundercurl")
        .reset()
        .t(" ")
        .sgr("4:4")
        .t("dotted")
        .reset()
        .t(" ")
        .sgr("4:5")
        .t("dashed")
        .reset()
        .t(" ")
        .sgr("9")
        .t("strike")
        .reset()
        .t(" ")
        .sgr("7")
        .t("inverse")
        .reset()
        .t(" ")
        .sgr("1;4;31")
        .t("bold+ul red")
        .reset();
    // Box drawing samples.
    let bw = 14;
    s.frame(17, 0, 5, bw, 0xd0d0d0, "light", LIGHT);
    s.frame(17, bw + 1, 5, bw, 0x8be9fd, "round", ROUND);
    s.frame(17, 2 * (bw + 1), 5, bw, 0xffb86c, "heavy", HEAVY);
    s.frame(17, 3 * (bw + 1), 5, bw, 0xbd93f9, "double", DOUBLE);
    s.fg(0xd0d0d0);
    s.at(19, 2).t("┼─┼─┼ ╋━╋");
    s.at(19, bw + 3).t("├──┤ ┬┴");
    s.at(19, 2 * (bw + 1) + 2).t("┣━━┫ ┳┻");
    s.at(19, 3 * (bw + 1) + 2).t("╠══╣ ╦╩");
    s.reset();
    if cols >= 4 * (bw + 1) + 24 {
        let c = 4 * (bw + 1);
        s.at(17, c).t("blocks: ▀▄█▌▐ ░▒▓ ▖▗▘▝▚▞");
        s.at(18, c).fg(0x50fa7b).t("▁▂▃▄▅▆▇█▇▆▅▄▃▂▁").reset();
        s.at(19, c).fg(0xff79c6).t("▏▎▍▌▋▊▉█").reset();
        s.at(20, c).fg(0x8be9fd).t("⠁⠃⠇⡇⡏⡟⡿⣿ ⣀⣤⣶⣿").reset();
    }
    // Powerline status bar on the last row.
    let last = rows - 1;
    s.fill_row(last, 0x303446);
    s.at(last, 0)
        .bg(0x8caaee)
        .fg(0x232634)
        .sgr("1")
        .t(" NORMAL ")
        .reset()
        .fg(0x8caaee)
        .bg(0x51576d)
        .t("\u{e0b0}")
        .fg(0xc6d0f5)
        .t(" main \u{e0b1} src/lib.rs ")
        .fg(0x51576d)
        .bg(0x303446)
        .t("\u{e0b0}")
        .reset();
    // Text sample lines.
    if rows > 24 {
        s.at(23, 0).t("fn main() { let v = vec![1, 2, 3]; println!(\"{v:?}\"); } // $ ls -la ~/.config | grep -i nvim");
        s.at(24, 0).t("Latin-1: É ñ ü ß € « » ° ±  arrows: ← ↑ → ↓  math: ≤ ≥ ≠ ∞  PUA icons (blank): [\u{f015}\u{e0a0}]");
    }
    s.at(rows.saturating_sub(3), 0).t("$ ");
    s.out
}

fn btop(cols: usize, rows: usize) -> String {
    let mut s = S::new(cols);
    if cols < 40 || rows < 8 {
        s.t("btop: terminal too small");
        return s.out;
    }
    s.out.push_str("\x1b[?25l"); // btop hides the cursor
    let bg = 0x1e1e2e;
    for r in 0..rows {
        s.fill_row(r, bg);
    }
    let border = 0x6c7086;
    let half = rows / 2;
    // CPU box: top half, full width.
    s.bg(bg);
    s.frame(0, 0, half, cols, border, "¹cpu", ROUND);
    // Braille graph inside the CPU box.
    let gw = cols.saturating_sub(34).max(10);
    let gh = half.saturating_sub(3).max(1);
    for row in 0..gh {
        s.at(1 + row, 2);
        let mut line = String::new();
        for col in 0..gw {
            let mut bits = 0u32;
            for sub in 0..2 {
                let x = (col * 2 + sub) as f32;
                let v = ((x / 7.0).sin() * 0.35 + (x / 23.0).sin() * 0.4 + 0.5).clamp(0.0, 1.0);
                let level = (v * (gh * 4) as f32) as usize; // dots from bottom
                for dot in 0..4 {
                    let from_bottom = (gh - 1 - row) * 4 + (3 - dot);
                    if from_bottom < level {
                        bits |= match (sub, dot) {
                            (0, 0) => 0x01,
                            (0, 1) => 0x02,
                            (0, 2) => 0x04,
                            (0, 3) => 0x40,
                            (1, 0) => 0x08,
                            (1, 1) => 0x10,
                            (1, 2) => 0x20,
                            _ => 0x80,
                        };
                    }
                }
            }
            line.push(char::from_u32(0x2800 + bits).unwrap());
        }
        let t = row as f32 / gh as f32;
        let color = if t < 0.3 {
            0xf38ba8
        } else if t < 0.6 {
            0xf9e2af
        } else {
            0xa6e3a1
        };
        s.fg(color).bg(bg).t(&line);
    }
    // Per-core meters on the right of the CPU box.
    let mc = cols.saturating_sub(30);
    s.frame(1, mc, half.saturating_sub(2).max(3), 28, border, "", LIGHT);
    for i in 0..half.saturating_sub(4).min(8) {
        let pct = (i * 37 + 13) % 100;
        let filled = pct * 12 / 100;
        s.at(2 + i, mc + 2).fg(0xcdd6f4).bg(bg).t(&format!("C{i} "));
        s.fg(0xa6e3a1).t(&"■".repeat(filled));
        s.fg(0x45475a).t(&"■".repeat(12 - filled));
        s.fg(0xcdd6f4).t(&format!(" {pct:>3}%"));
    }
    // Memory box (bottom-left) with block-element bars.
    let mw = cols / 2;
    let mh = rows - half;
    s.frame(half, 0, mh, mw, border, "²mem", ROUND);
    let bars = [
        ("Used", 0.62, 0xf38ba8),
        ("Available", 0.38, 0xa6e3a1),
        ("Cached", 0.21, 0x89b4fa),
        ("Free", 0.12, 0xf9e2af),
    ];
    for (i, (name, v, c)) in bars.iter().enumerate() {
        let r = half + 1 + i * 2;
        if r + 1 >= rows - 1 {
            break;
        }
        s.at(r, 2)
            .fg(0xcdd6f4)
            .bg(bg)
            .t(&format!("{name:<10}{:>5.1}G", v * 16.0));
        let bw = mw.saturating_sub(6);
        let exact = v * bw as f32;
        let full = exact as usize;
        let eighths = ((exact - full as f32) * 8.0) as usize;
        s.at(r + 1, 2).fg(*c).t(&"█".repeat(full));
        if eighths > 0 {
            s.t(&char::from_u32(0x2590 - eighths as u32).unwrap().to_string());
        }
    }
    // Net graph with eighth blocks.
    let nr = rows.saturating_sub(4);
    if nr > half + 9 {
        s.at(nr, 2).fg(0xcdd6f4).t("net ");
        let mut line = String::new();
        for x in 0..mw.saturating_sub(8) {
            let v = (((x as f32) / 3.0).sin() * 0.5 + 0.5) * 8.0;
            line.push(char::from_u32(0x2581 + (v as u32).min(7)).unwrap());
        }
        s.fg(0x89b4fa).t(&line);
    }
    // Process list (bottom-right).
    let pc = mw;
    let pw = cols - mw;
    s.frame(half, pc, mh, pw, border, "⁴proc", ROUND);
    s.at(half + 1, pc + 2)
        .fg(0x89b4fa)
        .sgr("1")
        .t(&format!(
            "{:<7}{:<18}{:>7}{:>7}",
            "Pid:", "Program:", "Mem%", "Cpu%"
        ))
        .sgr("22");
    let procs = [
        ("1201", "nvim", 2.1, 12.5),
        ("883", "tmux: server", 0.4, 3.1),
        ("4410", "cargo", 5.8, 88.0),
        ("4412", "rustc", 11.2, 97.3),
        ("77", "sshd", 0.1, 0.0),
        ("1", "init", 0.1, 0.0),
        ("2310", "btop", 0.3, 1.2),
        ("990", "zsh", 0.2, 0.0),
    ];
    for (i, (pid, name, mem, cpu)) in procs.iter().enumerate() {
        let r = half + 2 + i;
        if r >= rows - 1 {
            break;
        }
        if i == 2 {
            s.at(r, pc + 1).bg(0x45475a);
            s.t(&" ".repeat(pw - 2));
        }
        let rowbg = if i == 2 { 0x45475a } else { bg };
        s.at(r, pc + 2)
            .bg(rowbg)
            .fg(0xcdd6f4)
            .t(&format!("{pid:<7}{name:<18}{mem:>7.1}{cpu:>7.1}"));
        s.bg(bg);
    }
    s.reset();
    s.out
}

fn nvim(cols: usize, rows: usize) -> String {
    let mut s = S::new(cols);
    let bg = 0x1e1e2e;
    let fg = 0xcdd6f4;
    for r in 0..rows {
        s.fill_row(r, bg);
    }
    // Tabline.
    s.fill_row(0, 0x181825);
    s.at(0, 0)
        .bg(bg)
        .fg(fg)
        .sgr("1")
        .t(" lib.rs ")
        .sgr("22")
        .bg(0x181825)
        .fg(0x6c7086)
        .t(" main.rs  render.rs ")
        .reset();
    let split = cols * 3 / 5;
    let code = [
        "use std::collections::HashMap;",
        "",
        "/// Glyph cache keyed by character and style.",
        "pub struct GlyphCache {",
        "    map: HashMap<GlyphKey, Glyph>,",
        "    atlas: Atlas,",
        "}",
        "",
        "impl GlyphCache {",
        "    pub fn glyph(&mut self, ch: char) -> Glyph {",
        "        if let Some(g) = self.map.get(&ch) {",
        "            return *g;",
        "        }",
        "        let bitmap = self.rasterize(ch);",
        "        let rect = self.atlas.insert(bitmap)?;",
        "        self.map.insert(ch, rect);",
        "        rect // TODO: handle overflow",
        "    }",
        "}",
    ];
    let kw = [
        "use", "pub", "struct", "impl", "fn", "let", "if", "return", "mut", "self", "Some",
    ];
    let text_rows = rows.saturating_sub(3);
    for i in 0..text_rows {
        let r = 1 + i;
        let n = i + 1;
        let cur = i == 9;
        let line_bg = if cur { 0x2a2b3c } else { bg };
        if cur {
            s.at(r, 0).bg(line_bg).t(&" ".repeat(split));
        }
        // Sign column + number.
        s.at(r, 0).bg(line_bg);
        if i == 14 {
            s.fg(0xf38ba8).t("E ");
        } else if i == 4 {
            s.fg(0xa6e3a1).t("▎ ");
        } else {
            s.t("  ");
        }
        if cur {
            s.fg(0xf9e2af).sgr("1").t(&format!("{n:>3} ")).sgr("22");
        } else {
            s.fg(0x585b70).t(&format!("{n:>3} "));
        }
        let Some(full) = code.get(i) else {
            s.fg(0x45475a).t("~");
            continue;
        };
        // Truncate at the split (nvim would wrap or scroll; keep the demo simple).
        let line = &full[..full.len().min(split.saturating_sub(7))];
        // Tiny highlighter: comments, strings, keywords, types, everything else.
        if let Some(pos) = line.find("//") {
            highlight(&mut s, &line[..pos], &kw, fg);
            s.fg(0x6c7086).sgr("3").t(&line[pos..]).sgr("23");
        } else {
            highlight(&mut s, line, &kw, fg);
        }
        if i == 14
            && let Some(q) = line.find('?')
        {
            // Diagnostic: red undercurl on `?`.
            s.at(r, 6 + q)
                .t("\x1b[4:3m\x1b[58;2;243;139;168m")
                .fg(0x89dceb)
                .t("?")
                .t("\x1b[4:0m\x1b[59m");
            // Virtual text, truncated at the split like nvim would.
            let col = 6 + line.len() + 2;
            let msg: String = "■ expected Result"
                .chars()
                .take(split.saturating_sub(col + 1))
                .collect();
            s.at(r, col).fg(0xf38ba8).sgr("3").t(&msg).sgr("23");
        }
        if i == 4 {
            // Visual selection.
            s.at(r, 10).bg(0x45475a).fg(fg).t("map: HashMap").bg(bg);
        }
    }
    // Vertical split + right pane (file tree).
    for i in 0..text_rows {
        s.at(1 + i, split).bg(bg).fg(0x45475a).t("│");
    }
    let tree = [
        ("  ", "vrterm/", 0x89b4fa, true),
        ("  ├╴", "Cargo.toml", fg, false),
        ("  ├╴", "src/", 0x89b4fa, true),
        ("  │ ├╴", "lib.rs", 0xf9e2af, false),
        ("  │ ├╴", "atlas.rs", fg, false),
        ("  │ └╴", "cache.rs", fg, false),
        ("  └╴", "README.md", fg, false),
    ];
    for (i, (p, name, c, bold)) in tree.iter().enumerate() {
        if 1 + i >= rows - 2 {
            break;
        }
        s.at(1 + i, split + 1).bg(bg).fg(0x585b70).t(p).fg(*c);
        if *bold {
            s.sgr("1");
        }
        s.t(name).sgr("22");
    }
    // Statusline with powerline separators.
    let sl = rows - 2;
    s.fill_row(sl, 0x313244);
    s.at(sl, 0)
        .bg(0xa6e3a1)
        .fg(0x1e1e2e)
        .sgr("1")
        .t(" INSERT ")
        .sgr("22")
        .fg(0xa6e3a1)
        .bg(0x45475a)
        .t("\u{e0b0}")
        .fg(fg)
        .t("  main ")
        .fg(0x45475a)
        .bg(0x313244)
        .t("\u{e0b0}")
        .fg(fg)
        .t(" src/lib.rs [+]");
    let right = " rust  utf-8  10:23 ";
    s.at(sl, cols.saturating_sub(right.chars().count() + 1))
        .fg(0x89b4fa)
        .bg(0x313244)
        .t("\u{e0b2}")
        .bg(0x89b4fa)
        .fg(0x1e1e2e)
        .t(right);
    // Command line and cursor (beam, like insert mode).
    s.at(rows - 1, 0).bg(bg).fg(fg).t("-- INSERT --");
    s.reset();
    s.at(10, 6 + 19).t("\x1b[6 q");
    s.out
}

fn highlight(s: &mut S, text: &str, kw: &[&str], fg: u32) {
    let mut word = String::new();
    let flush = |s: &mut S, w: &mut String| {
        if w.is_empty() {
            return;
        }
        let c = if kw.contains(&w.as_str()) {
            0xcba6f7
        } else if w.starts_with(|c: char| c.is_ascii_uppercase()) {
            0xf9e2af
        } else if w.starts_with(|c: char| c.is_ascii_digit()) {
            0xfab387
        } else {
            fg
        };
        s.fg(c).t(w);
        w.clear();
    };
    let mut in_str = false;
    for ch in text.chars() {
        if in_str {
            s.t(&ch.to_string());
            if ch == '"' {
                in_str = false;
                s.fg(fg);
            }
            continue;
        }
        if ch == '"' {
            flush(s, &mut word);
            in_str = true;
            s.fg(0xa6e3a1).t("\"");
        } else if ch.is_alphanumeric() || ch == '_' {
            word.push(ch);
        } else {
            flush(s, &mut word);
            let c = if "{}()[]<>".contains(ch) {
                0x9399b2
            } else if "&*?:;=-!".contains(ch) {
                0x89dceb
            } else {
                fg
            };
            s.fg(c).t(&ch.to_string());
        }
    }
    flush(s, &mut word);
}
