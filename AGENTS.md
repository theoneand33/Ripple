# AGENTS.md

Ripple is a Dynamic Island-style bar for Windows, Linux, and macOS: one Rust binary built on [Rune](https://github.com/anomalyco/rune). Features and usage live in `docs/GUIDE.md`, summarized in `README.md`; building and testing in `CONTRIBUTING.md`; the Lua plugin API in `PLUGINS.md`.

## Layout

| File | What it owns |
| --- | --- |
| `src/main.rs` | App setup, windows, tray, and the headless scenes (`island_spec().scenes`) |
| `src/island.rs` | Island state, the Still/Quick/Large rules, alerts, and the compact views |
| `src/tabs/` | One module per Large Mode tab: its state, actions, and view. `mod.rs` maps each tab to its view and size |
| `src/settings.rs` | The Settings window. Each change saves at once |
| `src/config.rs` | Every user setting (one JSON value in `prefs.json`), the `Tab` list, themes, AI providers |
| `src/system.rs` | OS queries: now playing, battery, camera, mic, launching apps |
| `src/audio.rs` | Each app's volume and the output device, per OS |
| `src/bluetooth.rs` | Bluetooth devices connected now, their battery levels, and when a low one alerts |
| `src/brightness.rs` | The brightness of each display that can be set: built-in panels, and external monitors over DDC |
| `src/desktop.rs` | The desktop's dark theme, Night Light and Do Not Disturb, per OS and desktop |
| `src/net.rs` | Weather, the AI provider's chat completions stream, images by URL |
| `src/ai.rs` | One streamed answer from the AI provider set in Settings, for the AI Assistant and Translate |
| `src/stocks.rs` | Stock quotes (Yahoo Finance) and the Sure portfolio |
| `src/transfer.rs` | Phone transfer: the HTTP server for one transfer with a phone on the local network, and what it refuses. `tabs/phone.rs` starts, shows and ends it |
| `src/convert.rs` | File conversion for the Shelf: images and animations in Rust, audio, video and HEIC through `ffmpeg` (HEIC through `sips` on macOS), documents through LibreOffice |
| `src/track.rs` | Tracked folders: finds files new in a folder once they are fully written, one thread per folder. Read-only |
| `src/downloads.rs` | Download progress from each OS, shown as a live activity |
| `src/vpn.rs` | VPN tunnels up now, and the exit IP and country (the user's lookup URL, else ipinfo.io), shown as an alert and a live activity |
| `src/fps.rs` | FPS counter: frame times of the game in front (ETW on Windows, X Present on Linux), its frames per second and 1% low |
| `src/games.rs` | Match found: known games asking for attention (Windows shell hook, X11/XWayland), League's ready check |
| `src/stremflix.rs` | Stremflix-rs's local API: Continue Watching and playback |
| `src/nextcloud.rs` | Notes API, CalDAV, WebDAV, and the merge that keeps local edits. `tabs/sync.rs` starts syncs and applies their outcome |
| `src/vault.rs` | An Obsidian vault's files: listing its notes, reading one, and saves that never replace an edit made elsewhere. `tabs/obsidian.rs` shows and edits them |
| `src/ics.rs` | iCalendar text: tasks and events to and from their one-line texts (an event's span and repeat rule included), in-place edits |
| `src/links.rs` | `[[Name]]` links between notes and tasks: finding, following, and the `@` / `[[` picker |
| `src/task.rs` | A task's one-line text (`!! Title due:… every:…`) |
| `src/recur.rs` | A repeat rule (RRULE) as the days its occurrences start on |
| `src/discord.rs` | Discord local RPC (IPC socket or named pipe): voice channel, members, speakers, mute/deafen/leave |
| `src/limits.rs` | AI Limits: each coding agent's saved sign-in and plan usage |
| `src/forecast.rs` | AI Limits: whether a plan's limit runs out before it resets, and the readings kept to tell |
| `src/plugins.rs` | Lua plugins: the plugins folder, `ui.*` nodes, `--test-plugin` |
| `src/t3.rs` | T3 Code client (HTTP, `/ws` RPC, `/mcp` sign-in) |
| `src/screentime.rs` | Screen Time's counting and its own file: seconds per app per day, from readings of the app in front |
| `src/presence.rs` | Whether someone is at the computer: idle time and the lock, per OS |
| `src/screenshots.rs` | Screenshots the OS's own tool saves: the folders it saves into per OS, which new files there are screenshots, and their alert |
| `src/shot.rs` | Screen capture, per OS: the part of the screen the user selects, as a PNG, or every display whole |
| `src/markup.rs` | Marks drawn into a screenshot's pixels: arrows, boxes, labels, and blurs that keep nothing of what they cover. `tabs/markup.rs` is the tools |
| `src/find.rs` | Where a text appears in a line read off the screen. `tabs/find.rs` searches every display and marks the matches on them |
| `src/ocr.rs` | Text in an image, whole or by line: PP-OCRv6 models, downloaded on first use and run in pure Rust |
| `src/portal.rs` | xdg-desktop-portal's Screenshot interface (Linux), which `pick.rs` and `shot.rs` share |
| `src/privacy.rs` | Presentation privacy: which tabs and widgets are private, turning it on and off, and the tray's menu |
| `src/profiles.rs` | Settings profiles: the settings one holds, switching, and the times of day they start |
| `src/pick.rs` | Screen sampling: the colour of a clicked pixel, per OS |
| `src/paste.rs` | Pastes clipboard contents into the window used before the Island: the paste keys per OS, when the app has read each one, and when to stop |
| `src/qr.rs` | QR codes: those in a captured image and which of them are web links, and drawing one from a text |
| `src/rainmap.rs` | Weather's rain map: RainViewer's radar over OpenStreetMap tiles, as pictures around a place, and the tile cache |
| `src/platform.rs` | Displays, click-through around the Island (X11 input shape), focus hand-back |
| `src/reserve.rs` | Space kept free at the display's top, so maximized windows stay below the Island: an X11 strut, a Windows app bar |
| `src/tap.rs` | macOS's system audio for the visualizer: a Core Audio process tap's peak level, and whether the user allows System Audio Recording |
| `src/mac.rs` | macOS pieces Rune lacks: the notch window frame, screen-capture sharing, the frontmost app, file drags, download progress |
| `src/calc.rs` | Calculator sums, unit and currency conversions, and the exchange rates they use |
| `src/date.rs` | Calendar date maths and the wall clock |
| `src/agents.rs` | `ripple hook <agent>`: records agent sessions and waits for the Island's answer to a permission or question. Called from `integrations/opencode/ripple.ts` |
| `src/mirror.rs` | Notification mirroring: other apps' notifications (Linux, a D-Bus monitor) and the verification code in an alert's text |
| `src/builds.rs` | `ripple build`: the hook build scripts and tools call, the files it keeps each build in, and which of them the Island shows |
| `src/reminders.rs` | Reminders held until the Island may show them, then shown as one alert |
| `src/notify.rs` | `ripple notify "text"`: queues a script's alert as a file the Island picks up |
| `src/sound.rs` | The chime when a Pomodoro phase or the timer ends, and each OS's way to play it |
| `src/paths.rs` | The app folder, `~` expansion, atomic file writes |
| `src/url.rs` | Percent-encoding and a URL's origin |
| `src/command.rs` | Splits a launch string into argv without a shell |
| `src/hotkeys.rs` | Global hotkeys: which chord does what, registering and releasing them, and why one is refused |
| `src/icons.rs` | Lucide icons as Rune icon bodies |
| `src/testserver.rs` | Local HTTP/WebSocket server for tests |

## Verify a change

1. Size the check to the change. A typo, string, constant, or a few lines with no new logic: `cargo check` only. New logic: `cargo test`, plus a render if it touches a view.
2. A new view or state gets a **scene** in `scenes` in `src/main.rs`. Debug builds render headlessly, no display needed:

   ```bash
   cargo run -- --list-scenes
   cargo run -- --window island --scene large --snap island.png
   cargo run -- --window settings --size 520x2600 --snap settings.png
   ```

3. Push and read CI (`.github/workflows/build.yml`). Done when CI is green on all three OSes: it runs the tests, renders every scene `--list-scenes` prints (PNGs in the `smoke-*` artifacts), and smoke-runs the app.

Toolchain: the Rust version Rune pins (1.99+). Linux deps: `libxkbcommon-dev libwayland-dev`. Keep `[profile.dev]` as is: a full debug link otherwise exhausts RAM.

## Rules

- **Headless**: tests and renders pass in CI with no display and no localhost services. Network tests serve from `testserver.rs`.
- **Blocking clients**: `system.rs`, `net.rs`, `convert.rs`, `t3`, `limits`, `stocks`, `stremflix`, and `nextcloud` block. Call them off the UI thread, the way existing callers do.
- **Launch strings**: split user-supplied commands with `command.rs` and spawn the argv directly.
- **Three OSes**: gate platform code with `#[cfg(target_os = ...)]` so every OS builds.
- **New `Config` field**: give it a value in `Default` (`Config` is `#[serde(default)]`), so old `prefs.json` files still load.
- **New tab**: add it to `Tab` in `src/config.rs` with a new number, then add an arm to every `match` the compiler flags.
- **Rune bump**: Rune is pre-release, pinned to one git `rev`. Change it in `[dependencies]` and every `[patch.crates-io]` entry together.

## Commits and PRs

- Conventional Commits with a scope: `fix(island): ...`, `feat: ...`, `ci: ...`.
- One concern per PR. CI review reports only bugs, security issues, and regressions (`.github/review-guidelines.md`).
