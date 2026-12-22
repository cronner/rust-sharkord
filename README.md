# Rust Sharkord

A native desktop client for [Sharkord](https://github.com/Sharkord), written in Rust, plus a shared Rust core that also runs in the browser as WebAssembly. The client works against a normal Sharkord server without server changes.

## Features

- Login with username/password or invite, server password support, config saved under `%APPDATA%\sharkord-rust\config.json`
- Password recovery: "Glemt adgangskode?" on the login card resets the password with a recovery code or a one-time code from an admin. A recovery code is shown once when a new account is created or after a reset, and can be made under Settings → Password (the server can turn recovery codes off). Admins with the "Reset user passwords" permission can make reset codes for other users. Not yet verified against a live server.
- Text channels, messages, replies, reactions, attachments (view, download and upload files in the chat), emojis and image/video viewer
- The server logo from `/info` is shown in the sidebar header and refreshes when the server settings change
- Disk cache under `%APPDATA%\sharkord-rust\cache` for attachments and for avatars, banners, server logos and emojis, with a 512 MB limit per cache; the oldest files are removed first. The cache stays across restarts, and old files in `%TEMP%\sharkord-rust` are moved there at startup.
- Voice channels with microphone capture, per-user volume and local mute/volume, plus optional short sounds when you mute or unmute your microphone or sound (on by default; turning sound off also mutes the microphone and turning it on restores it, like the web client; while both are muted, unmuting the microphone turns both back on); joining while you are in a call on another tab or device asks before it moves the call here, and while the call runs there the mic and sound icons at the bottom left follow that call and cannot be changed from this client. If the media connection drops (network change or waking from sleep), the client leaves and rejoins the same voice channel automatically (up to three tries) and updates the call view when the join fails for good; screen sharing and camera must be started again. This reconnect has not yet been verified against a live server with a real network drop
- Voice quality: microphone bitrate (64–320 kbit/s, default 128), stereo microphone for stereo sources, and bitrate for shared screen sound (default 128 kbit/s). These apply the next time you join a voice channel; not yet verified live with a real device and server
- When the automatic bandwidth adjustment needs to save internet, choose what is lowered first: only the bitrate (automatic), resolution and frame rate together (balanced), keep the frame rate and lower the resolution, or keep the resolution and lower the frame rate
- Camera sharing (H.264)
- Screen sharing with system audio (WASAPI loopback) and per-app audio capture
- Codec choice for screen sharing: H.264 or AV1, hardware or software encoding through Windows Media Foundation
- Dynamic bitrate for screen sharing and camera: the bitrate follows the bandwidth estimates the server sends for the viewers and never goes above the chosen maximum. It is on by default and can be turned off under Settings → Devices. Not yet verified in a live call with a real viewer.
- Light update check: at startup and from Settings → Other the client asks GitHub Releases for the newest version and shows a message with a link to the download page when a newer version exists. It never downloads or installs anything itself.
- Server admin views: channels, roles, settings, plugins and plugin catalog
- Danish UI by default with English as an option in settings, and short explanations for each setting
- Minimize or close to the Windows system tray, with a tray icon menu, unread badge, Windows notifications and optional start with Windows
- Chat attachments: pick one or more files with the paperclip button, review them above the message box and send them with or without text; picked files stay with their channel when you switch channels
- Windows installer with Start Menu shortcut and uninstaller

## Repository layout

| Path | Description |
| --- | --- |
| `crates/sharkord-core` | Platform-independent core: models, tRPC framing, login shaping, state reducer and HTML helpers |
| `crates/sharkord-native` | Native transport: HTTP login and tRPC over WebSocket (tokio) |
| `crates/sharkord-app` | Native Windows desktop client (eframe/egui UI, voice/video engines, audio, admin, settings) |
| `crates/sharkord-wasm` | `sharkord-core` compiled to WebAssembly with a thin JS transport |
| `web/` | Small browser client that loads `sharkord_wasm.wasm` |
| `assets/` | App icon (`sharkord.ico`, `sharkord.png`) used by the exe, installer and shortcuts, plus `make_icon.py` that regenerates it from the logo in `branding.rs` |
| `installer/` | Inno Setup script (`Sharkord.iss`) and build script (`build.ps1`) for the Windows installer |
| `docs/` | Architecture and protocol notes; local analysis reports go in `docs/reports/` (ignored by git) |
| `CHANGELOG.md` | Version history of the most important changes |

## Requirements

- Windows 10/11 (the desktop client uses Win32, Direct3D 11/DXGI, WASAPI and Media Foundation)
- Rust stable with the MSVC or GNU Windows toolchain
- Optional, for the web client: `rustup target add wasm32-unknown-unknown`

## Build and run

```bash
cargo build --release -p sharkord-app
./target/release/sharkord-app.exe
```

### Windows installer

The installer is built with Inno Setup 6.3 or newer. Install it once (current user, no admin):

```powershell
winget install --id JRSoftware.InnoSetup -e --scope user
```

Then build the app and the installer:

```powershell
powershell -ExecutionPolicy Bypass -File installer/build.ps1
```

The script reads the version from `Cargo.toml`, builds `sharkord-app`, copies the exe to `dist\Sharkord.exe` and writes `dist\Sharkord-Setup-<version>.exe`. Use `-SkipBuild` to package an existing `dist\Sharkord.exe`, or `-Iscc <path-to-ISCC.exe>` if Inno Setup is installed in a non-standard folder. The exe embeds the app icon and version info through `crates/sharkord-app/build.rs`; if the drawn logo in `branding.rs` changes, regenerate `assets/sharkord.ico` and `assets/sharkord.png` with `python assets/make_icon.py` (needs Pillow).

The installer sets up Sharkord for the current user without admin rights by default (`%LOCALAPPDATA%\Programs\Sharkord`); the wizard also offers an all-users install. It creates a Start Menu shortcut, an optional desktop shortcut, and an uninstall entry. Settings, login and the disk cache stay in `%APPDATA%\sharkord-rust` and are not removed by uninstall.

Version numbers follow the release date like Home Assistant: `YYYY.M.PATCH`. The first release in a month ends in `.0` (for example `2026.12.0`), and each later release in the same month increases the last number (`2026.12.1`, `2026.12.2`, ...). The single source is the workspace version in `Cargo.toml`; the exe, the login screen and the installer file name all use it.

The voice self-test and media tools are built into the same binary:

```bash
# End-to-end voice test against a Sharkord server
./target/release/sharkord-app.exe --voice-test http://127.0.0.1:4992

# Decode a local media file headlessly
./target/release/sharkord-app.exe --decode-test <path>
```

### Web client

```bash
cargo build -p sharkord-wasm --target wasm32-unknown-unknown --release
copy target\wasm32-unknown-unknown\release\sharkord_wasm.wasm web\
```

Serve the `web` folder with any static web server and open `index.html`.

The web client is a small supplement to the desktop client: it supports login, the channel list, messages, the member list and mark-as-read. It has no voice, video, attachments, uploads, threads, reactions or settings.

## Releases and code signing

Installers and builds are published on [GitHub Releases](https://github.com/cronner/rust-sharkord/releases) without a commercial code signing certificate. Windows may therefore show the SmartScreen warning “Windows protected your PC” the first time you run the installer or the exe. Click “More info” and “Run anyway” to continue, or build the client from source with the steps above.

Every `installer/build.ps1` run writes `dist\SHA256SUMS.txt` with the SHA-256 hash of the installer and the exe. The same hashes are published with each release. Compare the hash of your download with them:

```powershell
Get-FileHash .\Sharkord-Setup-*.exe -Algorithm SHA256
```

The product name and product version (Product version / Produktversion) in the file properties show which release a file belongs to.

See [CHANGELOG.md](CHANGELOG.md) for the most important changes in each version.

## Tests

```bash
cargo test -p sharkord-app --release h264_
cargo test -p sharkord-app --release av1_
cargo test -p sharkord-app --release rtp_tests
cargo test -p sharkord-app --release layout_tests
cargo test -p sharkord-app --release bgra_to_nv12_and_preview
```

Some tests need a screen, camera, audio device or a connected server and skip themselves with a message when the hardware is not available. The full `cargo test -p sharkord-app` includes a known, unrelated `screen_audio` failure in some environments, so run focused tests.

## Screen sharing and codecs

- **H.264** works with every Sharkord client and is the default.
- **AV1** is supported by the client and allowed by the server's media router, but every viewer must be able to decode AV1. AV1 encoding needs a working AV1 encoder on the sending PC (hardware on AMD/Intel GPUs, or a software encoder if Windows provides one). Live AV1 forwarding has not been verified against a real server yet.
- **H.265/HEVC** is not supported. mediasoup has removed H.265 because it could not handle keyframes correctly, so the Sharkord server's router does not offer `video/H265`. This cannot be enabled in the client or by configuration.
- Viewers can ask for a new keyframe (RTCP PLI/FIR). The client then forces the next encoded frame from the screen or camera encoder to be a keyframe instead of waiting for the next periodic keyframe. This is not yet verified against a live server.
- 4K screen sharing at 60 fps needs a higher bitrate than the default 4500 kbit/s for good quality; raise "Maks. internetbrug" when needed.
- Dynamic bitrate lowers the video bitrate when the viewers' network cannot carry the chosen quality and raises it again afterwards. It uses the bandwidth estimates the server forwards from the viewers (REMB); without estimates the chosen bitrate is kept. The adaptation has not yet been verified in a live call with a real viewer.

## Known limitations

- Voice uses direct UDP between the client and the server's media ports. There are no STUN or TURN servers, so on some networks (for example strict firewalls or symmetric NAT) voice cannot connect.
- There is no echo cancellation: use a headset, or lower the speaker volume, to avoid hearing yourself.
- Lost voice/video packets are not retransmitted (no NACK); packet loss shows as short audio or video glitches. Viewers can request a new keyframe.
- Screen sharing and camera lower the video bitrate automatically only when the server sends bandwidth estimates for the viewers; there is no other congestion control.
- New versions are not installed automatically: the client only checks GitHub Releases (when it starts and from Settings → Other) and shows a message with a link to the download page.
- If “minimize to tray” is turned off, a normally minimized (taskbar) window could use a full CPU core until it was restored (seen with eframe 0.31 / winit 0.30; not re-checked with eframe 0.38, which still uses winit 0.30): the window library stopped painting the minimized window while repaint requests kept queueing. With the default settings the window is moved off-screen instead, and the app stays idle in the tray.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the video pipeline and [AGENT.md](AGENT.md) for notes for coding agents.

## Credits

Sharkord and its protocol belong to the Sharkord project. This repository is an independent Rust client.

## License

MIT, see [LICENSE](LICENSE).
