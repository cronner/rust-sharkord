# Architecture

## Overview

The project is a Cargo workspace with four crates and a small web front end.

```
sharkord-core  (no I/O, native + wasm)
   ├── sharkord-native  (HTTP + tRPC WebSocket via tokio)
   │       └── sharkord-app  (Windows desktop client: egui UI + voice/video)
   └── sharkord-wasm  (wasm bindings)
           └── web/  (HTML/CSS/JS client)
```

## sharkord-core

Contains the parts that do not touch the network:

- `model.rs`: server data types (servers, channels, messages, members, roles, ...).
- `protocol.rs`: tRPC message framing and parsing.
- `state.rs`: `ClientState` reducer that turns `SessionEvent` into UI state.
- `html.rs`, `url.rs`, `error.rs`: text/HTML helpers, URL normalization and core errors.

## sharkord-native

- `http.rs`: login, invite and token handling over HTTP, with shared `reqwest` clients per timeout class, upload/download limits and URL redaction in errors.
- `trpc.rs` / `session.rs`: WebSocket tRPC session that emits `SessionEvent`s and accepts mutations/queries. Keep-alive ping, idle/write timeouts and a shutdown signal close the socket and all tasks together; `Session::connect` has an overall timeout.
- `examples/`: small probes (`smoke`, `parity`, `voice_probe`) used during development.

## sharkord-app

The desktop client is a single binary with an egui front end and worker threads.

### UI and state

- `app.rs` holds `SharkordApp`, all views (chat, voice, members, media viewer, settings entry points), search-result parsing and reconnect backoff. Headless layout tests live in `admin.rs` and `user_settings.rs`.
- `worker.rs` owns the engine connection and processes `UiCommand`s (send message, join voice, toggle screen share, toggle camera, ...).
- `config.rs` stores `StoredConfig` and `Prefs` in `%APPDATA%\sharkord-rust\config.json`. Unknown `screen_codec` values are normalized to `h264` on load.

### Voice engine

`voice_engine.rs` connects to the Sharkord server's voice transport through str0m and the mediasoup client protocol:

- `build_rtc` registers Opus, H.264 baseline and AV1 codecs.
- `rtp_capabilities` advertises the client's codecs to the server during transport setup.
- `EngineCommand::StartScreenShare` carries `ScreenQuality`, `CaptureTarget` and `VideoCodec`.
- `capture_thread` grabs frames, feeds the encoder and sends `MediaMsg::VideoTx` to the media loop. If DXGI reports access loss, it rebuilds the grabber and resets the encoder.
- `media_thread` packetizes H.264 (`packetize_h264`, Annex-B) or AV1 (`packetize_av1`, OBU RTP format) and writes RTP via str0m's direct API. Incoming RTCP PLI/FIR (`Event::KeyframeRequest`) sets a force-keyframe flag for the screen or camera thread.
- Remote streams are consumed with `voice.consume`; the negotiated mime type picks `VideoCodec`. Each stream gets its own depacketizer and decoder. The receiver requests a keyframe when a stream is added and repeats it every 2 s until one arrives.
- `decode_thread` decodes to RGBA and stores the newest frame per stream in `SharedFrames`; `FrameWake` wakes the UI, which reuses one texture per stream and updates it with `TextureHandle::set`. A failed decoder is retried after 3 s.

Audio uses Opus (`PT_OPUS = 112`). Screen audio comes from `screen_audio.rs` (WASAPI loopback, all system audio or one process).

### Video codec and capture

`video_codec.rs` wraps Windows Media Foundation and screen capture:

- `H264Encoder` (despite the name, handles H.264 and AV1): enumerates hardware MFTs first, then software MFTs, configures NV12 input and `MFVideoFormat_H264` or `MFVideoFormat_AV1` output, and supports low-latency CBR. AV1 uses the display-remoting scenario hint.
- `H264Decoder` (also handles both): configures by codec, prefers hardware decoders, and decodes to NV12 or RGB32. For AV1 it reads the frame size from the sequence-header OBU and sets it on the output media type, because the Microsoft AV1 decoder rejects a zero-sized output type.
- `DxgiGrabber`: Desktop Duplication for monitors and window rectangles. `capture_video` converts BGRA directly to NV12 when no scaling is needed and returns an optional 960x540-max preview.
- `ScreenGrabber` / `WindowGrabber`: GDI fallback.
- `CaptureGrabber` / `MonitorGrabber`: dispatch used by the capture thread.
- BGRA to NV12 uses BT.601 limited range in fixed point and is split across cores.

### AV1 RTP details

- The Media Foundation AV1 encoder emits low-overhead OBUs with size fields. `av1_parse_obus` splits them; `av1_obu_to_rtp_element` clears the size bit and removes the leb128 length; `av1_rtp_element_to_obu` rebuilds them.
- `packetize_av1` sends one OBU element per packet (`W=1`), fragments large OBUs across packets with `Y`/`Z` flags, sets `N=1` on the first packet of a keyframe that starts with a sequence header, sets the marker on the last packet and skips temporal delimiter, tile-list and padding OBUs.
- `Av1Depacketizer` handles both `W=0` (leb128-length elements) and `W>0`, rejoins fragments, prepends a temporal delimiter (`12 00`) and returns one temporal unit per RTP timestamp.
- The encoder keeps the latest sequence-header OBU and re-inserts it into every keyframe after the temporal delimiter if the encoder did not include it.

### Known limitations

- H.265 is not available because mediasoup removed it (it could not handle keyframes correctly), so the server's media router does not offer `video/H265`.
- Incoming RTCP PLI/FIR keyframe requests from viewers set a force-keyframe flag for the screen or camera encoder, so recovery does not wait for the 2-second keyframe timer. This is not yet verified against a live server.
- AV1 has been verified locally (encode, RTP roundtrip, decode) but not against a live Sharkord server and a second viewer. Newer mediasoup versions may need extra keyframe signaling for AV1.
- Screen sharing at 4K60 needs a raised bitrate and a hardware encoder for smooth results.

## sharkord-wasm and web

`sharkord-wasm` exposes `sharkord-core` functions to JavaScript through a small string-based API. `web/app.js` provides the browser transport (HTTP + WebSocket) and a minimal chat UI, and loads `sharkord_wasm.wasm`.

## Diagnostics

- `--voice-test <base_url>`: connects two clients, joins a voice channel and verifies voice, screen sharing and screen audio end to end.
- `--decode-test <path>`: decodes a local media file headlessly and prints details.
