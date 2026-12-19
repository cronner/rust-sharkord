# AGENT.md

Guide for AI agents working on Rust Sharkord. It covers how the repository is
organized, where new code belongs, how to check a change, and the conventions
the project follows. For the video/voice pipeline in depth see
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md); for features and build steps see
[README.md](README.md).

Core principle: **no over-engineering**. Follow the existing pattern, add the
smallest thing that works, and do not add abstractions or dependencies for a
single call site. The Sharkord server is the source of truth; this repository
is only a client.

## Ground rules

- **The server must not be changed.** Work only in this client. If a feature
  needs a server-side capability that does not exist (for example H.265, which
  the mediasoup router does not allow, or server plugins such as music and
  IPTV), report it instead of faking support.
- **Build only what was asked.** Do not add extra pages, backends, analytics or
  refactors.
- **Use libraries only if the project already uses them.**
- **Search first.** Before you write anything, look for an existing helper,
  state field, command or pattern that already does it.
- **Keep existing files, branches, credentials, processes and configuration.**
  Do not overwrite or kill a running user session (`dist\Sharkord.exe`) without
  telling the user first. Do not join a voice call in a running app when the
  user is already in one.
- **Do not commit or push unless the user asks.** Do not commit generated build
  output (`target/`, `dist/`). The one tracked build artifact is
  `web/sharkord_wasm.wasm`; update it only together with wasm changes.
- Put temporary files in the system temp folder, not in the repository, and
  remove them when done.
- **Say what you did not verify.** If a UI change was not visually checked in
  the running app, say so in the final report.

## Architecture

Cargo workspace with four crates and a small browser client:

| Path | What it is | Constraints |
| --- | --- | --- |
| `crates/sharkord-core` | Models, tRPC framing, login shaping, HTML/URL helpers and the `ClientState` reducer (`SessionEvent` -> UI state) | No I/O, no threads, no UI. Must compile for native and `wasm32-unknown-unknown`. |
| `crates/sharkord-native` | Tokio transport: HTTP login/info/uploads/fetch (`http.rs`), tRPC v11 over a single WebSocket (`trpc.rs`), `Session` (`session.rs`) | Only moves bytes and runs the session. Protocol and state stay in core. |
| `crates/sharkord-app` | Windows desktop client: eframe/egui UI, worker, voice/video engines, audio, admin and user settings | Platform code uses `unsafe` Win32, DXGI, WASAPI and Media Foundation APIs. See the code map below for modules. |
| `crates/sharkord-wasm` | `sharkord-core` compiled to WebAssembly behind a small string/JSON ABI (`shark_alloc`, `shark_dispatch`, ...) | No wasm-bindgen; the raw-pointer ABI functions are the only `unsafe` outside `sharkord-app`. JS lives in `web/app.js`; the tracked artifact `web/sharkord_wasm.wasm` is updated with wasm changes. |
| `web/` | Minimal browser client that loads the wasm module | |
| `docs/` | `ARCHITECTURE.md`: video and voice pipeline, protocol notes | Update when the architecture changes. |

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
  written once.
- **Transport goes in `sharkord-native`.** HTTP endpoints and WebSocket/tRPC
  details stay there, not in the UI crate.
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
| `main.rs` | Entry point, window setup, diagnostic modes `--voice-test <base_url>` and `--decode-test <path>`. |
| `app.rs` | `SharkordApp`, login/connect flow, `SessionState`, every egui view (sidebar, chat, voice call header/stage/bar, popovers, share picker, search, member panel), `friendly_connect_error`, link parsing (`link_tests`). A large file: reuse existing widgets and helpers, and put new helpers near their use. |
| `worker.rs` | `UiCommand`/`UiEvent`, connect and reconnect, RPC queries/mutations, session subscriptions, the only owner of the `Session` and the voice engine, `is_auth_error`. |
| `config.rs` | `StoredConfig` and `Prefs`, saved at `%APPDATA%\sharkord-rust\config.json`. The token is encrypted per Windows user with DPAPI. `Prefs` uses `#[serde(default)]` so old configs load. |
| `voice_engine.rs` | str0m peers, RTP packetization/depacketization (H.264 and AV1), capture/camera/decode threads, `EngineCommand` and `EngineEvent`, the media thread's `MediaMsg` loop, per-stream receive routes. |
| `video_codec.rs` | Media Foundation H.264/AV1 encoder and decoder, DXGI/GDI screen and window capture, BGRA to NV12 conversion, preview scaling, SPS/AV1 sequence-header helpers. |
| `audio_engine.rs` | Microphone capture and noise filters (cpal), Opus encode/decode, speaker mixing with per-stream gain. |
| `screen_audio.rs` | WASAPI loopback for system audio or one process. |
| `admin.rs` | Server admin views (channels, roles, settings, plugins, catalog) and `layout_tests`. |
| `user_settings.rs` | User settings (profile, devices, hotkeys, password, sessions, notifications, others, delete account) and `layout_tests`. |
| `media.rs` | Attachment classification, image/video loading, `decode_test`. |
| `images.rs`, `emojis.rs`, `emojis_data.rs`, `icons.rs`, `branding.rs`, `gpu.rs` | Async image/texture cache, emoji data, drawn icons, app icon, graphics adapter list. |
| `voice_selftest.rs` | End-to-end voice test used by `--voice-test`. |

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
| Admin or settings window layout | `cargo test -p sharkord-app --release layout_tests` |
| Video codec or capture | `cargo test -p sharkord-app --release video_codec::tests` (or `h264_`, `av1_`, `bgra_to_nv12_and_preview`) |
| AV1 RTP | `cargo test -p sharkord-app --release rtp_tests` |
| Audio, Opus, mic filters | `cargo test -p sharkord-app --release audio_engine::` |
| Config and prefs | `cargo test -p sharkord-app --release config::tests` |
| Message link parsing | `cargo test -p sharkord-app --release link_tests` |
| Worker and auth classification | `cargo test -p sharkord-app --release worker::tests` |
| Release binary | `cargo build --release -p sharkord-app`, then optionally `cp -f target/release/sharkord-app.exe dist/Sharkord.exe` |
| WebAssembly client | `cargo build -p sharkord-wasm --target wasm32-unknown-unknown --release`, then `cp -f target/wasm32-unknown-unknown/release/sharkord_wasm.wasm web/` |

Caveats:

- **Run focused tests.** The full `cargo test -p sharkord-app` suite has a
  known, unrelated `screen_audio` failure in some environments. Do not weaken
  or skip assertions to hide it.
- `cargo test -p sharkord-wasm --release` has one known failing test,
  `full_join_flow_and_message_render` (it asserts an outdated subscription
  count: 21, actual 23). Do not treat it as caused by your change.
- Some tests need a screen, camera, audio device or a connected server; they
  skip themselves with a message when the hardware is missing.
- `layout_tests` verify that admin and settings windows fit small screens. Run
  them after UI layout changes.
- After a release build, copy the exe to `dist/Sharkord.exe` when that is how
  the user runs the app. Tell the user if a running instance must be restarted.
- On Windows use Git Bash with POSIX syntax (`cp`, `rm`, `grep`). Native
  switches such as `/nologo` need `MSYS2_ARG_CONV_EXCL='*'` or a `.ps1` wrapper.
  Write scripts longer than a few lines to a file instead of a long one-liner.

## Common recipes

**Add a persisted preference**

1. Add the field to `Prefs` in `config.rs` and give it a value in `Default`.
2. Add UI with a short Danish label and a tooltip or explanation in the same
   simple Danish style as the nearby settings.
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
   thread on the network.

**Add a voice engine command**

1. Add a variant to `UiCommand` (UI to worker) and `EngineCommand` (worker to
   engine).
2. If the command must reach the media thread, add a `MediaMsg` variant and
   handle it in `media_thread`.
3. Emit `EngineEvent` for results (state, error, frames) and update voice
   presence through the existing RPC helpers in the worker.

**Add a view or popover in `app.rs`**

- View-only flags live in `SessionState`, not in global statics. Close them when
  the view they belong to is left.
- Persisted preferences live in `Prefs`. Reuse existing widgets and helpers
  (for example `paint_call_icon`, `voice_header_button`, `popover_icon_button`)
  instead of drawing new copies.

## Video pipeline

- Continuous screen sharing captures with DXGI Desktop Duplication
  (`DxgiGrabber::capture_video`), converts BGRA straight to NV12
  (`bgra_to_nv12`) and only builds a small RGBA preview (max 960x540) about
  every 66 ms for the local UI.
- If the capture is scaled down, the path is BGRA to scaled RGBA, then NV12.
- `H264Encoder` and `H264Decoder` handle both H.264 and AV1 through
  `VideoCodec` (the names are historical).
- AV1 uses low-overhead OBU streams. `packetize_av1` and `Av1Depacketizer`
  implement the AV1 RTP payload format (aggregation header, W/Z/Y/N bits,
  fragmentation, W=0 receive). `N=1` and `Z=0` are set on the first keyframe
  packet.
- The AV1 sequence-header OBU is kept and inserted into every keyframe. On
  receive, the decoder reads the frame size from the sequence header and waits
  for a keyframe before configuring itself. Decoders are created per remote
  stream key.
- AV1 has been tested locally (encode, RTP roundtrip, decode with colors) but
  not yet end-to-end against a live server and another client.
- `TemporalDelimiter` and tile-list/padding OBUs are stripped for RTP, and a
  temporal delimiter (`12 00`) is added before decoding.
- Codec preference comes from `Prefs.screen_codec` (`h264` or `av1`). Unknown
  values fall back to H.264 on load.

## Voice and protocol notes

- Voice uses str0m with Opus (`PT_OPUS = 112`), H.264 baseline
  (`PT_H264_BASELINE = 102`) and AV1 on payload type 105. `build_rtc` and
  `rtp_capabilities` must include any codec the server should negotiate.
- The server is mediasoup. Its router allows video/VP9, video/VP8,
  video/H264 (`42e01f`, `640032`, `4d0032`), video/AV1 and audio/opus. There is
  no video/H265.
- The server forwards media packets and does not transcode, so both sender and
  viewer must support the chosen codec.
- Remote screen and camera audio use the same receive map keyed by stream key
  (`audio:<user id>`, `screen_audio:<user id>`, ...). Keep one decoder and one
  depacketizer per stream. `AudioPlayer` mixes one ring buffer per stream key,
  and per-user volume is applied there as a gain on each stream.
- tRPC subscriptions the client opens after joining are listed in
  `SubscriptionKind` (`crates/sharkord-core/src/state.rs`), which also maps
  payloads to `SessionEvent`s. A new subscription needs a variant and a mapping
  test.
- Remote presence (voice members, mic/sound/camera/screen flags) comes from the
  join state and `SessionEvent::Voice*`; the worker/engine polls
  `voice.getProducers` only to learn which remote audio, screen, camera and
  screen-audio streams to consume. Do not add a second source of truth in the
  UI.

## Security and server boundary

- The server enforces permissions, validation and sanitization. Client-side
  permission checks (`SessionState::compute_permissions`, `has_permission`) only
  decide what UI to show; never treat them as protection.
- **Do not fake or bypass server rules.** If the server rejects an action, show
  a friendly error instead of retrying in a loop or hiding the failure.
- Auth errors are classified with `worker::is_auth_error` (whole-token `401` or
  `403`, `unauthorized`, `forbidden`, ...). Only a real auth failure deletes the
  saved token; network errors, timeouts and malformed responses keep it so the
  app can reconnect. Keep this classifier in one place and test it.
- User-facing errors must be plain and helpful. `friendly_connect_error` maps
  raw server and transport errors to Danish messages. Never show tokens,
  passwords or raw JSON bodies.
- The saved token is encrypted per Windows user with DPAPI
  (`config::protect_token`). Never log it or write it anywhere else.

## Testing

- Tests live next to the code they cover in `#[cfg(test)] mod tests` (or
  `rtp_tests`, `filter_tests`, `layout_tests`, `link_tests`).
- Add tests when changing logic that can run without hardware or a server:
  protocol framing, the state reducer, config and prefs (including old configs
  without new fields), pure helpers and the auth classifier. UI layout tests draw
  with egui in a headless context and check that windows fit small screens.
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
- UI text is Danish, short and concrete. Code, comments and identifiers are
  English.
- Handle missing server fields and device input with `Option`/`unwrap_or`; do
  not `unwrap()` on external data.
- Delete unused code instead of commenting it out.

## After the change is done

1. Run the smallest check that covers the change (table above), plus targeted
   tests for the changed logic.
2. For desktop client changes, build the release binary and refresh
   `dist/Sharkord.exe` if that is how the user runs the app.
3. Before you report, re-read the Ground rules: Danish UI with a short
   explanation for every new setting, honesty about what was not verified,
   temporary files removed, and no commit or push unless asked.
4. Report what changed, what you checked, and what failed or was not verified.
