# Changelog

The most important changes in each version of Rust Sharkord. Version numbers
follow the release date (`YYYY.M.PATCH`, see [README.md](README.md)).

## [Unreleased]

Not released yet. Changes after the 2026.12.9 release.

### Added

- Support for Sharkord server v0.0.35:
  - Two new permissions: "Manage rate limits" and "Reset user passwords". Both
    are shown and saved in the role editor. The Rate limits tab opens with
    `MANAGE_RATE_LIMITS` (and still with `MANAGE_SETTINGS` on older servers).
  - Password recovery: "Forgot password?" on the login card resets the password
    with a recovery code or a one-time code from an admin. A recovery code is
    shown once when a new account is created or after a reset, and a new code
    can be made under Settings → Password. The server can turn recovery codes
    off.
  - Admin → Users can make a one-time reset code for a user when your role has
    `RESET_USER_PASSWORDS` and the user has a password, is not yourself and not
    the owner. Admin → General has a switch for recovery codes.
  - The server logo from `/info` is shown in the sidebar header and refreshes
    when the server settings change.
  - Voice quality settings: microphone bitrate (64–320 kbit/s, default 128),
    stereo microphone for stereo sources, and the bitrate for shared screen
    sound (default 128 kbit/s).
  - Adaptive screen sharing: choose what is lowered first when the viewers'
    internet cannot keep up: only the bitrate (automatic), resolution and
    frame rate together (balanced), keep the frame rate and lower the
    resolution, or keep the resolution and lower the frame rate.
- A GitHub Actions workflow (`.github/workflows/ci.yml`) runs clippy and the
  test suite on every push and pull request.

### Changed

- Internal cleanup with no visible change: `SAFETY` comments on all `unsafe`
  blocks, updated egui calls, all clippy warnings fixed in the desktop client,
  and dead code removed. `AGENT.md` notes that the rust-anything MCP is only
  for `explain rust`.

### Fixed

- Reconnecting with the saved login never sends the saved token to a different
  server address than the one it was issued for.
- A failed config save no longer deletes the existing `config.json`.

## [2026.12.9] - 2026-12-21

### Added

- Chat attachments: pick one or more files with the paperclip button, review
  them above the message box and send them with or without text.
- Light update check against GitHub Releases, with a banner and a link to the
  download page. It never downloads or installs anything.
- Adaptive bitrate for screen sharing and camera: the bitrate follows the
  viewers' bandwidth estimates and never goes above the chosen maximum.
- Automatic voice rejoin after a dropped media connection (up to three tries).
- Colour emoji reactions rendered with Segoe UI Emoji.
- The installer script writes SHA-256 checksums to `dist\SHA256SUMS.txt`.

### Changed

- Moved to eframe/egui 0.38.1.
- A window minimized to the tray stays idle instead of using a CPU core.
- The message action toolbar follows the hovered message row across the chat
  column and stays inside the pane.
- Unmuting the microphone while deafened turns both microphone and sound back
  on.

## [2026.12.1] - 2026-12-20

### Added

- Tray: minimize or close to the Windows system tray, with a tray icon menu,
  unread badge, Windows notifications and optional start with Windows.
- Windows installer (Inno Setup) with Start Menu shortcut, optional desktop
  shortcut and an uninstaller, and an embedded app icon.
- Disk cache under `%APPDATA%\sharkord-rust\cache` for attachments, avatars,
  banners, server logos and emojis. Each cache is limited to 512 MB and the
  oldest files are removed first.
- Plugin support: plugin admin views, plugin settings, plugin commands, plugin
  pushes and a plugin catalog.
- Voice call header with voice options, per-stream volume, voice chat, search,
  stats and the members sidebar. Voice reactions and short local mute/unmute
  tones.
- Danish UI by default, with English as an option and live switching.
- Colour emoji picker with search, Emoji and server-emoji tabs, categories and
  an 8-column grid, and web-style voice call controls.
- Single-click voice join without a duplicate "move call" prompt.
- The message action bar also shows over embeds and link previews.
- Connection hardening: keep-alive pings, a 90 second idle timeout, reconnect
  backoff up to 30 seconds, keyframe recovery and texture reuse.

## [0.1.0] - 2026-12-18

### Added

- First version: a native egui desktop client for Sharkord with text channels,
  voice channels, screen sharing (H.264 and AV1) and camera, plus a shared Rust
  core that also runs in the browser as WebAssembly.
