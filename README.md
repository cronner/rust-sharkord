# Rust Sharkord

A native desktop client for [Sharkord](https://github.com/Sharkord), written in Rust, plus a shared Rust core that also runs in the browser as WebAssembly. The client works against a normal Sharkord server without server changes.

## Features

- Login with username/password or invite, server password support, config saved under `%APPDATA%\sharkord-rust\config.json`
- Text channels, messages, replies, reactions, attachments, emojis and image/video viewer
- Voice channels with microphone capture, per-user volume and local mute/volume
- Camera sharing (H.264)
- Screen sharing with system audio (WASAPI loopback) and per-app audio capture
- Codec choice for screen sharing: H.264 or AV1, hardware or software encoding through Windows Media Foundation
- Server admin views: channels, roles, settings, plugins and plugin catalog
- Danish UI by default with English as an option in settings, and short explanations for each setting

## Repository layout

| Path | Description |
| --- | --- |
| `crates/sharkord-core` | Platform-independent core: models, tRPC framing, login shaping, state reducer and HTML helpers |
| `crates/sharkord-native` | Native transport: HTTP login and tRPC over WebSocket (tokio) |
| `crates/sharkord-app` | Native Windows desktop client (eframe/egui UI, voice/video engines, audio, admin, settings) |
| `crates/sharkord-wasm` | `sharkord-core` compiled to WebAssembly with a thin JS transport |
| `web/` | Small browser client that loads `sharkord_wasm.wasm` |
| `docs/` | Architecture and protocol notes |

## Requirements

- Windows 10/11 (the desktop client uses Win32, Direct3D 11/DXGI, WASAPI and Media Foundation)
- Rust stable with the MSVC or GNU Windows toolchain
- Optional, for the web client: `rustup target add wasm32-unknown-unknown`

## Build and run

```bash
cargo build --release -p sharkord-app
./target/release/sharkord-app.exe
```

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

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the video pipeline and [AGENT.md](AGENT.md) for notes for coding agents.

## Credits

Sharkord and its protocol belong to the Sharkord project. This repository is an independent Rust client.

## License

MIT, see [LICENSE](LICENSE).
