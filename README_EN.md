# QuotaPacer

[한국어](README.md) | [English](README_EN.md)

QuotaPacer is an unofficial cross-platform desktop app that shows the remaining account usage and usage pace of the AI coding agents **Codex, Claude Code, and Antigravity** in a compact overlay.

> This project is not an official product of OpenAI, Anthropic, or Google. How each service's usage is obtained is described under [Data and privacy](#data-and-privacy).

Product principles and established technical and UX decisions are documented in the [project direction](docs/PROJECT_DIRECTION.md) and the [multi-provider design](docs/MULTI_PROVIDER_USAGE.md), both maintained in Korean.

![Small, Middle, and Large overlay layouts](docs/assets/overlay-modes.svg)

## Key features

- **An always-on-top overlay with three information densities**
  - All three sizes show the same set of services, picked from the tray, the right-click menu or the icon chips in the Large header (several at once). Services are told apart by their official single-colour icon and name.
  - Small: the same ring cell for every service, whether one or several are shown. The official icon and period (`5h`, `7d`) sit on the left, the remaining % sits inside a ring, and weekly windows add an I-shaped plan tick (98×56 for one service, 242×56 for three).
  - Middle: one row per service with a unified pace gauge, a time marked Reset, Late or Out, and a weekly `7d` chip. A confirmed early exhaustion forecast adds the expected day and time to the chip. A small dot appears when a hidden service has a confirmed exhaustion risk.
  - Large (Pace Board): every limit window actually returned, as two-row lanes grouped by service, with action phrases such as `9 pp left till 9 PM` and `3 pp borrowed`. The chevron at the end of a lane opens an opaque popover over the overlay, as wide as the lane column, right under that lane (or right above it near the bottom of the screen), without resizing or moving the overlay: three evidence tiles, the weekly allocation by day (weekly windows), the forecast basis and pace, the reset timeline (or a `Now → Runs out → Reset` box when the window will run out before reset), the as-of time with a gauge legend (ⓘ) and `Weekly plan ↗` on weekly windows. Popover heights are fixed per type (5 h 174px, 226px at risk; weekly 270px, 322px at risk). Clicking another app closes it, as do the chevron, `Esc`, dragging, hiding or resizing the overlay. The overlay keeps its configured opacity while the popover is open.
  - Settings window: a frameless 520×660 window that opens right next to the overlay.
- **Independent service connections**
  - Turn Codex, Claude Code, and Antigravity on or off individually. Any combination works, including no Codex.
  - On first launch the app scans once for installed CLIs and turns on the services it finds.
- **Forecasts and plans**
  - Windows shorter than 24 hours show observation confidence and exhaustion risk.
  - Longer windows compare your usage plan with the projected exhaustion.
- **Alerts:** confirmed risks appear inline, and OS notifications can be turned on per service. Warnings confirmed at the same time for one service are bundled into a single notification.
- **Refresh:** periodic and event-driven updates. The last value is kept while disconnected, and the app reconnects automatically.
- **Claude Code extras**
  - Extra usage (credits) appears only as a status badge, without amounts.
  - An optional statusLine connection delivers live values during sessions.
- **Controls and settings**
  - Drag to move. Opacity, language, pace, and window settings are saved.
  - Optionally launch at system login.
  - The tray and overlay menus offer size, displayed service, Settings, refresh, hide, and quit.

## Runtime requirements

Install and sign in to the CLI of each service you want to track. CLIs for services you do not use are not needed.

| Service     | Requirements                                                                                                                                                                                                                                                                                                |
| ----------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Codex       | Codex CLI 0.144.6 or later recommended, signed in with an authentication method that supports account usage lookup (ChatGPT sign-in recommended). API-key and Amazon Bedrock authentication are not supported. Earlier versions remain usable when app-server initialization and the required methods work. |
| Claude Code | Signed in to a Claude subscription account with the `claude` CLI. Enable **Allow background checks** and save to poll usage. API-key authentication has no subscription usage and is not supported.                                                                                      |
| Antigravity | `agy` CLI **1.1.11 or later**, signed in to an account. Earlier versions treat the usage query as a prompt that spends quota, so they are not queried. A `GEMINI_API_KEY` connection has no account usage and is not supported.                                                                             |

CLIs are located through the saved path, per-service environment variables (`CODEX_CLI_PATH`, `CLAUDE_CLI_PATH`, `AGY_CLI_PATH`), `PATH`, OS-specific discovery, and default install locations, in that order. If discovery fails, choose the executable in Settings.

## Build from source

- Node.js 22.13 or later and npm
- Rust stable (per the repository's `rust-toolchain.toml`)
- Platform-specific [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)

```sh
npm install
npm run tauri dev
```

Run `npm run tauri build` to create a distribution build. Both commands build the Claude statusLine bridge sidecar (`quotapacer-bridge`) first. Linux additionally requires WebKitGTK and AppIndicator development packages.

## Checks

```sh
npm run typecheck
npm run lint
npm test
npm run prepare:bridge
cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check
cargo clippy --manifest-path src-tauri/Cargo.toml --workspace --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml --workspace --lib
```

`src-tauri` is a Cargo workspace containing the app, the bridge (`bridge`), and their shared protocol (`bridge-protocol`).

## Data and privacy

**How each service's usage is obtained**

- **Codex:** the app does not read authentication tokens or account email addresses. It uses only the app-server interface of the Codex CLI you signed in to.
- **Antigravity:** the app does not read tokens. It uses only the usage returned by `agy -p "/usage" --output-format json`, which starts no conversation and spends no quota. QuotaPacer disables automatic update checks during lookups, and `agy` checks for updates as usual when you run it directly.
- **Claude Code:** API polling starts only after you enable **Allow background checks** and save. The app then **reads the local Claude sign-in token** (`~/.claude/.credentials.json`, or the Keychain on macOS) **for each query and sends it only to Anthropic's usage API**.
  - The token is never stored or logged.
  - Token refresh is left to the Claude CLI; the app never refreshes it.
  - This usage API is not a publicly documented Anthropic interface and may change without notice.
  - Before consent, the token file is never accessed.

**Claude statusLine connection (optional)**

- `~/.claude/settings.json` is modified only when you connect from Settings.
- A backup is taken first, and only the statusLine command string changes. Your existing statusLine command keeps running.
- The bridge forwards only usage percentages and reset times to the app over a local channel restricted to the current user.
- Disconnecting or uninstalling the app restores the original contents.
- Connecting the statusLine without usage lookup consent still delivers live values during sessions. Turning off the service keeps the connection until you disconnect it in Settings.

**What is stored**

- `pace-history.json`: the limit-window identifier, reset time, usage percentage, observation time, and notification state needed for forecasts, kept for up to 25 hours. Settings can delete this data.
- Settings: per-service enablement, CLI paths, consent, and notification choices, overlay display and pace settings, and the statusLine connection state with its backup.

## Platform notes

- On every platform, the overlay, lane popover, and Settings window are drawn by the native renderer. All three share `tiny-skia` and `cosmic-text`. Windows uses Win32 layered windows and UI Automation; Linux uses a GTK3 DrawingArea with Cairo and ATK/AT-SPI; macOS uses AppKit layers and NSAccessibility.
- The Settings window is created on request and destroyed on close. Opening it again while it is open returns focus to it and scrolls to the requested section. CLI files are chosen in the operating system's file dialog. On the Linux native path, the desktop's own dialog (GNOME, KDE, ...) opens through the XDG Desktop Portal, and GTK's dialog opens when no portal answers.
- Setting `QUOTAPACER_OVERLAY_RENDERER=webview` before launch uses the WebView path for the overlay, lane popover, and Settings.
- The transparent macOS window uses Tauri's private API, so the current configuration is not eligible for Mac App Store distribution.
- On macOS, the first Claude usage query may show a Keychain access prompt.
- Always-on-top, focus, transparency, and window positioning on Linux can vary between X11, Wayland, and desktop environments.
- Autostart uses the operating system's login entry and must be verified with an actual login using each distribution package.
- The Claude statusLine bridge has been verified with Git Bash and PowerShell on Windows. macOS and Linux behavior and restoration by the Windows uninstaller require manual verification on each platform.
- OS notifications and multi-monitor and DPI behavior require manual verification on each platform.

## License

QuotaPacer is distributed under the [MIT License](LICENSE). The Pretendard font is covered by a separate [SIL Open Font License](src-tauri/resources/licenses/Pretendard-OFL.txt).

### Trademarks

OpenAI, Claude, Antigravity and their logos are trademarks of their respective owners; QuotaPacer is an unofficial tool.

The overlay and the settings service cards use small single-colour service icons only to show where each value comes from; they never appear in the app icon, the tray icon or window titles.
