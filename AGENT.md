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
- **rust-anything MCP:** Use it only for `rust-anything explain rust
  <code-or-topic>` when working on Rust compiler diagnostics. Do not run its
  migration or port tools (`analyze`, `bridge`, `record`, `diff`, `gate`, `new`)
  on this repository: it is already Rust, and they only find `web/app.js`.
- **Keep existing files, branches, credentials, processes and configuration.**
  Do not overwrite or kill a running user session (`dist\Sharkord.exe`) without
  telling the user first. Close it cleanly with `dist\Sharkord.exe --quit`, which
  asks the running instance to exit and waits up to 5 s. Do not join a voice
  call in a running app when the user is already in one.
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
| `installer/` | Inno Setup 6.3+ script `Sharkord.iss` and `build.ps1` (builds the release exe, `dist\Sharkord-Setup-<version>.exe` and `dist\SHA256SUMS.txt`) | Output goes to ignored `dist/`; do not add files by hand to the install folder, list them in `[Files]`. `Sharkord.iss` requires `/DMyAppVersion`; use `build.ps1`, which reads the Cargo version. Versions are date-based like Home Assistant: `YYYY.M.PATCH` in `Cargo.toml` (`[workspace.package]`); the first release in a month is `.0` and later releases in that month bump the last number. Releases are not code signed; `SHA256SUMS.txt` goes in the release notes. |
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
  and does no networking. Blocking work on the egui thread is limited to
  one-time local font reads at startup and the native file picker
  (`file_dialog::pick_files`), which stays open until the user picks files or
  cancels; `app.rs` sends `UiCommand`s and reacts to `UiEvent`s. `worker.rs` owns the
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
| `main.rs` | Entry point, window setup (default 1280x800, minimum 900x560), diagnostic modes `--voice-test <base_url>` and `--decode-test <path>`, `--quit` (asks a running instance to close cleanly and waits up to 5 s; used by installer and uninstaller), and `--tray` / `--minimized` (start hidden in the system tray, used by the start-with-Windows entry). |
| `app.rs` | `SharkordApp`, login/connect flow and reconnect backoff (`reconnect_delay`), `SessionState`, every egui view (sidebar, chat, voice call header/stage/bar, popovers, share picker, search, member panel), `friendly_connect_error`, search-result parsing (`parse_search_results`), link parsing (`link_tests`). A large file (~12.2k lines): reuse existing widgets and helpers, and put new helpers near their use. `ui(&mut self, ui, frame)` is the egui 0.38 entry point (it replaces `update`). The message action toolbar (Reager, Svar, Tråd, Rediger, Pin, Slet) follows the hovered message row across the whole chat column, not only the text or an embed card: it sits `TOOLBAR_GAP` (8 px) right of the content and `TOOLBAR_EDGE` (6 px) from the pane edge, and layers above the row hide it (`embed_hover_tests`). Reaction chips use colour emoji textures (`reaction_emoji_texture`). The composer text line is centred in a 28 px row. A newer release from the update check shows a banner at the top of the session view. The login card has a "Glemt adgangskode?" (forgot password) mode (server address, username, recovery/reset code, new password twice); a recovery code from login, password reset or the server-password step is shown once in a modal (`recovery_code_window`) with a copy button. The server logo from `/info` is shown in the sidebar header; `SessionEvent::ServerSettingsUpdated` reloads `/info` because the event has no logo. |
| `worker.rs` | `UiCommand`/`UiEvent`, connect and reconnect, RPC queries/mutations, session subscriptions, the only owner of the `Session` and the voice engine, `is_auth_error`, `auth_error_classification` tests. `voice.updateState` updates from `EngineEvent::State` go through one serializer task (`voice_state_tx`). Chat RPCs (`SelectChannel`, `MarkRead`, message edit/delete/pin/reaction, `OpenDm`, `GetPinned`, `SendVoiceReaction`) and `SendMessage` run in their own tasks so a slow server cannot stall the loop; `JoinVoice` and `UiCommand::UpdateVoiceState` still await inline. Voice loss: when a connected engine ends or reports `EngineEvent::ConnectionLost`, the worker shuts the engine down, sends `voice.leave` in the background and queues `UiCommand::RejoinVoice` for the same channel. `VoiceRejoin` owns the retry budget (3 attempts: 1 s after the loss, then 3 s and 4 s after failed joins); when the attempts are used up or the join fails for good, the worker emits `UiEvent::VoiceLeft` plus an error, so the UI never stays in a dead call. A scheduled rejoin is accepted only while `VoiceRejoin::target` matches; leaving, switching channel, a manual join, a successful rejoin and a disconnect reset it. An engine that failed during setup (before the transports connected, `VoiceEngine::was_connected()` is false) is not rejoined; the worker leaves the call cleanly and keeps the setup error. `UiCommand::SetAdaptiveBitrate` and `UiCommand::CheckUpdate { automatic }` (spawns `crate::update::check()` and sends `UiEvent::UpdateCheck { automatic, result }`) are handled here. Login uses `http::login_full` and passes a recovery code to the UI; `UiCommand::ConnectWithToken` and `UiCommand::ResetPassword` (POST `/reset-password`, then sign in through `connect_with_token`) do not touch the saved-token check. Reset errors use `NetError::ResetPassword` so `friendly_connect_error` shows them as-is instead of as a bad saved login. `UiCommand::RpcMutateForData` returns a mutation result as `UiEvent::RpcData` (used for new recovery and reset codes). `SendMessage` runs in its own task (`send_message_task`): it uploads attached files first (`POST /upload`, purpose `message`) and sends their ids in `files`; if an upload fails, temporary uploads are deleted and the UI keeps the text and files until `UiEvent::MessageSent` arrives. `MessageSent`/`MessageSendFailed` carry `parent_message_id` so the thread composer (which keeps its text and shows "Sender..." until then) is updated separately from the channel composer. |
| `lang.rs` | UI language: Danish by default, English optional. `tr!` / `tr_fmt!` pick the Danish or English text for the active language; `set` applies `Prefs::language` at startup and when settings change. |
| `config.rs` | `StoredConfig` and `Prefs`, saved at `%APPDATA%\sharkord-rust\config.json`. The token is encrypted per Windows user with DPAPI and bound to its server URL (`token_base_url`). `seal_token` never writes the token in clear text; if protection fails, the token is dropped. `Prefs` uses `#[serde(default)]` so old configs load. `language` is `"da"` by default; old configs without `language_explicit` are reset to Danish. `mute_sounds` is on by default. Voice audio choices (`AUDIO_BITRATES_KBPS` = 64, 96, 128, 192, 256, 320 kbit/s): `microphone_bitrate_kbps` (default 128), `stereo_input` (default off), `screen_audio_bitrate_kbps` (default 128) and `screen_degradation` (`auto`/`balanced`/`framerate`/`resolution`); `audio_bitrate_kbps` clamps stored values to the list. |
| `voice_engine.rs` | str0m peers, RTP packetization/depacketization (H.264 and AV1), capture/camera/decode threads, keyframe handling, `EngineCommand` and `EngineEvent`, the media thread's `MediaMsg` loop, per-stream receive routes, `SharedFrames` (newest frame per stream plus a UI wake callback). When either media transport stays `Disconnected` for 6 s, `media_thread` sends `EngineEvent::ConnectionLost` once. `VoiceEngine::connected` is set when both transports connected, so `was_connected()` separates a lost connection from a failed setup. Adaptive bitrate (`Prefs::adaptive_bitrate`, on by default): `media_thread` stores `Event::EgressBitrateEstimate` (REMB/TWCC) in the shared `AdaptiveBitrate` state; `capture_thread` and `camera_thread` retune the encoder through the shared `retune_encoder` helper (`H264Encoder::set_bitrate`) at most once a second, starting a keyframe on every change, clamped to the chosen quality bitrate and a floor (`adaptive_bitrate_target`, drops at 5 %, raises at 15 %). When screen and camera send at the same time they split the estimate in proportion to their chosen bitrates (`split_estimate`/`AdaptiveBitrate::budget`). The estimate is reset when a share or camera starts, and shown in the call stats as "Ledig ud" (`available_out_bps`). `EngineCommand::SetAdaptiveBitrate` toggles it live. `VoiceOptions` carries the user's audio choices into the engine: microphone Opus bitrate and stereo (`audio_rtp_parameters` sets `stereo`/`sprop-stereo` and `maxaveragebitrate` = kbit/s × 1000), screen sound bitrate (mono), and `screen_degradation_plan` (Auto/Balanced/Framerate/Resolution), which lowers the screen capture size and/or frame rate in steps when the adaptive budget is below the chosen bitrate; a changed size or frame rate drops the encoder so it is rebuilt with a keyframe. **Not yet verified against a live server with a real viewer.** |
| `video_codec.rs` | Media Foundation H.264/AV1 encoder and decoder, DXGI/GDI screen and window capture, BGRA to NV12 conversion, preview scaling, SPS/AV1 sequence-header helpers. `H264Encoder::bitrate_bps`/`set_bitrate` read and change the target bitrate of a running encoder through `ICodecAPI` (`CODECAPI_AVEncCommonMeanBitRate`). |
| `audio_engine.rs` | Microphone capture and noise filters (cpal), Opus encode/decode, speaker mixing with per-stream gain. `MicEncodeOptions` sets the Opus bitrate (64-320 kbit/s, default 128) and stereo input. The capture callback downsamples multi-channel input to mono (or keeps the first two channels as interleaved stereo when stereo is on and the device has two or more channels) and pushes buffers into a bounded (32) channel; resampling, mic filters (one filter per channel in stereo) and Opus encoding run on the `sharkord-mic-encode` thread (`mic_encode_thread`). Full buffers are dropped instead of blocking the callback. |
| `update.rs` | Light update check against GitHub Releases (`https://api.github.com/repos/cronner/rust-sharkord/releases/latest`, unauthenticated, User-Agent set): `is_newer` compares date-based versions (`2026.12.4` > `2026.12.3`, leading `v` and `-`/`+` suffixes ignored; tags without a numeric version are never newer), `parse_release`/`evaluate` classify the answer (`UpToDate`, `Available { latest, url }`, `Error`), a 404 or GitHub error message is not treated as a release, and `html_url` is only used when it starts with `https://github.com/cronner/rust-sharkord/` (otherwise the release list page). `check()` uses `sharkord_native::http::fetch_json_optional` (404 → `Ok(None)`). It never downloads or installs anything. |
| `ui_sounds.rs` | Local UI tones: 60 ms synthesized cues for microphone and sound mute/unmute (frequencies match the web client) played on the `Prefs::playback_id` output device through cpal (with `PlaySoundW` default-device fallback) when `Prefs::mute_sounds` is on (default). `app.rs::toggle_mic_state` / `toggle_sound_state` play the cues; `next_mic_state` / `next_sound_state` hold the mute rules and `mic_button_policy` decides lock state and tooltip for the sidebar and call-bar mic buttons (the pre-join mic button stays enabled and has its own hover text). Deafening also mutes the microphone and undeafening restores it when the deafen muted it (`deafen_restores_mic`). While both sound and mic are muted, unmuting the mic turns both back on and clears `deafen_restores_mic`; muting the mic while deafened keeps the sound muted. A moderator mute (`server_muted`) locks the mic button and cannot be lifted; a mic button for a call running in another client is read-only (`own_voice_panel`). |
| `screen_audio.rs` | WASAPI loopback for system audio or one process; Opus mono with the bitrate from `Prefs::screen_audio_bitrate_kbps` (passed to `start_screen_audio`). |
| `admin.rs` | Server admin views (channels, roles, settings, plugins, catalog), `is_safe_external_url`/`open_url` (`ShellExecuteW`) and `layout_tests`. `ALL_PERMISSIONS` holds all 24 server permissions, including `MANAGE_RATE_LIMITS` (opens the Rate limits tab and the admin panel; `MANAGE_SETTINGS` still opens the tab on older servers) and `RESET_USER_PASSWORDS`; role saving sends only permissions from this list. General has the `allowRecoveryCodes` switch; Users can make a one-time reset code (`users.generateResetCode`) when the own role has `RESET_USER_PASSWORDS` and the user has a password, is not the owner and not oneself. |
| `user_settings.rs` | User settings (profile, devices, hotkeys, password, sessions, notifications, others, delete account) and `layout_tests`. Devices has microphone bitrate and stereo, screen sound bitrate and the screen degradation choice; Password has the recovery code section (`users.generateRecoveryCode`), hidden when the server's public `allowRecoveryCodes` is off. |
| `tray.rs` | Windows system tray icon (hidden Win32 window, event thread, open/quit menu, unread badge, balloon notifications with click-to-open) and the `HKCU\...\Run` entry for start with Windows (`--tray` starts hidden). Closing or minimizing to the tray uses `hide_main_window`/`show_main_window`: hide saves the window placement and ex style, adds `WS_EX_TOOLWINDOW`, hides the window and moves it to (-32000, -32000); show restores placement and style and brings the window to the front (`SetForegroundWindow`). Keeping the window visible to Windows while it is off-screen keeps the hidden window from spinning the repaint loop. |
| `media.rs` | Attachment classification, image/video loading and playback (reuses video textures via `tex.set`), `decode_test`. Attachment files live in the `disk_cache` media folder and are touched when reused. |
| `file_dialog.rs` | Native Windows multi-select file picker (`IFileOpenDialog`) for chat attachments. `pick_files` returns `Ok(empty)` when the user cancels and `Err(message)` when the dialog cannot open; the composer shows that error. |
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
| Admin permission list and rate-limit tab | `cargo test -p sharkord-app --release admin_permission_tests` and `cargo test -p sharkord-app --release permission_list_matches_server_and_rate_limit_tab` |
| Login/reset helpers | `cargo test -p sharkord-core --release protocol::` |
| Video codec or capture | `cargo test -p sharkord-app --release video_codec::tests` (or `h264_`, `av1_`, `bgra_to_nv12_and_preview`) |
| AV1/H.264 RTP | `cargo test -p sharkord-app --release rtp_tests` |
| Audio, Opus, mic filters | `cargo test -p sharkord-app --release audio_engine::` |
| Mute/unmute sound tones | `cargo test -p sharkord-app --release ui_sounds::` |
| Disk cache limit and image keys | `cargo test -p sharkord-app --release disk_cache::` |
| Config, prefs, token handling | `cargo test -p sharkord-app --release config::` |
| Message link parsing | `cargo test -p sharkord-app --release link_tests` |
| Message hover toolbar over links and embeds | `cargo test -p sharkord-app --release embed_hover_tests` |
| Mic/sound mute rules and mic buttons | `cargo test -p sharkord-app --release sound_toggle_tests` and `cargo test -p sharkord-app --release mic_button_tests` |
| Worker, auth classification | `cargo test -p sharkord-app --release worker::tests` |
| Update check version comparison | `cargo test -p sharkord-app --release update::tests` |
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
  or skip assertions to hide it. GitHub Actions
  (`.github/workflows/ci.yml`) runs clippy with `-D warnings` and the test
  suites on `windows-latest`. In the desktop client it skips the tests that
  need hardware a hosted runner does not have: a hardware GPU, screen capture,
  a microphone or speaker, and audio or process loopback.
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
- eframe/egui is 0.38.1. Panels are `egui::Panel::{left,right,top,bottom}(salt)`
  with `.show(ui, ...)`; use `Frame::NONE`, `.corner_radius`, `ctx.content_rect()`,
  `TextureMeta.resolution` and `ColorImage::new(size, pixels)`. `Window::new`
  derives its id from the title, so windows that tests find by id set
  `.id(Id::new("..."))` explicitly. Headless egui tests call
  `ctx.run_ui(input, |ui| ...)` and read `ctx.globally_used_rect()`; click tests
  send `Event::PointerMoved` and `Event::PointerButton` press/release over
  several frames (`mic_button_tests`).

## Common recipes

**Add a persisted preference**

1. Add the field to `Prefs` in `config.rs` and give it a value in `Default`.
2. Add UI with a short Danish label and a tooltip or explanation in the same
   simple Danish style as the nearby settings. Do not add a setting that has no
   effect: either wire it up or say clearly in the hint that it is saved only.
3. `state.prefs` is compared with the stored `config.prefs` at the end of
   `SharkordApp::ui` and saved automatically. If the preference affects the
   voice engine immediately (mic filters, volumes), send the matching
   `UiCommand` when it changes and apply saved values again when joining voice.

**Add a server call (query or mutation)**

1. Put reusable or non-trivial input/output shaping in
   `crates/sharkord-core/src/protocol.rs` (or `model.rs`) next to the related
   helpers.
2. Add a `UiCommand` in `worker.rs`, call `trpc().query`/`mutate` in the worker,
   and send a `UiEvent` only when the UI must react. One-off UI reads can use
   `UiCommand::RpcQuery { key, path, input }` and `UiEvent::RpcDone`/`RpcError`.
3. In the UI, send the command and store the result. Never block the egui thread on the network. Avoid awaiting slow RPCs directly in the worker's `select!` loop. `EngineEvent::State` already sends its `voice.updateState` snapshot to a single serializer task (`voice_state_tx`) that drops stale snapshots; `SendMessage`, `SelectChannel` and the other chat RPCs run in their own tasks. `JoinVoice` and `UiCommand::UpdateVoiceState` still await inline, so follow the task pattern for new long calls.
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
- Media connection loss: `media_thread` tracks the ICE state of both
  transports. If ICE stays `Disconnected` for 6 s (network change, sleep), it
  sends `EngineEvent::ConnectionLost` once. The worker then
  shuts the engine down, sends `voice.leave` in the background (the network may
  be down), suppresses the server's own-user leave for the rejoin and rejoins
  the same channel up to 3 times. Mic and sound mute state carry over; screen
  share and camera stop and must be started again. Chat reconnect (WebSocket)
  stays in `trpc.rs`/`app.rs` as before. **Not yet verified against a live
  server with a real network drop or sleep;** only the retry bookkeeping
  (`voice_rejoin_budget_and_target`) and the ICE grace helper have unit tests.
- A scheduled rejoin goes through `UiCommand::RejoinVoice`; the worker maps it
  to `JoinVoice` only while `VoiceRejoin` still targets that channel, so a
  rejoin queued before the user left, switched channel or joined manually is
  ignored. An engine that failed during setup is not rejoined; the worker sends
  `voice.leave` in the background and emits `VoiceLeft`, so the UI leaves the
  call instead of showing one without media.
- Chat attachments picked in the composer are kept per channel
  (`pending_files_cache`); switching channels stashes the files and switching
  back restores them. A sent message clears that channel's stashed files.

### Codec, simulcast and SVC status (do not overstate this)

| Feature | Status |
| --- | --- |
| H.264 | Default and working. The client produces H.264 baseline `42e033` (camera always uses H.264). Keyframe requests set a force-keyframe flag, but this is **not yet verified against a live server**. **No NACK retransmission** exists: feedback is advertised in SDP/params, but there is no packet cache. |
| AV1 | Implemented end to end in the client (encode, RTP, decode, sequence header) and allowed by the server router. Local encode/RTP/decode tests pass, but it has **not been verified live** against a server with a second viewer. Needs an AV1 encoder on the sender PC. It sends a single layer. |
| H.265/HEVC | **Not supported and cannot be enabled.** mediasoup removed H.265 because it could not handle keyframes correctly, so the Sharkord router does not offer `video/H265`. Do not add it or suggest a config switch. |
| VP8/VP9 | Allowed by the server router, but the client does not register or use them. |
| Simulcast | **Not implemented.** One stream per source with one resolution and one bitrate (`video_rtp_parameters` has a single encoding/SSRC, no RIDs). The admin server setting exists, but the client never sends more than one layer; `Prefs.simulcast_enabled` is only kept so old config files still load and has no UI or effect. Implementing it needs multiple encodings per producer, RID-based layer selection and bandwidth-driven layer choice. |
| SVC | **Not implemented.** H.264 baseline is not scalable and AV1 is sent as one layer; there is no `scalabilityMode` or layer structure in the client or str0m setup. It needs codec, transport and router support, not a configuration flag. |
| Bitrate | Set per screen share from `Prefs` (`screen_width`, `screen_height`, `screen_fps` and `screen_bitrate_kbps` through `ScreenQuality::Custom`); the `--voice-test` self-test uses the Low preset (800 kbit/s, 640x360, 15 fps). Camera is fixed at 1.5 Mbit/s. Adaptive bitrate can lower the encoder target below the chosen bitrate. |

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

### Account recovery, permissions and audio options (server v0.0.35+)

- Permissions: the server has 24 permissions; `ALL_PERMISSIONS` in `admin.rs`
  must contain all of them, because saving a role sends only the permissions in
  that list. `MANAGE_RATE_LIMITS` opens the Rate limits tab and the admin panel;
  `RESET_USER_PASSWORDS` allows making a one-time reset code for another user.
- Login: `POST /login` may return `recoveryCode` for a newly created account.
  `POST /reset-password` takes `{ identity, code, password }` and returns
  `{ success, token, recoveryCode? }`; 400 uses `{ errors: { field: message } }`
  and 429 is shown as too many attempts. The parse helpers live in
  `protocol.rs` (`parse_login_result`, `parse_reset_password_result`).
- tRPC: `users.generateRecoveryCode({ password }) -> { code }` for the own
  account and `users.generateResetCode({ userId }) -> { code, expiresAt }` for
  admins. The public setting `allowRecoveryCodes` (default true) controls
  whether the own-account section is shown and is edited on the General tab.
- `SessionEvent::ServerSettingsUpdated` carries the full public settings (no
  logo); the reducer replaces `public_settings` and `app.rs` reloads `/info`
  for the logo.
- Voice audio options: microphone Opus bitrate (64-320 kbit/s, default 128) and
  stereo input; screen sound bitrate (default 128, mono). Stereo needs a
  two-channel input device; filters run per channel. Changes apply on the next
  voice join: leave and rejoin the voice channel for microphone, screen sound
  or degradation changes.
- Screen degradation: with adaptive bitrate on, `screen_degradation_plan` picks
  the capture size and frame rate: `auto` keeps both, `balanced` lowers both,
  `framerate` lowers the resolution, `resolution` lowers the frame rate (steps
  below 65 %, 40 % and 20 % of the chosen bitrate; minimum 160x90 and 5 fps).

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
  `token_tests`, `embed_hover_tests`, `sound_toggle_tests`, `mic_button_tests`,
  `voice_panel_tests`, `reaction_emoji_tests`, `move_call_tests`).
- Add tests when changing logic that can run without hardware or a server:
  protocol framing, the state reducer, config and prefs (including old configs
  without new fields), pure helpers, URL redaction, upload limits, auth
  classification, reconnect backoff, and the local WebSocket transport.
- UI layout tests draw with egui in a headless context and check that windows
  fit small screens. Add a test for helpers that decide visible text or
  filtering (for example `is_safe_external_url`, `parse_search_results`).
  Headless UI tests can also click real buttons by sending pointer events to a
  rendered view and checking the `UiCommand` that comes out (see
  `mic_button_tests::click_call_bar_mic`).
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
