# vrterm Android app

Kotlin shell (`app/`) plus the Rust library `libvrterm.so` (crate `../rust/vrterm-android`).

## Build

Requirements: Android SDK at `~/Android/Sdk` (`platforms;android-37.0`, `build-tools;37.0.0`,
`ndk;30.0.16248370`), JDK 21 installed (Gradle picks it automatically via
`gradle/gradle-daemon-jvm.properties`), Rust with the `aarch64-linux-android` target and
`cargo-ndk`.

```sh
cd android
./gradlew assembleDebug        # -> app/build/outputs/apk/debug/app-debug.apk
```

`assembleDebug` runs the `:app:cargoNdkBuild` task first, i.e.

```sh
ANDROID_NDK_HOME=<sdk>/ndk/30.0.16248370 CARGO_TARGET_DIR=../rust/target-android \
  cargo ndk -t arm64-v8a -P 35 -o app/build/rustJniLibs build --release -p vrterm-android
```

and adds `app/build/rustJniLibs/arm64-v8a/libvrterm.so` to the APK. Override the cargo binary
with `CARGO=...` and the target dir with `VRTERM_CARGO_TARGET_DIR=...`.
`local.properties` (`sdk.dir=...`) is machine-specific and not meant to be committed.

For the Android emulator (x86_64 image) add the x86_64 library too (needs
`rustup target add x86_64-linux-android`):

```sh
./gradlew assembleDebug -PvrtermAbis=arm64-v8a,x86_64
```

## Install and run

```sh
adb devices                                   # phone via Wireless debugging
adb install -r app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n dev.vrterm/.MainActivity
adb logcat -s vrterm                          # status, layout, fps / GPU stats
```

## First-run setup

1. **Laptop: enable sshd** (key-only login is enough), e.g. Arch
   `sudo systemctl enable --now sshd`, Debian/Ubuntu `sudo apt install openssh-server`.
   Install `tmux` (the default startup command is `tmux new -A -s main`).
   Give the laptop a fixed LAN IP or use its mDNS name (`laptop.local`).
2. **Phone: open vrterm → "Generate key".** This creates an ed25519 key. The private key is
   stored in app-private files, encrypted with an AES-256-GCM key held by the Android
   Keystore. The screen shows the fingerprint and the `authorized_keys` line.
3. **Authorize the key:** "Copy public key" or "Share public key" (e.g. to a messenger or
   mail), then on the laptop append the line to `~/.ssh/authorized_keys`
   (`chmod 700 ~/.ssh; chmod 600 ~/.ssh/authorized_keys`).
4. Enter host, port (22), user and the startup command (empty = login shell), then
   **Connect**. On the first connection a dialog shows the host's SHA256 fingerprint.
   Compare it with `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub` on the laptop and
   tap **Accept**. If you don't answer within 60 s, the key is rejected. Trusted keys are
   kept in the app's `files/known_hosts`. A *changed* host key is a hard failure: you get
   an error on the connection screen. If the change is legitimate, use "Forget all known
   host keys".
5. If tmux shows `_` instead of block/box/braille characters, the remote command has no
   UTF-8 locale. Non-login `exec` sessions don't source `/etc/profile`. Use
   `tmux -u new -A -s main` as the startup command or set `LANG` for sshd sessions
   (`SetEnv LANG=C.UTF-8` in `sshd_config`, or `~/.ssh/environment`).

The terminal screen is landscape and full screen, either in **VR viewer mode** (the
default, see [VR mode](#vr-mode-phone-in-a-headset)) or **flat** (the phone screen as a
normal terminal). Connection status,
reconnect attempts and errors are printed into the terminal as `[vrterm] …` lines. After
a drop the app reconnects automatically and re-runs the startup command, which re-attaches
tmux. When the session ends (exit, tmux detach, authentication failure), press Enter to
reconnect or Esc to go back.

## Keyboard and mouse

A Bluetooth keyboard is sent to the host as xterm-256color input (US layout): Ctrl, Alt,
Shift, Meta (acts like Alt), arrows, Home/End, PgUp/PgDn, Insert/Delete, F1–F12, Esc, Tab,
Enter, Backspace, and key repeat. Typing scrolls back to the live screen.

App hotkeys (**Ctrl+Alt+Shift** + key):

| Key | Action |
|---|---|
| `=` / `+` | cell height +1 px (text bigger; persisted). Default 16 px |
| `-` | cell height −1 px |
| `R` | reconnect now |
| `Q` | disconnect and return to the connection screen |
| `V` | paste the Android clipboard (bracketed paste when the app enabled it) |
| `G` | toggle stats mode: continuous rendering, logcat fps / frame-interval / GPU time once per second |
| `F` | switch flat ↔ VR for this session (the default is the switch on the connection screen) |
| `C` | open / close the viewer calibration screen (closing with `C` = cancel) |

In VR mode `=` / `-` change the character size on the virtual monitor (the monitor keeps its
size, so you get fewer / more columns and rows); the value is saved with the calibration.

Back (including a mouse right-click without pointer capture) is ignored, so the terminal
can't be closed by accident. Use `Q`, or Home.

**Mouse:** the view holds pointer capture. Relative motion moves a virtual pointer, drawn
as an orange cell outline. It hides while you type. Clicks, drags and the wheel are sent as
mouse reports (SGR etc.) when the remote app enabled mouse tracking (tmux `set -g mouse on`,
nvim `set mouse=a`). Otherwise the wheel scrolls local scrollback, or sends arrow keys in
full-screen apps (alternate scroll). Shift+wheel always scrolls locally.

**Clipboard:** OSC 52 writes from the remote (e.g. nvim/tmux yank) go to the Android
clipboard when the switch on the connection screen is on (the default). Inside tmux this
needs `set -g set-clipboard on` in `~/.tmux.conf`. The default `external` drops OSC 52
written by programs running in tmux.

### Esc leaves the app / goes to the home screen
Some cheap Bluetooth keyboards send Android's **Home** key (from a separate
"Consumer Control" device) instead of Escape while they're in "Android mode".
Android never delivers Home to apps, so vrterm can't fix this. Switch the
keyboard to **Windows mode** (often Fn+W); Esc is then a real Escape. Ctrl+[
also sends Escape. To check what a key sends: `adb shell getevent -l`.

## Rendering

VR mode draws a precomputed distortion mesh (64×64 cells per eye; every vertex carries the
terminal-texture position separately for red, green and blue) instead of a per-pixel
lookup texture, so a frame is one cheap pass. The terminal texture has a mip chain that is
regenerated only when the terminal content changes.

Rendering is on demand: frames are drawn only for terminal output, input, cursor blink
(530 ms, paused while typing), the end of a synchronized update, and surface/setting
changes. The display is set to its highest refresh mode (120 Hz on the moto g). The
swapchain uses Vulkan pre-rotation, so the compositor never rotates. Hotkey `G` shows
whether frames keep up with the display rate.


## VR mode (phone in a headset)

In VR mode the screen shows a **head-locked virtual monitor**: one image per eye, side by
side, pre-distorted for the lenses (it looks barrel-shaped / "pillow"-shaped on the bare
phone, and colored fringes at the edges are the chromatic-aberration pre-correction; both
cancel out through the lenses). The monitor does not move with your head; it is like a
screen strapped to your face. Mouse pointer, keyboard and all hotkeys work as in flat mode.

* Connection screen → **"Start in VR viewer mode"** chooses the default (on by default).
  `Ctrl+Alt+Shift+F` switches for the current session.
* Connection screen → **"Calibrate viewer"** opens the calibration screen without
  connecting. During a session use `Ctrl+Alt+Shift+C`.
* The terminal size in VR follows from the monitor size and the text density: by default
  the font is chosen so the monitor is about 80 columns wide. `Ctrl+Alt+Shift+=` / `-`
  make the text bigger / smaller.
* Settings are stored in the app's SharedPreferences file `vr` (key `lens`, a readable
  `key=value` text; `defaultVr`). Your connection profile and SSH key are untouched.

The phone's screen size comes from Android's DPI values (moto g 5G 2024: 268.9 × 269.4 dpi
→ 152.3 × 67.9 mm). If they are wrong for your phone, set "Screen width" in calibration.

### Calibrating your headset, step by step

The calibration screen shows, for each eye, a **white grid** that covers everything the
lens can show, a **bright crosshair** on each lens's optical axis, and in the middle the
**virtual monitor** (outlined by a frame) with the parameter list. The small yellow `┼`
is the center of the monitor.

Keys: **Up/Down** select a parameter, **Left/Right** change it (hold **Shift** for 10×
steps), **P** next preset, **Backspace** reset the selected parameter to the preset's
value, **Enter** save and leave, **Esc** cancel (everything back as it was).

Your headset (a phone holder with adjustable lenses, no published lens data) starts from
the **"Generic headset"** preset. Work through these steps in order, phone in the headset,
keyboard in your lap:

0. **Adjust the physical lenses first.** Put the phone in the holder centered left/right
   (the split between the two images must be exactly at the headset's middle divider).
   * **Focus** (lens distance knob / slider, if your headset has one): turn it until the
     text of the parameter list is as sharp as it gets. Do this for your eyes (with
     glasses if you wear them while using it). It is the biggest single clarity factor.
   * **IPD slider** (lens spacing, if present): adjust until the two crosshairs merge
     into one cross and the view is comfortable with both eyes open. If you can't get a
     single cross, get it as close as possible and fix the rest in software (step 1).

   Only then fine-tune in software. If you move the physical lenses later, repeat
   steps 1–4.

1. **Inter-lens distance** (lens centers on the screen). Close your left eye: the right
   eye's crosshair must be in the middle of what you see through the right lens (equal
   amounts of grid left and right of it). Then check the left eye. If both crosses sit
   too far towards your nose, increase the value; too far out, decrease. Range 40–80 mm.
2. **Lens vertical alignment / tray-to-lens.** Same check vertically. "center" suits
   clamp-style holders (the phone is centered vertically); "bottom" is for Cardboard-style
   viewers where the phone rests on a tray, then tune "Tray-to-lens" until the cross is
   vertically centered in each lens.
3. **Screen-to-lens distance.** Sets how strongly the lens magnifies (the field of view).
   With adjustable-focus lenses this changes when you refocus. Adjust so the grid cells
   look square and equally sized near the center of the view, and so that the monitor's
   size feels right. Typical 35–45 mm (range 20–80).
4. **Distortion k1, then k2.** Look at the grid lines: they must look **straight**.
   * k1 mainly affects the middle area. Lines bending inward towards the center, so the
     grid looks like a pincushion (corners pulled out) → **increase** k1 (the lens is
     stronger than modelled). Lines bulging outward like a barrel → **decrease** k1.
   * k2 affects the outer edges: fix lines that are straight in the middle but bend near
     the edge of the lens.
   Move your eyes, not your head, and look along a line from the center to the edge.
5. **Chromatic aberration (red, blue).** Look at a white grid line near the edge of the
   view. A red fringe on one side and a blue fringe on the other is the lens's color
   error. Change "Chroma blue scale" until the blue fringe disappears, then "Chroma red
   scale" for the red fringe. If the fringe gets worse, go the other way. Values are
   close to 1.000 (steps of 0.001). A perfect result is crisp white lines everywhere.
6. **Lens FOV limit.** Blacks out the blurry outer part of the lens image. Reduce it until
   the edge of the visible area is just outside the region you can see sharply.
7. **Eye separation and monitor distance** (stereo depth). With both eyes open the
   monitor (its frame and the yellow `┼`) must look like *one* monitor, not doubled.
   "Eye separation" is your IPD (63 mm is average); "Monitor distance" is how far away the
   monitor appears (1.5 m default). If you see two monitors side by side, change eye
   separation; if fusing is tiring, try a larger distance.
8. **Monitor size and placement.** "Monitor width" (degrees) trades columns for
   sharpness: the lens is sharpest in the middle, so a smaller monitor looks crisper but
   holds fewer columns at the same text size. "Monitor vert. off." moves it up/down to
   the sharpest spot. "Monitor curvature" (0 = flat … 1 = cylinder around your head)
   keeps the edge columns as wide as the middle ones. "Monitor aspect" sets the number of
   rows.
9. **Text quality (optional, for experimenting).** "Text density" = terminal texels per
   screen pixel at the monitor center (1.5 default; higher = finer glyph shapes but more
   blur from minification). "Texture filter": `trilinear` (mipmaps, default),
   `catmullrom` (sharper bicubic), `bilinear`. "Mip LOD bias" (trilinear only): more
   negative = sharper but more shimmering.
10. Press **Enter** to save. From a session you return to the terminal; from the
    connection screen the calibration closes.

Presets (`P`): "Generic headset" (63 mm lenses, centered, k1 0.25 / k2 0.20, mild color
correction; a rough starting point), "Cardboard v2" and "Cardboard v1" (Google's published
viewer profiles: 64 mm / 39 mm / k1 0.34 k2 0.55, and 60 mm / 42 mm / k1 0.441 k2 0.156,
lenses 35 mm above the tray).

### Debugging VR on the phone

```sh
# calibration screen without connecting, with the stats log (continuous rendering):
adb shell am start -n dev.vrterm/.VrActivity --ez calibrate true --ez stats true
adb logcat -s vrterm     # "VR layout: …" and once per second "gpu … (term + wait + comp)"
adb exec-out screencap -p > vr.png
```

`--ez vr false` forces flat mode for one start. In the stats line, `comp` is the GPU time
of the composite pass alone; `wait` is time the GPU waited for the compositor to release
the swapchain image (not rendering work).

The desktop harness renders the same VR composite without a phone:
`vrterm-desktop --headless --vr --demo nvim --out vr.png` (1612×720; `--calib` for the
calibration screen, `--preset NAME`, `--lens FILE` with a saved `key=value` config,
`--filter trilinear|catmullrom|linear`, `--uvmap` for the exact per-pixel reference map).
In the window (`vrterm-desktop --vr --demo nvim`), `Ctrl+Alt+Shift+C` opens the
calibration screen and `F` switches flat/VR.
