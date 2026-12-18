# AGENT.md

Notes for coding agents that work on this repository.

## Ground rules

- The server must not be changed. Work only in this client. If a feature needs a server-side capability (for example H.265, which the mediasoup router does not allow), report it instead of faking support.
- Build only what was asked. Do not add extra pages, backends, analytics or refactors.
- Use libraries only if the project already uses them.
- The UI is in Danish. Every setting needs a short explanation in simple Danish.
- If a UI change was not visually checked, say so in the final report.
- Do not overwrite or kill a running user session (`dist\Sharkord.exe`) without telling the user first.
- Put temporary files in the system temp folder, not in the repository, and remove them when done.

## Build and checks

Use the toolchain on `PATH`:

```bash
export PATH="$HOME/.local/mingw64/mingw64/bin:/tmp/cmake-3.31.6-windows-x86_64/bin:$HOME/.cargo/bin:$PATH"
```

Common checks:

```bash
cargo check -p sharkord-app
cargo test -p sharkord-app --release h264_
cargo test -p sharkord-app --release av1_
cargo test -p sharkord-app --release rtp_tests
cargo test -p sharkord-app --release layout_tests
cargo build --release -p sharkord-app
```

- Run focused tests only. The whole `cargo test -p sharkord-app` suite has a known, unrelated `screen_audio` failure; do not weaken or skip assertions to hide it.
- `layout_tests` verify that admin and settings windows fit small screens. Run them after UI layout changes.
- After a release build, optionally copy `target/release/sharkord-app.exe` to `dist/Sharkord.exe`.
- On Windows use Git Bash with POSIX syntax (`cp`, `rm`, `grep`). Native switches such as `/nologo` need `MSYS2_ARG_CONV_EXCL='*'` or a `.ps1` wrapper.

## Code map

- `crates/sharkord-core`: no I/O; models, tRPC framing, login request shaping, state reducer. Compiles for native and `wasm32-unknown-unknown`.
- `crates/sharkord-native`: HTTP login and tRPC WebSocket transport.
- `crates/sharkord-wasm`: wasm bindings around `sharkord-core`; JS transport lives in `web/app.js`.
- `crates/sharkord-app/src/main.rs`: entry point and diagnostic modes (`--voice-test`, `--decode-test`).
- `app.rs`: egui application shell, views, controls, layout tests.
- `worker.rs`: background worker that receives `UiCommand` and drives the voice engine; chooses the screen codec from saved prefs.
- `config.rs`: saved config and preferences (`%APPDATA%\sharkord-rust\config.json`).
- `voice_engine.rs`: str0m WebRTC transport to Sharkord's mediasoup server, RTP packetization/depacketization (H.264 and AV1), capture/camera/decode threads, `EngineCommand` and `EngineEvent`.
- `video_codec.rs`: Media Foundation H.264/AV1 encoder and decoder, DXGI/GDI screen and window capture, BGRA to NV12 conversion, preview downscaling, SPS/AV1 sequence-header helpers.
- `audio_engine.rs`: microphone capture (cpal) and Opus encoding/decoding.
- `screen_audio.rs`: WASAPI loopback for system audio and per-process audio capture.
- `admin.rs`, `user_settings.rs`, `media.rs`, `images.rs`, `emojis.rs`, `icons.rs`, `branding.rs`, `gpu.rs`.
- `voice_selftest.rs`: end-to-end voice test used by `--voice-test`.

## Video pipeline

- Continuous screen sharing captures with DXGI Desktop Duplication (`DxgiGrabber::capture_video`), converts BGRA straight to NV12 (`bgra_to_nv12`) and only builds a small RGBA preview (max 960x540) about every 66 ms for the local UI.
- If the capture is scaled down, the path is BGRA to scaled RGBA, then NV12.
- `H264Encoder`/`H264Decoder` handle both H.264 and AV1 through `VideoCodec`; the names are historical.
- AV1 uses low-overhead OBU streams. `packetize_av1` and `Av1Depacketizer` implement the AV1 RTP payload format (aggregation header, W/Z/Y/N bits, fragmentation, W=0 receive). `N=1` and `Z=0` are set on the first keyframe packet.
- The AV1 sequence-header OBU is kept and inserted into every keyframe. On receive, the decoder reads frame size from the sequence header and waits for a keyframe before configuring itself. Decoders are created per remote stream key.
- AV1 has been tested locally (encode, RTP roundtrip, decode with farver) but not yet end-to-end against a live server and another client.
- `TemporalDelimiter` and tile-list/padding OBUs are stripped for RTP and a temporal delimiter (`12 00`) is added before decoding.
- Codec preference comes from `Prefs.screen_codec` (`h264` or `av1`). Unknown values fall back to H.264 on load.

## Voice and protocol notes

- Voice uses str0m with Opus (`PT_OPUS = 112`) and H.264 baseline (`PT_H264_BASELINE = 102`); AV1 uses payload type 105. `build_rtc` and `rtp_capabilities` must include any codec the server should negotiate.
- The server is mediasoup. Its router allows video/VP9, video/VP8, video/H264 (`42e01f`, `640032`, `4d0032`) and video/AV1, plus audio/opus. There is no video/H265.
- The server forwards media packets and does not transcode, so both sender and viewer must support the chosen codec.
- Remote screen/camera audio uses the same `Audio`/`Video` receive map keyed by stream key; keep one decoder and one depacketizer per stream.

## Style

- Keep comments short and useful; explain non-obvious platform quirks (for example why Media Foundation needs a frame size on AV1 output types).
- Keep the existing module structure and naming so diffs stay small.
- Do not commit generated build output (`target/`, `dist/`).
