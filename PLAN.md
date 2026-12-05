# VR SSH Terminal — Plan

An Android app for a Cardboard-style headset. You use a Bluetooth keyboard and mouse.
It shows one terminal panel, a **stationary virtual monitor**, as an SSH client, so you
can attach to tmux/neovim running on your laptop over the same Wi-Fi network or a USB-C cable.

**Priorities, in order:**
1. Text that is as clear as possible
2. A high refresh rate and low keystroke-to-screen latency
3. Correct terminal behavior for tmux and neovim (true color, mouse, keys)

**Stack:** Kotlin (Android shell and input), Rust (everything else), Vulkan (rendering).

---

## 0. Target device and decisions so far

| Item | Value | Consequence |
|---|---|---|
| Phone | **moto g 5G - 2024**, 4 GB RAM | 6.6" **1612×720 LCD, 120 Hz**, Snapdragon 4 Gen 1 / **Adreno 619** (Vulkan 1.1), Android 14 |
| Viewer | Generic Cardboard-style, **no QR code** | Lens parameters come from an in-app manual calibration screen |
| Display mode | **Stationary virtual monitor (head-locked)** by default | No head tracking is needed for v1. The Cardboard SDK is dropped from v1 (see §3) |
| Network | **Same Wi-Fi network** for now. The **USB-C cable is deferred** | The SSH target is an old laptop running tmux/nvim. Development happens in a VM, which installs builds to the phone via adb Wireless debugging. The cable is still just a future host profile (see §6) |
| Keyboard | **US layout**. Custom remaps are deferred | |
| SSH key | **Generated on the phone** | Public key is shown/exported for your laptop's `authorized_keys` |
| Fonts | Nerd Font icons are **not needed**. Half blocks etc. for btop **are wanted** | One plain monospace font, plus procedurally drawn box, block and braille characters (see §2.4) |

### Feasibility summary
- **Performance: easy.** Head-locked mode is the *cheapest* mode, not the expensive
  one. The image only changes when the terminal changes, so we render **only on
  change**. When nothing changes, the GPU is idle. A frame costs one cheap full-screen
  pass, well under 1 ms of GPU time on an Adreno 619. 120 Hz is no problem.
  RAM use will be tens of MB, which is fine with 4 GB.
- **Text clarity: the real limit.** A 720p screen split between two eyes gives about
  **800×720 pixels per eye**, magnified by the lenses. That is about 9–10 pixels per
  degree, roughly like a 1990s CRT seen through a magnifier. Expect a comfortable
  **~80–100 columns × ~30–35 rows** in the clear center of the lenses. That's fine for
  one or two tmux panes or nvim with a split. It's not enough for a 4-pane 200-column
  layout. Everything in §2 is aimed at getting the most out of these pixels.

---

## 1. Architecture

```
┌──────────────────────────── Android process ─────────────────────────────┐
│ Kotlin                                                                   │
│  MainActivity (profiles, settings, lens calibration launcher; Compose)   │
│  VrActivity (landscape, fullscreen, immersive, keep-screen-on)           │
│   ├─ SurfaceView  ──Surface──────────────┐                               │
│   ├─ KeyEvent / MotionEvent capture ─JNI─┼──┐                            │
│   └─ Pointer capture (relative mouse)    │  │                            │
├──────────────────────────────────────────┼──┼────────────────────────────┤
│ Rust (libvrterm.so, cdylib)              ▼  ▼                            │
│  render thread ── Vulkan (ash) ── ANativeWindow swapchain                │
│      ▲  wakes only on: terminal change, cursor blink, mouse, settings    │
│      │                                                                   │
│  term state (alacritty_terminal Grid + vte parser) ◄── bytes ──┐         │
│      ▲                                                         │         │
│  input encoder (keys/mouse → xterm escape sequences) ── bytes ─┤         │
│                                                                ▼         │
│  tokio runtime thread ── russh ── TCP (Wi-Fi or USB cable) ── laptop sshd│
└──────────────────────────────────────────────────────────────────────────┘
```

### Why the work is split this way
- **Kotlin owns the Activity, the Surface, and input.** Android delivers keyboard and
  mouse events to Views, and pointer capture and key interception are simplest there.
  Kotlin forwards small, flat event structs to Rust over JNI. It does no terminal logic.
- **Rust owns rendering, terminal emulation, SSH and input encoding.** It also builds
  and runs on desktop Linux in a debug harness, so most iteration doesn't need the phone.
- **Vulkan** through `ash`. No engine.

### Rust workspace layout
```
rust/
  vrterm-core/       terminal model wrapper, input encoding (pure, unit-tested)
  vrterm-ssh/        russh client, known_hosts, key management, reconnect
  vrterm-text/       font loading, glyph atlas, procedural box/powerline glyphs
  vrterm-render/     Vulkan: terminal texture, lens/composite pass, cursor
  vrterm-android/    cdylib: JNI entry points, thread setup, glue
  vrterm-desktop/    winit dev harness (flat mode + simulated two-eye view)
android/
  app/               Kotlin, Gradle; builds Rust with cargo-ndk via a Gradle task
```

### Key crates
| Need | Choice | Notes |
|---|---|---|
| Vulkan | `ash` | We have only a handful of resources, so allocation is done by hand |
| SSH | `russh` + `russh-keys` | Pure Rust, async (tokio), ed25519 |
| Terminal emulation | `alacritty_terminal` | Proven with tmux and nvim: SGR mouse, true color, scrollback |
| Font rasterizing | `swash` | Grayscale rasterization with hinting control |
| JNI | `jni` | |
| Android build | `cargo-ndk` | arm64-v8a |

---

## 2. Text clarity (the most important section)

Rule: **resample the text as few times as possible. Ideally that's exactly once, at the
final physical pixel.**

1. **Single-resample lens pass.** The usual VR pipeline renders an eye buffer and then
   warps it through the lens distortion, which resamples twice. We don't do that. In the
   final pass, each physical pixel computes (from the lens model) where it lands on the
   virtual monitor and samples the terminal texture there directly. Because the
   monitor is head-locked, this mapping never changes. It can be **precomputed once
   into a lookup texture** (a UV map per eye) and rebuilt only when calibration
   changes.
2. **Per-color-channel sampling.** The lookup is done separately for R, G and B. This
   does two things:
   - It corrects the **chromatic aberration** of cheap lenses (color fringes at the
     edges), which is a big clarity win on Cardboard viewers.
   - On an **LCD with an RGB stripe**, each subpixel can sample at its true position,
     which is a form of subpixel text rendering that stays correct through the lens.
     Whether this helps depends on the subpixel orientation in landscape. We'll check
     with a macro photo of the screen.
3. **Terminal texture rendered at the right density.** About 2× the effective on-screen
   density, with a full mip chain. It's re-rendered only for dirty rows. We'll compare
   filters on the test page: trilinear with LOD bias vs. a small bicubic kernel.
4. **Glyph atlas tuned for tiny sizes.** Hinted grayscale, with optional stem
   darkening or a bolder weight for small sizes. One bundled, open-licensed plain
   monospace font. In M5 we compare a few candidates (e.g. JetBrains Mono, Iosevka,
   Terminus TTF) for legibility at about 7 px cells.
   **Generated procedurally, pixel-aligned to the cell** (no font needed, no seams):
   - Box drawing `U+2500–257F`: tmux borders, nvim splits, btop frames, incl. rounded corners
   - Block elements `U+2580–259F`: half blocks `▀▄▌▐`, eighth blocks `▁▂▃…█`,
     quadrants and shades `░▒▓`. btop meters and graphs use these
   - Braille `U+2800–28FF`: btop's default high-resolution graphs
   - Optional: powerline separators `U+E0B0–E0B3` (simple triangles, cheap to add)
   Nerd Font icons (Private Use Area) render as **blank cells**, not "tofu" boxes, so
   nvim plugins that print icons don't look noisy. Cell widths stay correct.
5. **Use the sharp center of the lens.** Cheap lenses are only sharp near the center.
   The virtual monitor's size and distance are tunable, so we can trade columns for
   sharpness. Slightly curving the monitor keeps column widths even toward the edges.
6. **Gamma-correct blending and a high-contrast default theme.**
7. **Measure, don't guess.** A built-in test page (font-size ramp, 1-px grid, a
   tmux/nvim mock layout) for side-by-side comparisons on your phone.

---

## 3. Lens calibration (no QR code) and head tracking

**No Cardboard SDK in v1.** Its main jobs are head tracking (which we don't need for a
stationary monitor) and reading viewer parameters from a QR code (which you don't
have). Dropping it removes the riskiest dependency: building and linking Google's C++
SDK with the NDK. We'll implement the standard Cardboard lens model ourselves. It's a
small amount of math.

**Calibration screen** (in VR, driven by the keyboard):
- Inter-lens distance (IPD), lens-to-screen distance (field of view), and vertical
  alignment
- Distortion coefficients k1/k2 (a straight-line grid; adjust until the lines look straight)
- Chromatic aberration per channel (adjust until white lines have no color fringes)
- Presets for common generic viewers as starting points. Values are saved per viewer
  profile.

**Optional later: a world-locked mode** using Android's `GAME_ROTATION_VECTOR` sensor
(no SDK needed). This is only worth doing if you want it after trying the stationary
monitor. It costs more because it needs continuous rendering at 120 Hz with head pose
prediction. That would still be affordable on this phone.

---

## 4. Refresh rate and latency

- **120 Hz panel mode.** Use `Surface.setFrameRate(120, FIXED_SOURCE)` and the highest
  `preferredDisplayModeId`. Even though we render only on change, presenting at
  120 Hz means a keystroke echo shows up within about 8 ms of arriving.
- **Render on demand.** The render thread sleeps until the terminal changes (or
  for cursor blink, mouse motion or a settings change). It then records one pass and
  presents. The `FIFO` swapchain uses the minimum image count. **Prerotation** is done in
  our shader so Android's compositor doesn't add a rotation pass.
- **Thermal and battery.** An idle GPU between changes means the phone stays cool for
  long sessions. We keep the screen on and use sustained-performance mode if available.
- **Input path.** Kotlin → JNI → lock-free channel → encoder → SSH write, with no batching.
- **Latency overlay** (hotkey): render time, present timing and SSH round-trip time.
- **End-to-end budget (cable):** BT keyboard (~5–15 ms, the biggest piece) + SSH
  round trip (~1–2 ms) + up to one 120 Hz frame (≤8 ms) + LCD response. That should
  feel close to a local terminal. Wi-Fi adds a few ms and occasional spikes.

---

## 5. Input

### Keyboard (Bluetooth)
- Kotlin overrides `dispatchKeyEvent` and forwards `(keyCode, scanCode, metaState,
  unicodeChar, action, repeat)`. `unicodeChar` comes from `KeyCharacterMap` with
  Ctrl/Alt removed, so your physical layout is respected.
- Rust encodes xterm sequences:
  - Ctrl+letter → control bytes
  - Alt → ESC prefix
  - modified arrows, Home/End, PgUp/PgDn (`CSI 1;5A` …)
  - F1–F12
  - DECCKM application-cursor mode
  - bracketed paste
  - optionally the kitty keyboard protocol later
- No soft keyboard is ever shown.
- **Known risk:** Android may swallow some combos (Meta shortcuts, Alt+Tab). We'll test
  on your phone and add remaps if needed.
- App hotkeys use a configurable prefix that avoids tmux (default `Ctrl+Alt+Shift+…`):
  font ±, monitor size/distance ±, latency overlay, calibration, disconnect.

### Mouse (Bluetooth)
- `requestPointerCapture()` on the SurfaceView gives raw relative motion, buttons and
  wheel, and stops right-click from acting as BACK.
- A virtual cursor is drawn on the monitor and mapped to cells. When tmux or nvim enables
  mouse mode, we send SGR (1006) mouse sequences. Otherwise the wheel scrolls local
  scrollback.

---

## 6. Connection: Wi-Fi or USB-C cable

The app only ever opens a normal TCP SSH connection to a host:port. Each way of
connecting is just a **connection profile**, so supporting the cable needs **no USB code
in the app**. The work is a little laptop-side setup.

| Profile | How it works | Typical extra latency | Setup |
|---|---|---|---|
| **Wi-Fi (default)** | Phone → `laptop-ip:22` on your LAN | 2–10 ms, with occasional Wi-Fi spikes | Give the laptop a fixed/reserved LAN IP or use its mDNS name (`laptop.local`) |
| **USB-C via `adb reverse` (recommended cable option)** | On the laptop: `adb reverse tcp:2222 tcp:22`. The app connects to `127.0.0.1:2222` on the phone, and adb tunnels that over the cable to the laptop's sshd | ~1 ms, very steady | Enable USB debugging on the phone once. We need it for development anyway. Re-run the command after each replug (a small udev rule or script can automate this) |
| USB-C via USB tethering (alternative) | Phone setting "USB tethering" creates a network link over the cable. The app connects to the laptop's address on that link | ~1 ms | Doesn't need developer mode, but the laptop may start routing its internet through the phone unless that link is set to "never default route" |

Cable bonuses: the phone **charges while you use it**, and there's no Wi-Fi jitter.
The app auto-selects: it tries the USB profile first if `127.0.0.1:2222` answers, and
otherwise falls back to Wi-Fi.

Security: on a LAN or cable you don't need to expose anything to the internet. sshd
should still be key-only.

- `russh` client requests a PTY with `TERM=xterm-256color`, `COLORTERM=truecolor` and
  the exact cols/rows, and sends `window-change` on resize.
- **Auth: keys only.** An ed25519 key is generated on the phone, with the private key
  encrypted by an Android Keystore key. The app shows the public key and can share it
  (or you can push it with `adb`) so you can add it to the laptop's `authorized_keys`.
  Password auth is an opt-in fallback for first setup.
- **Host keys:** trust on first use with fingerprint confirmation. A changed key means a hard failure.
- **Resilience:**
  - keepalives
  - fast automatic reconnect that re-runs a startup command (default
    `tmux new -A -s main`), so a Wi-Fi blip or a cable replug drops you back into the
    same session
  - a clear "reconnecting…" banner in VR
- **Mosh:** no longer planned. On a LAN or cable, SSH latency is already low.
- Clipboard: OSC 52 to the Android clipboard (opt-in), and paste with a hotkey.

---

## 7. Milestones

| # | Milestone | Done when |
|---|---|---|
| M0 | **Toolchain and skeleton** | Gradle builds the Kotlin app plus the Rust `.so`. Vulkan clears the screen at 120 Hz on your phone. Desktop harness window opens |
| M1 | **Flat terminal renderer** | Glyph atlas, procedural box drawing, a terminal texture driven by `alacritty_terminal` playing back a recorded nvim/tmux byte stream. Flat on desktop and phone |
| M2 | **SSH + keyboard (flat)** | Connect over Wi-Fi to the old laptop, attach tmux, use nvim and btop on the phone screen with a BT keyboard. **Proves usability before VR** |
| M3 | **Mouse** | Pointer capture, virtual cursor, SGR mouse in tmux/nvim |
| M4 | **Virtual monitor in the viewer** | Side-by-side lens pass using the precomputed per-channel UV map, plus the calibration screen with presets |
| M5 | **Clarity tuning** | Test page; filter, font, stem-darkening and subpixel comparisons; choose the monitor size and distance on your phone and viewer |
| M6 | **Latency and endurance** | Render-on-demand verified, latency overlay, 60-minute thermal/battery session |
| M7 | **Polish** | Profiles and known_hosts UI, key import/export, OSC 52, hotkey config, themes, font import |
| (later) | World-locked mode | Only if wanted after M6 |

Risk is now concentrated in **M5 (how good 720p can look)**. Dropping the Cardboard SDK
removed the main build/integration risk.

---

## 8. Testing

- `vrterm-core`: unit tests for key/mouse encoding against known xterm sequences, plus
  golden tests from recorded byte streams.
- `vrterm-ssh`: integration test against a local `sshd` container.
- Renderer: pixel-exact golden images of the test page in the desktop harness.
- On device: a manual checklist for tmux/nvim (splits, statusline, true color, mouse
  pane resize, Ctrl/Alt combos, Esc latency in nvim).

---

## 9. Open questions

Resolved: US keyboard layout (remaps deferred) · you'll set up `sshd` on the laptop ·
`minSdk` = 35 (Android 15, what your phone runs) ·
sideloaded APK.

