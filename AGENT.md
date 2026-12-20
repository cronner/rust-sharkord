# AGENT.md

Guide for AI agents working on Rust Sharkord. It covers how the repository is
organized, where code belongs, how to check a change, what the client can and
cannot do today, and the conventions the project follows. For the video/voice
pipeline in depth see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md); for features
and build steps see [README.md](README.md).

Core principle: **no over-engineering**. Follow the existing pattern, add the
smallest thing that works, and do not add abstractions or dependencies for a
single call site. The Sharkord server is the source of truth; this repository
is only a client.

## Ground rules

- **The server must not be changed.** Work only in this client. If a feature
  needs a server-side capability that does not exist (for example H.265, see
  "Codec, simulcast and SVC status", or server plugins such as music and
  IPTV), report it instead of faking support.
- **Build only what was asked.** Do not add extra pages, backends, analytics or
  refactors.
- **Use libraries only if the project already uses them.**
- **Search first.** Before you write anything, look for an existing helper,
  state field, command or pattern that already does it. Check `app.rs` before
  adding UI logic; it is large and most widgets already exist in some form.
- **Keep existing files, branches, credentials, processes and configuration.**
  Do not overwrite or kill a running user session (`dist\Sharkord.exe`) without
  telling the user first. Do not join a voice call in a running app when the
  user is already in one.
- **Do not commit or push unless the user asks.** Do not commit generated build
  output (`target/`, `dist/`). The one tracked build artifact is
  `web/sharkord_wasm.wasm`; update it together with `sharkord-core` or
  `sharkord-wasm` changes.
- Put temporary files in the system temp folder, not in the repository, and
  remove them when done.
- **Say what you did not verify.** If a UI, voice or video change was not
  checked in the running app against a real server, say so in the final report.

## Repository layout

Cargo workspace with four crates and a small browser client:

| Path | What it is | Constraints |
| --- | --- | --- |
| `crates/sharkord-core` | Models, tRPC framing, login shaping, HTML/URL helpers and the `ClientState` reducer (`SessionEvent` -> UI state) | No I/O, no threads, no UI. Must compile for native and `wasm32-unknown-unknown`. |
| `crates/sharkord-native` | Tokio transport: HTTP login/info/uploads/fetch (`http.rs`), tRPC v11 over a single WebSocket (`trpc.rs`), `Session` (`session.rs`), `NetError` (`error.rs`) | Only moves bytes and runs the session. Protocol and state stay in core. |
| `crates/sharkord-app` | Windows desktop client: eframe/egui UI, worker, voice/video engines, audio, admin and user settings | Platform code uses `unsafe` Win32, DXGI, WASAPI and Media Foundation APIs. See the code map below. |
| `crates/sharkord-wasm` | `sharkord-core` compiled to WebAssembly behind a small string/JSON ABI (`shark_alloc`, `shark_dispatch`, ...) | No wasm-bindgen; the raw-pointer ABI functions are the only `unsafe` outside `sharkord-app`. JS lives in `web/app.js`; the tracked artifact `web/sharkord_wasm.wasm` is updated with core/wasm changes. |
| `web/` | Minimal browser client that loads the wasm module | Has a strict Content-Security-Policy in `index.html` (needs `'wasm-unsafe-eval'`). |
| `assets/` | App icon `sharkord.ico` (multi-size) and `sharkord.png`, used by the exe (embedded via `crates/sharkord-app/build.rs`), installer and shortcuts; `make_icon.py` regenerates both from the logo drawn in `branding.rs` | Run `python assets/make_icon.py` (Pillow) after changing the logo geometry or colours in `branding.rs`; the running app still draws its own icon at runtime. |
| `installer/` | Inno Setup 6.3+ script `Sharkord.iss` and `build.ps1` (builds the release exe and `dist\Sharkord-Setup-<version>.exe`) | Output goes to ignored `dist/`; do not add files by hand to the install folder, list them in `[Files]`. `Sharkord.iss` requires `/DMyAppVersion`; use `build.ps1`, which reads the Cargo version. Versions are date-based like Home Assistant: `YYYY.M.PATCH` in `Cargo.toml` (`[workspace.package]`); the first release in a month is `.0` and later releases in that month bump the last number. |
| `docs/` | `ARCHITECTURE.md`: video and voice pipeline, protocol notes; `docs/reports/` holds local audit/performance reports (ignored by git) | Update `ARCHITECTURE.md` when the architecture changes; keep reports out of commits. |

```
sharkord-core  (no I/O, native + wasm)
   |-- sharkord-native  (HTTP + tRPC WebSocket via tokio)
   |       `-- sharkord-app  (desktop client: egui UI + voice/video)
   `-- sharkord-wasm  (wasm bindings)
           `-- web/  (HTML/CSS/JS client)
```

## Where code belongs

- **Shared logic goes in `sharkord-core`.** If native and wasm need it (types,
  protocol helpers, state transitions, URL/HTML rules), it lives in core and is
  written once. Core changes also affect the browser client, so test wasm too.
- **Transport goes in `sharkord-native`.** HTTP endpoints, shared HTTP clients,
  WebSocket/tRPC details and `Session` stay there, not in the UI crate.
- **`sharkord-app` is layered.** `app.rs` holds the egui views and view state
  and does no networking (the only blocking I/O is one-time local font reads at
  startup); it sends `UiCommand`s and reacts to `UiEvent`s. `worker.rs` owns the
  `Session` and the voice engine and is the only bridge between UI messages,
  `Session` calls and `EngineCommand`s. Engine requests for the media thread go
  through `MediaMsg`; results come back as `EngineEvent`. Keep engine and
  platform logic in its own module, not in `app.rs`.
- **Two copies is the limit.** Writing the same logic a third time means it
  becomes a helper (in core if shared, in the owning module if local). A little
  duplication beats the wrong abstraction; never copy-paste a block and edit it.
- **One responsibility per change.** Keep existing module names and file
  structure so diffs stay small.

## Code map (`crates/sharkord-app/src`)

| File | Responsibility |
| --- | --- |
| `main.rs` | Entry point, window setup (default 1280x800, minimum 900x560), diagnostic modes `--voice-test <base_url>` and `--decode-test <path>`. |
| `app.rs` | `SharkordApp`, login/connect flow and reconnect backoff (`reconnect_delay`), `SessionState`, every egui view (sidebar, chat, voice call header/stage/bar, popovers, share picker, search, member panel), `friendly_connect_error`, search-result parsing (`parse_search_results`), link parsing (`link_tests`). A large file (~8.7k lines): reuse existing widgets and helpers, and put new helpers near their use. |
| `worker.rs` | `UiCommand`/`UiEvent`, connect and reconnect, RPC queries/mutations, session subscriptions, the only owner of the `Session` and the voice engine, `is_auth_error`, `auth_error_classification` tests. `voice.updateState` updates from `EngineEvent::State` go through one serializer task (`voice_state_tx`). Other RPCs (`SelectChannel`, `SendMessage`, `JoinVoice`, `UiCommand::UpdateVoiceState`) still await inline in the worker loop. |
| `lang.rs` | UI language: Danish by default, English optional. `tr!` / `tr_fmt!` pick the Danish or English text for the active language; `set` applies `Prefs::language` at startup and when settings change. |
| `config.rs` | `StoredConfig` and `Prefs`, saved at `%APPDATA%\sharkord-rust\config.json`. The token is encrypted per Windows user with DPAPI and bound to its server URL (`token_base_url`). `seal_token` never writes the token in clear text; if protection fails, the token is dropped. `Prefs` uses `#[serde(default)]` so old configs load. `language` is `"da"` by default; old configs without `language_explicit` are reset to Danish. `mute_sounds` is on by default. |
| `voice_engine.rs` | str0m peers, RTP packetization/depacketization (H.264 and AV1), capture/camera/decode threads, keyframe handling, `EngineCommand` and `EngineEvent`, the media thread's `MediaMsg` loop, per-stream receive routes, `SharedFrames` (newest frame per stream plus a UI wake callback). |
| `video_codec.rs` | Media Foundation H.264/AV1 encoder and decoder, DXGI/GDI screen and window capture, BGRA to NV12 conversion, preview scaling, SPS/AV1 sequence-header helpers. |
| `audio_engine.rs` | Microphone capture and noise filters (cpal), Opus encode/decode, speaker mixing with per-stream gain. |
| `ui_sounds.rs` | Local UI tones: 60 ms synthesized cues for microphone and sound mute/unmute (frequencies match the web client) played on the `Prefs::playback_id` output device through cpal (with `PlaySoundW` default-device fallback) when `Prefs::mute_sounds` is on (default); `app.rs::toggle_mic_state` / `toggle_sound_state` play the cues, and deafening also mutes the microphone with automatic restore on undeafen (`next_mic_state` / `next_sound_state`). |
| `screen_audio.rs` | WASAPI loopback for system audio or one process. |
| `admin.rs` | Server admin views (channels, roles, settings, plugins, catalog), `is_safe_external_url`/`open_url` (`ShellExecuteW`) and `layout_tests`. |
| `user_settings.rs` | User settings (profile, devices, hotkeys, password, sessions, notifications, others, delete account) and `layout_tests`. |
| `tray.rs` | Windows system tray icon (hidden Win32 window, event thread, open/quit menu, unread badge, balloon notifications with click-to-open) and the `HKCU\...\Run` entry for start with Windows (`--tray` starts hidden). |
| `media.rs` | Attachment classification, image/video loading and playback (reuses video textures via `tex.set`), `decode_test`. Attachment files live in the `disk_cache` media folder and are touched when reused. |
| `disk_cache.rs` | Bounded disk cache under `%APPDATA%\sharkord-rust\cache` (next to `config.json`, via `config::app_data_dir`): `media/` for attachments (`media.rs::cache_path` asks for this path) and `images/` for avatars, banners, server logos and emojis (`IMAGE_KEY_PREFIX` keys from `images.rs`). Each folder is limited to 512 MB (`CACHE_LIMIT_BYTES`); `prune` removes the least recently used files first and leaves `keep` and active `.part`/`.tmp` files alone; image keys ignore the rotating access token. Only valid image bytes are stored, and corrupt or empty cache files are deleted on read or decode failure. At worker start, files from the old `%TEMP%\sharkord-rust` cache are moved in (`migrate_legacy_temp_cache`) and both caches are pruned; pruned again after each new cache file. |
| `images.rs`, `emojis.rs`, `emojis_data.rs`, `color_emoji.rs`, `icons.rs`, `branding.rs`, `gpu.rs` | Async image/texture cache, emoji data, Direct2D/DirectWrite colour emoji textures, drawn icons, app icon (`branding.rs`; `assets/sharkord.ico` mirrors it for Windows), graphics adapter list. |
| `voice_selftest.rs` | End-to-end voice test used by `--voice-test` (two local clients, loopback only). |

## Build and checks

Use the toolchain on `PATH` (Git Bash on Windows):

```bash
export PATH="$HOME/.local/mingw64/mingw64/bin:/tmp/cmake-3.31.6-windows-x86_64/bin:$HOME/.cargo/bin:$PATH"
```

Run the smallest check that covers the change:

| Change | Command |
| --- | --- |
| Any Rust change | `cargo check -p sharkord-app --release` (or the crate you touched) |
| Core state, protocol, HTML, URL | `cargo test -p sharkord-core --release` |
| Native HTTP/tRPC/session | `cargo test -p sharkord-native --release` (local WebSocket tests) |
| Admin or settings window layout | `cargo test -p sharkord-app --release layout_tests` |
| Video codec or capture | `cargo test -p sharkord-app --release video_codec::tests` (or `h264_`, `av1_`, `bgra_to_nv12_and_preview`) |
| AV1/H.264 RTP | `cargo test -p sharkord-app --release rtp_tests` |
| Audio, Opus, mic filters | `cargo test -p sharkord-app --release audio_engine::` |
| Mute/unmute sound tones | `cargo test -p sharkord-app --release ui_sounds::` |
| Disk cache limit and image keys | `cargo test -p sharkord-app --release disk_cache::` |
| Config, prefs, token handling | `cargo test -p sharkord-app --release config::` |
| Message link parsing | `cargo test -p sharkord-app --release link_tests` |
| Worker, auth classification | `cargo test -p sharkord-app --release worker::tests` |
| Reconnect backoff | `cargo test -p sharkord-app --release reconnect_tests` |
| Connect error messages | `cargo test -p sharkord-app --release connect_error_tests` |
| External URL filter | `cargo test -p sharkord-app --release url_tests` |
| Search result parsing | `cargo test -p sharkord-app --release search_tests` |
| Shared video frames/wake | `cargo test -p sharkord-app --release shared_frame_tests` |
| Release binary | `cargo build --release -p sharkord-app`, then copy to `dist/Sharkord.exe` if that is how the user runs it |
| Windows installer | `powershell -ExecutionPolicy Bypass -File installer/build.ps1` (Inno Setup 6.3+; `-SkipBuild` packages existing `dist\Sharkord.exe`); test silent install/uninstall in a temp dir when changing the script |
| WebAssembly client | `cargo test -p sharkord-wasm --release`, then `cargo build -p sharkord-wasm --target wasm32-unknown-unknown --release` and `cp -f target/wasm32-unknown-unknown/release/sharkord_wasm.wasm web/` |

Caveats:

- **Run focused tests.** The full `cargo test -p sharkord-app` suite has a
  known, unrelated `screen_audio` failure in some environments. Do not weaken
  or skip assertions to hide it.
- `cargo test -p sharkord-wasm --release` passes all tests. The frame count in
  `full_join_flow_and_message_render` follows `SubscriptionKind::ALL`, so new
  subscriptions do not break it.
- Some tests need a screen, camera, audio device or a connected server; they
  skip themselves with a message when the hardware is missing.
- `layout_tests` verify that admin and settings windows fit small screens. The
  main session and the share picker have no headless layout test; check them
  visually if you change their layout.
- Release profile uses `lto = "thin"` and `strip = true` (~15.5 MB exe). If
  `opusic-sys` fails with `Could not find CMAKE_ROOT`, the CMake copy in
  `/tmp/cmake-3.31.6-windows-x86_64` is incomplete: download and extract the
  official `cmake-3.31.6-windows-x86_64.zip` into `/tmp` again.
- After a release build, copy the exe to `dist/Sharkord.exe` when that is how
  the user runs the app. Tell the user if a running instance must be restarted.
- Rebuild and copy `web/sharkord_wasm.wasm` whenever `sharkord-core` or
  `sharkord-wasm` changes, not only when the wasm crate itself changes.
- On Windows use Git Bash with POSIX syntax (`cp`, `rm`, `grep`). Native
  switches such as `/nologo` need `MSYS2_ARG_CONV_EXCL='*'` or a `.ps1` wrapper.
  Write scripts longer than a few lines to a file instead of a long one-liner.
- Line endings are mixed: `app.rs`, `voice_engine.rs`, `worker.rs`,
  `config.rs`, `admin.rs`, `user_settings.rs`, `media.rs`, `main.rs`,
  `state.rs`, `model.rs`, `protocol.rs`, `http.rs` and `session.rs` use CRLF;
  `trpc.rs`, `error.rs`, `url.rs`, `html.rs`, docs and `Cargo.toml` use LF.
  Check the file before a multi-line edit and preserve its endings.

## Common recipes

**Add a persisted preference**

1. Add the field to `Prefs` in `config.rs` and give it a value in `Default`.
2. Add UI with a short Danish label and a tooltip or explanation in the same
   simple Danish style as the nearby settings. Do not add a setting that has no
   effect: either wire it up or say clearly in the hint that it is saved only.
3. `state.prefs` is compared with the stored `config.prefs` at the end of
   `SharkordApp::update` and saved automatically. If the preference affects the
   voice engine immediately (mic filters, volumes), send the matching
   `UiCommand` when it changes and apply saved values again when joining voice.

**Add a server call (query or mutation)**

1. Put reusable or non-trivial input/output shaping in
   `crates/sharkord-core/src/protocol.rs` (or `model.rs`) next to the related
   helpers.
2. Add a `UiCommand` in `worker.rs`, call `trpc().query`/`mutate` in the worker,
   and send a `UiEvent` only when the UI must react. One-off UI reads can use
   `UiCommand::RpcQuery { key, path, input }` and `UiEvent::RpcDone`/`RpcError`.
3. In the UI, send the command and store the result. Never block the egui
   thread on the network. Avoid awaiting slow RPCs directly in the worker's
   `select!` loop. `EngineEvent::State` already sends its `voice.updateState`
   snapshot to a single serializer task (`voice_state_tx`) that drops stale
   snapshots; `SelectChannel`, `SendMessage`, `JoinVoice` and
   `UiCommand::UpdateVoiceState` still await inline, so follow the serializer
   pattern for new long calls.
4. Parse JSON answers into typed values once when they arrive
   (`parse_search_results`) instead of re-reading `serde_json::Value` on every
   repaint.

**Add a voice engine command**

1. Add a variant to `UiCommand` (UI to worker) and `EngineCommand` (worker to
   engine).
2. If the command must reach the media thread, add a `MediaMsg` variant and
   handle it in `media_thread`. Do not add no-op variants.
3. Emit `EngineEvent` for results (state, error, frames) and update voice
   presence through the existing RPC helpers in the worker. Deduplicate errors
   that can repeat every loop iteration.

**Add a view or popover in `app.rs`**

- View-only flags live in `SessionState`, not in global statics. Close them when
  the view they belong to is left, and release large caches (the share picker
  clears `share_previews` when closed).
- Persisted preferences live in `Prefs`. Reuse existing widgets and helpers
  (for example `paint_call_icon`, `voice_header_button`, `popover_icon_button`)
  instead of drawing new copies.
- Fit dialogs to small screens: clamp fixed sizes to `ctx.screen_rect()` like
  the share picker does.

## Video and voice pipeline

- Continuous screen sharing captures with DXGI Desktop Duplication
  (`DxgiGrabber::capture_video`), converts BGRA straight to NV12
  (`bgra_to_nv12`) and only builds a small RGBA preview (max 960x540) about
  every 66 ms for the local UI. If capture is scaled down, the path is BGRA to
  scaled RGBA, then NV12.
- If DXGI reports access loss (screen lock, UAC, resolution change, sleep), the
  capture thread rebuilds the grabber with `CaptureGrabber::new_for_target` and
  resets the encoder instead of stopping the share.
- `H264Encoder` and `H264Decoder` handle both H.264 and AV1 through
  `VideoCodec` (the names are historical). Hardware MFTs are tried first with a
  validated first-keyframe check, then software fallback.
- Screen capture uses DXGI; camera capture (`CameraCapture`) uses the chosen
  device, resolution and fps from `Prefs` (`webcam_width`, `webcam_height`,
  `webcam_fps`). Pacing and RTP timestamps follow the actual fps.
- AV1 uses low-overhead OBU streams. `packetize_av1` and `Av1Depacketizer`
  implement the AV1 RTP payload format (aggregation header, W/Z/Y/N bits,
  fragmentation, W=0 receive). `N=1` and `Z=0` are set on the first keyframe
  packet. The sequence-header OBU is kept and inserted into every keyframe.
- `TemporalDelimiter` and tile-list/padding OBUs are stripped for RTP, and a
  temporal delimiter (`12 00`) is added before decoding.
- Remote decoders are created per stream key. For AV1 the decoder reads the
  frame size from the sequence header and waits for a keyframe before
  configuring itself. A failed decoder is retried after 3 s; it is not cached
  as permanently broken.
- Decoded frames are stored per stream key in `SharedFrames` (newest frame
  only) and the UI is woken through the `FrameWake` callback. The egui side
  reuses one `TextureHandle` per stream and updates it with `set_voice_frame` /
  `TextureHandle::set`; do not create a new texture per frame.
- Remote viewers ask for a keyframe with RTCP PLI/FIR. str0m reports this as
  `Event::KeyframeRequest` on the producer peer; `media_thread` sets a
  force-keyframe flag for the screen (`MID_VIDEO`) or camera (`MID_WEBCAM`)
  thread so the next encoded frame is a keyframe instead of waiting for the
  periodic timer. The receiver side requests a keyframe when a stream is added
  and repeats it every 2 s until a keyframe arrives.
- `MediaMsg` uses an unbounded std channel; the microphone, screen-audio and
  capture threads feed it. Keep per-iteration work small in `media_thread` and
  reuse buffers (`events` is reused; pump errors are reported once per failure
  streak).
- UI repaints are event-driven: `UiSender` (worker events) and `FrameWake`
  (video frames) call `egui::Context::request_repaint()`. A 500 ms fallback
  timer in `app.rs` only drives the reconnect countdown and auto-hide timers.
- The voice engine never runs without a server: `run()` creates producer and
  consumer transports, waits up to 8 s for both to connect, then publishes the
  microphone and handles `EngineCommand`s. Errors during setup are returned as
  strings and shown by the worker.

### Codec, simulcast and SVC status (do not overstate this)

| Feature | Status |
| --- | --- |
| H.264 | Default and working. The client produces H.264 baseline `42e033` (camera always uses H.264). Keyframe requests set a force-keyframe flag, but this is **not yet verified against a live server**. **No NACK retransmission** exists: feedback is advertised in SDP/params, but there is no packet cache. |
| AV1 | Implemented end to end in the client (encode, RTP, decode, sequence header) and allowed by the server router. Local encode/RTP/decode tests pass, but it has **not been verified live** against a server with a second viewer. Needs an AV1 encoder on the sender PC. It sends a single layer. |
| H.265/HEVC | **Not supported and cannot be enabled.** mediasoup removed H.265 because it could not handle keyframes correctly, so the Sharkord router does not offer `video/H265`. Do not add it or suggest a config switch. |
| VP8/VP9 | Allowed by the server router, but the client does not register or use them. |
| Simulcast | **Not implemented.** One stream per source with one resolution and one bitrate (`video_rtp_parameters` has a single encoding/SSRC, no RIDs). `Prefs.simulcast_enabled` and the admin server setting exist, but the client never reads the pref; the settings hint says "Gemmes kun endnu". Implementing it needs multiple encodings per producer, RID-based layer selection and bandwidth-driven layer choice. |
| SVC | **Not implemented.** H.264 baseline is not scalable and AV1 is sent as one layer; there is no `scalabilityMode` or layer structure in the client or str0m setup. It needs codec, transport and router support, not a configuration flag. |
| Bitrate | Fixed per `ScreenQuality` preset (Low 800 kbit/s, Medium 2.5 Mbit/s, High 4.5 Mbit/s, Ultra 8 Mbit/s, or custom from `screen_bitrate_kbps`). Camera is fixed at 1.5 Mbit/s. No dynamic bitrate adaptation yet. |

## Voice and protocol notes

- Voice uses str0m in RTP mode. Payload types: Opus `112`, H.264 baseline
  `102`, AV1 `105` (the client's preferred PT; the server may assign its own).
  `build_rtc` and `rtp_capabilities` also register H.264 PT 103/104, but the
  client only produces PT 102. `build_rtc` and `rtp_capabilities` must include
  any codec the server should negotiate. MIDs: audio `0`, screen `1`, camera
  `2`, screen audio `3`.
- The server is mediasoup. Its router allows video/VP9, video/VP8,
  video/H264 (`42e01f`, `640032`, `4d0032`), video/AV1 and audio/opus. There is
  no video/H265 (see the codec status table above).
- The server forwards media packets and does not transcode, so both sender and
  viewer must support the chosen codec. A selected codec that a viewer cannot
  decode will not fall back on the server.
- Remote audio uses the receive map keyed by stream key (`audio:<user id>`,
  `screen_audio:<user id>`, `screen:<user id>`, `video:<user id>`). Keep one
  decoder and one depacketizer per stream. `AudioPlayer` mixes one ring buffer
  per stream key, and per-user volume is applied there as a gain on each
  stream.
- tRPC subscriptions the client opens after joining are listed in
  `SubscriptionKind` (`crates/sharkord-core/src/state.rs`), which also maps
  payloads to `SessionEvent`s. A new subscription needs a variant, a path and a
  mapping test. `ThreadFollowUpdate` (`threads.onFollowUpdate`) maps to
  `SessionEvent::ThreadFollowUpdated`; the core reducer arm is intentionally
  empty because `app.rs::on_session_event` updates `followed_threads`. Do not
  remove the subscription as "unused".
- Remote presence (voice members, mic/sound/camera/screen flags) comes from the
  join state and `SessionEvent::Voice*`; the worker/engine polls
  `voice.getProducers` only to learn which remote audio, screen, camera and
  screen-audio streams to consume. Do not add a second source of truth in the
  UI.
- `ClientState` deduplicates unread counts with `unread_last_id` (highest
  counted message id per channel) so a message replayed after a reconnect is
  not counted twice. `upsert_message` only re-sorts when a message is inserted
  out of order or its timestamp changes. `upsert_message` matches by message
  id; tests in `state.rs` cover ordering and duplicate delivery.

### Connection, keep-alive and reconnect

- `trpc.rs` runs one WebSocket with three tasks (reader, writer, keep-alive
  ping). A `watch` shutdown signal owned by `TrpcClient` stops all three when
  the reader ends (idle timeout, server `reconnect` frame, socket close) or when
  the client is dropped; the writer closes the socket. Keep this single owner
  of the socket lifetime if you touch `trpc.rs`.
- Keep-alive: the client sends text `PING` every 25 s and answers server `PING`
  with `PONG`. If nothing is received from the server for 90 s
  (`SERVER_IDLE_TIMEOUT`), the connection closes with "ingen svar fra
  serveren". `MissedTickBehavior::Delay` prevents a ping burst after
  sleep/resume. Writes that block for 15 s (`WRITE_TIMEOUT`) close the socket.
- A server `reconnect` frame closes the connection with a reason containing
  "genforbindelse"; the UI then reconnects.
- Reconnect backoff lives in `app.rs`: `reconnect_delay(attempts, jitter)` is
  1, 2, 4, 8, 16, 30 s (capped, plus 0-20 % jitter). There is no attempt limit;
  attempts reset on `Connected`. The reconnect timer is polled by the 500 ms
  fallback repaint timer.
- `Session::connect` has a 25 s overall timeout (`NetError::ConnectTimeout`);
  the optional `/info` call is capped at 3 s so a slow info endpoint cannot hold
  up login. `friendly_connect_error` maps `ConnectTimeout` and network errors
  to Danish messages and shares `worker::is_auth_error` with the token logic.
- HTTP uses shared `reqwest::Client` instances (`http.rs`, `OnceLock` per
  timeout class) so images and API calls reuse connections. Do not build a new
  client per call. Large uploads are capped at 128 MB (`read_upload_file`);
  downloads are streamed to a `.part` file and capped at 512 MB; in-memory
  fetches are capped at 16 MB. Error messages strip query strings and
  fragments with `redact_url` and use `.without_url()` for reqwest errors so
  `?accessToken=` never reaches the UI.

## Security and server boundary

- The server enforces permissions, validation and sanitization. Client-side
  permission checks (`SessionState::compute_permissions`, `has_permission`) only
  decide what UI to show; never treat them as protection.
- **Do not fake or bypass server rules.** If the server rejects an action, show
  a friendly error instead of retrying in a loop or hiding the failure.
- Auth errors are classified with `worker::is_auth_error`: fixed phrases
  (`unauthorized`, `forbidden`, `login failed`, `invalid token`, ...) plus
  explicit HTTP status hints (`http 401`, `http 403`, `401 unauthorized`,
  `(403)`, ...). A bare number such as "channel 403 not found" is **not** an
  auth failure. Only a real auth failure deletes the saved token; network
  errors, timeouts and malformed responses keep it so the app can reconnect.
  Keep this classifier in one place and test it.
- `friendly_connect_error` maps raw errors to Danish messages and must not
  re-implement the auth check with looser rules. Never show tokens, passwords
  or raw JSON bodies.
- The saved token is encrypted per Windows user with DPAPI
  (`config::protect_token`). `seal_token` drops the token if protection fails
  instead of writing it in clear text. A stored token is bound to
  `token_base_url`; a fresh login clears the old token. Never log the token or
  write it anywhere else.
- Login shows a warning when the server URL is unencrypted `http://` to a
  non-loopback host (`url::is_insecure_remote`). Loopback test servers are
  allowed. Do not remove this warning without a replacement.
- External links (including server-supplied URLs) go through
  `admin::is_safe_external_url` (http/https only, no whitespace, control
  characters or quotes) and `ShellExecuteW`. Never pass arbitrary text to
  `rundll32` or a shell.
- The web client must keep its CSP: `script-src 'self' 'wasm-unsafe-eval'`
  (needed for WebAssembly), `connect-src` allows http/https/ws/wss because it
  connects to user-chosen servers, and `app.js` must keep using `textContent`,
  never `innerHTML`.

## Testing

- Tests live next to the code they cover in `#[cfg(test)] mod tests` (or
  `rtp_tests`, `filter_tests`, `layout_tests`, `link_tests`, `reconnect_tests`,
  `shared_frame_tests`, `search_tests`, `connect_error_tests`, `url_tests`,
  `token_tests`).
- Add tests when changing logic that can run without hardware or a server:
  protocol framing, the state reducer, config and prefs (including old configs
  without new fields), pure helpers, URL redaction, upload limits, auth
  classification, reconnect backoff, and the local WebSocket transport.
- UI layout tests draw with egui in a headless context and check that windows
  fit small screens. Add a test for helpers that decide visible text or
  filtering (for example `is_safe_external_url`, `parse_search_results`).
- Pure logic (parsers, classifiers, backoff, state reducer, config) gets a
  `#[cfg(test)] mod` next to the code. Transport tests live in
  `sharkord-native` and use a local `TcpListener` + `tokio-tungstenite` server
  (see `trpc::tests`). When changing behavior, extend the existing test with
  the regression case instead of replacing the assertion.
- Assert real behavior (encoded results, persisted state, error cases), not just
  that a call did not panic.
- Do not weaken assertions or delete tests to make a build pass. Fix the cause
  or report the pre-existing failure.

## Style

- Follow the code around you: naming, spacing and error style.
- Keep comments short and useful. Explain why and non-obvious platform quirks
  (for example why Media Foundation needs a frame size on AV1 output types).
  Do not restate what the code says.
- Separate logical steps (setup, validation, action, result) with a blank line.
- Prefer early returns and small helpers over deep nesting. Use braces and a new
  line for multi-line `if`/`else` bodies.
- UI text is Danish by default, short and concrete, with an English text next
  to it through `tr!("dansk", "English")` or `tr_fmt!` for formatted text.
  Settings offer only Danish (`da`, default) and English (`en`). Code, comments
  and identifiers are English. Do not translate protocol keys, JSON fields,
  match patterns or test fixtures. Hints must match what the code actually
  does; say "gemmes kun" when a setting has no runtime effect yet.
- Never claim video, voice or codec features work "optimally" or "live" without
  a real server test. README and this file must describe verified behavior and
  known gaps honestly.
- Handle missing server fields and device input with `Option`/`unwrap_or`; do
  not `unwrap()` on external data.
- Delete unused code instead of commenting it out.

## After the change is done

1. Run the smallest check that covers the change (table above), plus targeted
   tests for the changed logic. For `sharkord-core` changes, also run
   `cargo test -p sharkord-wasm --release` and rebuild `web/sharkord_wasm.wasm`.
2. For desktop client changes, build the release binary and refresh
   `dist/Sharkord.exe` if that is how the user runs the app.
3. Before you report, re-read the Ground rules: Danish UI by default (English
   through `tr!`) with a short explanation for every new setting, honesty about
   what was not verified, temporary files removed, and no commit or push unless
   asked.
4. Report what changed, what you checked, and what failed or was not verified.
